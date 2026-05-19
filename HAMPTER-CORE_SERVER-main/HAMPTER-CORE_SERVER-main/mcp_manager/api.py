from fastapi import FastAPI, HTTPException
from fastapi.staticfiles import StaticFiles
from fastapi.responses import FileResponse, StreamingResponse
from fastapi.middleware.cors import CORSMiddleware
from http import HTTPStatus
import asyncio
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import time
from pathlib import Path
from urllib.parse import urlparse

from .config import projection_config, routing_config, log, now_iso
from .bridge_client import BridgeAPIClient
from .config import BRIDGE_API_URL

app = FastAPI(title="HAMPTER Hub")
app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_methods=["*"],
    allow_headers=["*"],
)
bridge_api = BridgeAPIClient(BRIDGE_API_URL)
MQTT_PORT = int(os.getenv("MQTT_PORT", "1883"))

# Mount static files
static_dir = os.path.join(os.path.dirname(__file__), "static")
app.mount("/static", StaticFiles(directory=static_dir), name="static")


@app.get("/")
async def read_index():
    return FileResponse(os.path.join(static_dir, "index.html"))


@app.get("/healthz")
def healthz():
    from .config import API_PORT
    return {"ok": True, "ts": now_iso(), "service": "hampter-manager", "port": API_PORT}


def _stable_hash(payload: object) -> str:
    dumped = json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha1(dumped.encode("utf-8")).hexdigest()


def _snapshot() -> dict:
    devices = bridge_api.get_devices()
    routing = bridge_api.get_routing()
    connections = bridge_api.get_connections()
    virtual_tools = bridge_api.get_virtual_tools()
    mock_ports = bridge_api.get_mock_ports()
    bridge_healthy = bridge_api.health_check()
    hub_status = _hub_status()

    online_count = len([d for d in devices if d.get("online")])

    return {
        "ts": now_iso(),
        "bridge_healthy": bridge_healthy,
        "hub_ready": all(svc.get("healthy") for svc in hub_status["services"].values()),
        "hub_status": hub_status,
        "counts": {
            "devices_total": len(devices),
            "devices_online": online_count,
            "connections": len(connections),
            "virtual_tools": len(virtual_tools.keys()),
            "outports": len(routing.get("outports", [])),
            "inports": len(routing.get("inports", [])),
        },
        "revisions": {
            "devices": _stable_hash(devices),
            "routing": _stable_hash(routing),
            "connections": _stable_hash(connections),
            "virtual_tools": _stable_hash(virtual_tools),
            "mock_ports": _stable_hash(mock_ports),
            "status": _stable_hash(hub_status),
        },
    }


def _detect_lan_ipv4() -> str | None:
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        if ip and not ip.startswith("127."):
            return ip
    except Exception:
        pass
    try:
        host = socket.gethostname()
        for item in socket.getaddrinfo(host, None, socket.AF_INET):
            ip = item[4][0]
            if ip and not ip.startswith("127."):
                return ip
    except Exception:
        pass
    return None


def _hub_status() -> dict:
    lan_ip = _detect_lan_ipv4()
    bridge_healthy = bridge_api.health_check()
    mqtt_loopback = _tcp_connects("127.0.0.1", MQTT_PORT)
    mqtt_lan = _tcp_connects(lan_ip, MQTT_PORT) if lan_ip else False
    return {
        "mode": "local-supervised",
        "lan_ipv4": lan_ip,
        "mqtt": {"host_for_devices": lan_ip, "port": MQTT_PORT, "lan_reachable": mqtt_lan},
        "services": {
            "mqtt": {"port": MQTT_PORT, "healthy": mqtt_loopback or mqtt_lan, "loopback": mqtt_loopback, "lan": mqtt_lan},
            "bridge": {"port": 8083, "healthy": bridge_healthy, "url": BRIDGE_API_URL},
            "app": {"port": 8084, "healthy": True},
        },
    }


def _private_beta_readiness() -> dict:
    hub = _hub_status()
    devices = bridge_api.get_devices()
    ports = bridge_api.get_ports()
    connections = bridge_api.get_connections()
    mock_ports = bridge_api.get_mock_ports()

    outports = ports.get("outports", [])
    inports = ports.get("inports", [])
    services = hub.get("services", {})

    def check(check_id: str, label: str, passed: bool, details: str, blocking: bool = True, warn: bool = False):
        if passed:
            status = "pass"
        elif warn or not blocking:
            status = "warn"
        else:
            status = "fail"
        return {
            "id": check_id,
            "label": label,
            "status": status,
            "blocking": blocking,
            "details": details,
        }

    live_devices = [d for d in devices if d.get("online_state") == "online" or d.get("alive")]
    stale_devices = [d for d in devices if d.get("online_state") in ("stale", "retained-only")]
    tool_count = sum(len(d.get("tools", [])) for d in devices)
    devices_with_tools = [d for d in devices if d.get("tools")]
    port_device_ids = {
        port.get("device_id")
        for port in [*outports, *inports]
        if port.get("device_id")
    }
    enabled_routes = [c for c in connections if c.get("enabled", True)]
    delivered_routes = [c for c in enabled_routes if c.get("last_delivery_status") == "delivered"]
    conflicts = [c for c in connections if c.get("has_target_conflict")]

    checks = [
        check(
            "services",
            "Local services",
            all(svc.get("healthy") for svc in services.values()),
            ", ".join(f"{name}:{'ok' if svc.get('healthy') else 'down'}" for name, svc in services.items()),
        ),
        check(
            "lan_mqtt",
            "Device MQTT host",
            bool(hub.get("mqtt", {}).get("host_for_devices")) and bool(hub.get("mqtt", {}).get("lan_reachable")),
            f"{hub.get('mqtt', {}).get('host_for_devices') or 'no LAN IP'}:{hub.get('mqtt', {}).get('port')}",
            blocking=False,
            warn=True,
        ),
        check(
            "devices_live",
            "Live device traffic",
            len(live_devices) > 0,
            f"{len(live_devices)} live, {len(stale_devices)} stale/retained",
            blocking=False,
            warn=True,
        ),
        check(
            "self_describing",
            "Self-describing devices",
            bool(devices_with_tools or port_device_ids),
            f"{len(devices_with_tools)} with tools, {len(port_device_ids)} with ports",
            blocking=False,
            warn=True,
        ),
        check(
            "announced_tools",
            "Announced tools",
            tool_count > 0,
            f"{tool_count} tool(s) discovered from SDK announcements",
            blocking=False,
            warn=True,
        ),
        check(
            "announced_ports",
            "Announced ports",
            len(outports) + len(inports) > 0,
            f"{len(outports)} outport(s), {len(inports)} inport(s)",
            blocking=False,
            warn=True,
        ),
        check(
            "routes",
            "Delivered signal route",
            len(delivered_routes) > 0,
            f"{len(delivered_routes)} delivered route(s), {len(enabled_routes)} enabled",
            blocking=False,
            warn=True,
        ),
        check(
            "route_conflicts",
            "Route conflicts",
            len(conflicts) == 0,
            f"{len(conflicts)} target conflict(s)",
            blocking=False,
            warn=True,
        ),
        check(
            "mock_ports",
            "Mock port generator",
            bool(mock_ports.get("ok")) and bool(mock_ports.get("source")),
            f"{mock_ports.get('source', 'mock unavailable')} {'running' if mock_ports.get('running') else 'idle'}",
            blocking=False,
            warn=True,
        ),
    ]

    blocking_failures = [item for item in checks if item["blocking"] and item["status"] == "fail"]
    warnings = [item for item in checks if item["status"] == "warn"]
    return {
        "ok": not blocking_failures,
        "grade": "generic-ready" if not blocking_failures else "generic-blocked",
        "blocking_failures": len(blocking_failures),
        "warnings": len(warnings),
        "checks": checks,
        "ts": now_iso(),
    }


def _scan_serial_ports() -> list[dict]:
    """Best-effort Windows serial inventory for USB-provisioned or uploadable devices."""
    if os.name != "nt":
        return []
    ps = (
        "Get-CimInstance Win32_SerialPort | "
        "Select-Object DeviceID,Name,Description,PNPDeviceID | ConvertTo-Json -Compress"
    )
    try:
        raw = subprocess.check_output(
            ["powershell", "-NoProfile", "-Command", ps],
            text=True,
            encoding="utf-8",
            errors="ignore",
            timeout=6,
        ).strip()
        if not raw:
            return []
        parsed = json.loads(raw)
        rows = parsed if isinstance(parsed, list) else [parsed]
        return [
            {
                "port": row.get("DeviceID"),
                "name": row.get("Name"),
                "description": row.get("Description"),
                "pnp_device_id": row.get("PNPDeviceID"),
            }
            for row in rows
            if row.get("DeviceID")
        ]
    except Exception as e:
        log(f"[HUB] Serial scan failed: {e}")
        return []


def _tcp_connects(host: str, port: int) -> bool:
    try:
        with socket.create_connection((host, port), timeout=0.5):
            return True
    except Exception:
        return False


def _scan_windows_wifi_aps() -> list[dict]:
    try:
        raw = subprocess.check_output(
            ["netsh", "wlan", "show", "networks", "mode=bssid"],
            text=True,
            encoding="utf-8",
            errors="ignore",
            timeout=8,
        )
    except Exception as e:
        log(f"[PROVISIONING] Wi-Fi scan failed: {e}")
        return []

    aps = []
    current = None
    for line in raw.splitlines():
        stripped = line.strip()
        if stripped.startswith("SSID ") and ":" in stripped:
            ssid = stripped.split(":", 1)[1].strip()
            current = {"ssid": ssid, "bssid": [], "is_hampter": _is_hampter_ap(ssid)}
            aps.append(current)
        elif current and stripped.startswith("BSSID ") and ":" in stripped:
            current["bssid"].append(stripped.split(":", 1)[1].strip())
    return [ap for ap in aps if ap.get("ssid")]


def _is_hampter_ap(ssid: str) -> bool:
    lower = (ssid or "").lower()
    return lower.startswith("hampter_") or lower.startswith("hampter-") or lower.startswith("mcp-setup-")


def _core_dir() -> Path:
    return Path(__file__).resolve().parents[1]


def _npx_command() -> str | None:
    return shutil.which("npx.cmd") or shutil.which("npx")


def _mcp_remote_args(endpoint: str | None = None) -> list[str]:
    return [
        "-y",
        "mcp-remote",
        endpoint or "http://127.0.0.1:8083/mcp",
        "--allow-http",
        "--transport",
        "http-only",
    ]


def _claude_config_path() -> Path:
    appdata = os.getenv("APPDATA") or str(Path.home() / "AppData" / "Roaming")
    return Path(appdata) / "Claude" / "claude_desktop_config.json"


def _claude_process_rows() -> list[dict]:
    if os.name != "nt":
        return []
    ps = (
        "Get-Process -Name claude -ErrorAction SilentlyContinue | "
        "Select-Object Id,Path | ConvertTo-Json -Compress"
    )
    try:
        raw = subprocess.check_output(
            ["powershell", "-NoProfile", "-Command", ps],
            text=True,
            encoding="utf-8",
            errors="ignore",
            timeout=5,
        ).strip()
        if not raw:
            return []
        parsed = json.loads(raw)
        return parsed if isinstance(parsed, list) else [parsed]
    except Exception:
        return []


def _claude_running() -> bool:
    return bool(_claude_process_rows())


def _claude_exe_path() -> Path | None:
    for row in _claude_process_rows():
        path = row.get("Path")
        if path and Path(path).exists():
            return Path(path)
    local_appdata = os.getenv("LOCALAPPDATA")
    if not local_appdata:
        return None
    root = Path(local_appdata) / "AnthropicClaude"
    if not root.exists():
        return None
    candidates = sorted(root.glob("app-*/claude.exe"), key=lambda p: p.stat().st_mtime, reverse=True)
    return candidates[0] if candidates else None


def _stop_claude() -> bool:
    if os.name != "nt" or not _claude_running():
        return False
    subprocess.run(["taskkill", "/IM", "claude.exe", "/F", "/T"], capture_output=True, text=True, timeout=10)
    for _ in range(20):
        if not _claude_running():
            return True
        time.sleep(0.25)
    return not _claude_running()


def _start_claude(exe_path: Path | None) -> bool:
    if not exe_path or not exe_path.exists():
        return False
    subprocess.Popen([str(exe_path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return True


def _codex_config_path() -> Path:
    codex_home = os.getenv("CODEX_HOME") or str(Path.home() / ".codex")
    return Path(codex_home) / "config.toml"


def _backup_file(path: Path) -> str | None:
    if not path.exists():
        return None
    backup = path.with_name(f"{path.name}.bak-{time.strftime('%Y%m%d%H%M%S')}")
    shutil.copy2(path, backup)
    return str(backup)


def _configured_claude(path: Path, npx_cmd: str | None) -> bool:
    if not path.exists() or not npx_cmd:
        return False
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        server = (data.get("mcpServers") or {}).get("hampter-hub") or {}
        return server.get("command") == npx_cmd and server.get("args") == _mcp_remote_args()
    except Exception:
        return False


def _remove_stale_hampter_servers(servers: dict) -> list[str]:
    removed = []
    for name, server in list(servers.items()):
        haystack = json.dumps(server, ensure_ascii=False).lower()
        stale_name = name in {"hampter-local", "hampter_local", "hampterhub", "hampter_hub"}
        stale_proxy = "hampter_mcp_stdio_proxy.py" in haystack or "\\dist\\hampter local\\" in haystack
        if name != "hampter-hub" and (stale_name or stale_proxy):
            servers.pop(name, None)
            removed.append(name)
    return removed


def _configured_codex(path: Path, npx_cmd: str | None) -> bool:
    if not path.exists() or not npx_cmd:
        return False
    try:
        text = path.read_text(encoding="utf-8")
    except Exception:
        return False
    return (
        "[mcp_servers.hampter_hub]" in text
        and 'enabled = true' in text
        and f'command = {json.dumps(npx_cmd)}' in text
        and "mcp-remote" in text
        and "http://127.0.0.1:8083/mcp" in text
    )


def _mcp_card_status(client_id: str) -> dict:
    npx_cmd = _npx_command()
    if client_id == "claude":
        path = _claude_config_path()
        running = _claude_running()
        if _configured_claude(path, npx_cmd):
            status = "configured"
        elif path.exists():
            status = "detected"
        else:
            status = "not-detected"
        if not npx_cmd:
            status = "needs-node"
        return {
            "config_path": str(path),
            "detected": path.exists(),
            "configured": status == "configured",
            "can_install": bool(npx_cmd),
            "running": running,
            "restart_supported": os.name == "nt",
            "status": status,
            "action_label": "Update & Restart Claude" if status == "configured" else "Install & Restart Claude",
        }
    if client_id == "codex":
        path = _codex_config_path()
        if _configured_codex(path, npx_cmd):
            status = "configured"
        elif path.exists():
            status = "detected"
        else:
            status = "not-detected"
        if not npx_cmd:
            status = "needs-node"
        return {
            "config_path": str(path),
            "detected": path.exists(),
            "configured": status == "configured",
            "can_install": bool(npx_cmd),
            "status": status,
            "action_label": "Install Config" if status != "configured" else "Update Config",
        }
    return {}


def _mcp_connection_templates() -> dict:
    base_http = "http://127.0.0.1:8083"
    npx_cmd = _npx_command()
    stdio_cmd = f"{npx_cmd or 'npx'} {' '.join(_mcp_remote_args())}"
    claude_state = _mcp_card_status("claude")
    codex_state = _mcp_card_status("codex")
    return {
        "cards": [
            {
                "id": "claude",
                "name": "Claude Desktop",
                "status": claude_state["status"],
                "transport": "STDIO via mcp-remote",
                "description": "Detect Claude Desktop and write the HAMPTER MCP server entry.",
                **claude_state,
                "templates": [
                    {"label": "Config path", "value": claude_state["config_path"]},
                    {"label": "Local MCP", "value": f"{base_http}/mcp"},
                    {"label": "Command", "value": stdio_cmd},
                ],
            },
            {
                "id": "codex",
                "name": "Codex / local clients",
                "status": codex_state["status"],
                "transport": "STDIO via mcp-remote",
                "description": "Detect Codex config and add an enabled HAMPTER MCP server.",
                **codex_state,
                "templates": [
                    {"label": "Config path", "value": codex_state["config_path"]},
                    {"label": "Streamable HTTP", "value": f"{base_http}/mcp"},
                    {"label": "Command", "value": stdio_cmd},
                ],
            },
            {
                "id": "chatgpt",
                "name": "ChatGPT",
                "status": "needs-public-https",
                "transport": "Streamable HTTP",
                "description": "ChatGPT cannot call localhost directly. Expose a public HTTPS /mcp endpoint with a tunnel or hosted relay.",
                "can_install": False,
                "configured": False,
                "detected": False,
                "templates": [
                    {"label": "Local endpoint", "value": f"{base_http}/mcp"},
                    {"label": "Required endpoint shape", "value": "https://your-public-host.example/mcp"},
                ],
            },
            {
                "id": "generic",
                "name": "Generic MCP client",
                "status": "template",
                "transport": "SSE / Streamable HTTP / STDIO",
                "description": "Use the transport your client supports; the Hub keeps the device-facing MQTT host separate.",
                "can_install": False,
                "templates": [
                    {"label": "SSE", "value": f"{base_http}/sse"},
                    {"label": "Streamable HTTP", "value": f"{base_http}/mcp"},
                    {"label": "STDIO command", "value": stdio_cmd},
                ],
            },
        ]
    }


def _install_claude_config(restart_client: bool = False) -> dict:
    npx_cmd = _npx_command()
    if not npx_cmd:
        raise HTTPException(HTTPStatus.PRECONDITION_FAILED, "npx was not found. Install Node.js first.")
    path = _claude_config_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    was_running = _claude_running()
    exe_path = _claude_exe_path()
    stopped = False
    restarted = False
    if restart_client and was_running:
        stopped = _stop_claude()
    if path.exists():
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except Exception as e:
            raise HTTPException(HTTPStatus.BAD_REQUEST, f"Claude config is not valid JSON: {e}")
    else:
        data = {}

    backup = _backup_file(path)
    servers = data.get("mcpServers")
    if not isinstance(servers, dict):
        servers = {}
        data["mcpServers"] = servers
    removed = _remove_stale_hampter_servers(servers)
    servers["hampter-hub"] = {
        "command": npx_cmd,
        "args": _mcp_remote_args(),
    }
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    if restart_client and (was_running or stopped):
        restarted = _start_claude(exe_path)
    return {
        "ok": True,
        "client": "claude",
        "config_path": str(path),
        "backup_path": backup,
        "server_name": "hampter-hub",
        "removed_stale_servers": removed,
        "restart_required": not restarted,
        "client_was_running": was_running,
        "client_stopped": stopped,
        "client_restarted": restarted,
        "message": (
            "Claude Desktop config updated and Claude was restarted."
            if restarted
            else "Claude Desktop config updated. Restart Claude Desktop to load HAMPTER."
        ),
    }


def _toml_block(server_name: str, npx_cmd: str) -> str:
    args = ", ".join(json.dumps(arg) for arg in _mcp_remote_args())
    return (
        f"[mcp_servers.{server_name}]\n"
        "enabled = true\n"
        "type = \"stdio\"\n"
        f"command = {json.dumps(npx_cmd)}\n"
        f"args = [{args}]\n"
        "startup_timeout_ms = 20000\n"
        "tool_timeout_sec = 60\n"
    )


def _upsert_toml_table(text: str, table_name: str, block: str) -> str:
    pattern = rf"(?ms)^\[{re.escape(table_name)}\]\n.*?(?=^\[|\Z)"
    if re.search(pattern, text):
        return re.sub(pattern, block.rstrip() + "\n\n", text).rstrip() + "\n"
    sep = "\n" if text.endswith("\n") else "\n\n"
    return text + sep + block.rstrip() + "\n"


def _install_codex_config() -> dict:
    npx_cmd = _npx_command()
    if not npx_cmd:
        raise HTTPException(HTTPStatus.PRECONDITION_FAILED, "npx was not found. Install Node.js first.")
    path = _codex_config_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    backup = _backup_file(path)
    updated = _upsert_toml_table(text, "mcp_servers.hampter_hub", _toml_block("hampter_hub", npx_cmd))
    path.write_text(updated, encoding="utf-8")
    return {
        "ok": True,
        "client": "codex",
        "config_path": str(path),
        "backup_path": backup,
        "server_name": "hampter_hub",
        "restart_required": True,
        "message": "Codex config updated. Restart Codex or reload MCP servers to load HAMPTER.",
    }


def _validate_chatgpt_endpoint(url: str) -> dict:
    parsed = urlparse((url or "").strip())
    if parsed.scheme != "https" or not parsed.netloc:
        raise HTTPException(HTTPStatus.BAD_REQUEST, "ChatGPT requires a public HTTPS URL.")
    host = parsed.hostname or ""
    if host in ("localhost", "127.0.0.1", "::1") or host.endswith(".local"):
        raise HTTPException(HTTPStatus.BAD_REQUEST, "ChatGPT cannot use localhost or local network names.")
    if not parsed.path.rstrip("/").endswith("/mcp"):
        raise HTTPException(HTTPStatus.BAD_REQUEST, "Endpoint should end with /mcp.")
    try:
        import requests

        resp = requests.get(url, timeout=8)
        reachable = resp.status_code < 500
        status_code = resp.status_code
    except Exception as e:
        return {
            "ok": True,
            "client": "chatgpt",
            "validated": False,
            "endpoint": url,
            "message": f"URL format is valid, but the endpoint was not reachable yet: {e}",
        }
    return {
        "ok": True,
        "client": "chatgpt",
        "validated": reachable,
        "endpoint": url,
        "status_code": status_code,
        "message": "Endpoint shape is valid. Use this HTTPS /mcp URL in ChatGPT connector setup.",
    }


@app.get("/api/stream")
async def stream_updates():
    async def event_generator():
        last_rev = None
        while True:
            try:
                snap = await asyncio.to_thread(_snapshot)
                current_rev = _stable_hash(snap["revisions"])
                if current_rev != last_rev:
                    yield "event: snapshot\n"
                    yield f"data: {json.dumps(snap, ensure_ascii=False)}\n\n"
                    last_rev = current_rev
                else:
                    # Keep-alive to prevent proxy/browser idle timeout.
                    yield f"event: ping\ndata: {json.dumps({'ts': now_iso()})}\n\n"
            except Exception as e:
                log(f"[STREAM] snapshot error: {e}")
                yield f"event: error\ndata: {json.dumps({'error': str(e), 'ts': now_iso()})}\n\n"

            await asyncio.sleep(1)

    headers = {
        "Cache-Control": "no-cache",
        "Connection": "keep-alive",
        "X-Accel-Buffering": "no",
    }
    return StreamingResponse(event_generator(), media_type="text/event-stream", headers=headers)


# ========= API Endpoints =========

# ---- Bridge Proxy & Health ----
@app.get("/api/bridge/health")
def get_bridge_health():
    healthy = bridge_api.health_check()
    return {"healthy": healthy}


@app.get("/api/hub/status")
def get_hub_status():
    return _hub_status()


@app.get("/api/private-beta/readiness")
def get_private_beta_readiness():
    return _private_beta_readiness()


@app.get("/api/hub/network")
def get_hub_network():
    lan_ip = _detect_lan_ipv4()
    return {
        "lan_ipv4": lan_ip,
        "mqtt_host_for_devices": lan_ip,
        "mqtt_port": MQTT_PORT,
        "loopback_warning": lan_ip is None,
    }


@app.get("/api/hub/serial")
def get_hub_serial():
    return {"ports": _scan_serial_ports()}


@app.get("/api/provisioning/scan")
def scan_provisioning_targets():
    aps = _scan_windows_wifi_aps()
    return {
        "mqtt": _hub_status()["mqtt"],
        "aps": aps,
        "hampter_aps": [ap for ap in aps if ap.get("is_hampter")],
        "serial_ports": _scan_serial_ports(),
    }


@app.post("/api/provisioning/plan")
def build_provisioning_plan(data: dict):
    hub = _hub_status()
    mqtt_host = hub["mqtt"]["host_for_devices"]
    if not mqtt_host:
        raise HTTPException(
            HTTPStatus.PRECONDITION_FAILED,
            "No LAN IPv4 detected. Connect this PC to the same network as the device first.",
        )
    ssid = (data.get("wifi_ssid") or data.get("ssid") or "").strip()
    device_ap = (data.get("device_ap") or data.get("ap") or "").strip()
    if not ssid:
        raise HTTPException(HTTPStatus.BAD_REQUEST, "wifi_ssid is required")
    return {
        "ok": True,
        "device_ap": device_ap,
        "payload": {
            "wifi_ssid": ssid,
            "wifi_password": data.get("wifi_password") or data.get("password") or "",
            "mqtt_host": mqtt_host,
            "mqtt_port": hub["mqtt"]["port"],
        },
        "next_steps": [
            "Connect to the selected hampter_* AP (older firmware may show HAMPTER-SETUP-* or MCP-SETUP-*).",
            "POST the payload to the device provisioning endpoint.",
            "Wait for the device to reboot and announce on MQTT.",
        ],
    }


@app.get("/api/mcp/connections")
def get_mcp_connection_templates():
    return _mcp_connection_templates()


@app.post("/api/mcp/connections/{client_id}/install")
def install_mcp_connection(client_id: str, data: dict | None = None):
    if client_id == "claude":
        payload = data or {}
        return _install_claude_config(restart_client=payload.get("restart_client", True) is not False)
    if client_id == "codex":
        return _install_codex_config()
    if client_id == "chatgpt":
        payload = data or {}
        return _validate_chatgpt_endpoint(payload.get("public_url") or payload.get("endpoint") or "")
    raise HTTPException(HTTPStatus.NOT_FOUND, f"Unsupported MCP client: {client_id}")


@app.post("/api/mcp/connections/test")
def test_mcp_connection():
    return {
        "ok": bridge_api.health_check(),
        "local_mcp": f"{BRIDGE_API_URL}/mcp",
        "health": f"{BRIDGE_API_URL}/healthz",
    }


@app.post("/api/bridge/reload")
def reload_bridge_config():
    """Proxy to reload bridge config"""
    try:
        import requests

        resp = requests.post(f"{BRIDGE_API_URL}/management/reload", timeout=5)
        if resp.status_code == 200:
            return resp.json()
        return {"ok": False, "error": f"Bridge returned {resp.status_code}"}
    except Exception as e:
        log(f"[API] Error reloading bridge: {e}")
        return {"ok": False, "error": str(e)}


# ---- Projection Config ----
@app.get("/api/projection/config")
def get_projection_config():
    return projection_config.load_config()


@app.post("/api/projection/config")
def save_projection_config(config: dict):
    success = projection_config.save_config(config)
    if success:
        return {"ok": True}
    raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, "Failed to save config")


# ---- Devices (Proxy to Bridge) ----
@app.get("/api/devices")
def get_devices():
    return bridge_api.get_devices()


@app.post("/api/devices/{device_id}/tools/{tool_name}/run")
def run_device_tool(device_id: str, tool_name: str, data: dict):
    return bridge_api.run_device_tool(
        device_id,
        tool_name,
        data.get("args", {}),
        data.get("timeout_ms"),
    )


# ---- Ports & Routing (Proxy to Bridge) ----
@app.get("/api/ports")
def get_ports():
    return bridge_api.get_ports()


@app.get("/api/port-debug")
def get_port_debug(limit: int = 50):
    return bridge_api.get_port_debug(limit=limit)


@app.post("/api/signals/set-value")
def set_signal_value(data: dict):
    return bridge_api.set_signal_value(data)


@app.get("/api/mock-ports")
def get_mock_ports():
    return bridge_api.get_mock_ports()


@app.post("/api/mock-ports/start")
def start_mock_port(data: dict):
    return bridge_api.start_mock_port(data)


@app.post("/api/mock-ports/stop")
def stop_mock_port():
    return bridge_api.stop_mock_port()


@app.post("/api/mock-ports/emit")
def emit_mock_port(data: dict):
    return bridge_api.emit_mock_port(data)


@app.post("/api/mock-ports/connect")
def connect_mock_port(data: dict):
    return bridge_api.connect_mock_port(data)


@app.get("/api/routing")
def get_routing():
    return bridge_api.get_routing()


@app.get("/api/routing/connections")
def get_connections():
    return bridge_api.get_connections()


@app.post("/api/routing/connect")
def connect_ports(data: dict):
    return bridge_api.connect_ports(
        data.get("source"),
        data.get("target"),
        data.get("transform"),
        data.get("description"),
        data.get("enabled", True),
        data.get("exclusive_target", False),
    )


@app.post("/api/routing/disconnect")
def disconnect_ports(data: dict):
    return bridge_api.disconnect_ports(
        data.get("source"), data.get("target"), data.get("connection_id")
    )


@app.put("/api/routing/connection/{connection_id}")
def update_connection(connection_id: str, data: dict):
    return bridge_api.update_connection(connection_id, data)


# ---- Virtual Tools (Proxy to Bridge) ----
@app.get("/api/virtual-tools")
def get_virtual_tools():
    return bridge_api.get_virtual_tools()


@app.get("/api/virtual-tools/{name}")
def get_virtual_tool(name: str):
    try:
        import requests

        resp = requests.get(f"{BRIDGE_API_URL}/virtual-tools/{name}", timeout=5)
        if resp.status_code == 404:
            raise HTTPException(HTTPStatus.NOT_FOUND, "Virtual tool not found")
        return resp.json()
    except HTTPException:
        raise
    except Exception as e:
        log(f"[API] Error getting virtual tool: {e}")
        raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, str(e))


@app.post("/api/virtual-tools")
def create_virtual_tool(data: dict):
    try:
        import requests

        resp = requests.post(f"{BRIDGE_API_URL}/virtual-tools", json=data, timeout=10)
        return resp.json()
    except Exception as e:
        log(f"[API] Error creating virtual tool: {e}")
        raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, str(e))


@app.put("/api/virtual-tools/{name}")
def update_virtual_tool(name: str, data: dict):
    try:
        import requests

        resp = requests.put(f"{BRIDGE_API_URL}/virtual-tools/{name}", json=data, timeout=10)
        if resp.status_code == 404:
            raise HTTPException(HTTPStatus.NOT_FOUND, "Virtual tool not found")
        return resp.json()
    except HTTPException:
        raise
    except Exception as e:
        log(f"[API] Error updating virtual tool: {e}")
        raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, str(e))


@app.delete("/api/virtual-tools/{name}")
def delete_virtual_tool(name: str):
    try:
        import requests

        resp = requests.delete(f"{BRIDGE_API_URL}/virtual-tools/{name}", timeout=10)
        if resp.status_code == 404:
            raise HTTPException(HTTPStatus.NOT_FOUND, "Virtual tool not found")
        return resp.json()
    except HTTPException:
        raise
    except Exception as e:
        log(f"[API] Error deleting virtual tool: {e}")
        raise HTTPException(HTTPStatus.INTERNAL_SERVER_ERROR, str(e))
