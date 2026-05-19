param(
    [int]$CorePort = 8084
)

$ErrorActionPreference = "Stop"

$HubDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Root = (Resolve-Path (Join-Path $HubDir "..")).Path
$CoreDir = Join-Path $Root "hampter-core-rs"
$StaticDir = Join-Path $Root "HAMPTER-CORE_SERVER-main\HAMPTER-CORE_SERVER-main\mcp_manager\static"
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:Path = "$CargoBin;$env:Path"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo was not found on PATH. Install Rust with rustup first."
}

$MqttPort = if ($env:HAMPTER_MQTT_PORT) { $env:HAMPTER_MQTT_PORT } else { "1884" }
$env:HAMPTER_REPO_ROOT = $Root
$env:MQTT_HOST = "127.0.0.1"
$env:MQTT_PORT = $MqttPort
$env:HAMPTER_MANAGER_STATIC = $StaticDir

$brokerScript = @"
`$ErrorActionPreference = "Stop"
`$env:Path = "$env:Path"
`$env:MQTT_BIND = "0.0.0.0"
`$env:MQTT_PORT = "$MqttPort"
Set-Location "$CoreDir"
cargo run --quiet --bin hampter-mqtt-broker
"@
$brokerPath = Join-Path ([System.IO.Path]::GetTempPath()) "hampter-dev-broker.ps1"
Set-Content -LiteralPath $brokerPath -Value $brokerScript -Encoding UTF8

$broker = Start-Process -FilePath "powershell" `
    -ArgumentList @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $brokerPath) `
    -WindowStyle Hidden `
    -PassThru

try {
    Set-Location $CoreDir
    cargo run --quiet --bin hampter-core-rs -- --port $CorePort
} finally {
    if ($broker -and -not $broker.HasExited) {
        taskkill /PID $broker.Id /T /F | Out-Null
    }
    Remove-Item -LiteralPath $brokerPath -Force -ErrorAction SilentlyContinue
}
