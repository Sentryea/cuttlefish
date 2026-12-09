# Build the native WebView2 desktop / CLI executable on Windows.
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    npm.cmd ci --prefix web --no-audit --no-fund
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    npm.cmd run build --prefix web
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $desktop = Join-Path $target 'release/cuttlefish.exe'
    $cli = Join-Path $target 'release/cuttlefish-cli.exe'
    cargo build --release --locked --no-default-features --features windows-cli
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    Copy-Item -LiteralPath $desktop -Destination $cli
    cargo build --release --locked --features windows-desktop
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $version = node build/release-version.mjs $cli
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    foreach ($binary in $desktop, $cli) {
        $productVersion = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
        if ($productVersion -cne $version) { throw "Expected Windows ProductVersion $version, got $productVersion in $binary" }
    }
    $output = New-Item -ItemType Directory -Force -Path "dist/$version/windows"
    foreach ($binary in $desktop, $cli) {
        Copy-Item -LiteralPath $binary -Destination $output.FullName -PassThru | Select-Object -ExpandProperty FullName
    }
} finally {
    Pop-Location
}
