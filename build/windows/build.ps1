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
# Only replace generated packages, including for an explicit QA directory.
# Reject links and unrelated user files before moving anything aside.
function Assert-PackageDirectory([string]$Path) {
    $folder = Get-Item -LiteralPath $Path -Force
    if (!$folder.PSIsContainer -or ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Not a regular package directory: $Path"
    }
    foreach ($item in Get-ChildItem -LiteralPath $Path -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link: $($item.FullName)" }
        if ($item.PSIsContainer -and $item.Name -eq 'Driver') {
            foreach ($file in Get-ChildItem -LiteralPath $item.FullName -Force) {
                if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    $file.Name -notmatch '^(USBip-0\.9\.8\.1-x64\.exe|CuttlefishDriverSetup\.exe|CuttlefishVirtualAudio\.(cat|sys|inf)|LICENSE\.sysvad\.txt)$') {
                    throw "Unexpected driver file: $($file.FullName)"
                }
            }
        } elseif ($item.PSIsContainer -and $item.Name -eq 'sidecar') {
            foreach ($entry in Get-ChildItem -LiteralPath $item.FullName -Recurse -Force) {
                if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                    throw "Unexpected link in sidecar: $($entry.FullName)"
                }
                if (!$entry.PSIsContainer -and $entry.Name -notmatch '^(rvc_sidecar\.py|requirements\.txt|README\.md)$') {
                    throw "Unexpected sidecar file: $($entry.FullName)"
                }
            }
        } elseif ($item.PSIsContainer -or $item.Name -notmatch '^(build-manifest\.json|cuttlefish(-cli)?\.exe|LICENSE-(Virtual-Cables|PortAudio|ASIO-SDK|usbip-win2)\.txt|UAC2-PREVIEW\.md|cuttlefish-virtual-audio-\d+\.\d+\.\d{4}-x64\.zip)$') {
            throw "Unexpected file in package directory: $($item.FullName)"
        }
    }
}

# Source archives can be packaged without Git. Never report them as clean.
function Get-BuildSource {
    $unknown = [ordered]@{ commit = $null; dirty = $null }
    if (!(Get-Command git -CommandType Application -ErrorAction SilentlyContinue)) { return $unknown }
    try {
        $prefix = git rev-parse --show-prefix 2>$null
        if ($LASTEXITCODE -or $prefix) { return $unknown }
        $commit = git rev-parse --verify HEAD 2>$null
        if ($LASTEXITCODE) { return $unknown }
        $changes = git --no-optional-locks status --porcelain=v1 --untracked-files=normal 2>$null
        if ($LASTEXITCODE) { return $unknown }
        return [ordered]@{ commit = $commit; dirty = [bool]$changes }
    } catch { return $unknown }
}

$previousSetup = $env:CUTTLEFISH_WINDOWS_SETUP
$stage = $null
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
    # Both backends share a fixed destination. Validate the staged package
    # before swapping directories, including when switching backends.
    $destination = if ($OutputDirectory) { $OutputDirectory } else { "dist/$version/windows" }
    $outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($destination).TrimEnd('\', '/')
    $parent = Split-Path -Parent $outputPath
    if (!$parent -or !$outputPath -or $outputPath -eq (Get-Location).Path) { throw 'Choose a dedicated package directory.' }

    $source = Get-BuildSource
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
    $cliFeatures = @('windows-cli') + $audioFeatures
    $desktopFeatures = @('windows-desktop') + $audioFeatures
    cargo build --release --locked --no-default-features --features ($cliFeatures -join ',')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    Copy-Item -LiteralPath $desktop -Destination $cli
    cargo build --release --locked --features ($desktopFeatures -join ',')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $version = node build/release-version.mjs $cli
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    foreach ($binary in $desktop, $cli) {
        $productVersion = (Get-Item -LiteralPath $binary).VersionInfo.ProductVersion
        if ($productVersion -cne $version) { throw "Expected Windows ProductVersion $version, got $productVersion in $binary" }
    }
    $null = [IO.Directory]::CreateDirectory($parent)
    $token = [guid]::NewGuid().ToString('N')
    $stage = New-Item -ItemType Directory -Path (Join-Path $parent ".cf-stage-$token")
    $output = $stage
    foreach ($binary in $desktop, $cli) {
        $copy = Copy-Item -LiteralPath $binary -Destination $output.FullName -PassThru
        if ((Get-FileHash -LiteralPath $copy.FullName).Hash -ne (Get-FileHash -LiteralPath $binary).Hash) {
            throw "Staged binary differs from $binary"
        }
    }
    Copy-Item -LiteralPath 'native/windows/uac2/LICENSE-Virtual-Cables.txt' -Destination $output.FullName
    Copy-Item -LiteralPath 'native/windows/LICENSE-PortAudio.txt' -Destination $output.FullName
    $sidecarRvc = New-Item -ItemType Directory -Force -Path (Join-Path $output.FullName 'sidecar/rvc')
    Copy-Item -LiteralPath 'sidecar/rvc/rvc_sidecar.py', 'sidecar/rvc/requirements.txt', 'sidecar/rvc/README.md' -Destination $sidecarRvc.FullName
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
    } else {
        $driverFiles = Get-ChildItem -LiteralPath $driverOutput -File
        $driverFiles | Copy-Item -Destination $driver.FullName
        $archive = Join-Path $driverOutput "cuttlefish-virtual-audio-$version-x64.zip"
        Compress-Archive -LiteralPath $driverFiles.FullName -DestinationPath $archive
        Copy-Item -LiteralPath $archive -Destination $output.FullName
    }
    Assert-PackageDirectory $output.FullName
    $after = Get-BuildSource
    if ($source.commit -ne $after.commit -or $source.dirty -ne $after.dirty) {
        throw 'Source commit or dirty status changed during the build. Retry with a stable checkout.'
    }
    $hashes = [ordered]@{}
    foreach ($file in Get-ChildItem -LiteralPath $output.FullName -File -Recurse | Sort-Object FullName) {
        $relative = $file.FullName.Substring($output.FullName.Length + 1).Replace('\', '/')
        $hashes[$relative] = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $checks = @('release-version', 'cli-version', 'desktop-and-cli-product-version', 'desktop-and-cli-copy-sha256')
    if ($preview) { $checks += 'usbip-sha256-authenticode-version-and-copy' }
    $manifest = [ordered]@{
        schemaVersion = 1
        productVersion = $version
        source = $source
        backend = if ($preview) { 'uac2-preview' } else { 'portcls' }
        cargo = [ordered]@{
            profile = 'release'
            locked = $true
            desktop = [ordered]@{ defaultFeatures = $true; features = $desktopFeatures }
            cli = [ordered]@{ defaultFeatures = $false; features = $cliFeatures }
        }
        sha256 = $hashes
        packagingChecks = $checks
    }
    $json = $manifest | ConvertTo-Json -Depth 6
    [IO.File]::WriteAllText((Join-Path $output.FullName 'build-manifest.json'), $json, [Text.UTF8Encoding]::new($false))
    $backupPath = Join-Path $parent ".cf-previous-$token"
    $hadPrevious = Test-Path -LiteralPath $outputPath
    if ($hadPrevious) {
        Assert-PackageDirectory $outputPath
        foreach ($exe in Get-ChildItem -LiteralPath $outputPath -Recurse -File -Filter '*.exe') {
            # A running image cannot be opened exclusively for writing.
            $handle = [IO.File]::Open($exe.FullName, 'Open', 'Write', 'None')
            $handle.Dispose()
        }
        [IO.Directory]::Move($outputPath, $backupPath)
    }
    try {
        [IO.Directory]::Move($output.FullName, $outputPath)
        $stage = $null
    } catch {
        if ($hadPrevious) { [IO.Directory]::Move($backupPath, $outputPath) }
        throw
    }
    if ($hadPrevious) {
        Assert-PackageDirectory $backupPath
        Remove-Item -LiteralPath $backupPath -Recurse -Force
    }
    if ($preview) { $outputPath } else {
        Join-Path $outputPath 'cuttlefish.exe'
        Join-Path $outputPath 'cuttlefish-cli.exe'
        Join-Path $outputPath (Split-Path -Leaf $archive)
    }
} finally {
    if ($stage -and (Test-Path -LiteralPath $stage.FullName)) {
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force -ErrorAction SilentlyContinue
    }
    $env:CUTTLEFISH_WINDOWS_SETUP = $previousSetup
    Pop-Location
}
