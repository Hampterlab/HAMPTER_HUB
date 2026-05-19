param(
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\HAMPTER\bin",
    [switch]$KeepPath
)

$ErrorActionPreference = "Stop"

$bins = @(
    "hampter.exe",
    "hampter-cli.exe",
    "hampter-core-rs.exe",
    "hampter-mqtt-broker.exe"
)

foreach ($bin in $bins) {
    $path = Join-Path $InstallDir $bin
    if (Test-Path $path) {
        Remove-Item -LiteralPath $path -Force
    }
}

$pathChanged = $false
if (-not $KeepPath) {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $parts = @($userPath -split ';' | Where-Object {
        $_ -and ($_.TrimEnd('\') -ine $InstallDir.TrimEnd('\'))
    })
    $newPath = $parts -join ';'
    if ($newPath -ne $userPath) {
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        $pathChanged = $true
    }
}

[pscustomobject]@{
    ok = $true
    install_dir = $InstallDir
    removed = $bins
    path_updated = $pathChanged
} | ConvertTo-Json -Depth 4
