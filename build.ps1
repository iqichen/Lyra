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
$sha256 = (Get-FileHash -Algorithm SHA256 $dstExe).Hash.ToLowerInvariant()
$pkgVersion = (Get-Content (Join-Path $root 'package.json') -Raw | ConvertFrom-Json).version
$manifest = [ordered]@{
    version   = $pkgVersion
    sha256    = $sha256
    url       = "https://github.com/iqichen/Lyra/releases/download/v$pkgVersion/Lyra.exe"
    mirrorUrl = "https://gh-proxy.com/https://github.com/iqichen/Lyra/releases/download/v$pkgVersion/Lyra.exe"
}
$docsDir = Join-Path $root 'docs'
if (Test-Path $docsDir) {
    $manifestPath = Join-Path $docsDir 'version.json'
    [System.IO.File]::WriteAllText($manifestPath, (($manifest | ConvertTo-Json -Depth 2) + "`n"), [System.Text.UTF8Encoding]::new($false))
    Write-Host "Updated update manifest: $manifestPath (v$pkgVersion, sha256=$sha256)"
}
Write-Host "Build succeeded: $dstExe ($sizeMb MB)"
