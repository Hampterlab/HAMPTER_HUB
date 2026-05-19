param(
    [switch]$SkipTauriDev,
    [int]$CorePort = 18084,
    [int]$MqttPort = 18884
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CoreDir = Join-Path $Root "hampter-core-rs"
$HubDir = Join-Path $Root "HAMPTER-HUB"
$StaticDir = Join-Path $Root "HAMPTER-CORE_SERVER-main\HAMPTER-CORE_SERVER-main\mcp_manager\static"
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("hampter-smoke-" + [guid]::NewGuid())
$CliDataDir = Join-Path $TempDir "cli-data"
$CliExe = $null
$Started = @()

$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:Path = "$CargoBin;$env:Path"
}

function Require-Command($Name) {
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "$Name is required for smoke tests but was not found on PATH."
    }
}

function Stop-ProcessTree($Process) {
    if (-not $Process) { return }
    try { $Process.Refresh() } catch { return }
    if ($Process.HasExited) { return }

    if ($env:OS -like "*Windows*") {
        & taskkill /PID $Process.Id /T /F | Out-Null
    } else {
        Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
    }
}

function Wait-Http($Url, $TimeoutSec = 120) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $lastError = $null
    while ((Get-Date) -lt $deadline) {
        try {
            return Invoke-RestMethod -Uri $Url -TimeoutSec 3
        } catch {
            $lastError = $_.Exception.Message
            Start-Sleep -Milliseconds 700
        }
    }
    throw "Timed out waiting for $Url. Last error: $lastError"
}

function Invoke-Json($Method, $Url, $Body = $null) {
    $args = @{
        Method = $Method
        Uri = $Url
        TimeoutSec = 10
    }
    if ($null -ne $Body) {
        $args.ContentType = "application/json"
        $args.Body = ($Body | ConvertTo-Json -Depth 20)
    }
    Invoke-RestMethod @args
}

function Start-SmokeProcess($Name, $ScriptText) {
    $scriptPath = Join-Path $TempDir "$Name.ps1"
    $outPath = Join-Path $TempDir "$Name.out.log"
    $errPath = Join-Path $TempDir "$Name.err.log"
    Set-Content -LiteralPath $scriptPath -Value $ScriptText -Encoding UTF8
    $proc = Start-Process -FilePath "powershell" `
        -ArgumentList @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $scriptPath) `
        -RedirectStandardOutput $outPath `
        -RedirectStandardError $errPath `
        -PassThru
    $script:Started += $proc
    return $proc
}

function ConvertTo-CommandLine($Arguments) {
    ($Arguments | ForEach-Object {
        $arg = [string]$_
        if ($arg -match '[\s"]') {
            '"' + ($arg -replace '"', '\"') + '"'
        } else {
            $arg
        }
    }) -join ' '
}

function Invoke-CliJson([string[]]$Arguments) {
    if (-not $CliExe -or -not (Test-Path $CliExe)) {
        throw "CLI executable was not built."
    }
    $argumentLine = ConvertTo-CommandLine $Arguments
    $stdoutPath = Join-Path $TempDir ("cli-" + [guid]::NewGuid() + ".out.json")
    $stderrPath = Join-Path $TempDir ("cli-" + [guid]::NewGuid() + ".err.log")
    $proc = Start-Process -FilePath $CliExe `
        -ArgumentList $argumentLine `
        -WorkingDirectory $Root `
        -RedirectStandardOutput $stdoutPath `
        -RedirectStandardError $stderrPath `
        -WindowStyle Hidden `
        -Wait `
        -PassThru
    $stdout = if (Test-Path $stdoutPath) { Get-Content -LiteralPath $stdoutPath -Raw } else { "" }
    $stderr = if (Test-Path $stderrPath) { Get-Content -LiteralPath $stderrPath -Raw } else { "" }
    if ($proc.ExitCode -ne 0) {
        throw "CLI failed: $argumentLine`n$stderr`n$stdout"
    }
    if ([string]::IsNullOrWhiteSpace($stdout)) {
        throw "CLI returned empty output: $argumentLine"
    }
    $stdout | ConvertFrom-Json
}

try {
    New-Item -ItemType Directory -Path $TempDir | Out-Null

    Require-Command cargo
    Require-Command npm

    Write-Host "[smoke] cargo test"
    Push-Location $CoreDir
    cargo test
    cargo build --bins
    Pop-Location
    $CliExe = Join-Path $CoreDir "target\debug\hampter.exe"
    if (-not (Test-Path $CliExe)) {
        $CliExe = Join-Path $CoreDir "target\debug\hampter-cli.exe"
    }

    Write-Host "[smoke] npm dependencies"
    Push-Location $HubDir
    if (-not (Test-Path "node_modules")) {
        npm install
    }
    Pop-Location

    if (-not $SkipTauriDev) {
        Write-Host "[smoke] Tauri dev health check"
        $tauriScript = @"
`$ErrorActionPreference = "Stop"
Set-Location "$HubDir"
`$env:HAMPTER_REPO_ROOT = "$Root"
npm run dev
"@
        $tauri = Start-SmokeProcess "tauri-dev" $tauriScript
        Wait-Http "http://127.0.0.1:8084/healthz" 180 | Out-Null
        Stop-ProcessTree $tauri
    } else {
        Write-Host "[smoke] Tauri dev skipped"
    }

    Write-Host "[smoke] CLI-managed Rust core mock-port scenario"
    & $CliExe start --port $CorePort --mqtt-port $MqttPort --data-dir $CliDataDir --repo-root $Root --static-dir $StaticDir
    if ($LASTEXITCODE -ne 0) { throw "CLI runtime did not start." }

    $BaseUrl = "http://127.0.0.1:$CorePort"
    $health = Invoke-CliJson @("--url", "$BaseUrl", "health")
    if (-not $health.ok) { throw "CLI health check failed." }

    $mockStart = Invoke-CliJson @("--url", "$BaseUrl", "mock-start", "device_id=smoke", "port_name=wave", "mode=sine", "min_value=0", "max_value=1", "interval_ms=1000")
    if (-not $mockStart.ok) { throw "Mock port did not start." }

    $mockEmit = Invoke-CliJson @("--url", "$BaseUrl", "mock-emit", "0.42")
    if ($mockEmit.last_value -ne 0.42) { throw "Mock emit did not record expected value." }

    $ports = Invoke-CliJson @("--url", "$BaseUrl", "ports")
    $hasMock = @($ports.outports | Where-Object { $_.port_id -eq "smoke/wave" }).Count -gt 0
    if (-not $hasMock) { throw "Mock outport smoke/wave was not listed." }

    $reload = Invoke-CliJson @("--url", "$BaseUrl", "reload")
    if (-not $reload.ok) { throw "/api/bridge/reload did not return ok." }

    $mcp = Invoke-CliJson @("--url", "$BaseUrl", "mcp-test")
    if (-not $mcp.ok) { throw "MCP connection test endpoint failed." }

    $doctor = Invoke-CliJson @("--url", "$BaseUrl", "doctor", "--port", "$CorePort", "--mqtt-port", "$MqttPort", "--data-dir", "$CliDataDir", "--repo-root", "$Root", "--static-dir", "$StaticDir")
    if (-not $doctor.ok) { throw "CLI doctor failed." }

    Write-Host "[smoke] ok"
} finally {
    if ($CliExe -and (Test-Path $CliExe)) {
        try {
            & $CliExe stop --data-dir $CliDataDir
        } catch {
            Write-Warning $_.Exception.Message
        }
    }
    foreach ($proc in $Started) {
        Stop-ProcessTree $proc
    }
    if (Test-Path $TempDir) {
        Remove-Item -LiteralPath $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
