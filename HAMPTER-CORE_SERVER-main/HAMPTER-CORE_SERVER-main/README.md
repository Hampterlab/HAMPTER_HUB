# HAMPTER Core Server
![HAMPTER](./hampter.png)

Core Server is the central engine of HAMPTER.  
It converts MQTT-connected devices into **MCP Tools that LLMs can use**, and manages data flow between devices.

---

## Quick Start

### 1. Run HAMPTER Hub (Recommended for v0.1)

Use the Windows-first Tauri Hub from the workspace root. This is the official
v0.1 runtime path and starts the Rust core by default:

```powershell
cd ..\..\HAMPTER-HUB
npm install
npm run dev
```

The Hub supervisor starts local services without Docker:

| Service | Port | Description |
|---------|------|-------------|
| MQTT | 1884 | Bundled Rust MQTT broker |
| Rust Core | 8084 | Hub UI/API and Streamable HTTP MCP at `/mcp` |

The Hub detects the PC LAN IPv4 for ESP32 provisioning. Devices must use that LAN address as MQTT host, not `127.0.0.1`.

### 2. Docker legacy mode

```bash
cd core_server
docker-compose up -d
```

This legacy path starts three services:

| Service | Port | Description |
|---------|------|-------------|
| `mosquitto` | 1883 | MQTT Broker |
| `bridge` | 8083 (API/SSE), 8085 (IPC) | MCP Bridge Server |
| `manager` | 8084 | Web UI for configuration |

### 3. Configure Claude Desktop

Modify Claude Desktop's MCP configuration file to connect to HAMPTER.

**Config File Location:**

| OS | Path |
|----|------|
| Windows | `%APPDATA%\Claude\claude_desktop_config.json` |
| macOS | `~/Library/Application Support/Claude/claude_desktop_config.json` |
| Linux | `~/.config/Claude/claude_desktop_config.json` |

**Windows Example:**
```json
{
  "mcpServers": {
    "hampter-core": {
      "command": "C:\\Program Files\\nodejs\\npx.cmd",
      "args": ["-y", "mcp-remote", "http://127.0.0.1:8084/mcp", "--allow-http", "--transport", "http-only"]
    }
  }
}
```

**macOS/Linux Example:**
```json
{
  "mcpServers": {
    "hampter-core": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://127.0.0.1:8084/mcp", "--allow-http", "--transport", "http-only"]
    }
  }
}
```

> **Note:** `command` is the path to `npx`. Windows requires absolute path.
> `http://127.0.0.1:8084/mcp` is the Rust core Streamable HTTP MCP endpoint.
> The old Python `/sse` endpoint is legacy-only.

### 4. Restart Claude Desktop

After saving the config, restart Claude Desktop. You should see HAMPTER tools available.

---

## ChatGPT / OpenAI MCP

HAMPTER now exposes a **Streamable HTTP** MCP endpoint for ChatGPT/OpenAI:

- Local endpoint: `http://127.0.0.1:8084/mcp`
- Recommended public endpoint: `https://your-domain.example/mcp`

Important limitations:

- **ChatGPT cannot connect directly to `localhost` MCP servers.**
- To use HAMPTER from ChatGPT, you must expose the Rust core MCP endpoint on a **public HTTPS URL**.
- Claude Desktop and other local clients can use `mcp-remote` against `http://127.0.0.1:8084/mcp`.

Recommended deployment flow:

1. Run HAMPTER bridge on a reachable host or tunnel it with a public HTTPS URL.
2. Confirm the MCP endpoint is reachable at `/mcp`.
3. Register that public HTTPS endpoint in ChatGPT/OpenAI as your remote MCP server.

Quick checks:

```bash
curl http://127.0.0.1:8084/healthz
curl -X POST http://127.0.0.1:8084/api/mcp/connections/test
```

The Rust core exposes Streamable HTTP at `/mcp`. Legacy Python mode also exposes
SSE at `/sse`.

---

## Running Locally (Development)

If you prefer running the legacy Python core without Docker:

```bash
# 1. Start MQTT broker (legacy default 1883)
mosquitto -c mosquitto.conf

# 2. Start legacy bridge
python run_bridge.py

# 3. (Optional) Start legacy manager UI
python run_manager.py
```

**Environment Variables:**
- `MQTT_HOST`: MQTT broker address (default: `localhost`)
- `MQTT_PORT`: MQTT port (Rust Hub default `1884`; legacy Python/Docker default `1883`)
- `API_PORT`: legacy bridge API port (default: `8083`)

---

## Features

### MCP Control Interface
HAMPTER exposes a compact MCP interface for LLM control:

- `hampter_devices`: inspect, list, rename, hide, forget, and reannounce devices
- `hampter_signals`: inspect, connect, disconnect, update, set manual values, and debug routes
- `hampter_ops`: operation executor (`flow` + `payload`)
- `hampter_debug`: diagnostics (`summary|health|validate|state|ports|routes|logs`)

`hampter_ops` is designed as a 2-step flow:

1. Call with `flow` only to get `payload_template` and required fields
2. Send the same `flow` with filled `payload` to execute

Available `flow` values:
- `run_device_tool`
- `run_tool_batch`
- `add_port_route`
- `remove_port_route`
- `edit_port_route`
- `save_tool_batch`
- `delete_tool_batch`
- `set_device_projection`
- `set_tool_projection`
- `refresh_runtime`

---

### Tool Projection
Rename, change descriptions, or disable device tools to make them **LLM-friendly**.

Example: A simple `rotate_motor` tool can become:
- `open_bedroom_window`
- `close_bedroom_window`

This allows LLMs to understand **intent**, not just function.

**Config:** `config/projection_config.json`

```json
{
  "devices": {
    "dev-MOTOR01": {
      "enabled": true,
      "tools": {
        "rotate_motor": {
          "enabled": true,
          "alias": "open_bedroom_window",
          "description": "Opens the bedroom window"
        }
      }
    }
  }
}
```

---

## Experimental Features

> ⚠️ These features are still in development and may contain bugs.

### Port Routing
Connect **sensor outputs, states, and values** between devices.

- **OutPort**: Outputs values (sensor readings, states)
- **InPort**: Receives values from other devices

Port metadata is announced for both MCP and routing:
- `description`: semantic meaning of the port
- `unit`: value unit such as `celsius`, `percent`
- `expected_range`: LLM-facing recommended range
- `hard_limits`: device-enforced safety limits
- `out_of_range_policy`: `allow`, `clamp`, or `reject`
- `default_value`: initial/default sink value when relevant
- `step`: recommended resolution

Module authors can use the SDK helpers directly:
```cpp
reg.addInPort("var_a", "Primary modulation input", 0.0f, 1.0f, 0.0f);
reg.addInPort("servo_target", "Servo target angle", 0.0f, 180.0f, 90.0f, "deg", "clamp");
reg.addOutPort("temperature_c", "Ambient temperature", "celsius", -20.0f, 60.0f, 1000, read_temperature, 0.1f);
```

Example: Connect impact sensor → LED brightness
```
[Impact Sensor] OutPort: impact → [LED] InPort: brightness
```

Supports **transforms**:
- `scale`: Multiply value
- `offset`: Add to value
- `threshold`: Compare against threshold

**Config:** `config/routing_config.json`

---

### Tool Batch (Virtual Tool)
**Bundle multiple tools into one** and execute them in parallel.

Example: "Morning Routine" = Turn on lights + Start coffee + Play music
```json
{
  "virtual_tools": {
    "morning_routine": {
      "description": "Execute morning routine",
      "bindings": [
        { "device_id": "light_01", "tool": "turn_on" },
        { "device_id": "coffee", "tool": "brew" },
        { "device_id": "speaker", "tool": "play_music" }
      ]
    }
  }
}
```

**Planned:** Scheduling support.

**Config:** `config/virtual_tools.json`

Use `hampter_ops` with:
- `save_tool_batch` to create/update
- `delete_tool_batch` to delete
- `run_tool_batch` to execute

---

### IPC Agent
Connect **software-based agents** (not hardware) to HAMPTER.

Use Python scripts or other programs to:
- Send/receive **Port values**
- Register as **HAMPTER Tools** callable by LLMs

**Example:** TTS Agent
```python
from saba_ipc import SabaIPCClient

client = SabaIPCClient("tts_agent", "TTS Service")

# OutPort: Expose current state
client.add_outport("is_speaking", "bool", "Currently speaking")

# Tool: LLM can call this
@client.tool(name="speak", description="Speak the given text")
def speak(text: str):
    # TTS logic...
    return "Done"

client.start()
```

---

## File Structure

```
core_server/
├── bridge_mcp/           # MCP Bridge
│   ├── server.py         # FastMCP server
│   ├── mqtt.py           # MQTT handling
│   ├── tool_projection.py# Tool Projection
│   ├── virtual_tool.py   # Virtual Tool
│   ├── ops_hub.py        # hampter_ops/hampter_debug flow dispatcher
│   └── ipc.py            # IPC server
├── mcp_manager/          # Web UI
├── port_routing.py       # Port Routing
├── saba_ipc.py           # IPC Client SDK
├── config/               # Configuration files
└── docker-compose.yml
```

---

## Troubleshooting

### Claude Desktop doesn't see HAMPTER tools
1. Check the Rust core is healthy: `curl http://127.0.0.1:8084/healthz`
2. Verify your MCP client points at `http://127.0.0.1:8084/mcp` through `mcp-remote`.
3. Verify config file syntax.
4. Restart the MCP client.

### Devices not appearing
1. Check MQTT connection: `mosquitto_sub -h 127.0.0.1 -p 1884 -t "mcp/#" -v`
2. Ensure device is sending announce messages
3. Check the Hub service log shown in the Hub status panel.
