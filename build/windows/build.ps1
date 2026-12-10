# Package the Windows desktop and CLI with either PortCls or the UAC2 preview.
[CmdletBinding(DefaultParameterSetName = 'PortCls', PositionalBinding = $false)]
param(
    [Parameter(ParameterSetName = 'PortCls', Position = 0)][string]$DriverPackage,
    [Parameter(ParameterSetName = 'PortCls')][switch]$RequireSignedDriver,
    [Parameter(ParameterSetName = 'Uac2', Mandatory)][string]$Uac2Installer,
    [Alias('PreviewOutputDirectory')][string]$OutputDirectory,
    [switch]$WithAsio
)
$ErrorActionPreference = 'Stop'
$preview = $PSCmdlet.ParameterSetName -eq 'Uac2'
if ($WithAsio) {
    if ([string]::IsNullOrWhiteSpace($env:CPAL_ASIO_DIR)) {
        throw 'Set CPAL_ASIO_DIR to the extracted ASIOSDK directory before building with -WithAsio.'
    }
    $asioLicense = Get-Item -LiteralPath (Join-Path $env:CPAL_ASIO_DIR 'LICENSE.txt')
    if ($asioLicense -isnot [IO.FileInfo]) { throw 'The ASIO SDK LICENSE.txt must be a file.' }
}
if ($preview) {
    $installer = Get-Item -LiteralPath $Uac2Installer
    if ($installer -isnot [IO.FileInfo]) { throw '-Uac2Installer must name the original x64 installer file.' }
}
$previousSetup = $env:CUTTLEFISH_WINDOWS_SETUP
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    if ($preview) {
        $hash = (Get-FileHash -LiteralPath $installer.FullName -Algorithm SHA256).Hash
        if ($hash -ne '38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a') {
            throw "USBip x64 installer SHA256 mismatch: $hash"
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $installer.FullName
        if ($signature.Status -ne 'Valid') { throw "USBip installer Authenticode status: $($signature.Status)" }
        if ($installer.VersionInfo.FileVersionRaw -ne [version]'0.9.8.1') { throw 'Expected USBip installer version 0.9.8.1.' }
        $env:CUTTLEFISH_WINDOWS_SETUP = $null
    }
    $version = node build/release-version.mjs
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $flavor = if ($preview) { 'windows-uac2-preview' } else { 'windows' }
    $outputPath = if ($OutputDirectory) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory) } else { "dist/$version/$flavor" }
    $assemblyPath = if ($preview) { "$outputPath.partial" } else { $outputPath }
    if ($preview -and ((Test-Path -LiteralPath $outputPath) -or (Test-Path -LiteralPath $assemblyPath))) {
        throw "Move the existing preview or partial assembly at $outputPath or $assemblyPath aside before rebuilding."
    }

    npm.cmd ci --prefix web --no-audit --no-fund
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    npm.cmd run build --prefix web
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $desktop = Join-Path $target 'release/cuttlefish.exe'
    $cli = Join-Path $target 'release/cuttlefish-cli.exe'
    if (!$preview) {
        $driverOutput = Join-Path (Get-Location) "target/driver-setup/release-$([guid]::NewGuid().ToString('N'))"
        & (Join-Path $PSScriptRoot 'build-setup.ps1') -DriverPackage $DriverPackage -OutputDirectory $driverOutput -RequireSignedDriver:$RequireSignedDriver
        $env:CUTTLEFISH_WINDOWS_SETUP = Join-Path $driverOutput 'CuttlefishDriverSetup.exe'
    }
    $audioFeatures = @('windows-legacy-io')
    if ($preview) { $audioFeatures += 'windows-uac2-preview' }
    if ($WithAsio) { $audioFeatures += 'windows-asio' }
    cargo build --release --locked --no-default-features --features ((@('windows-cli') + $audioFeatures) -join ',')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    Copy-Item -LiteralPath $desktop -Destination $cli
    cargo build --release --locked --features ((@('windows-desktop') + $audioFeatures) -join ',')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $version = node build/release-version.mjs $cli
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    foreach ($binary in $desktop, $cli) {
        $productVersion = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
        if ($productVersion -cne $version) { throw "Expected Windows ProductVersion $version, got $productVersion in $binary" }
    }
    $output = New-Item -ItemType Directory -Path $assemblyPath -Force:(!$preview)
    foreach ($binary in $desktop, $cli) {
        $copy = Copy-Item -LiteralPath $binary -Destination $output.FullName -PassThru
        if (!$preview) { $copy.FullName }
    }
    Copy-Item -LiteralPath 'native/windows/uac2/LICENSE-Virtual-Cables.txt' -Destination $output.FullName
    Copy-Item -LiteralPath 'native/windows/LICENSE-PortAudio.txt' -Destination $output.FullName
    if ($WithAsio) {
        Copy-Item -LiteralPath $asioLicense.FullName -Destination (Join-Path $output.FullName 'LICENSE-ASIO-SDK.txt')
    }
    $driver = New-Item -ItemType Directory -Force -Path (Join-Path $output.FullName 'Driver')
    if ($preview) {
        $payload = Copy-Item -LiteralPath $installer.FullName -Destination (Join-Path $driver.FullName 'USBip-0.9.8.1-x64.exe') -PassThru
        if ((Get-FileHash -LiteralPath $payload.FullName -Algorithm SHA256).Hash -ne $hash) {
            throw 'The copied USBip installer differs from the validated input; preview not published.'
        }
        Copy-Item -LiteralPath 'native/windows/uac2/LICENSE-usbip-win2.txt', 'native/windows/uac2/UAC2-PREVIEW.md' -Destination $output.FullName
        Rename-Item -LiteralPath $output.FullName -NewName (Split-Path -Leaf $outputPath) -PassThru | Select-Object -ExpandProperty FullName
        return
    }
    $driverFiles = Get-ChildItem -LiteralPath $driverOutput -File
    $driverFiles | Copy-Item -Destination $driver.FullName
    $archive = Join-Path $driverOutput "cuttlefish-virtual-audio-$version-x64.zip"
    Compress-Archive -LiteralPath $driverFiles.FullName -DestinationPath $archive
    Copy-Item -LiteralPath $archive -Destination $output.FullName -PassThru | Select-Object -ExpandProperty FullName
} finally {
    $env:CUTTLEFISH_WINDOWS_SETUP = $previousSetup
    Pop-Location
}
