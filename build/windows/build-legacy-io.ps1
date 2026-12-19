[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$Archive = $env:CUTTLEFISH_PORTAUDIO_ARCHIVE
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
# PowerShell 7 parents can leak their module paths into Windows PowerShell 5.1, which then cannot autoload Get-FileHash.
$env:PSModulePath = "$PSHOME\Modules;$env:PSModulePath"
Import-Module Microsoft.PowerShell.Utility -ErrorAction Stop

$sha256 = '5AF29BA58BBDBB7BBCEFAAECC77EC8FC413F0DB6F4C4E286C40C3E1B83174FA0'
$output = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName
if (!$Archive) {
    $Archive = Join-Path $output 'portaudio-v19.7.0.tar.gz'
    if (!(Test-Path -LiteralPath $Archive -PathType Leaf) -or (Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -cne $sha256) {
        Invoke-WebRequest -UseBasicParsing -Uri 'https://codeload.github.com/PortAudio/portaudio/tar.gz/refs/tags/v19.7.0' -OutFile $Archive
    }
}
if ((Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash -cne $sha256) {
    throw "PortAudio v19.7.0 source archive SHA-256 mismatch: $Archive"
}

& tar.exe -xzf $Archive -C $output
if ($LASTEXITCODE) { throw "Could not extract PortAudio v19.7.0 (tar exit $LASTEXITCODE)." }

$ksPath = Join-Path $output 'portaudio-19.7.0/src/hostapi/wdmks/pa_win_wdmks.c'
$ks = [IO.File]::ReadAllText($ksPath).Replace("`r`n", "`n")
$ks = $ks.Replace('LoadLibrary(TEXT("ksuser.dll"))', 'LoadLibraryExW(L"ksuser.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32)')
$ks = $ks.Replace('LoadLibrary(TEXT("avrt.dll"))', 'LoadLibraryExW(L"avrt.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32)')
$ks = $ks.Replace('    result = PinSetFormat(pin,wfex);', @'
    if (pin->handle != NULL) {
        *error = paDeviceUnavailable;
        return NULL;
    }
    result = PinSetFormat(pin,wfex);
'@)
$ks = $ks.Replace(@'
        /* Wait for the stream to really exit */
        WaitForSingleObject(stream->streamThread, 200);
        CloseHandle(stream->streamThread);
        stream->streamThread = 0;
'@.Replace("`r`n", "`n"), '')
$ks += "`n" + @'
typedef struct CuttlefishPaKsIdentity {
    const wchar_t *filterPath;
    const wchar_t *topologyPath;
    unsigned long pin;
    int endpointPin;
    unsigned long muxNode;
    unsigned long muxPin;
    DWORD deviceNode;
} CuttlefishPaKsIdentity;

PaError CuttlefishPaKsIdentify(PaHostApiIndex localIndex, CuttlefishPaKsIdentity *identity)
{
    PaUtilHostApiRepresentation *host;
    PaError result = PaUtil_GetHostApiRepresentation(&host, paWDMKS);
    PaWinWdmDeviceInfo *device;
    if (result != paNoError)
        return result;
    if (localIndex < 0 || localIndex >= host->info.deviceCount)
        return paInvalidDevice;
    device = (PaWinWdmDeviceInfo *)host->deviceInfos[localIndex];
    identity->filterPath = device->filter->devInfo.filterPath;
    identity->topologyPath = device->filter->devInfo.topologyPath;
    identity->pin = device->pin;
    identity->endpointPin = device->endpointPinId;
    identity->muxNode = (unsigned long)-1;
    identity->muxPin = (unsigned long)-1;
    identity->deviceNode = device->filter->deviceNode;
    if (device->muxPosition >= 0) {
        PaWinWdmMuxedInput *input = device->filter->pins[device->pin]->inputs[device->muxPosition];
        identity->muxNode = input->muxNodeId;
        identity->muxPin = input->muxPinId;
    }
    return paNoError;
}

PaError CuttlefishPaKsQuiesce(PaStream *raw)
{
    PaWinWdmStream *stream = (PaWinWdmStream *)raw;
    if (stream->streamThread != NULL) {
        stream->streamAbort = 1;
        SetEvent(stream->eventAbort);
        if (WaitForSingleObject(stream->streamThread, 10000) != WAIT_OBJECT_0)
            return paTimedOut;
        CloseHandle(stream->streamThread);
        stream->streamThread = NULL;
    }
    stream->streamStarted = 0;
    stream->streamActive = 0;
    return paNoError;
}
'@
[IO.File]::WriteAllText($ksPath, $ks)

$mmePath = Join-Path $output 'portaudio-19.7.0/src/hostapi/wmme/pa_win_wmme.c'
$mme = [IO.File]::ReadAllText($mmePath) + "`n" + @'
PaError CuttlefishPaMmeDeviceId(PaHostApiIndex localIndex, UINT *id)
{
    PaUtilHostApiRepresentation *host;
    PaError result = PaUtil_GetHostApiRepresentation(&host, paMME);
    if (result != paNoError)
        return result;
    if (localIndex < 0 || localIndex >= host->info.deviceCount)
        return paInvalidDevice;
    *id = LocalDeviceIndexToWinMmeDeviceId((PaWinMmeHostApiRepresentation *)host, localIndex);
    return paNoError;
}

PaError CuttlefishPaMmeQuiesce(PaStream *raw)
{
    PaWinMmeStream *stream = (PaWinMmeStream *)raw;
    if (stream->processingThread != NULL) {
        stream->abortProcessing = 1;
        SetEvent(stream->abortEvent);
        if (WaitForSingleObject(stream->processingThread, 10000) != WAIT_OBJECT_0)
            return paTimedOut;
        CloseHandle(stream->processingThread);
        stream->processingThread = NULL;
    }
    return AbortStream(raw);
}
'@
[IO.File]::WriteAllText($mmePath, $mme)

$frontPath = Join-Path $output 'portaudio-19.7.0/src/common/pa_front.c'
$front = [IO.File]::ReadAllText($frontPath)
$front = $front.Replace('static char lastHostErrorText_', 'static __declspec(thread) char lastHostErrorText_')
$front = $front.Replace('static PaHostErrorInfo lastHostErrorInfo_ = { (PaHostApiTypeId)-1, 0, lastHostErrorText_ };',
    'static __declspec(thread) PaHostErrorInfo lastHostErrorInfo_ = { (PaHostApiTypeId)-1, 0, NULL };')
$front = $front.Replace('    return &lastHostErrorInfo_;', "    lastHostErrorInfo_.errorText = lastHostErrorText_;`n    return &lastHostErrorInfo_;")
[IO.File]::WriteAllText($frontPath, $front)
