$ErrorActionPreference = 'Stop'
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Rust toolchain not found. Add cargo to PATH and restart the shell.'
}

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root

Write-Host "0/2 Syncing global version from package.json..."
node (Join-Path $root 'scripts\sync-version.mjs')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "1/2 Building React frontend..."
npm run build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "2/2 Building Lyra (Release with embedded frontend assets)..."
Set-Location (Join-Path $root 'src-tauri')
cargo build --locked --release --features custom-protocol
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$srcExe = Join-Path $root 'src-tauri\target\release\lyra.exe'
$dstExe = Join-Path $root 'Lyra.exe'
Copy-Item -Force $srcExe $dstExe
$sizeMb = [math]::Round((Get-Item $dstExe).Length / 1MB, 2)
Write-Host "Build succeeded: $dstExe ($sizeMb MB)"
