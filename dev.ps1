# Dev helper.  Usage:
#   .\dev.ps1 ui      # live-preview ui/app.slint (reloads on save, no Rust build, dummy data)
#   .\dev.ps1 watch   # rebuild + restart the real app (debug build) whenever src/ or ui/ change
#   .\dev.ps1 run     # one debug run
param([ValidateSet('ui','watch','run')][string]$Mode = 'watch')

$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')
Set-Location $PSScriptRoot

switch ($Mode) {
    'ui'    { slint-viewer --auto-reload ui/app.slint }
    'watch' { cargo watch -w src -w ui -w build.rs -x run }
    'run'   { cargo run }
}
