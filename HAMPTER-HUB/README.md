# HAMPTER Hub

Windows-first Tauri shell for HAMPTER v0.1.

The official local runtime is the Rust core. The Tauri supervisor starts local
services without Docker:

- MQTT broker: bundled Rust broker on `1884`
- Rust core, Hub UI/API, and MCP server: `8084`

Run from this folder:

```powershell
npm install
npm run dev
```

Environment overrides:

- `HAMPTER_MQTT_PORT`: device-facing MQTT broker port, default `1884`
- `HAMPTER_MQTT_IMPL`: `rust` by default; use `mosquitto` or `python` only for legacy debugging
- `HAMPTER_USE_PYTHON_CORE=1`: opt into the legacy Python bridge/manager path
- `HAMPTER_USE_RUST_CORE=0`: equivalent opt-out from Rust core
- `HAMPTER_MOSQUITTO`: absolute path to `mosquitto.exe` when using `HAMPTER_MQTT_IMPL=mosquitto`
- `HAMPTER_PYTHON`: Python executable to use for legacy sidecars

The device-facing MQTT host is detected by the app API from the PC LAN IPv4. Devices should not be provisioned with `127.0.0.1`.

Legacy Python mode still runs the bridge on `8083` and manager UI on `8084`.
Docker legacy mode keeps Mosquitto on `1883`.

The same Rust runtime can be operated without the desktop shell:

```powershell
cd ..\hampter-core-rs
cargo build --release --bins
.\target\release\hampter.exe start
.\target\release\hampter.exe doctor
.\target\release\hampter.exe stop
```

Use the CLI as the production/headless path on Linux and servers. The Tauri
installer also bundles `hampter.exe`, `hampter-cli.exe`, `hampter-core-rs.exe`,
and `hampter-mqtt-broker.exe`.
