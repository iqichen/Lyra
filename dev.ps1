$ErrorActionPreference = 'Stop'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Rust toolchain not found. Add cargo to PATH and restart the shell.'
}

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root
Write-Host "Starting Lyra in instant hot-reload dev mode (Ctrl+C to stop)..."
npm run tauri dev
