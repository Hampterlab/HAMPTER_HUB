# Python Legacy Gap

Date: 2026-05-19

The official local runtime is now:

- `HAMPTER-HUB` Tauri supervisor
- `hampter-core-rs` on `8084`
- bundled Rust MQTT broker on `1884`
- Streamable HTTP MCP at `http://127.0.0.1:8084/mcp`

The Python bridge/manager remains available only as a legacy compatibility path
with `HAMPTER_USE_PYTHON_CORE=1`.

## Ported Or Covered In Rust

- MQTT device registry for `announce`, `status`, `events`, `ports/announce`, `ports/data`, and `ports/state`
- signed command payload generation and claim-token rotation
- Hub UI/API surface for devices, ports, routing, projection config, virtual tools, mock ports, provisioning, and MCP connection templates
- `/api/bridge/reload` compatibility alias for the existing Hub UI
- compact MCP tools: `hampter_debug`, `hampter_devices`, `hampter_signals`, and `hampter_ops`
- dynamic MCP tools projected from online device announces
- virtual tool execution
- synthetic mock outport generator for local smoke testing

## Legacy-Only And Deferred

- Python IPC agent on `8085` and the `saba_ipc.py` client SDK
- FastMCP SSE endpoint under `/sse`
- MCP `bridge://...` resources
- automatic Claude Desktop and Codex config installation/restart from the Hub UI
- asynchronous Python routing worker queue and detailed queue stats
- Docker Compose runtime with Mosquitto on `1883`

## Decision

Do not port the deferred items unless a concrete user workflow needs them. New
work should target the Rust core API first and keep Python changes limited to
legacy compatibility fixes.
