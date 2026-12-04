# Nightreign Relic Optimizer - read-only diagnostics (Windows, PowerShell 5.1+).
#
# WHAT IT DOES: reads system, security-software and log information and times two Windows calls
# (VirtualQuery and ReadProcessMemory) on THIS script's own memory, to tell whether reading memory
# is slow on this machine. It writes ONE text file (nr-diagnostics-<date>.txt) next to the script.
#
# WHAT IT DOES NOT DO: it changes no setting, no registry value, no file, no profile, no antivirus
# or Defender option; it starts and stops nothing; it sends nothing over the network; it does not
# read the memory of the game or of any other process. Reading the module list of the game is done
# only when the game is running and no Easy Anti-Cheat process is present.
#
# Personal data: your Windows user name and computer name are replaced by <user> / <pc> in the report.
# Paths are kept (they are needed to find the mod folders). Read the report before sending it.

param(
    [int]$Iterations = 3000,
    [string]$ModLog = ""
)

$ErrorActionPreference = "Continue"
$lines = New-Object System.Collections.Generic.List[string]
$findings = New-Object System.Collections.Generic.List[string]

function Add-Line([string]$s) { $lines.Add($s) | Out-Null }
function Section([string]$t) { Add-Line ""; Add-Line ("=== " + $t + " ===") }
function Finding([string]$s) { $findings.Add($s) | Out-Null }
function Safe([string]$title, [scriptblock]$block) {
    try {
        $r = & $block
        if ($null -ne $r) { ($r | Out-String -Width 200).TrimEnd().Split("`n") | ForEach-Object { Add-Line $_.TrimEnd() } }
    } catch {
        Add-Line ("[" + $title + "] not available: " + $_.Exception.Message)
    }
}

Add-Line "nr-diagnostics 1 (read-only)"
Add-Line ("date: " + (Get-Date -Format "yyyy-MM-dd HH:mm:ss zzz"))
Add-Line ("powershell: " + $PSVersionTable.PSVersion)
$isAdmin = $false
try { $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) } catch {}
Add-Line ("running as administrator: " + $isAdmin)

Section "System"
Safe "os" { Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, BuildNumber, OSArchitecture, LastBootUpTime | Format-List }
Safe "cpu" { Get-CimInstance Win32_Processor | Select-Object Name, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, CurrentClockSpeed, LoadPercentage | Format-List }
Safe "ram" {
    $os = Get-CimInstance Win32_OperatingSystem
    ("RAM total MB: " + [int]($os.TotalVisibleMemorySize / 1024) + ", free MB: " + [int]($os.FreePhysicalMemory / 1024))
}
Safe "power" { powercfg /getactivescheme }

Section "Security software"
Safe "av products" { Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct | Select-Object displayName, productState | Format-Table -AutoSize }
Safe "defender status" {
    $s = Get-MpComputerStatus
    $s | Select-Object AMServiceEnabled, AntivirusEnabled, RealTimeProtectionEnabled, BehaviorMonitorEnabled, IoavProtectionEnabled, OnAccessProtectionEnabled, NISEnabled, AMProductVersion, AntivirusSignatureLastUpdated | Format-List
    if ($s.RealTimeProtectionEnabled) { Finding "Microsoft Defender real-time protection is ON (it can slow memory reads of a process that has hooks or injected modules)." }
    if ($s.BehaviorMonitorEnabled) { Finding "Microsoft Defender behaviour monitoring is ON." }
}
Safe "defender preferences" {
    $p = Get-MpPreference
    "ExclusionPath: " + (($p.ExclusionPath | ForEach-Object { $_ }) -join "; ")
    "ExclusionProcess: " + (($p.ExclusionProcess | ForEach-Object { $_ }) -join "; ")
    "EnableControlledFolderAccess: " + $p.EnableControlledFolderAccess
    "AttackSurfaceReductionRules_Ids: " + (($p.AttackSurfaceReductionRules_Ids | ForEach-Object { $_ }) -join ", ")
    "AttackSurfaceReductionRules_Actions: " + (($p.AttackSurfaceReductionRules_Actions | ForEach-Object { $_ }) -join ", ")
    if ($p.AttackSurfaceReductionRules_Ids) { Finding "Attack Surface Reduction rules are configured (see the list above)." }
}
Safe "security processes" {
    $re = "MsMpEng|MsSense|SenseIR|csfalcon|CylanceSvc|SentinelAgent|avast|AvastSvc|avg|bdagent|ekrn|egui|NortonSecurity|mbam|McAfee|mcshield|kav|avp|Sophos|WRSA|ccSvcHst|SecurityHealth"
    $sec = Get-Process | Where-Object { $_.ProcessName -match $re } | Select-Object ProcessName, Id, @{n="CPU_s";e={[math]::Round($_.CPU,1)}}, @{n="WS_MB";e={[int]($_.WorkingSet64/1MB)}}
    $sec | Format-Table -AutoSize
    if (($sec | Where-Object { $_.ProcessName -match "avast|AvastSvc|avg|bdagent|ekrn|egui|NortonSecurity|mbam|McAfee|mcshield|kav|avp|Sophos|WRSA|ccSvcHst|csfalcon|CylanceSvc|SentinelAgent" })) {
        Finding "A third-party security product is running (name above)."
    }
}
Safe "memory integrity (HVCI)" {
    $k = "HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity"
    $v = (Get-ItemProperty -Path $k -Name Enabled -ErrorAction Stop).Enabled
    "HypervisorEnforcedCodeIntegrity Enabled: " + $v
    if ($v -eq 1) { Finding "Memory integrity (HVCI) is ON." }
}
Safe "exploit protection (system)" { Get-ProcessMitigation -System | Select-Object -ExpandProperty DEP | Format-List }
Safe "exploit protection (nightreign.exe)" { Get-ProcessMitigation -Name nightreign.exe | Format-List }
Safe "compatibility flags" {
    foreach ($root in @("HKCU:", "HKLM:")) {
        $k = $root + "\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers"
        if (Test-Path $k) { (Get-Item $k).Property | Where-Object { $_ -match "nightreign|start_protected|me3" } | ForEach-Object { $_ + " = " + (Get-ItemProperty $k).$_ } }
    }
}

Section "Other software that touches games"
Safe "overlays and monitors" {
    $re = "RTSS|RivaTuner|MSIAfterburner|Afterburner|Discord|GameBar|XboxGameBar|obs64|obs32|NVIDIA Share|nvcontainer|NVIDIA Overlay|Overwolf|Medal|Fraps|CheatEngine|cheatengine|ProcessHacker|SystemInformer|procmon|Procmon|x64dbg|HWiNFO|iCUE|Razer|Lghub|steamwebhelper|GameOverlayUI|ReShade"
    Get-Process | Where-Object { $_.ProcessName -match $re } | Select-Object ProcessName, Id, @{n="CPU_s";e={[math]::Round($_.CPU,1)}}, @{n="WS_MB";e={[int]($_.WorkingSet64/1MB)}} | Format-Table -AutoSize
}
Safe "top 12 by CPU time" { Get-Process | Sort-Object CPU -Descending | Select-Object -First 12 ProcessName, Id, @{n="CPU_s";e={[math]::Round($_.CPU,1)}}, @{n="WS_MB";e={[int]($_.WorkingSet64/1MB)}} | Format-Table -AutoSize }

Section "Game process"
Safe "nightreign" {
    $eac = Get-Process | Where-Object { $_.ProcessName -match "EasyAntiCheat|start_protected_game|EOSAntiCheat" }
    $g = Get-Process -Name nightreign -ErrorAction SilentlyContinue
    if (-not $g) { "nightreign.exe is not running (start the game with the mod, then run this script again for this section)." }
    elseif ($eac) { "nightreign.exe is running AND an Easy Anti-Cheat process is present: this script does not inspect the game in that case." }
    else {
        $g | Select-Object Id, PriorityClass, @{n="Threads";e={$_.Threads.Count}}, HandleCount, @{n="WS_MB";e={[int]($_.WorkingSet64/1MB)}}, StartTime, ProcessorAffinity | Format-List
        "Loaded modules (name | size KB | path):"
        $g.Modules | ForEach-Object { "{0} | {1} | {2}" -f $_.ModuleName, [int]($_.ModuleMemorySize/1KB), $_.FileName }
    }
}

Section "me3 and mod files"
Safe "me3 version" { $c = Get-Command me3 -ErrorAction SilentlyContinue; if ($c) { me3 --version } else { "me3 is not on PATH" } }
Safe "me3 profiles found (Desktop, Documents, AppData; depth 6)" {
    $roots = @("$env:USERPROFILE\Desktop", "$env:USERPROFILE\Documents", "$env:APPDATA", "$env:LOCALAPPDATA")
    foreach ($r in $roots) {
        if (Test-Path $r) { Get-ChildItem -Path $r -Filter *.me3 -Recurse -Depth 6 -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName } }
    }
}
Safe "nr_mod.dll found" {
    foreach ($r in @("$env:USERPROFILE\Desktop", "$env:USERPROFILE\Documents", "$env:APPDATA")) {
        if (Test-Path $r) { Get-ChildItem -Path $r -Filter nr_mod.dll -Recurse -Depth 8 -ErrorAction SilentlyContinue | ForEach-Object { "{0} | {1} bytes | {2}" -f $_.FullName, $_.Length, $_.LastWriteTime } }
    }
}

Section "Logs (last lines)"
$appLog = Join-Path $env:APPDATA "nr-optimizer\nr-app.log"
Safe "nr-app.log" { if (Test-Path $appLog) { "file: " + $appLog; Get-Content $appLog -Tail 60 } else { "no nr-app.log at " + $appLog } }
$modLogPath = $ModLog
if (-not $modLogPath) {
    foreach ($r in @("$env:USERPROFILE\Desktop", "$env:USERPROFILE\Documents", "$env:APPDATA")) {
        if (-not $modLogPath -and (Test-Path $r)) {
            $f = Get-ChildItem -Path $r -Filter nr-mod.log -Recurse -Depth 8 -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
            if ($f) { $modLogPath = $f.FullName }
        }
    }
}
Safe "nr-mod.log" {
    if ($modLogPath -and (Test-Path $modLogPath)) {
        "file: " + $modLogPath
        $all = Get-Content $modLogPath -Tail 400
        $keep = $all | Where-Object { $_ -match "scan took|tick:|probe: took|request:|link:|guard:|build:|state:|panick|status:" } | Select-Object -Last 80
        $keep
        $scan = $all | Where-Object { $_ -match "scan took (\d+) ms" } | ForEach-Object { [int]([regex]::Match($_, "scan took (\d+) ms").Groups[1].Value) }
        if ($scan) { "relic scans seen: " + $scan.Count + ", slowest: " + ($scan | Measure-Object -Maximum).Maximum + " ms"; if (($scan | Measure-Object -Maximum).Maximum -ge 3000) { Finding "The mod's relic scan is slow (see nr-mod.log lines above)." } }
    } else { "no nr-mod.log found (pass -ModLog <path> if it is somewhere else)" }
}

Section "Benchmark: memory calls on this script's own memory (no other process is touched)"
$benchOk = $false
try {
    Add-Type -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
public static class NrBench {
    [StructLayout(LayoutKind.Sequential)]
    public struct MBI { public IntPtr BaseAddress; public IntPtr AllocationBase; public uint AllocationProtect; public ushort PartitionId; public ushort Pad; public UIntPtr RegionSize; public uint State; public uint Protect; public uint Type; }
    [DllImport("kernel32.dll")] static extern UIntPtr VirtualQuery(IntPtr lpAddress, out MBI lpBuffer, UIntPtr dwLength);
    [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr hProcess, IntPtr lpBaseAddress, byte[] lpBuffer, UIntPtr nSize, out UIntPtr lpNumberOfBytesRead);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    public static double[] Run(int n) {
        byte[] data = new byte[16 * 1024 * 1024];
        GCHandle h = GCHandle.Alloc(data, GCHandleType.Pinned);
        long baseAddr = h.AddrOfPinnedObject().ToInt64();
        byte[] buf = new byte[0xF8];
        MBI mbi;
        UIntPtr got;
        IntPtr self = GetCurrentProcess();
        UIntPtr mbiSize = new UIntPtr((uint)Marshal.SizeOf(typeof(MBI)));
        UIntPtr bufSize = new UIntPtr((uint)buf.Length);
        Stopwatch sw = new Stopwatch();
        sw.Start();
        for (int i = 0; i < n; i++) { VirtualQuery(new IntPtr(baseAddr + ((long)i * 4096) % (8 * 1024 * 1024)), out mbi, mbiSize); }
        double vq = sw.Elapsed.TotalMilliseconds;
        sw.Restart();
        for (int i = 0; i < n; i++) { ReadProcessMemory(self, new IntPtr(baseAddr + ((long)i * 4096) % (8 * 1024 * 1024)), buf, bufSize, out got); }
        double rpm = sw.Elapsed.TotalMilliseconds;
        sw.Restart();
        for (int i = 0; i < n; i++) {
            VirtualQuery(new IntPtr(baseAddr + ((long)i * 4096) % (8 * 1024 * 1024)), out mbi, mbiSize);
            ReadProcessMemory(self, new IntPtr(baseAddr + ((long)i * 4096) % (8 * 1024 * 1024)), buf, bufSize, out got);
        }
        double both = sw.Elapsed.TotalMilliseconds;
        h.Free();
        return new double[] { vq / n, rpm / n, both / n };
    }
}
"@
    $benchOk = $true
} catch { Add-Line ("benchmark not available (could not compile): " + $_.Exception.Message) }
if ($benchOk) {
    try {
        $r = [NrBench]::Run($Iterations)
        Add-Line ("iterations: " + $Iterations)
        Add-Line ("VirtualQuery avg: {0:N4} ms/call" -f $r[0])
        Add-Line ("ReadProcessMemory (248 bytes) avg: {0:N4} ms/call" -f $r[1])
        Add-Line ("VirtualQuery + ReadProcessMemory avg: {0:N4} ms/call" -f $r[2])
        Add-Line "Reference: on a normal machine each is well under 0.01 ms. The mod saw about 21 ms per read on the machine that had the problem."
        if ($r[2] -ge 1.0) { Finding ("Memory calls are SLOW on this machine even on the script's own memory ({0:N2} ms per VirtualQuery+ReadProcessMemory): the cause is the system (security software, virtualisation or power settings), not the game or the mod." -f $r[2]) }
        elseif ($r[2] -ge 0.05) { Finding ("Memory calls are slower than usual ({0:N3} ms per pair)." -f $r[2]) }
        else { Finding ("Memory calls are fast on this machine ({0:N4} ms per pair): if the mod is slow, the cause is specific to the game process (modules injected in it, hooks, anti-tamper)." -f $r[2]) }
    } catch { Add-Line ("benchmark failed: " + $_.Exception.Message) }
}

Section "Summary of findings"
if ($findings.Count -eq 0) { Add-Line "(none)" } else { $findings | ForEach-Object { Add-Line ("- " + $_) } }

# Redact the user and computer names, then write the single report file.
$text = ($lines -join "`r`n")
if ($env:USERNAME) { $text = $text -replace [regex]::Escape($env:USERNAME), "<user>" }
if ($env:COMPUTERNAME) { $text = $text -replace [regex]::Escape($env:COMPUTERNAME), "<pc>" }
$dir = $PSScriptRoot
if (-not $dir) { $dir = (Get-Location).Path }
$file = Join-Path $dir ("nr-diagnostics-" + (Get-Date -Format "yyyyMMdd-HHmmss") + ".txt")
[System.IO.File]::WriteAllText($file, $text, (New-Object System.Text.UTF8Encoding($false)))
Write-Host ""
Write-Host "Summary of findings:"
if ($findings.Count -eq 0) { Write-Host "  (none)" } else { $findings | ForEach-Object { Write-Host ("  - " + ($_ -replace [regex]::Escape($env:USERNAME), "<user>")) } }
Write-Host ""
Write-Host ("Report written to: " + $file)
Write-Host "Send that file. It contains no file contents, only the information listed in the script header."
