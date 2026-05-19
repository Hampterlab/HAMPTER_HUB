use std::{
    env,
    net::{Ipv4Addr, TcpStream, ToSocketAddrs, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct Config {
    pub bind_host: String,
    pub port: u16,
    pub mqtt_host: String,
    pub mqtt_port: u16,
    pub mqtt_enabled: bool,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub static_dir: PathBuf,
    pub projection_config_path: PathBuf,
    pub routing_config_path: PathBuf,
    pub virtual_tools_config_path: PathBuf,
    pub device_store_path: PathBuf,
}

impl Config {
    pub fn from_env_and_args() -> Self {
        let mut port = env::var("API_PORT")
            .ok()
            .and_then(|raw| raw.parse::<u16>().ok())
            .unwrap_or(8084);
        let mut mqtt_enabled = env::var("HAMPTER_MQTT_DISABLED")
            .map(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
            .map(|disabled| !disabled)
            .unwrap_or(true);

        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--port" => {
                    if let Some(raw) = args.next() {
                        if let Ok(parsed) = raw.parse::<u16>() {
                            port = parsed;
                        }
                    }
                }
                "--no-mqtt" => mqtt_enabled = false,
                _ => {}
            }
        }

        let workspace_root = workspace_root();
        let data_dir = env::var("HAMPTER_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| workspace_root.join(".hampter-hub"));
        let config_dir = data_dir.join("config");
        let static_dir = env::var("HAMPTER_MANAGER_STATIC")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                workspace_root
                    .join("HAMPTER-CORE_SERVER-main")
                    .join("HAMPTER-CORE_SERVER-main")
                    .join("mcp_manager")
                    .join("static")
            });

        Self {
            bind_host: env::var("HAMPTER_BIND_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
            port,
            mqtt_host: env::var("MQTT_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
            mqtt_port: env::var("MQTT_PORT")
                .ok()
                .and_then(|raw| raw.parse::<u16>().ok())
                .unwrap_or(1884),
            mqtt_enabled,
            projection_config_path: env::var("PROJECTION_CONFIG_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|_| config_dir.join("projection_config.json")),
            routing_config_path: env::var("ROUTING_CONFIG_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|_| config_dir.join("routing_config.json")),
            virtual_tools_config_path: env::var("VIRTUAL_TOOLS_CONFIG_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|_| config_dir.join("virtual_tools.json")),
            device_store_path: env::var("DEVICE_STORE_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|_| config_dir.join("devices.json")),
            data_dir,
            config_dir,
            static_dir,
        }
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.bind_host, self.port)
    }

    pub fn static_index(&self) -> PathBuf {
        self.static_dir.join("index.html")
    }
}

pub fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn detect_lan_ipv4() -> Option<String> {
    if let Some(override_ip) = env_ipv4_override() {
        return Some(override_ip);
    }

    let mut candidates = Vec::new();
    for target in ["192.168.0.1:80", "1.1.1.1:80", "8.8.8.8:80"] {
        if let Some(ip) = udp_route_ipv4(target) {
            candidates.push(ip);
        }
    }
    candidates.extend(scan_windows_ipv4_addresses());
    choose_lan_ipv4(candidates)
}

pub fn tcp_connects(host: &str, port: u16) -> bool {
    let Some(addr) = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
}

fn workspace_root() -> PathBuf {
    if let Ok(root) = env::var("HAMPTER_REPO_ROOT") {
        return PathBuf::from(root);
    }

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd
        .file_name()
        .is_some_and(|name| name == "hampter-core-rs")
    {
        if let Some(parent) = cwd.parent() {
            return parent.to_path_buf();
        }
    }
    if has_hampter_projects(&cwd) {
        return cwd;
    }
    for ancestor in cwd.ancestors() {
        if has_hampter_projects(ancestor) {
            return ancestor.to_path_buf();
        }
    }
    cwd
}

fn has_hampter_projects(path: &Path) -> bool {
    path.join("HAMPTER-HUB").exists() && path.join("HAMPTER-CORE_SERVER-main").exists()
}

fn env_ipv4_override() -> Option<String> {
    for key in ["HAMPTER_DEVICE_MQTT_HOST", "HAMPTER_LAN_IP"] {
        if let Ok(value) = env::var(key) {
            let value = value.trim();
            if parse_candidate_ipv4(value).is_some() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn udp_route_ipv4(target: &str) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(target).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => parse_candidate_ipv4(&ip.to_string()),
        std::net::IpAddr::V6(_) => None,
    }
}

fn scan_windows_ipv4_addresses() -> Vec<Ipv4Addr> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let Ok(output) = Command::new("ipconfig").output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    raw.lines()
        .filter_map(|line| line.split_once(':').map(|(_, value)| value.trim()))
        .filter_map(|value| value.split_whitespace().next())
        .filter_map(parse_candidate_ipv4)
        .collect()
}

fn choose_lan_ipv4(candidates: Vec<Ipv4Addr>) -> Option<String> {
    let mut unique = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for ip in candidates {
        if seen.insert(ip) {
            unique.push(ip);
        }
    }

    let allow_setup_ap = env::var("HAMPTER_ALLOW_SETUP_AP_MQTT_HOST")
        .map(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    unique
        .iter()
        .copied()
        .find(|ip| is_private_lan(*ip) && (allow_setup_ap || !is_setup_ap_ipv4(*ip)))
        .or_else(|| {
            unique
                .iter()
                .copied()
                .find(|ip| allow_setup_ap && is_private_lan(*ip))
        })
        .map(|ip| ip.to_string())
}

fn parse_candidate_ipv4(raw: &str) -> Option<Ipv4Addr> {
    let value = raw
        .trim()
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.')
        .collect::<String>();
    let ip = value.parse::<Ipv4Addr>().ok()?;
    let octets = ip.octets();
    if ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || octets[0] == 0
    {
        return None;
    }
    Some(ip)
}

fn is_private_lan(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

fn is_setup_ap_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 192 && b == 168 && c == 4
}
