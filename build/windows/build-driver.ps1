# Builds the unsigned x64 PortCls package from the pinned SysVAD sources.
param(
    [string] $WdkRoot = $env:WDKContentRoot,
    [string] $SdkRoot = $env:WindowsSdkDir,
    [string] $MsvcRoot = $env:VCToolsInstallDir,
    # Optional path to audio/sysvad in an extracted copy of the pinned revision.
    [string] $SysvadRoot
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$revision = '1fd430c78971c31b624b0773bbea825d8b480d55'
$kitVersion = '10.0.26100.0'
$kmdfVersion = [version]'1.31'
$driverName = 'CuttlefishVirtualAudio'
$portcls = Join-Path $repo 'driver/windows/portcls'

function Invoke-Tool([string] $tool, [string[]] $toolArguments) {
    & $tool @toolArguments
    if ($LASTEXITCODE -ne 0) {
        throw "$tool exited with code $LASTEXITCODE."
    }
}

function Require-File([string] $path, [string] $hint) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Missing $path. $hint"
    }
}

if (!$SdkRoot) { $SdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10' }
if (!$WdkRoot) { $WdkRoot = $SdkRoot }
if (!$MsvcRoot) { throw 'Pass -MsvcRoot with the VC/Tools/MSVC/<version> path, or run in a Visual Studio Developer PowerShell.' }
$SdkRoot = (Resolve-Path -LiteralPath $SdkRoot).Path
$WdkRoot = (Resolve-Path -LiteralPath $WdkRoot).Path
$MsvcRoot = (Resolve-Path -LiteralPath $MsvcRoot).Path

# WDK NuGet archives put the kit layout under c/.
$kernelHeader = "Include/$kitVersion/km/portcls.h"
$nugetContent = Join-Path $WdkRoot 'c'
if (Test-Path -LiteralPath (Join-Path $nugetContent $kernelHeader) -PathType Leaf) {
    $WdkRoot = $nugetContent
}
Require-File (Join-Path $WdkRoot $kernelHeader) 'Pass the extracted Microsoft.Windows.WDK.x64 NuGet package or WDK content root as -WdkRoot.'
Require-File (Join-Path $SdkRoot "Include/$kitVersion/shared/mmreg.h") 'Pass the Windows SDK 10.0.26100.0 root as -SdkRoot.'
$compilerBin = Join-Path $MsvcRoot 'bin/Hostx64/x64'
$compiler = Join-Path $compilerBin 'cl.exe'
$linker = Join-Path $compilerBin 'link.exe'
Require-File $compiler 'Pass a -MsvcRoot with the x64 C++ tools.'
Require-File $linker 'Pass a -MsvcRoot with the x64 C++ tools.'

$stampInf = Join-Path $WdkRoot "bin/$kitVersion/x64/stampinf.exe"
$infVerif = Join-Path $WdkRoot "tools/$kitVersion/x64/infverif.exe"
$inf2Cat = Join-Path $WdkRoot "bin/$kitVersion/x86/Inf2Cat.exe"
foreach ($tool in $stampInf, $infVerif, $inf2Cat) {
    Require-File $tool 'Check that -WdkRoot contains the WDK packaging tools.'
}

$patch = Join-Path $portcls 'sysvad.patch'
$template = Join-Path $portcls "$driverName.inx"
$overlay = @('driver.cpp', 'driver.hpp', 'protocol.hpp', 'ring.hpp')
foreach ($name in $overlay) { Require-File (Join-Path $portcls $name) 'Restore the Cuttlefish driver sources.' }
Require-File $patch 'Restore the Cuttlefish driver sources.'
Require-File $template 'Restore the Cuttlefish driver sources.'

$outputRoot = 'dist/driver/windows'
$buildId = [Guid]::NewGuid().ToString('N').Substring(0, 12)
$workRelative = "$outputRoot/.build/$buildId"
$work = Join-Path $repo $workRelative
$objects = Join-Path $work 'obj'
$package = Join-Path $work 'package'
New-Item -ItemType Directory -Path $work, $objects, $package | Out-Null
Write-Host "Build directory: $work"

if ($SysvadRoot) {
    $SysvadRoot = (Resolve-Path -LiteralPath $SysvadRoot).Path
} else {
    $archive = Join-Path $work 'sysvad.tar.gz'
    $archiveRoot = "Windows-driver-samples-$revision"
    $url = "https://codeload.github.com/microsoft/Windows-driver-samples/tar.gz/$revision"
    Invoke-Tool 'curl.exe' @('--fail', '--location', '--silent', '--show-error', '--output', $archive, $url)
    Invoke-Tool 'tar.exe' @('-xzf', $archive, '-C', $work, "$archiveRoot/LICENSE", "$archiveRoot/audio/sysvad")
    $SysvadRoot = Join-Path $work "$archiveRoot/audio/sysvad"
}
$license = Join-Path $SysvadRoot '../../LICENSE'
Require-File $license 'Use audio/sysvad from the complete pinned Windows-driver-samples archive.'
Require-File (Join-Path $SysvadRoot 'adapter.cpp') 'Use audio/sysvad from the pinned Windows-driver-samples archive.'

$staging = Join-Path $work 'sysvad'
Copy-Item -LiteralPath $SysvadRoot -Destination $staging -Recurse
# The upstream archive uses CRLF, and the patch uses LF.
Invoke-Tool 'git.exe' @('-C', $repo, 'apply', '--ignore-space-change', "--directory=$workRelative/sysvad", '--', $patch)
foreach ($name in $overlay) { Copy-Item -LiteralPath (Join-Path $portcls $name) -Destination $staging }

# The shared PortCls miniports are used by the two cuttlefish endpoints.
$sources = @(
    'adapter.cpp', 'basetopo.cpp', 'common.cpp', 'driver.cpp', 'hw.cpp', 'kshelper.cpp',
    'savedata.cpp', 'ToneGenerator.cpp', 'EndpointsCommon/AudioModuleHelper.cpp',
    'EndpointsCommon/MiniportAudioEngineNode.cpp', 'EndpointsCommon/MiniportStreamAudioEngineNode.cpp',
    'EndpointsCommon/mintopo.cpp', 'EndpointsCommon/minwavert.cpp', 'EndpointsCommon/minwavertstream.cpp',
    'EndpointsCommon/NewDelete.cpp'
)

$binary = Join-Path $package "$driverName.sys"
$includeBefore = $env:INCLUDE
$libBefore = $env:LIB
$env:INCLUDE = @(
    "$WdkRoot/Include/$kitVersion/km/crt", "$WdkRoot/Include/$kitVersion/km",
    "$WdkRoot/Include/$kitVersion/shared", "$WdkRoot/Include/wdf/kmdf/$kmdfVersion",
    "$SdkRoot/Include/$kitVersion/shared", "$SdkRoot/Include/$kitVersion/um", "$MsvcRoot/include"
) -join ';'
$env:LIB = "$WdkRoot/Lib/$kitVersion/km/x64;$WdkRoot/Lib/wdf/kmdf/x64/$kmdfVersion;$MsvcRoot/lib/x64"
Push-Location -LiteralPath $objects
try {
    # Upstream tables need the NI KS property declarations. The PE subsystem
    # and the KMDF runtime version are the downlevel build requirements.
    $compileFlags = @(
        '/nologo', '/c', '/MP', '/std:c++17', '/kernel', '/W4', '/WX', '/O2', '/GS', '/Zl', '/GR-',
        '/D_AMD64_', '/D_WIN32_WINNT=0x0A00', '/DWINVER=0x0A00', '/DNTDDI_VERSION=NTDDI_WIN10_NI',
        "/DKMDF_VERSION_MAJOR=$($kmdfVersion.Major)", "/DKMDF_VERSION_MINOR=$($kmdfVersion.Minor)",
        '/DUNICODE', '/D_UNICODE', '/DPC_IMPLEMENTATION', '/DDEBUG_LEVEL=DEBUGLVL_TERSE',
        '/D_USE_WAVERT_', '/D_USE_IPortClsRuntimePower', '/D_NEW_DELETE_OPERATORS_',
        '/external:W0', "/external:I$WdkRoot/Include/wdf/kmdf/$kmdfVersion",
        "/I$staging", "/I$staging/EndpointsCommon", "/I$staging/TabletAudioSample"
    )
    $sourcePaths = $sources | ForEach-Object { Join-Path $staging $_ }
    Invoke-Tool $compiler ($compileFlags + $sourcePaths)

    $linkFlags = @(
        '/nologo', '/kernel', '/driver', '/machine:x64', '/subsystem:native,10.00',
        '/entry:FxDriverEntry', '/nodefaultlib', '/release', "/out:$binary",
        'bufferoverflowfastfailk.lib', 'ntoskrnl.lib', 'hal.lib', 'wmilib.lib',
        'portcls.lib', 'stdunk.lib', 'libcntpr.lib', 'WdfLdr.lib', 'WdfDriverEntry.lib', 'wdmsec.lib'
    )
    $objectNames = $sources | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_) + '.obj' }
    Invoke-Tool $linker ($linkFlags + $objectNames)
} finally {
    Pop-Location
    $env:INCLUDE = $includeBefore
    $env:LIB = $libBefore
}

$inf = Join-Path $package "$driverName.inf"
$date = [DateTime]::UtcNow.ToString('MM/dd/yyyy', [Globalization.CultureInfo]::InvariantCulture)
Copy-Item -LiteralPath $template -Destination $inf
Invoke-Tool $stampInf @('-f', $inf, '-a', 'amd64', '-k', $kmdfVersion, '-c', "$driverName.cat", '-d', $date, '-v', '0.1.0.0')
Invoke-Tool $infVerif @('/u', $inf)
Invoke-Tool $inf2Cat @("/driver:$package", '/os:10_VB_X64,10_GE_X64')

$cat = Join-Path $package "$driverName.cat"
Require-File $cat 'Inf2Cat must produce the catalog referenced by the INF.'
$ready = Join-Path $work 'x64'
New-Item -ItemType Directory -Path $ready | Out-Null
foreach ($extension in 'sys', 'inf', 'cat') {
    $name = "$driverName.$extension"
    Copy-Item -LiteralPath (Join-Path $package $name) -Destination (Join-Path $ready $name)
}
Copy-Item -LiteralPath $license -Destination (Join-Path $ready 'LICENSE.sysvad.txt')

# Publish the verified files together and retain the previous package for rollback.
$output = Join-Path $repo "$outputRoot/x64"
$previous = Join-Path $work 'previous-x64'
$publishLock = [IO.File]::Open((Join-Path $repo "$outputRoot/.build/x64.lock"), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    if (Test-Path -LiteralPath $output) { [IO.Directory]::Move($output, $previous) }
    try {
        [IO.Directory]::Move($ready, $output)
    } catch {
        if (Test-Path -LiteralPath $previous) { [IO.Directory]::Move($previous, $output) }
        throw
    }
} finally {
    $publishLock.Dispose()
}
Get-ChildItem -LiteralPath $output -File | Select-Object -ExpandProperty FullName
