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

New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item (Join-Path $targetDir 'release\ai-desktop-manager.exe') $exe -Force
Write-Host "Installed $exe"

$shell = New-Object -ComObject WScript.Shell
$links = @($startLink) + $(if ($Desktop) { $deskLink } else { @() })
foreach ($link in $links) {
    $s = $shell.CreateShortcut($link)
    $s.TargetPath = $exe
    $s.WorkingDirectory = $installDir
    $s.Description = $name
    $s.Save()
    Write-Host "Shortcut: $link"
}

if (-not [Environment]::GetEnvironmentVariable('ANTHROPIC_API_KEY', 'User')) {
    Write-Warning "ANTHROPIC_API_KEY is not saved for your user account. Set it once with:"
    Write-Host "  [Environment]::SetEnvironmentVariable('ANTHROPIC_API_KEY', 'sk-ant-...', 'User')"
}
