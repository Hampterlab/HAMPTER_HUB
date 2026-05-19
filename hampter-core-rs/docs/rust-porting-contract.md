# HAMPTER Rust Porting Contract

This file freezes the behavior the new Rust core must preserve while it replaces the Python sidecars.

## Runtime Shape

The official Rust app starts two local services:

- MQTT broker on `1884` unless `HAMPTER_MQTT_PORT` overrides it.
- Rust Core on `8084`, serving Hub UI/API and Streamable HTTP MCP at `/mcp`.

The Python bridge/manager path is legacy opt-in compatibility. Docker legacy mode
still commonly uses Mosquitto on `1883`, bridge on `8083`, and manager on `8084`.

## MQTT Topics

Device topic shape is `mcp/dev/{device_id}/{leaf}`.

| Topic | Direction | Payload |
| --- | --- | --- |
| `mcp/dev/{id}/announce` | device to core | `{ "type": "device.announce", "name"?, "version"?, "http_base"?, "tools": [...] }` |
| `mcp/dev/{id}/status` | device to core | `{ "online": bool, "uptime_ms"?, "rssi"? }` |
| `mcp/dev/{id}/cmd` | core to device | unsigned `{ "type": "device.command", "tool", "args", "request_id" }` or signed `{ "data", "signature" }` |
| `mcp/dev/{id}/events` | device to core | `{ "request_id", "ok"?, "result"?, "error"? }` |
| `mcp/dev/{id}/ports/announce` | device to core | `{ "outports": [...], "inports": [...] }` |
| `mcp/dev/{id}/ports/data` | device to core | `{ "port", "value", "timestamp"? }` |
| `mcp/dev/{id}/ports/set` | core to device | `{ "port", "value" }` |
| `mcp/dev/{id}/ports/state` | device to core | `{ "port", "value", "accepted"?, "source"?, "timestamp"? }` |
| `mcp/dev/{id}/claim` | core to device | `{ "token" }` |

## Bridge HTTP API

The Rust core should preserve these bridge endpoints:

- `GET /healthz`
- `GET /`
- `GET /devices`
- `GET /devices/{device_id}`
- `POST /devices/{device_id}/tools/{tool_name}/run`
- `GET /ports`
- `GET /ports/{device_id}`
- `GET /port-debug?limit=50`
- `POST /signals/set-value`
- `GET /routing`
- `GET /routing/connections`
- `POST /routing/connect`
- `POST /routing/disconnect`
- `PUT /routing/connection/{connection_id}`
- `GET /routing/stats`
- `GET /virtual-tools`
- `GET /virtual-tools/{name}`
- `POST /virtual-tools`
- `PUT /virtual-tools/{name}`
- `DELETE /virtual-tools/{name}`
- `POST /management/reload`

## Manager HTTP API

The manager UI expects `/api/*` equivalents:

- `GET /api/stream`
- `GET /api/bridge/health`
- `GET /api/hub/status`
- `GET /api/private-beta/readiness`
- `GET /api/hub/network`
- `GET /api/devices`
- `POST /api/devices/{device_id}/tools/{tool_name}/run`
- `GET /api/ports`
- `GET /api/port-debug`
- `POST /api/signals/set-value`
- `GET /api/routing`
- `GET /api/routing/connections`
- `POST /api/routing/connect`
- `POST /api/routing/disconnect`
- `PUT /api/routing/connection/{connection_id}`
- `GET /api/virtual-tools`
- `GET /api/virtual-tools/{name}`
- `POST /api/virtual-tools`
- `PUT /api/virtual-tools/{name}`
- `DELETE /api/virtual-tools/{name}`
- `GET /api/projection/config`
- `POST /api/projection/config`

## MCP Tools

The Python bridge currently exposes compact core tools by default:

- `hampter_devices`
- `hampter_signals`
- `hampter_ops`
- `hampter_debug`

Dynamic device tools are projected from MQTT `announce.tools` when devices are online. A Rust implementation may provide the same behavior by implementing `ServerHandler::list_tools` and `ServerHandler::call_tool` manually rather than relying on compile-time macros.

## Config Files

The Rust core should read and write JSON compatible with:

- `projection_config.json`
- `routing_config.json`
- `virtual_tools.json`
- `devices.json`

Default development location is `.hampter-hub/config` under the workspace root unless `HAMPTER_DATA_DIR` points elsewhere.
