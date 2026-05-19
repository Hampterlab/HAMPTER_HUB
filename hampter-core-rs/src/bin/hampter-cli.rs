use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{IsTerminal, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x00000008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

#[derive(Clone, Debug)]
struct BaseUrl {
    host: String,
    port: u16,
}

#[derive(Clone, Debug)]
struct RuntimeOptions {
    repo_root: PathBuf,
    data_dir: PathBuf,
    static_dir: PathBuf,
    bind_host: String,
    port: u16,
    mqtt_host: String,
    mqtt_port: u16,
    no_mqtt: bool,
    timeout: Duration,
}

#[derive(Clone, Copy, Debug)]
enum ManagedService {
    Mqtt,
    Core,
}

impl ManagedService {
    fn label(self) -> &'static str {
        match self {
            Self::Mqtt => "mqtt",
            Self::Core => "rust-core",
        }
    }

    fn pid_name(self) -> &'static str {
        match self {
            Self::Mqtt => "mqtt.pid",
            Self::Core => "rust-core.pid",
        }
    }

    fn log_name(self) -> &'static str {
        match self {
            Self::Mqtt => "mqtt.log",
            Self::Core => "rust-core.log",
        }
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") || args.is_empty() {
        print_help();
        return Ok(());
    }

    let base = if args.first().is_some_and(|arg| arg == "--url") {
        if args.len() < 2 {
            bail!("--url requires a value");
        }
        let url = args.remove(1);
        args.remove(0);
        parse_base_url(&url)?
    } else {
        parse_base_url(
            &env::var("HAMPTER_HUB_URL").unwrap_or_else(|_| "http://127.0.0.1:8084".to_string()),
        )?
    };

    let command = args.remove(0);
    let out = match command.as_str() {
        "start" => start_runtime(&args)?,
        "run" => return run_runtime(&args),
        "stop" => stop_runtime(&args)?,
        "restart" => {
            let stopped = stop_runtime(&args)?;
            thread::sleep(Duration::from_millis(500));
            let started = start_runtime(&args)?;
            json!({"ok": true, "stopped": stopped, "started": started})
        }
        "logs" => logs_command(&args)?,
        "doctor" => doctor_command(&base, &args)?,
        "service-install" => service_install(&args)?,
        "service-uninstall" | "service-remove" => service_uninstall()?,
        "service-start" => systemctl_user(&["start", "hampter.service"])?,
        "service-stop" => systemctl_user(&["stop", "hampter.service"])?,
        "service-status" => systemctl_user(&["status", "--no-pager", "hampter.service"])?,
        "status" => status_command(&base)?,
        "health" => request_json(&base, "GET", "/healthz", None)?,
        "url" | "urls" => urls_command(&base),
        "network" => request_json(&base, "GET", "/api/hub/network", None)?,
        "serial" => request_json(&base, "GET", "/api/hub/serial", None)?,
        "devices" | "device-list" => request_json(&base, "GET", "/devices", None)?,
        "forget-device" | "delete-device" => {
            if args.is_empty() {
                bail!("forget-device requires: <device_id>");
            }
            request_json(&base, "DELETE", &format!("/api/devices/{}", args[0]), None)?
        }
        "ports" | "port-list" => request_json(&base, "GET", "/ports", None)?,
        "routes" | "route-list" => request_json(&base, "GET", "/api/routing/connections", None)?,
        "routing" => request_json(&base, "GET", "/api/routing", None)?,
        "routing-stats" => request_json(&base, "GET", "/routing/stats", None)?,
        "route-connect" => request_json(
            &base,
            "POST",
            "/api/routing/connect",
            Some(parse_args_value(&args)?),
        )?,
        "route-disconnect" => request_json(
            &base,
            "POST",
            "/api/routing/disconnect",
            Some(parse_args_value(&args)?),
        )?,
        "route-update" => {
            if args.len() < 2 {
                bail!("route-update requires: <connection_id> <json_args | key=value...>");
            }
            request_json(
                &base,
                "PUT",
                &format!("/api/routing/connection/{}", args[0]),
                Some(parse_args_value(&args[1..])?),
            )?
        }
        "projection-get" => request_json(&base, "GET", "/api/projection/config", None)?,
        "projection-set" => request_json(
            &base,
            "POST",
            "/api/projection/config",
            Some(parse_args_value(&args)?),
        )?,
        "virtual-list" => request_json(&base, "GET", "/api/virtual-tools", None)?,
        "virtual-get" => {
            if args.is_empty() {
                bail!("virtual-get requires: <name>");
            }
            request_json(
                &base,
                "GET",
                &format!("/api/virtual-tools/{}", args[0]),
                None,
            )?
        }
        "virtual-save" | "virtual-create" | "virtual-update" => request_json(
            &base,
            "POST",
            "/api/virtual-tools",
            Some(parse_args_value(&args)?),
        )?,
        "virtual-delete" => {
            if args.is_empty() {
                bail!("virtual-delete requires: <name>");
            }
            request_json(
                &base,
                "DELETE",
                &format!("/api/virtual-tools/{}", args[0]),
                None,
            )?
        }
        "mock-status" => request_json(&base, "GET", "/api/mock-ports", None)?,
        "mock-start" => request_json(
            &base,
            "POST",
            "/api/mock-ports/start",
            Some(parse_args_value(&args)?),
        )?,
        "mock-stop" => request_json(&base, "POST", "/api/mock-ports/stop", Some(json!({})))?,
        "mock-emit" => {
            if args.is_empty() {
                bail!("mock-emit requires: <value> [key=value...]");
            }
            let value = args[0].parse::<f64>().context("value must be numeric")?;
            let mut payload = parse_args_value(&args[1..])?;
            payload["value"] = Value::from(value);
            request_json(&base, "POST", "/api/mock-ports/emit", Some(payload))?
        }
        "mock-connect" => {
            if args.is_empty() {
                bail!("mock-connect requires: <target_port_id> [key=value...]");
            }
            let mut payload = parse_args_value(&args[1..])?;
            payload["target"] = Value::String(args[0].clone());
            request_json(&base, "POST", "/api/mock-ports/connect", Some(payload))?
        }
        "provision-scan" => request_json(&base, "GET", "/api/provisioning/scan", None)?,
        "provision-plan" => request_json(
            &base,
            "POST",
            "/api/provisioning/plan",
            Some(parse_args_value(&args)?),
        )?,
        "provision-device" | "provision-apply" => request_json(
            &base,
            "POST",
            "/api/provisioning/apply",
            Some(parse_args_value(&args)?),
        )?,
        "mcp" | "mcp-connections" => request_json(&base, "GET", "/api/mcp/connections", None)?,
        "mcp-test" => request_json(&base, "POST", "/api/mcp/connections/test", Some(json!({})))?,
        "mcp-url" => json!({
            "ok": true,
            "mcp": format!("http://{}:{}/mcp", base.host, base.port),
            "remote_stdio": format!(
                "npx -y mcp-remote http://{}:{}/mcp --allow-http --transport http-only",
                base.host, base.port
            ),
        }),
        "reload" => request_json(&base, "POST", "/api/bridge/reload", Some(json!({})))?,
        "debug" => {
            let limit = args.first().map(String::as_str).unwrap_or("50");
            request_json(
                &base,
                "GET",
                &format!("/api/port-debug?limit={limit}"),
                None,
            )?
        }
        "call" => {
            if args.len() < 2 {
                bail!("call requires: <device_id> <tool_name> [json_args | key=value...]");
            }
            let device_id = &args[0];
            let tool_name = &args[1];
            let call_args = if args.len() > 2 {
                parse_args_value(&args[2..])?
            } else {
                json!({})
            };
            request_json(
                &base,
                "POST",
                &format!("/devices/{device_id}/tools/{tool_name}/run"),
                Some(json!({ "args": call_args, "timeout_ms": 10000 })),
            )?
        }
        "set" => {
            if args.len() < 3 {
                bail!("set requires: <device_id> <port_name> <value>");
            }
            let value = args[2].parse::<f64>().context("value must be numeric")?;
            request_json(
                &base,
                "POST",
                "/signals/set-value",
                Some(json!({
                    "device_id": args[0],
                    "port": args[1],
                    "value": value
                })),
            )?
        }
        "diagnose-vibe-led" => diagnose_vibe_led(&base, args.first().map(String::as_str))?,
        other => bail!("unknown command '{other}'. Run hampter-cli --help"),
    };

    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

fn start_runtime(args: &[String]) -> anyhow::Result<Value> {
    let opts = RuntimeOptions::parse(args)?;
    ensure_runtime_dirs(&opts)?;

    let mut events = Vec::new();
    if !opts.no_mqtt {
        if tcp_connects(&opts.mqtt_host, opts.mqtt_port) {
            events.push(json!({
                "service": "mqtt",
                "status": "already-listening",
                "host": opts.mqtt_host,
                "port": opts.mqtt_port,
            }));
        } else {
            let child = spawn_mqtt(&opts)?;
            write_pid(&opts, ManagedService::Mqtt, child.id())?;
            wait_tcp(&opts.mqtt_host, opts.mqtt_port, opts.timeout)
                .context("MQTT broker did not become reachable")?;
            events.push(json!({
                "service": "mqtt",
                "status": "started",
                "pid": child.id(),
                "port": opts.mqtt_port,
                "log": log_path(&opts, ManagedService::Mqtt),
            }));
        }
    }

    if tcp_connects("127.0.0.1", opts.port) {
        events.push(json!({
            "service": "rust-core",
            "status": "already-listening",
            "port": opts.port,
        }));
    } else {
        let child = spawn_core(&opts)?;
        write_pid(&opts, ManagedService::Core, child.id())?;
        wait_http(&opts.base_url(), opts.timeout).context("Rust core did not become healthy")?;
        events.push(json!({
            "service": "rust-core",
            "status": "started",
            "pid": child.id(),
            "port": opts.port,
            "log": log_path(&opts, ManagedService::Core),
        }));
    }

    Ok(json!({
        "ok": true,
        "mode": "rust-core-cli",
        "api": opts.api_url(),
        "mcp": opts.mcp_url(),
        "mqtt": {
            "host": opts.mqtt_host,
            "port": opts.mqtt_port,
            "disabled": opts.no_mqtt,
        },
        "data_dir": opts.data_dir,
        "events": events,
    }))
}

fn run_runtime(args: &[String]) -> anyhow::Result<()> {
    let opts = RuntimeOptions::parse(args)?;
    ensure_runtime_dirs(&opts)?;
    let mut broker = if opts.no_mqtt || tcp_connects(&opts.mqtt_host, opts.mqtt_port) {
        None
    } else {
        let child = spawn_mqtt(&opts)?;
        write_pid(&opts, ManagedService::Mqtt, child.id())?;
        wait_tcp(&opts.mqtt_host, opts.mqtt_port, opts.timeout)
            .context("MQTT broker did not become reachable")?;
        Some(child)
    };

    let mut core = spawn_core(&opts)?;
    write_pid(&opts, ManagedService::Core, core.id())?;
    wait_http(&opts.base_url(), opts.timeout).context("Rust core did not become healthy")?;

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "mode": "rust-core-cli-foreground",
            "api": opts.api_url(),
            "mcp": opts.mcp_url(),
            "data_dir": opts.data_dir,
            "logs": {
                "core": log_path(&opts, ManagedService::Core),
                "mqtt": log_path(&opts, ManagedService::Mqtt),
            }
        }))?
    );

    let status = core.wait()?;
    if let Some(child) = broker.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    remove_pid(&opts, ManagedService::Core);
    remove_pid(&opts, ManagedService::Mqtt);

    if status.success() {
        Ok(())
    } else {
        bail!("rust-core exited with {status}");
    }
}

fn stop_runtime(args: &[String]) -> anyhow::Result<Value> {
    let opts = RuntimeOptions::parse(args)?;
    let mut stopped = Vec::new();
    for service in [ManagedService::Core, ManagedService::Mqtt] {
        let pid = read_pid(&opts, service);
        let result = if let Some(pid) = pid {
            match kill_pid(pid) {
                Ok(()) => {
                    remove_pid(&opts, service);
                    json!({"service": service.label(), "pid": pid, "status": "stopped"})
                }
                Err(error) => {
                    json!({"service": service.label(), "pid": pid, "status": "error", "error": error.to_string()})
                }
            }
        } else {
            json!({"service": service.label(), "status": "no-pid"})
        };
        stopped.push(result);
    }
    Ok(json!({"ok": true, "services": stopped, "data_dir": opts.data_dir}))
}

fn logs_command(args: &[String]) -> anyhow::Result<Value> {
    let service = positional_args(args).first().copied().unwrap_or("core");
    let lines = flag_value(args, "--lines")
        .or_else(|| flag_value(args, "-n"))
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(120);
    let opts = RuntimeOptions::parse(args)?;
    let service = match service {
        "mqtt" | "broker" => ManagedService::Mqtt,
        "core" | "rust-core" => ManagedService::Core,
        other => bail!("unknown log service '{other}', expected core or mqtt"),
    };
    let path = log_path(&opts, service);
    Ok(json!({
        "ok": true,
        "service": service.label(),
        "path": path,
        "lines": tail_file(&path, lines)?,
    }))
}

fn status_command(base: &BaseUrl) -> anyhow::Result<Value> {
    let opts = RuntimeOptions::parse(&[])?;
    let api = request_json(base, "GET", "/api/hub/status", None);
    Ok(json!({
        "ok": api.is_ok(),
        "api": api.unwrap_or_else(|error| json!({"reachable": false, "error": error.to_string()})),
        "processes": process_snapshot(&opts),
        "urls": urls_command(base),
        "data_dir": opts.data_dir,
    }))
}

fn doctor_command(base: &BaseUrl, args: &[String]) -> anyhow::Result<Value> {
    let opts = RuntimeOptions::parse(args)?;
    let api_health = request_json(base, "GET", "/healthz", None);
    let api_status = request_json(base, "GET", "/api/hub/status", None);
    let mcp_test = request_json(base, "POST", "/api/mcp/connections/test", Some(json!({})));
    let devices = request_json(base, "GET", "/devices", None);
    let ports = request_json(base, "GET", "/ports", None);
    let core_bin = find_binary("HAMPTER_CORE_RS", "hampter-core-rs", &opts.repo_root);
    let broker_bin = find_binary(
        "HAMPTER_MQTT_BROKER",
        "hampter-mqtt-broker",
        &opts.repo_root,
    );
    Ok(json!({
        "ok": api_health.is_ok() && (opts.no_mqtt || tcp_connects(&opts.mqtt_host, opts.mqtt_port)),
        "runtime": {
            "repo_root": opts.repo_root,
            "data_dir": opts.data_dir,
            "api": opts.api_url(),
            "mcp": opts.mcp_url(),
            "mqtt": {
                "host": opts.mqtt_host,
                "port": opts.mqtt_port,
                "reachable": tcp_connects("127.0.0.1", opts.mqtt_port),
                "disabled": opts.no_mqtt,
            },
        },
        "binaries": {
            "core": core_bin.map(|p| p.to_string_lossy().to_string()),
            "broker": broker_bin.map(|p| p.to_string_lossy().to_string()),
            "current_cli": env::current_exe().ok().map(|p| p.to_string_lossy().to_string()),
        },
        "processes": process_snapshot(&opts),
        "api_health": result_json(api_health),
        "api_status": result_json(api_status),
        "mcp_test": result_json(mcp_test),
        "devices": summarize_array_result(devices),
        "ports": summarize_array_result(ports),
        "logs": {
            "core": log_path(&opts, ManagedService::Core),
            "mqtt": log_path(&opts, ManagedService::Mqtt),
        }
    }))
}

fn service_install(args: &[String]) -> anyhow::Result<Value> {
    if cfg!(windows) {
        bail!("service-install currently supports Linux systemd user services only");
    }
    let enable = args.iter().any(|arg| arg == "--enable");
    let now = args.iter().any(|arg| arg == "--now");
    let opts = RuntimeOptions::parse(args)?;
    let unit_dir = home_dir()
        .context("HOME is not set")?
        .join(".config")
        .join("systemd")
        .join("user");
    fs::create_dir_all(&unit_dir)?;
    let unit_path = unit_dir.join("hampter.service");
    let exe = env::current_exe().context("resolve current CLI executable")?;
    let content = format!(
        r#"[Unit]
Description=HAMPTER Rust Core
After=network-online.target

[Service]
Type=simple
WorkingDirectory={}
ExecStart={} run --repo-root {} --data-dir {} --port {} --mqtt-port {}
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
"#,
        systemd_quote(&opts.repo_root),
        systemd_quote(&exe),
        systemd_quote(&opts.repo_root),
        systemd_quote(&opts.data_dir),
        opts.port,
        opts.mqtt_port
    );
    fs::write(&unit_path, content)?;
    let reload = systemctl_user_status(&["daemon-reload"]);
    let enable_result = if enable || now {
        Some(systemctl_user_status(&["enable", "hampter.service"]))
    } else {
        None
    };
    let start_result = if now {
        Some(systemctl_user_status(&["start", "hampter.service"]))
    } else {
        None
    };
    Ok(json!({
        "ok": reload.get("ok").and_then(Value::as_bool).unwrap_or(false),
        "unit": unit_path,
        "daemon_reload": reload,
        "enable": enable_result,
        "start": start_result,
        "next": [
            "systemctl --user enable hampter.service",
            "systemctl --user start hampter.service",
            "systemctl --user status --no-pager hampter.service"
        ]
    }))
}

fn service_uninstall() -> anyhow::Result<Value> {
    if cfg!(windows) {
        bail!("service-uninstall currently supports Linux systemd user services only");
    }
    let stop = systemctl_user_status(&["stop", "hampter.service"]);
    let disable = systemctl_user_status(&["disable", "hampter.service"]);
    let unit_path = home_dir()
        .context("HOME is not set")?
        .join(".config")
        .join("systemd")
        .join("user")
        .join("hampter.service");
    let removed = if unit_path.exists() {
        fs::remove_file(&unit_path)?;
        true
    } else {
        false
    };
    let reload = systemctl_user_status(&["daemon-reload"]);
    Ok(json!({
        "ok": true,
        "removed": removed,
        "unit": unit_path,
        "stop": stop,
        "disable": disable,
        "daemon_reload": reload,
    }))
}

fn systemctl_user(args: &[&str]) -> anyhow::Result<Value> {
    Ok(systemctl_user_status(args))
}

fn systemctl_user_status(args: &[&str]) -> Value {
    if cfg!(windows) {
        return json!({"ok": false, "error": "systemctl is not available on Windows"});
    }
    match Command::new("systemctl").arg("--user").args(args).output() {
        Ok(output) => json!({
            "ok": output.status.success(),
            "status": output.status.code(),
            "stdout": String::from_utf8_lossy(&output.stdout).trim(),
            "stderr": String::from_utf8_lossy(&output.stderr).trim(),
        }),
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    }
}

fn urls_command(base: &BaseUrl) -> Value {
    json!({
        "ok": true,
        "ui": format!("http://{}:{}/", base.host, base.port),
        "api": format!("http://{}:{}", base.host, base.port),
        "health": format!("http://{}:{}/healthz", base.host, base.port),
        "mcp": format!("http://{}:{}/mcp", base.host, base.port),
    })
}

fn spawn_mqtt(opts: &RuntimeOptions) -> anyhow::Result<Child> {
    let exe = find_binary(
        "HAMPTER_MQTT_BROKER",
        "hampter-mqtt-broker",
        &opts.repo_root,
    )
    .ok_or_else(|| anyhow::anyhow!("hampter-mqtt-broker binary not found"))?;
    let mut command = Command::new(exe);
    command
        .current_dir(&opts.repo_root)
        .env("MQTT_BIND", "0.0.0.0")
        .env("MQTT_PORT", opts.mqtt_port.to_string());
    spawn_logged(command, opts, ManagedService::Mqtt)
}

fn spawn_core(opts: &RuntimeOptions) -> anyhow::Result<Child> {
    let exe = find_binary("HAMPTER_CORE_RS", "hampter-core-rs", &opts.repo_root)
        .ok_or_else(|| anyhow::anyhow!("hampter-core-rs binary not found"))?;
    let mut command = Command::new(exe);
    command
        .arg("--port")
        .arg(opts.port.to_string())
        .current_dir(&opts.repo_root)
        .env("HAMPTER_REPO_ROOT", &opts.repo_root)
        .env("HAMPTER_BIND_HOST", &opts.bind_host)
        .env("HAMPTER_DATA_DIR", &opts.data_dir)
        .env("HAMPTER_MANAGER_STATIC", &opts.static_dir)
        .env("MQTT_HOST", &opts.mqtt_host)
        .env("MQTT_PORT", opts.mqtt_port.to_string());
    if opts.no_mqtt {
        command.env("HAMPTER_MQTT_DISABLED", "1");
    }
    spawn_logged(command, opts, ManagedService::Core)
}

fn spawn_logged(
    mut command: Command,
    opts: &RuntimeOptions,
    service: ManagedService,
) -> anyhow::Result<Child> {
    let path = log_path(opts, service);
    command.stdin(Stdio::null());
    if can_attach_child_log_files() {
        let stdout = OpenOptions::new().create(true).append(true).open(&path)?;
        let stderr = OpenOptions::new().create(true).append(true).open(&path)?;
        command
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
    } else {
        let mut log = OpenOptions::new().create(true).append(true).open(&path)?;
        writeln!(
            log,
            "child stdio detached because hampter CLI stdout/stderr is redirected"
        )?;
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    command
        .spawn()
        .with_context(|| format!("spawn {}", service.label()))
}

fn can_attach_child_log_files() -> bool {
    if cfg!(windows) {
        std::io::stdout().is_terminal() && std::io::stderr().is_terminal()
    } else {
        true
    }
}

impl RuntimeOptions {
    fn parse(args: &[String]) -> anyhow::Result<Self> {
        let repo_root = flag_value(args, "--repo-root")
            .map(PathBuf::from)
            .or_else(|| env::var("HAMPTER_REPO_ROOT").ok().map(PathBuf::from))
            .unwrap_or_else(workspace_root);
        let data_dir = flag_value(args, "--data-dir")
            .map(PathBuf::from)
            .or_else(|| env::var("HAMPTER_DATA_DIR").ok().map(PathBuf::from))
            .unwrap_or_else(|| repo_root.join(".hampter-hub"));
        let static_dir = flag_value(args, "--static-dir")
            .map(PathBuf::from)
            .or_else(|| env::var("HAMPTER_MANAGER_STATIC").ok().map(PathBuf::from))
            .unwrap_or_else(|| {
                repo_root
                    .join("HAMPTER-CORE_SERVER-main")
                    .join("HAMPTER-CORE_SERVER-main")
                    .join("mcp_manager")
                    .join("static")
            });
        let port = flag_value(args, "--port")
            .or_else(|| env::var("API_PORT").ok())
            .and_then(|raw| raw.parse::<u16>().ok())
            .unwrap_or(8084);
        let mqtt_port = flag_value(args, "--mqtt-port")
            .or_else(|| env::var("MQTT_PORT").ok())
            .or_else(|| env::var("HAMPTER_MQTT_PORT").ok())
            .and_then(|raw| raw.parse::<u16>().ok())
            .unwrap_or(1884);
        let timeout_secs = flag_value(args, "--timeout")
            .and_then(|raw| raw.parse::<u64>().ok())
            .unwrap_or(15);
        Ok(Self {
            repo_root,
            data_dir,
            static_dir,
            bind_host: flag_value(args, "--bind")
                .or_else(|| env::var("HAMPTER_BIND_HOST").ok())
                .unwrap_or_else(|| "127.0.0.1".to_string()),
            port,
            mqtt_host: flag_value(args, "--mqtt-host")
                .or_else(|| env::var("MQTT_HOST").ok())
                .unwrap_or_else(|| "127.0.0.1".to_string()),
            mqtt_port,
            no_mqtt: args.iter().any(|arg| arg == "--no-mqtt")
                || env::var("HAMPTER_MQTT_DISABLED")
                    .map(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
                    .unwrap_or(false),
            timeout: Duration::from_secs(timeout_secs),
        })
    }

    fn base_url(&self) -> BaseUrl {
        BaseUrl {
            host: "127.0.0.1".to_string(),
            port: self.port,
        }
    }

    fn api_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn mcp_url(&self) -> String {
        format!("{}/mcp", self.api_url())
    }
}

fn ensure_runtime_dirs(opts: &RuntimeOptions) -> anyhow::Result<()> {
    fs::create_dir_all(opts.data_dir.join("logs"))?;
    fs::create_dir_all(opts.data_dir.join("run"))?;
    fs::create_dir_all(opts.data_dir.join("config"))?;
    Ok(())
}

fn process_snapshot(opts: &RuntimeOptions) -> Value {
    let services = [ManagedService::Core, ManagedService::Mqtt]
        .into_iter()
        .map(|service| {
            let pid = read_pid(opts, service);
            json!({
                "service": service.label(),
                "pid": pid,
                "pid_file": pid_path(opts, service),
                "alive": pid.is_some_and(process_alive),
                "log": log_path(opts, service),
            })
        })
        .collect::<Vec<_>>();
    json!(services)
}

fn find_binary(env_key: &str, base_name: &str, repo_root: &Path) -> Option<PathBuf> {
    if let Ok(path) = env::var(env_key).map(PathBuf::from) {
        if path.exists() {
            return Some(path);
        }
    }
    let name = binary_name(base_name);
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join(&name));
    }
    candidates.extend([
        repo_root
            .join("hampter-core-rs")
            .join("target")
            .join("release")
            .join(&name),
        repo_root
            .join("hampter-core-rs")
            .join("target")
            .join("debug")
            .join(&name),
        repo_root.join(&name),
        repo_root.join("resources").join(&name),
    ]);
    candidates.into_iter().find(|candidate| candidate.exists())
}

fn binary_name(base_name: &str) -> String {
    if cfg!(windows) {
        format!("{base_name}.exe")
    } else {
        base_name.to_string()
    }
}

fn workspace_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd
        .file_name()
        .is_some_and(|name| name == "hampter-core-rs")
    {
        if let Some(parent) = cwd.parent() {
            return parent.to_path_buf();
        }
    }
    for ancestor in cwd.ancestors() {
        if ancestor.join("hampter-core-rs").join("Cargo.toml").exists() {
            return ancestor.to_path_buf();
        }
    }
    cwd
}

fn wait_tcp(host: &str, port: u16, timeout: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if tcp_connects(host, port) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
    bail!("timed out waiting for {host}:{port}");
}

fn wait_http(base: &BaseUrl, timeout: Duration) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut last_error = None;
    while Instant::now() < deadline {
        match request_json(base, "GET", "/healthz", None) {
            Ok(_) => return Ok(()),
            Err(error) => last_error = Some(error.to_string()),
        }
        thread::sleep(Duration::from_millis(250));
    }
    bail!(
        "timed out waiting for {}:{} ({})",
        base.host,
        base.port,
        last_error.unwrap_or_else(|| "no response".to_string())
    );
}

fn tcp_connects(host: &str, port: u16) -> bool {
    let Some(addr) = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
}

fn pid_path(opts: &RuntimeOptions, service: ManagedService) -> PathBuf {
    opts.data_dir.join("run").join(service.pid_name())
}

fn log_path(opts: &RuntimeOptions, service: ManagedService) -> PathBuf {
    opts.data_dir.join("logs").join(service.log_name())
}

fn write_pid(opts: &RuntimeOptions, service: ManagedService, pid: u32) -> anyhow::Result<()> {
    fs::create_dir_all(opts.data_dir.join("run"))?;
    fs::write(pid_path(opts, service), pid.to_string())?;
    Ok(())
}

fn read_pid(opts: &RuntimeOptions, service: ManagedService) -> Option<u32> {
    fs::read_to_string(pid_path(opts, service))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
}

fn remove_pid(opts: &RuntimeOptions, service: ManagedService) {
    let _ = fs::remove_file(pid_path(opts, service));
}

fn process_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let Ok(output) = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}")])
            .output()
        else {
            return false;
        };
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    } else {
        Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn kill_pid(pid: u32) -> anyhow::Result<()> {
    let status = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else {
        Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    }
    .with_context(|| format!("kill pid {pid}"))?;
    if status.success() {
        Ok(())
    } else {
        bail!("kill command failed for pid {pid}: {status}")
    }
}

fn tail_file(path: &Path, lines: usize) -> anyhow::Result<Vec<String>> {
    let mut raw = String::new();
    File::open(path)
        .with_context(|| format!("open log {}", path.display()))?
        .read_to_string(&mut raw)?;
    let all = raw.lines().map(ToString::to_string).collect::<Vec<_>>();
    let start = all.len().saturating_sub(lines);
    Ok(all[start..].to_vec())
}

fn result_json(result: anyhow::Result<Value>) -> Value {
    match result {
        Ok(value) => value,
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    }
}

fn summarize_array_result(result: anyhow::Result<Value>) -> Value {
    match result {
        Ok(Value::Array(items)) => json!({"ok": true, "count": items.len(), "items": items}),
        Ok(value) => json!({"ok": true, "value": value}),
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    }
}

fn flag_value(args: &[String], key: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == key)
        .map(|pair| pair[1].clone())
        .or_else(|| {
            let prefix = format!("{key}=");
            args.iter()
                .find_map(|arg| arg.strip_prefix(&prefix).map(ToString::to_string))
        })
}

fn positional_args(args: &[String]) -> Vec<&str> {
    let mut values = Vec::new();
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg.starts_with("--") || arg == "-n" {
            if !arg.contains('=') {
                skip_next = true;
            }
            continue;
        }
        values.push(arg.as_str());
    }
    values
}

fn parse_args_value(args: &[String]) -> anyhow::Result<Value> {
    if args.is_empty() {
        return Ok(json!({}));
    }
    if args.len() == 1 {
        let trimmed = args[0].trim();
        if trimmed.starts_with('@') {
            let path = trimmed.trim_start_matches('@');
            let raw = fs::read_to_string(path)?;
            return parse_json_text(&raw).with_context(|| format!("parse JSON from {path}"));
        }
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            return parse_json_text(trimmed).context("json_args must be valid JSON");
        }
    }

    let mut map = serde_json::Map::new();
    for arg in args {
        if arg.starts_with("--") {
            continue;
        }
        let Some((key, value)) = arg.split_once('=') else {
            bail!("argument '{arg}' must be JSON, @file.json, or key=value");
        };
        if key.is_empty() {
            bail!("argument '{arg}' has an empty key");
        }
        map.insert(key.to_string(), parse_scalar(value));
    }
    Ok(Value::Object(map))
}

fn parse_json_text(raw: &str) -> serde_json::Result<Value> {
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
}

fn parse_scalar(raw: &str) -> Value {
    if raw.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if raw.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if raw.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if let Ok(value) = raw.parse::<i64>() {
        return Value::from(value);
    }
    if let Ok(value) = raw.parse::<f64>() {
        return Value::from(value);
    }
    Value::String(raw.to_string())
}

fn request_json(
    base: &BaseUrl,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let body_bytes = body
        .map(|value| serde_json::to_vec(&value))
        .transpose()?
        .unwrap_or_default();
    let mut stream = TcpStream::connect((&*base.host, base.port))
        .with_context(|| format!("connect to {}:{}", base.host, base.port))?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(15)))?;

    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nAccept: application/json\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        base.host,
        base.port,
        body_bytes.len()
    );
    stream.write_all(request.as_bytes())?;
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes)?;
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let response = String::from_utf8_lossy(&raw);
    let Some((headers, body)) = response.split_once("\r\n\r\n") else {
        bail!("invalid HTTP response");
    };
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 2") {
        bail!("HTTP request failed: {status_line}: {body}");
    }
    if body.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(body).with_context(|| format!("parse JSON response from {path}"))
}

fn parse_base_url(raw: &str) -> anyhow::Result<BaseUrl> {
    let trimmed = raw
        .strip_prefix("http://")
        .ok_or_else(|| anyhow::anyhow!("only http:// URLs are supported"))?;
    let host_port = trimmed.trim_end_matches('/');
    let (host, port) = if let Some((host, port)) = host_port.rsplit_once(':') {
        (
            host.to_string(),
            port.parse::<u16>().context("invalid URL port")?,
        )
    } else {
        (host_port.to_string(), 80)
    };
    Ok(BaseUrl { host, port })
}

fn home_dir() -> Option<PathBuf> {
    env::var("HOME").ok().map(PathBuf::from)
}

fn systemd_quote(path: &Path) -> String {
    let raw = path.to_string_lossy();
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

fn diagnose_vibe_led(base: &BaseUrl, requested_device_id: Option<&str>) -> anyhow::Result<Value> {
    let status = request_json(base, "GET", "/api/hub/status", None)?;
    let devices = request_json(base, "GET", "/devices", None)?;
    let ports = request_json(base, "GET", "/ports", None)?;
    let routes = request_json(base, "GET", "/api/routing/connections", None)?;
    let port_debug = request_json(base, "GET", "/api/port-debug?limit=20", None)?;

    let device_list = devices.as_array().cloned().unwrap_or_default();
    let vibe = if let Some(device_id) = requested_device_id {
        device_list
            .iter()
            .find(|device| device.get("device_id").and_then(Value::as_str) == Some(device_id))
            .cloned()
    } else {
        device_list.iter().find(looks_like_vibe_led).cloned()
    };

    let mut slot_status = Value::Null;
    let mut call_ok = false;
    if let Some(device) = &vibe {
        if let Some(device_id) = device.get("device_id").and_then(Value::as_str) {
            slot_status = request_json(
                base,
                "POST",
                &format!("/devices/{device_id}/tools/slot_status/run"),
                Some(json!({ "args": {}, "timeout_ms": 10000 })),
            )
            .unwrap_or_else(|error| json!({ "ok": false, "error": error.to_string() }));
            call_ok = slot_status
                .get("ok")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
    }

    Ok(json!({
        "ok": vibe.is_some() && call_ok,
        "summary": {
            "hub_mode": status.get("mode"),
            "mqtt": status.get("mqtt"),
            "vibe_led_found": vibe.is_some(),
            "slot_status_call_ok": call_ok,
        },
        "vibe_led": vibe,
        "slot_status": slot_status,
        "ports": ports,
        "routes": routes,
        "port_debug": port_debug,
    }))
}

fn looks_like_vibe_led(device: &&Value) -> bool {
    let tools = device
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let names = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .collect::<Vec<_>>();
    names.contains(&"create_pattern")
        && names.contains(&"change_slot")
        && names.contains(&"slot_status")
}

fn print_help() {
    println!(
        "{}",
        r#"hampter-cli - production/developer CLI for the local HAMPTER runtime

Global:
  hampter-cli [--url http://127.0.0.1:8084] <command>

Runtime:
  hampter-cli start [--port 8084] [--mqtt-port 1884] [--data-dir PATH] [--repo-root PATH]
  hampter-cli run [--port 8084] [--mqtt-port 1884] [--data-dir PATH] [--repo-root PATH]
  hampter-cli stop [--data-dir PATH]
  hampter-cli restart [runtime flags]
  hampter-cli status
  hampter-cli doctor [runtime flags]
  hampter-cli logs [core|mqtt] [--lines 120]
  hampter-cli service-install [--enable] [--now] [runtime flags]  # Linux systemd --user
  hampter-cli service-start | service-stop | service-status | service-uninstall

MCP:
  hampter-cli mcp
  hampter-cli mcp-url
  hampter-cli mcp-test

Devices and ports:
  hampter-cli devices
  hampter-cli forget-device <device_id>
  hampter-cli ports
  hampter-cli call <device_id> <tool_name> [json_args | @file.json | key=value...]
  hampter-cli set <device_id> <port_name> <value>

Routing and projection:
  hampter-cli routes
  hampter-cli routing
  hampter-cli routing-stats
  hampter-cli route-connect source=<device/port> target=<device/port> [exclusive_target=true]
  hampter-cli route-disconnect connection_id=<id>
  hampter-cli route-update <connection_id> enabled=false
  hampter-cli projection-get
  hampter-cli projection-set @projection.json

Virtual tools:
  hampter-cli virtual-list
  hampter-cli virtual-get <name>
  hampter-cli virtual-save @virtual-tool.json
  hampter-cli virtual-delete <name>

Mock and provisioning:
  hampter-cli mock-status
  hampter-cli mock-start [key=value...]
  hampter-cli mock-stop
  hampter-cli mock-emit <value> [key=value...]
  hampter-cli mock-connect <target_port_id> [key=value...]
  hampter-cli provision-scan
  hampter-cli provision-plan wifi_ssid=<ssid> [device_id=dev-...]
  hampter-cli provision-device wifi_ssid=<ssid> [wifi_password=<password> | use_saved_wifi_password=true] [device_url=http://192.168.4.1] [device_id=dev-...]

Diagnostics:
  hampter-cli health
  hampter-cli network
  hampter-cli serial
  hampter-cli debug [limit]
  hampter-cli diagnose-vibe-led [device_id]
  hampter-cli reload
  hampter-cli urls

Examples:
  hampter-cli start
  hampter-cli doctor
  hampter-cli mcp-url
  hampter-cli call dev-8B52D8 slot_status {}
  hampter-cli call dev-8B52D8 change_slot slot=4 duration=15
  hampter-cli set dev-8B52D8 var_a 0.5
  hampter-cli route-connect source=mock/signal target=dev-8B52D8/var_a exclusive_target=true
  hampter-cli mock-start mode=triangle min_value=0 max_value=4.18879 period_sec=5
  hampter-cli provision-device wifi_ssid=hamsterwifi wifi_password=YOUR_PASSWORD device_url=http://192.168.4.1
"#
    );
}
