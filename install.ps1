# Builds AI Desktop Manager and installs it for the current user (no admin needed).
#   .\install.ps1            build + install + Start Menu shortcut
#   .\install.ps1 -Desktop   also add a Desktop shortcut
#   .\install.ps1 -Uninstall remove the app and its shortcuts
param([switch]$Desktop, [switch]$Uninstall)
$ErrorActionPreference = 'Stop'

$name       = 'AI Desktop Manager'
$installDir = Join-Path $env:LOCALAPPDATA "Programs\$name"
$exe        = Join-Path $installDir 'ai-desktop-manager.exe'
$startLink  = Join-Path ([Environment]::GetFolderPath('Programs')) "$name.lnk"
$deskLink   = Join-Path ([Environment]::GetFolderPath('Desktop')) "$name.lnk"

if ($Uninstall) {
    foreach ($p in $startLink, $deskLink, $installDir) {
        if (Test-Path $p) { Remove-Item $p -Recurse -Force; Write-Host "Removed $p" }
    }
    return
}

Push-Location $PSScriptRoot
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    $targetDir = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
} finally { Pop-Location }

if (Get-Process ai-desktop-manager -ErrorAction SilentlyContinue | Where-Object Path -eq $exe) {
    throw "$name is running. Close it, then run this script again."
}
New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item (Join-Path $targetDir 'release\ai-desktop-manager.exe') $exe -Force
Write-Host "Installed $exe"

# The installed app reads the .env that sits next to its executable.
$envFile = Join-Path $PSScriptRoot '.env'
if (Test-Path $envFile) {
    Copy-Item $envFile (Join-Path $installDir '.env') -Force
    Write-Host "Copied .env to $installDir"
}

$shell = New-Object -ComObject WScript.Shell
$links = @($startLink) + $(if ($Desktop) { $deskLink } else { @() })
foreach ($link in $links) {
    $s = $shell.CreateShortcut($link)
    $s.TargetPath = $exe
    $s.IconLocation = "$exe,0"
    $s.WorkingDirectory = $installDir
    $s.Description = $name
    $s.Save()
    Write-Host "Shortcut: $link"
}

Write-Host "Chat uses Claude Code with your own Claude plan. The app finds it by itself; if it isn't set up yet:"
Write-Host "  winget install Anthropic.ClaudeCode   then   claude auth login   (then click 'Check again' in the app)"
