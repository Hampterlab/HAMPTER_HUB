# HAMPTER CLI

`hampter` is the developer and headless production entrypoint for the Rust
runtime. It manages the bundled Rust MQTT broker, Rust core HTTP API, MCP
endpoint, pid files, and logs without the Tauri desktop shell.

## Build

```powershell
cd .\hampter-core-rs
cargo build --release --bins
```

Windows binaries are created under `hampter-core-rs\target\release\*.exe`.
Linux binaries use the same names without `.exe`.

## Install

Developer install through Cargo:

```powershell
cd .\hampter-core-rs
cargo install --path . --bins --force
```

Use `--bins`, not only `--bin hampter`. The `hampter` command starts the
`hampter-core-rs` and `hampter-mqtt-broker` sidecars, so all binaries must be
installed into the same Cargo bin directory.

Windows install without relying on Cargo's bin directory:

```powershell
.\scripts\install-cli.ps1
```

This copies the release binaries into
`%LOCALAPPDATA%\Programs\HAMPTER\bin` and adds that directory to the user PATH.
Open a new terminal after PATH changes.

Linux install:

```bash
./scripts/install-cli.sh
```

This installs to `$HOME/.local/bin` by default. Override with
`HAMPTER_INSTALL_DIR=/usr/local/bin ./scripts/install-cli.sh`.

## Runtime

```powershell
.\target\release\hampter.exe start
.\target\release\hampter.exe status
.\target\release\hampter.exe doctor
.\target\release\hampter.exe logs core --lines 200
.\target\release\hampter.exe stop
```

Defaults:

- API/UI/MCP: `http://127.0.0.1:8084`
- MCP: `http://127.0.0.1:8084/mcp`
- MQTT: `127.0.0.1:1884`
- data/log/pid root: `.hampter-hub`

Useful overrides:

```powershell
.\target\release\hampter.exe start --port 8084 --mqtt-port 1884 --data-dir .\.hampter-hub
.\target\release\hampter.exe --url http://127.0.0.1:8084 mcp-url
```

## Device Operations

```powershell
.\target\release\hampter.exe devices
.\target\release\hampter.exe ports
.\target\release\hampter.exe call dev-8B52D8 slot_status {}
.\target\release\hampter.exe call dev-8B52D8 change_slot slot=4 duration=15
.\target\release\hampter.exe set dev-8B52D8 var_a 0.5
```

## Routes, Projection, Virtual Tools

```powershell
.\target\release\hampter.exe routes
.\target\release\hampter.exe route-connect source=mock/signal target=dev-8B52D8/var_a exclusive_target=true
.\target\release\hampter.exe route-disconnect connection_id=<id>
.\target\release\hampter.exe projection-get
.\target\release\hampter.exe projection-set @projection.json
.\target\release\hampter.exe virtual-list
.\target\release\hampter.exe virtual-save @virtual-tool.json
```

## Mock And Provisioning

```powershell
.\target\release\hampter.exe mock-start device_id=smoke port_name=wave mode=sine min_value=0 max_value=1
.\target\release\hampter.exe mock-emit 0.42
.\target\release\hampter.exe mock-connect dev-8B52D8/var_a exclusive_target=true
.\target\release\hampter.exe provision-scan
.\target\release\hampter.exe provision-plan wifi_ssid=hamsterwifi device_id=dev-8B52D8
.\target\release\hampter.exe provision-device wifi_ssid=hamsterwifi wifi_password=YOUR_PASSWORD device_id=dev-8B52D8
```

## Linux Systemd User Service

On Linux, build the release binaries and install a user service:

```bash
cd hampter-core-rs
cargo build --release --bins
./target/release/hampter service-install --enable --now
./target/release/hampter service-status
```

Remove it with:

```bash
./target/release/hampter service-uninstall
```
