# HAMPTER Hub

HAMPTER Hub is a local desktop hub for provisioning and controlling HAMPTER-compatible devices.

The official local runtime is:

- Tauri desktop shell in `HAMPTER-HUB`
- Rust core in `hampter-core-rs`
- bundled Rust MQTT broker on `1884`
- Hub UI/API and Streamable HTTP MCP endpoint on `8084`

This workspace contains:

- `HAMPTER-HUB`: Tauri desktop shell.
- `hampter-core-rs`: Rust core, MCP server, CLI, and bundled MQTT broker.
- `HAMPTER-CORE_SERVER-main`: legacy Python core/static manager assets used by the app.
- `HAMPTER-DEVICE_SDK-main`: device SDK.
- `MAKES-main`: example device firmware projects, including VIBE LED.

Installers are published through GitHub Releases instead of being committed to the repository.

Legacy Python/Docker mode remains available for compatibility and uses the older
`8083` bridge, `8084` manager, and usually MQTT `1883`.

Smoke test the Rust default path from the workspace root:

```powershell
.\scripts\smoke.ps1
```

Use `.\scripts\smoke.ps1 -SkipTauriDev` on headless machines.

Developer/production CLI:

```powershell
cd .\hampter-core-rs
cargo build --release --bins
.\target\release\hampter.exe start
.\target\release\hampter.exe doctor
.\target\release\hampter.exe mcp-url
.\target\release\hampter.exe stop
```

Install the CLI for local use:

```powershell
cd .\hampter-core-rs
cargo install --path . --bins --force
```

Or on Windows, copy the release binaries into a stable PATH location:

```powershell
.\scripts\install-cli.ps1
```

The CLI is the headless runtime path for Linux/server use. It can start and stop
the Rust MQTT broker plus Rust core, manage pid/log files under `.hampter-hub`,
call device tools, manage routes/projection/virtual tools, run mock device
scenarios, provision devices, and install a Linux `systemd --user` service with
`hampter service-install --enable --now`.
