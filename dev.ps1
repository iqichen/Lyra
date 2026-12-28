$ErrorActionPreference = 'Stop'
$env:RUSTUP_HOME = 'D:\Env\rust\rustup'
$env:CARGO_HOME = 'D:\Env\rust\cargo'
$env:PATH = "D:\Env\rust\cargo\bin;$env:PATH"

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root
Write-Host "Starting Lyra in instant hot-reload dev mode (Ctrl+C to stop)..."
npm run tauri dev
