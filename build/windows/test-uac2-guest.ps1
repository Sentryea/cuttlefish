param(
    [Parameter(Mandatory)][ValidateSet('Audio','Before','After','Publishing')][string]$Phase,
    [string]$TestBinary,
    [ValidatePattern('^[a-zA-Z0-9_-]+$')][string]$Run = 'bindings',
    [switch]$Serial
)
$ErrorActionPreference = 'Stop'
if (!$TestBinary) { $TestBinary = Join-Path $PSScriptRoot 'cuttlefish-tests.exe' }
$hardware = Get-CimInstance Win32_ComputerSystem
if ($hardware.Name -ne 'CF-UAC2-QA' -or $hardware.Model -notlike 'Standard PC (Q35*') {
    throw 'Run only in the disposable CF-UAC2-QA guest.'
}
$root = (New-Item -ItemType Directory -Path "$env:LOCALAPPDATA\CuttlefishUAC2QA" -Force).FullName
$env:CUTTLEFISH_UAC2_QA_DIR = Join-Path $root $Run
$env:XDG_CONFIG_HOME = Join-Path $env:CUTTLEFISH_UAC2_QA_DIR 'prefs'
$env:CUTTLEFISH_UAC2_QA_PHASE = $Phase
$env:CUTTLEFISH_WINDOWS_BACKEND = 'uac2'
$boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime().Ticks
$stamp = Join-Path $env:CUTTLEFISH_UAC2_QA_DIR 'boot.txt'
$test = switch ($Phase) {
    'Audio' { 'windows_virtual_devices_crossed_wasapi_and_lifecycle' }
    'Publishing' { 'windows_uac2_shared_bus_page_lifecycle' }
    default { 'windows_uac2_reboot_binding' }
}
$tag = "$Run-$Phase-$(Get-Date -Format yyyyMMdd-HHmmss)"
$stdout = Join-Path $root "$tag.out"
$stderr = Join-Path $root "$tag.err"
$port = if ($Serial) { New-Object IO.Ports.SerialPort COM1,115200 }
function Emit([string]$line) {
    Write-Host $line
    if ($port) { $port.WriteLine($line) }
}
try {
    if ($port) { $port.Encoding = [Text.Encoding]::UTF8; $port.WriteTimeout = 10000; $port.Open() }
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $admin = ([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    Emit "BEGIN $tag user=$($identity.Name) elevated=$admin boot=$boot test=$test"
    $secure = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\SecureBoot\State').UEFISecureBootEnabled
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CuttlefishGuestPolicy {
    [StructLayout(LayoutKind.Sequential)]
    private struct CodeIntegrity { public uint Length, Flags; }
    [DllImport("ntdll.dll")]
    private static extern int NtQuerySystemInformation(int kind, ref CodeIntegrity value, int size, out int used);
    public static uint Read() {
        var value = new CodeIntegrity { Length = 8 };
        int used;
        var status = NtQuerySystemInformation(103, ref value, 8, out used);
        if (status != 0 || used != 8) throw new InvalidOperationException("Could not query kernel signing policy: " + status);
        return value.Flags;
    }
}
'@
    $integrity = [CuttlefishGuestPolicy]::Read()
    if ($secure -ne 1 -or ($integrity -band 3) -ne 1) { throw "Secure Boot and production kernel signatures required: secure=$secure integrity=$integrity" }
    $driver = @(Get-CimInstance Win32_PnPEntity -Filter "Service='usbip2_ude'")
    if ($driver.Count -ne 1 -or $driver[0].ConfigManagerErrorCode -ne 0) { throw 'The USB/IP controller must be running.' }
    if ($Phase -eq 'After' -and $boot -le [int64](Get-Content -LiteralPath $stamp)) {
        throw 'Restart the guest between Before and After.'
    }
    Emit "SecureBoot=True CodeIntegrity=0x$('{0:X}' -f $integrity) sha256=$((Get-FileHash -LiteralPath $TestBinary).Hash)"
    $proc = Start-Process -FilePath $TestBinary -ArgumentList $test,'--ignored','--nocapture','--test-threads=1' -PassThru -WindowStyle Hidden -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $null = $proc.Handle
    if (!$proc.WaitForExit(360000)) { $proc.Kill(); $proc.WaitForExit(); throw 'Guest test timed out.' }
    foreach ($file in $stdout,$stderr) {
        foreach ($line in (Get-Content -LiteralPath $file -Encoding UTF8)) { Emit $line }
    }
    if ($proc.ExitCode -ne 0 -or !(Select-String -LiteralPath $stdout -Pattern '^test result: ok\. 1 passed;' -Quiet)) {
        throw "Guest test failed (exit $($proc.ExitCode))."
    }
    if ($Phase -eq 'Before') { Set-Content -LiteralPath $stamp -Value $boot }
    Emit "PASS $tag"
} catch {
    Emit "FAIL $tag : $_"
    exit 1
} finally {
    if ($port) { $port.Dispose() }
}
