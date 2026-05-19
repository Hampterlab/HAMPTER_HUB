#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use std::{
    collections::HashMap,
    env,
    fs::{self, File},
    net::{Ipv4Addr, TcpStream, ToSocketAddrs, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::Duration,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use tauri::Manager;

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PYTHON_SERVICES: [&str; 3] = ["mqtt", "bridge", "manager"];
const RUST_SERVICES: [&str; 2] = ["mqtt", "rust-core"];

#[derive(Debug, Clone, Serialize)]
struct ServiceStatus {
    name: String,
    port: u16,
    healthy: bool,
    managed: bool,
    pid: Option<u32>,
    restart_count: u32,
    last_error: Option<String>,
    log_path: String,
}

#[derive(Debug, Serialize)]
struct HubStatus {
    mode: String,
    lan_ipv4: Option<String>,
    mqtt_host_for_devices: Option<String>,
    services: Vec<ServiceStatus>,
}

struct ServiceSupervisor {
    repo_root: PathBuf,
    data_root: PathBuf,
    mqtt_port: u16,
    mqtt_impl: String,
    use_rust_core: bool,
    children: Mutex<HashMap<String, Child>>,
    restart_counts: Mutex<HashMap<String, u32>>,
    last_errors: Mutex<HashMap<String, String>>,
}

impl ServiceSupervisor {
    fn new() -> Self {
        let selected_mqtt_port = choose_mqtt_port();
        let selected_mqtt_impl = choose_mqtt_impl(selected_mqtt_port);
        Self {
            repo_root: repo_root(),
            data_root: data_root(),
            mqtt_port: selected_mqtt_port,
            mqtt_impl: selected_mqtt_impl,
            use_rust_core: use_rust_core(),
            children: Mutex::new(HashMap::new()),
            restart_counts: Mutex::new(HashMap::new()),
            last_errors: Mutex::new(HashMap::new()),
        }
    }

    fn core_dir(&self) -> PathBuf {
        let nested = self
            .repo_root
            .join("HAMPTER-CORE_SERVER-main")
            .join("HAMPTER-CORE_SERVER-main");
        if nested.join("run_bridge.py").exists() {
            return nested;
        }
        let direct = self.repo_root.join("HAMPTER-CORE_SERVER-main");
        if direct.join("run_bridge.py").exists() {
            return direct;
        }
        self.repo_root.clone()
    }

    fn log_dir(&self) -> PathBuf {
        self.data_root.join("logs")
    }

    fn mode(&self) -> String {
        if self.use_rust_core {
            "rust-core-supervised".to_string()
        } else {
            "local-supervised".to_string()
        }
    }

    fn managed_services(&self) -> &'static [&'static str] {
        if self.use_rust_core {
            &RUST_SERVICES
        } else {
            &PYTHON_SERVICES
        }
    }

    fn start_all(&self) -> Result<(), String> {
        fs::create_dir_all(self.log_dir()).map_err(|e| e.to_string())?;
        self.start_service("mqtt")?;
        thread::sleep(Duration::from_millis(500));
        if self.use_rust_core {
            self.start_service("rust-core")?;
        } else {
            self.start_service("bridge")?;
            thread::sleep(Duration::from_millis(900));
            self.start_service("manager")?;
        }
        Ok(())
    }

    fn start_service(&self, service: &str) -> Result<(), String> {
        let port = self.service_port(service)?;
        if self.service_healthy(service, port) {
            return Ok(());
        }

        let mut command = match service {
            "mqtt" => self.mqtt_command(),
            "bridge" => self.python_sidecar_command("run_bridge.py", 8083),
            "manager" => self.python_sidecar_command("run_manager.py", 8084),
            "rust-core" => self.rust_core_command(),
            other => return Err(format!("unknown service: {other}")),
        }?;

        self.attach_logs(&mut command, service)?;

        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);

        let child = command.spawn().map_err(|e| {
            let message = format!("failed to start {service}: {e}");
            self.set_last_error(service, message.clone());
            message
        })?;
        self.children
            .lock()
            .map_err(|e| e.to_string())?
            .insert(service.to_string(), child);
        self.clear_last_error(service);
        Ok(())
    }

    fn restart_service(&self, service: &str) -> Result<(), String> {
        let service = self.resolve_service_alias(service);
        if let Some(mut child) = self
            .children
            .lock()
            .map_err(|e| e.to_string())?
            .remove(&service)
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        thread::sleep(Duration::from_millis(400));
        self.bump_restart_count(&service);
        self.start_service(&service)
    }

    fn resolve_service_alias(&self, service: &str) -> String {
        if self.use_rust_core && matches!(service, "bridge" | "manager") {
            return "rust-core".to_string();
        }
        service.to_string()
    }

    fn watchdog_tick(&self) {
        self.reap_finished_children();
        for service in self.managed_services() {
            let Ok(port) = self.service_port(service) else {
                continue;
            };
            if self.service_healthy(service, port) {
                continue;
            }
            let message = format!("{service} unhealthy on port {port}; restarting");
            eprintln!("[HAMPTER Hub] {message}");
            self.set_last_error(service, message);
            let _ = self.restart_service(service);
            thread::sleep(Duration::from_millis(400));
        }
    }

    fn reap_finished_children(&self) {
        let Ok(mut children) = self.children.lock() else {
            return;
        };
        let mut finished = Vec::new();
        for (service, child) in children.iter_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    finished.push((service.clone(), format!("process exited with {status}")));
                }
                Ok(None) => {}
                Err(e) => {
                    finished.push((service.clone(), format!("process status failed: {e}")));
                }
            }
        }
        for (service, error) in finished {
            children.remove(&service);
            self.set_last_error(&service, error);
        }
    }

    fn bump_restart_count(&self, service: &str) {
        if let Ok(mut counts) = self.restart_counts.lock() {
            *counts.entry(service.to_string()).or_insert(0) += 1;
        }
    }

    fn set_last_error(&self, service: &str, message: String) {
        if let Ok(mut errors) = self.last_errors.lock() {
            errors.insert(service.to_string(), message);
        }
    }

    fn clear_last_error(&self, service: &str) {
        if let Ok(mut errors) = self.last_errors.lock() {
            errors.remove(service);
        }
    }

    fn statuses(&self) -> Vec<ServiceStatus> {
        self.reap_finished_children();
        self.managed_services()
            .iter()
            .filter_map(|service| {
                let port = self.service_port(service).ok()?;
                let (managed, pid) = self
                    .children
                    .lock()
                    .ok()
                    .map(|children| {
                        children
                            .get(*service)
                            .map(|child| (true, Some(child.id())))
                            .unwrap_or((false, None))
                    })
                    .unwrap_or((false, None));
                let restart_count = self
                    .restart_counts
                    .lock()
                    .ok()
                    .and_then(|counts| counts.get(*service).copied())
                    .unwrap_or(0);
                let last_error = self
                    .last_errors
                    .lock()
                    .ok()
                    .and_then(|errors| errors.get(*service).cloned());
                Some(ServiceStatus {
                    name: service.to_string(),
                    port,
                    healthy: self.service_healthy(service, port),
                    managed,
                    pid,
                    restart_count,
                    last_error,
                    log_path: self
                        .log_dir()
                        .join(format!("{service}.log"))
                        .to_string_lossy()
                        .to_string(),
                })
            })
            .collect()
    }

    fn mqtt_command(&self) -> Result<Command, String> {
        if self.mqtt_impl.eq_ignore_ascii_case("rust")
            || self.mqtt_impl.eq_ignore_ascii_case("hampter")
        {
            return self.rust_broker_command();
        }
        if self.mqtt_impl.eq_ignore_ascii_case("python")
            || self.mqtt_impl.eq_ignore_ascii_case("amqtt")
        {
            return self.python_broker_command();
        }
        self.mosquitto_command()
    }

    fn rust_broker_command(&self) -> Result<Command, String> {
        let core_rs_dir = self.repo_root.join("hampter-core-rs");
        let exe = env::var("HAMPTER_MQTT_BROKER")
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                [
                    core_rs_dir
                        .join("target")
                        .join("release")
                        .join("hampter-mqtt-broker.exe"),
                    core_rs_dir
                        .join("target")
                        .join("debug")
                        .join("hampter-mqtt-broker.exe"),
                    self.repo_root.join("hampter-mqtt-broker.exe"),
                    self.repo_root
                        .join("resources")
                        .join("hampter-mqtt-broker.exe"),
                ]
                .into_iter()
                .find(|candidate| candidate.exists())
            })
            .ok_or_else(|| {
                format!(
                    "hampter-mqtt-broker.exe not found under {}",
                    self.repo_root.to_string_lossy()
                )
            })?;
        let mut command = Command::new(exe);
        command
            .current_dir(self.repo_root.clone())
            .env("MQTT_BIND", "0.0.0.0")
            .env("MQTT_PORT", self.mqtt_port.to_string());
        Ok(command)
    }

    fn python_broker_command(&self) -> Result<Command, String> {
        let python = env::var("HAMPTER_PYTHON").unwrap_or_else(|_| "python".to_string());
        let core = self.core_dir();
        let mut command = Command::new(python);
        command
            .arg("run_broker.py")
            .current_dir(&core)
            .env("MQTT_BIND", "0.0.0.0")
            .env("MQTT_PORT", self.mqtt_port.to_string());
        Ok(command)
    }

    fn mosquitto_command(&self) -> Result<Command, String> {
        let exe = env::var("HAMPTER_MOSQUITTO").unwrap_or_else(|_| {
            [
                r"C:\Program Files\Mosquitto\mosquitto.exe",
                r"C:\Program Files (x86)\mosquitto\mosquitto.exe",
            ]
            .iter()
            .find(|candidate| PathBuf::from(candidate).exists())
            .map(|candidate| candidate.to_string())
            .unwrap_or_else(|| "mosquitto".to_string())
        });
        let config_dir = self.data_root.join("config");
        fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
        let config_path = config_dir.join("mosquitto.conf");
        fs::write(
            &config_path,
            format!(
                "listener {} 0.0.0.0\nprotocol mqtt\nallow_anonymous true\npersistence false\nlog_type error\nlog_type warning\n",
                self.mqtt_port
            ),
        )
        .map_err(|e| e.to_string())?;
        let mut command = Command::new(exe);
        command
            .arg("-c")
            .arg(config_path)
            .current_dir(self.core_dir());
        Ok(command)
    }

    fn python_sidecar_command(&self, script: &str, api_port: u16) -> Result<Command, String> {
        let python = env::var("HAMPTER_PYTHON").unwrap_or_else(|_| "python".to_string());
        let core = self.core_dir();
        let config_dir = self.data_root.join("config");
        fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
        let mqtt_host = detect_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());

        let mut command = Command::new(python);
        command
            .arg(script)
            .current_dir(&core)
            .env("API_PORT", api_port.to_string())
            .env("AUTO_PORT_FALLBACK", "0")
            .env("MQTT_HOST", mqtt_host)
            .env("MQTT_PORT", self.mqtt_port.to_string())
            .env("BRIDGE_API_URL", "http://127.0.0.1:8083")
            .env(
                "PROJECTION_CONFIG_PATH",
                config_dir.join("projection_config.json"),
            )
            .env(
                "ROUTING_CONFIG_PATH",
                config_dir.join("routing_config.json"),
            )
            .env(
                "VIRTUAL_TOOLS_CONFIG_PATH",
                config_dir.join("virtual_tools.json"),
            )
            .env("DEVICE_STORE_PATH", config_dir.join("devices.json"));
        Ok(command)
    }

    fn rust_core_command(&self) -> Result<Command, String> {
        let core_rs_dir = self.repo_root.join("hampter-core-rs");

        let mut command = if let Ok(exe) = env::var("HAMPTER_CORE_RS") {
            let mut cmd = Command::new(exe);
            cmd.arg("--port").arg("8084");
            cmd
        } else if let Some(exe) = [
            core_rs_dir
                .join("target")
                .join("release")
                .join("hampter-core-rs.exe"),
            core_rs_dir
                .join("target")
                .join("debug")
                .join("hampter-core-rs.exe"),
            self.repo_root.join("hampter-core-rs.exe"),
            self.repo_root.join("resources").join("hampter-core-rs.exe"),
        ]
        .into_iter()
        .find(|candidate| candidate.exists())
        {
            let mut cmd = Command::new(exe);
            cmd.arg("--port").arg("8084");
            cmd
        } else if core_rs_dir.join("Cargo.toml").exists() {
            let mut cmd = Command::new("cargo");
            cmd.arg("run").arg("--").arg("--port").arg("8084");
            cmd
        } else {
            return Err(format!(
                "hampter-core-rs executable not found under {}",
                self.repo_root.to_string_lossy()
            ));
        };

        let current_dir = if core_rs_dir.exists() {
            core_rs_dir
        } else {
            self.repo_root.clone()
        };
        command
            .current_dir(current_dir)
            .env("HAMPTER_DATA_DIR", &self.data_root)
            .env("MQTT_HOST", "127.0.0.1")
            .env("MQTT_PORT", self.mqtt_port.to_string())
            .env(
                "HAMPTER_MANAGER_STATIC",
                self.core_dir().join("mcp_manager").join("static"),
            );
        Ok(command)
    }

    fn service_port(&self, service: &str) -> Result<u16, String> {
        match service {
            "mqtt" => Ok(self.mqtt_port),
            "bridge" => Ok(8083),
            "manager" => Ok(8084),
            "rust-core" => Ok(8084),
            other => Err(format!("unknown service: {other}")),
        }
    }

    fn service_healthy(&self, service: &str, port: u16) -> bool {
        if service == "mqtt" {
            return tcp_connects("127.0.0.1", port);
        }
        tcp_connects("127.0.0.1", port)
    }

    fn attach_logs(&self, command: &mut Command, service: &str) -> Result<(), String> {
        let log_path = self.log_dir().join(format!("{service}.log"));
        let out = File::create(&log_path).map_err(|e| e.to_string())?;
        let err = File::options()
            .append(true)
            .open(&log_path)
            .map_err(|e| e.to_string())?;
        command.stdout(Stdio::from(out)).stderr(Stdio::from(err));
        Ok(())
    }
}

impl Drop for ServiceSupervisor {
    fn drop(&mut self) {
        if let Ok(mut children) = self.children.lock() {
            for (_name, child) in children.iter_mut() {
                let _ = child.kill();
            }
        }
    }
}

#[tauri::command]
fn hub_status(supervisor: tauri::State<'_, ServiceSupervisor>) -> HubStatus {
    let lan_ipv4 = detect_lan_ipv4();
    HubStatus {
        mode: supervisor.mode(),
        mqtt_host_for_devices: lan_ipv4.clone(),
        lan_ipv4,
        services: supervisor.statuses(),
    }
}

#[tauri::command]
fn restart_service(
    service: String,
    supervisor: tauri::State<'_, ServiceSupervisor>,
) -> Result<(), String> {
    supervisor.restart_service(&service)
}

fn use_rust_core() -> bool {
    if env::var("HAMPTER_USE_PYTHON_CORE")
        .map(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return false;
    }
    env::var("HAMPTER_USE_RUST_CORE")
        .map(|raw| raw != "0" && !raw.eq_ignore_ascii_case("false"))
        .unwrap_or(true)
}

fn choose_mqtt_port() -> u16 {
    env::var("HAMPTER_MQTT_PORT")
        .ok()
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(1884)
}

fn choose_mqtt_impl(selected_port: u16) -> String {
    if let Ok(raw) = env::var("HAMPTER_MQTT_IMPL") {
        return raw;
    }
    let _ = selected_port;
    "rust".to_string()
}

fn tcp_connects(host: &str, port: u16) -> bool {
    TcpStream::connect_timeout(
        &(host, port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .unwrap_or_else(|| std::net::SocketAddr::from(([127, 0, 0, 1], port))),
        Duration::from_millis(350),
    )
    .is_ok()
}

fn detect_lan_ipv4() -> Option<String> {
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

fn repo_root() -> PathBuf {
    if let Ok(root) = env::var("HAMPTER_REPO_ROOT") {
        let path = PathBuf::from(root);
        if has_core_dir(&path) {
            return path;
        }
    }

    let mut candidates = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
            candidates.push(dir.join("resources"));
            candidates.push(dir.join("_up_").join("resources"));
            candidates.push(dir.join("_up_").join("_up_"));
            for ancestor in dir.ancestors() {
                candidates.push(ancestor.to_path_buf());
                candidates.push(ancestor.join("resources"));
                candidates.push(ancestor.join("_up_").join("_up_"));
            }
        }
    }

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    candidates.push(manifest.clone());
    if let Some(parent) = manifest.parent() {
        candidates.push(parent.to_path_buf());
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.to_path_buf());
        }
    }

    candidates
        .into_iter()
        .find(has_core_dir)
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn has_core_dir(path: &PathBuf) -> bool {
    path.join("run_bridge.py").exists()
        || path
            .join("HAMPTER-CORE_SERVER-main")
            .join("run_bridge.py")
            .exists()
        || path
            .join("HAMPTER-CORE_SERVER-main")
            .join("HAMPTER-CORE_SERVER-main")
            .join("run_bridge.py")
            .exists()
}

fn data_root() -> PathBuf {
    if let Ok(path) = env::var("HAMPTER_DATA_DIR") {
        return PathBuf::from(path);
    }
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        return PathBuf::from(local_app_data).join("HAMPTER Hub");
    }
    repo_root().join(".hampter-hub")
}

fn main() {
    tauri::Builder::default()
        .manage(ServiceSupervisor::new())
        .setup(|app| {
            let supervisor = app.state::<ServiceSupervisor>();
            supervisor.start_all().map_err(|e| {
                eprintln!("[HAMPTER Hub] service startup failed: {e}");
                Box::<dyn std::error::Error>::from(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    e,
                ))
            })?;
            let app_handle = app.handle().clone();
            thread::spawn(move || loop {
                thread::sleep(Duration::from_secs(3));
                let supervisor = app_handle.state::<ServiceSupervisor>();
                supervisor.watchdog_tick();
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![hub_status, restart_service])
        .run(tauri::generate_context!())
        .expect("error while running HAMPTER Hub");
}
