$ErrorActionPreference = 'Stop'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Rust toolchain not found. Add cargo to PATH and restart the shell.'
}

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

Write-Host "1/2 Building React frontend..."
npm run build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "2/2 Fast-building Lyra.exe (no LTO, ~10s incremental)..."
Set-Location (Join-Path $root 'src-tauri')
cargo build --locked --profile fast --features custom-protocol
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$srcExe = Join-Path $root 'src-tauri\target\fast\lyra.exe'
$dstExe = Join-Path $root 'Lyra.exe'
Copy-Item -Force $srcExe $dstExe
$sizeMb = [math]::Round((Get-Item $dstExe).Length / 1MB, 2)
Write-Host "Fast build succeeded: $dstExe ($sizeMb MB)"
