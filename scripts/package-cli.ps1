param(
    [string]$Runtime = "win-x64",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CoreDir = Join-Path $Root "hampter-core-rs"
$DistDir = Join-Path $Root "dist"
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:Path = "$CargoBin;$env:Path"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo was not found on PATH."
}

if (-not $SkipBuild) {
    Push-Location $CoreDir
    cargo build --release --bins
    Pop-Location
}

New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$Stage = Join-Path ([System.IO.Path]::GetTempPath()) ("hampter-cli-package-" + [guid]::NewGuid())
$BinDir = Join-Path $Stage "hampter-cli\bin"
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$bins = @(
    "hampter.exe",
    "hampter-cli.exe",
    "hampter-core-rs.exe",
    "hampter-mqtt-broker.exe"
)

foreach ($bin in $bins) {
    Copy-Item -Force (Join-Path $CoreDir "target\release\$bin") $BinDir
}
Copy-Item -Force (Join-Path $Root "scripts\install-cli.ps1") (Join-Path $Stage "hampter-cli\install-cli.ps1")
Copy-Item -Force (Join-Path $Root "scripts\uninstall-cli.ps1") (Join-Path $Stage "hampter-cli\uninstall-cli.ps1")
Copy-Item -Force (Join-Path $Root "docs\cli.md") (Join-Path $Stage "hampter-cli\README.md")

$ZipPath = Join-Path $DistDir "hampter-cli-$Runtime.zip"
if (Test-Path $ZipPath) {
    Remove-Item -LiteralPath $ZipPath -Force
}
Compress-Archive -Path (Join-Path $Stage "hampter-cli\*") -DestinationPath $ZipPath
Remove-Item -LiteralPath $Stage -Recurse -Force

[pscustomobject]@{
    ok = $true
    package = $ZipPath
} | ConvertTo-Json -Depth 3
