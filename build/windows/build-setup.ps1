param([string]$DriverPackage, [string]$OutputDirectory, [switch]$RequireSignedDriver)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$version = node (Join-Path $repo 'build/release-version.mjs')
if ($LASTEXITCODE -or $version -notmatch '^\d+\.\d+\.\d{4}$') { throw 'Invalid product version.' }
$msvc = $env:VCToolsInstallDir
$programs = [Environment]::GetFolderPath('ProgramFilesX86')
if (!$msvc) {
    $vs = & (Join-Path $programs 'Microsoft Visual Studio/Installer/vswhere.exe') -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Install MSVC x64 build tools or run in an x64 Developer PowerShell.' }
    $toolsVersion = (Get-Content -LiteralPath (Join-Path $vs 'VC/Auxiliary/Build/Microsoft.VCToolsVersion.default.txt') -Raw).Trim()
    $msvc = Join-Path $vs "VC/Tools/MSVC/$toolsVersion"
}
if (!$DriverPackage) {
    $DriverPackage = Join-Path $repo 'dist/driver/windows/x64'
    if (!(Test-Path -LiteralPath $DriverPackage) -and !$RequireSignedDriver) {
        & (Join-Path $PSScriptRoot 'build-driver.ps1') -MsvcRoot $msvc
    }
}
if (!$OutputDirectory) { $OutputDirectory = Join-Path $repo 'dist/driver/windows/installer-x64' }
$OutputDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$files = @('CuttlefishVirtualAudio.inf','CuttlefishVirtualAudio.sys','CuttlefishVirtualAudio.cat','LICENSE.sysvad.txt')
foreach ($file in $files[0..2]) {
    if (!(Test-Path -LiteralPath (Join-Path $DriverPackage $file) -PathType Leaf)) {
        throw "Missing $file. Build the PortCls package with build-driver.ps1 or pass -DriverPackage with the finalized x64 package."
    }
}
$work = New-Item -ItemType Directory -Path (Join-Path $repo ("target/driver-setup/" + [guid]::NewGuid().ToString('N')))
foreach ($file in $files[0..2]) { Copy-Item -LiteralPath (Join-Path $DriverPackage $file) -Destination $work.FullName }
$license = Join-Path $DriverPackage $files[3]
if (!(Test-Path -LiteralPath $license -PathType Leaf)) { $license = Join-Path $repo 'dist/driver/windows/x64/LICENSE.sysvad.txt' }
Copy-Item -LiteralPath $license -Destination (Join-Path $work.FullName $files[3])
$sdk = if ($env:WindowsSdkDir) { $env:WindowsSdkDir } else { Join-Path $programs 'Windows Kits/10' }
$kit = if ($env:WindowsSDKVersion) { $env:WindowsSDKVersion.TrimEnd('\') } else { '10.0.26100.0' }
$bin = Join-Path $sdk "bin/$kit/x64"
$oldInclude, $oldLib, $oldPath = $env:INCLUDE, $env:LIB, $env:Path
Push-Location $work.FullName
try {
    $env:Path = "$bin;$msvc/bin/Hostx64/x64;$oldPath"
    $env:INCLUDE = "$msvc/include;$sdk/Include/$kit/um;$sdk/Include/$kit/shared;$sdk/Include/$kit/ucrt"
    $env:LIB = "$msvc/lib/x64;$sdk/Lib/$kit/um/x64;$sdk/Lib/$kit/ucrt/x64"
    if ($RequireSignedDriver) {
        foreach ($file in $files[0..1]) {
            & "$bin/signtool.exe" verify /kp /c $files[2] $file
            if ($LASTEXITCODE) { throw "Kernel policy catalog verification failed for $file." }
        }
    } elseif ((Get-AuthenticodeSignature -LiteralPath $files[2]).Status -ne 'Valid') {
        Write-Warning 'Development package: installation stays unavailable unless the target trusts a signed catalog for these exact driver bytes.'
    }
    $numbers = (($version.Split('.') | ForEach-Object { [int]$_ }) + @(0)) -join ','
    @"
LANGUAGE 9, 1
101 RCDATA "CuttlefishVirtualAudio.inf"
102 RCDATA "CuttlefishVirtualAudio.sys"
103 RCDATA "CuttlefishVirtualAudio.cat"
1 VERSIONINFO
FILEVERSION $numbers
PRODUCTVERSION $numbers
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "CompanyName", "cuttlefish"
   VALUE "FileDescription", "cuttlefish Virtual Audio Driver Setup"
   VALUE "FileVersion", "$version"
   VALUE "OriginalFilename", "CuttlefishDriverSetup.exe"
   VALUE "ProductName", "cuttlefish Virtual Audio"
   VALUE "ProductVersion", "$version"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
"@ | Set-Content -LiteralPath setup.rc -Encoding ASCII
    & "$bin/rc.exe" /nologo setup.rc
    if ($LASTEXITCODE) { throw 'Could not embed the native driver payload.' }
    & "$msvc/bin/Hostx64/x64/cl.exe" /nologo /O2 /MT /EHsc /std:c++17 /W4 /utf-8 /D_WIN32_WINNT=0x0A00 (Join-Path $repo 'driver/windows/setup/setup.cpp') setup.res /link /out:CuttlefishDriverSetup.exe /subsystem:windows /manifest:embed /dependentloadflag:0x800 setupapi.lib newdev.lib user32.lib shell32.lib ole32.lib wintrust.lib crypt32.lib uuid.lib advapi32.lib
    if ($LASTEXITCODE) { throw 'Could not link the x64 setup executable.' }
    if ((Get-Item -LiteralPath CuttlefishDriverSetup.exe).VersionInfo.ProductVersion -cne $version) { throw 'Driver installer version mismatch.' }
    if ($env:CUTTLEFISH_SETUP_SIGNING_THUMBPRINT) {
        if ($env:CUTTLEFISH_SETUP_SIGNING_THUMBPRINT -notmatch '^[0-9a-fA-F]{40}$') { throw 'Invalid setup certificate thumbprint.' }
        $timestamp = if ($env:CUTTLEFISH_TIMESTAMP_URL) { @('/tr', $env:CUTTLEFISH_TIMESTAMP_URL, '/td', 'SHA256') } else { @() }
        & "$bin/signtool.exe" sign /fd SHA256 /sha1 $env:CUTTLEFISH_SETUP_SIGNING_THUMBPRINT @timestamp CuttlefishDriverSetup.exe
        if ($LASTEXITCODE) { throw 'Could not sign the driver installer.' }
        & "$bin/signtool.exe" verify /pa CuttlefishDriverSetup.exe
        if ($LASTEXITCODE) { throw 'Invalid driver installer signature.' }
    }
    $null = New-Item -ItemType Directory -Force -Path $OutputDirectory
    foreach ($file in @('CuttlefishDriverSetup.exe') + $files) {
        Copy-Item -LiteralPath $file -Destination $OutputDirectory
    }
} finally {
    Pop-Location
    $env:INCLUDE, $env:LIB, $env:Path = $oldInclude, $oldLib, $oldPath
}
