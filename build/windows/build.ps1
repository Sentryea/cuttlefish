# Build the native WebView2 desktop / CLI executable on Windows.
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    npm.cmd ci --prefix web --no-audit --no-fund
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    npm.cmd run build --prefix web
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo build --release --locked --features bundled-ui
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $binary = Join-Path $target 'release/cuttlefish.exe'
    $version = node build/release-version.mjs $binary
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $productVersion = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
    if ($productVersion -cne $version) { throw "Expected Windows ProductVersion $version, got $productVersion" }
    $output = New-Item -ItemType Directory -Force -Path "dist/$version/windows"
    Copy-Item -LiteralPath $binary -Destination $output.FullName
    Write-Output (Join-Path $output.FullName 'cuttlefish.exe')
} finally {
    Pop-Location
}
