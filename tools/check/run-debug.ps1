# Starts the built ScreenRec.exe with WebView2's debugging port 9222, for tools\check\cdp.ps1.
# -Exe for a build outside the project (CARGO_TARGET_DIR).
param([int]$Port = 9222, [string]$Exe = '')
if (-not $Exe) { $Exe = Join-Path (Split-Path (Split-Path $PSScriptRoot -Parent) -Parent) 'target\release\ScreenRec.exe' }
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
Start-Process $Exe
