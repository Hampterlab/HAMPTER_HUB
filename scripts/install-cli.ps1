param(
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\HAMPTER\bin",
    [switch]$SkipBuild,
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CoreDir = Join-Path $Root "hampter-core-rs"
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:Path = "$CargoBin;$env:Path"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo was not found on PATH. Install Rust with rustup, or use a prebuilt CLI zip."
}

if (-not $SkipBuild) {
    Push-Location $CoreDir
    cargo build --release --bins
    Pop-Location
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

$bins = @(
    "hampter.exe",
    "hampter-cli.exe",
    "hampter-core-rs.exe",
    "hampter-mqtt-broker.exe"
)

foreach ($bin in $bins) {
    $source = Join-Path $CoreDir "target\release\$bin"
    if (-not (Test-Path $source)) {
        throw "missing built binary: $source"
    }
    Copy-Item -Force $source (Join-Path $InstallDir $bin)
}

$pathChanged = $false
if (-not $NoPath) {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $parts = @($userPath -split ';' | Where-Object { $_ })
    if (-not ($parts | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') })) {
        $newPath = ($parts + $InstallDir) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        $pathChanged = $true
    }
}

[pscustomobject]@{
    ok = $true
    install_dir = (Resolve-Path $InstallDir).Path
    binaries = $bins
    path_updated = $pathChanged
    next = if ($pathChanged) {
        "Open a new terminal, then run: hampter doctor"
    } else {
        "Run: hampter doctor"
    }
} | ConvertTo-Json -Depth 4
