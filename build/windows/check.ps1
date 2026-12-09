# Run Windows engine, media and native plugin regressions. Hardware checks are opt-in.
param(
    [switch]$Devices,
    [switch]$DriverPackage,
    [string]$Loopback,
    [string]$ProcessIsolation,
    [switch]$VirtualDevices
)
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this script on Windows with the MSVC Rust toolchain.' }
if ($ProcessIsolation -and [Environment]::OSVersion.Version.Build -lt 20348) {
    throw 'Process loopback requires Windows build 20348 or later.'
}
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    # Media regressions otherwise skip external-codec cases when these tools are missing.
    Get-Command cargo, ffmpeg, ffprobe -ErrorAction Stop | Out-Null
    cargo test --locked --manifest-path native/windows/uac2/Cargo.toml
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo test --locked
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo build --locked --no-default-features
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo test --locked --manifest-path src/plugins/hosted/Cargo.toml --test native
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo test --locked --manifest-path native/tests/vst3/Cargo.toml --test native
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    if ($DriverPackage) {
        & (Join-Path $PSScriptRoot 'build-driver.ps1')
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
        $driverOutput = Join-Path (Get-Location) 'dist/driver/windows/x64'
        foreach ($file in 'CuttlefishVirtualAudio.sys', 'CuttlefishVirtualAudio.inf', 'CuttlefishVirtualAudio.cat') {
            if (-not (Test-Path -LiteralPath (Join-Path $driverOutput $file) -PathType Leaf)) {
                throw "Driver package is missing $file."
            }
        }
    }
    if ($Devices) {
        cargo test --locked --no-default-features --bin cuttlefish windows_wasapi_read_only_smoke -- --ignored --nocapture
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    }
    if ($VirtualDevices) {
        cargo test --locked --release --no-default-features --bin cuttlefish windows_virtual_devices_crossed_wasapi_and_lifecycle -- --ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    }
    if ($Loopback) {
        cargo run --locked --no-default-features --example windows_probe -- --render-loopback $Loopback
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    }
    if ($ProcessIsolation) {
        $previousEndpoint = $env:CUTTLEFISH_TEST_RENDER_ENDPOINT
        try {
            $env:CUTTLEFISH_TEST_RENDER_ENDPOINT = $ProcessIsolation
            cargo test --locked --no-default-features --bin cuttlefish windows_endpoint_process_isolation -- --ignored --nocapture
            if ($LASTEXITCODE) { exit $LASTEXITCODE }
        } finally {
            $env:CUTTLEFISH_TEST_RENDER_ENDPOINT = $previousEndpoint
        }
    }
} finally {
    Pop-Location
}
