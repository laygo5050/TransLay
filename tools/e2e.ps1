# End-to-end test for TransLay.
# This script shows the capture overlay, moves the mouse, and OVERWRITES the clipboard.
# Do not use the computer while it runs.
param([string]$Exe = "target\release\translay.exe")
$ErrorActionPreference = "Stop"
if ([System.Threading.Thread]::CurrentThread.ApartmentState -ne "STA") {
    Write-Output "FAIL not STA; run with powershell -STA -File tools\e2e.ps1"
    Write-Output "SUMMARY pass=0 fail=1"
    exit 1
}
$root = Split-Path -Parent $PSScriptRoot
if (-not [System.IO.Path]::IsPathRooted($Exe)) {
    $Exe = Join-Path $root $Exe
}

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class In {
    [StructLayout(LayoutKind.Sequential)] public struct MI { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort vk, scan; public uint flags, time; public IntPtr extra; public int pad1, pad2; }
    [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MI mi; [FieldOffset(8)] public KI ki; }
    [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] i, int cb);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr h, int flags, StringBuilder s, ref int n);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h, IntPtr dc);
    [DllImport("gdi32.dll")] static extern int GetDeviceCaps(IntPtr dc, int idx);
    public static int ScreenW, ScreenH, ExpW, ExpH, Monitors;
    public static string SizeSource = "";
    public static string FgClass() { var s = new StringBuilder(256); GetClassName(GetForegroundWindow(), s, 256); return s.ToString(); }
    public static string FgTitle() { var s = new StringBuilder(256); GetWindowText(GetForegroundWindow(), s, 256); return s.ToString(); }
    public static string FgExe() {
        uint pid;
        GetWindowThreadProcessId(GetForegroundWindow(), out pid);
        if (pid == 0) return "";
        IntPtr h = OpenProcess(0x1000, false, pid);
        if (h == IntPtr.Zero) return "";
        var sb = new StringBuilder(520);
        int n = sb.Capacity;
        bool ok = QueryFullProcessImageName(h, 0, sb, ref n);
        CloseHandle(h);
        if (!ok) return "";
        string p = sb.ToString();
        int slash = p.LastIndexOf('\\');
        return slash >= 0 ? p.Substring(slash + 1) : p;
    }
    public static bool IsStartOrSearch() {
        string e = FgExe().ToLowerInvariant();
        if (e == "startmenuexperiencehost.exe" || e == "searchhost.exe" || e == "searchapp.exe") return true;
        string t = FgTitle();
        if (t == "Start" || t == "Search" || t == "\u5f00\u59cb" || t == "\u641c\u7d22") return true;
        return false;
    }
    public static void Key(ushort vk, bool up) { var i = new INPUT[1]; i[0].type = 1; i[0].ki.vk = vk; i[0].ki.flags = up ? 2u : 0u; SendInput(1, i, Marshal.SizeOf(typeof(INPUT))); }
    public static void Mouse(double fx, double fy, uint btn) { var i = new INPUT[1]; i[0].type = 0; i[0].mi.dx = (int)(fx * 65535); i[0].mi.dy = (int)(fy * 65535); i[0].mi.flags = 0x8001u | btn; SendInput(1, i, Marshal.SizeOf(typeof(INPUT))); }
    public static void ButtonsUp() { var i = new INPUT[2]; i[0].type = 0; i[0].mi.flags = 4u; i[1].type = 0; i[1].mi.flags = 0x10u; SendInput(2, i, Marshal.SizeOf(typeof(INPUT))); }
    static int Map(double frac, int extent) { int norm = (int)(frac * 65535.0); return (int)(((long)norm * extent + 32767L) / 65535L); }
    public static void ComputeExpected() {
        SetThreadDpiAwarenessContext(new IntPtr(-1));
        int uw = GetSystemMetrics(0);
        int uh = GetSystemMetrics(1);
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        ScreenW = GetSystemMetrics(0);
        ScreenH = GetSystemMetrics(1);
        Monitors = GetSystemMetrics(80);
        SizeSource = "dpi-aware";
        if (ScreenW == uw && ScreenH == uh) {
            IntPtr dc = GetDC(IntPtr.Zero);
            int pw = GetDeviceCaps(dc, 118);
            int ph = GetDeviceCaps(dc, 117);
            ReleaseDC(IntPtr.Zero, dc);
            if (pw > ScreenW && ph > ScreenH) { ScreenW = pw; ScreenH = ph; SizeSource = "desktop-caps"; }
        }
        int x0 = Map(0.30, ScreenW), x1 = Map(0.60, ScreenW);
        int y0 = Map(0.30, ScreenH), y1 = Map(0.55, ScreenH);
        int left = Math.Min(x0, x1);
        int top = Math.Min(y0, y1);
        int right = Math.Min(Math.Max(x0, x1) + 1, ScreenW);
        int bottom = Math.Min(Math.Max(y0, y1) + 1, ScreenH);
        if (left < 0) left = 0;
        if (top < 0) top = 0;
        ExpW = right - left;
        ExpH = bottom - top;
    }
}
"@
[In]::ComputeExpected()
Add-Type -AssemblyName System.Windows.Forms

$script:pass = 0
$script:fail = 0
$started = New-Object System.Collections.Generic.List[int]
$p = $null
$p2 = $null

function Check([bool]$ok, [string]$msg) {
    if ($ok) { $script:pass++; Write-Output "PASS $msg" }
    else { $script:fail++; Write-Output "FAIL $msg" }
}
function Hotkey { [In]::Key(0x5B, $false); [In]::Key(0x10, $false); [In]::Key(0x41, $false); [In]::Key(0x41, $true); [In]::Key(0x10, $true); [In]::Key(0x5B, $true) }
function Tap([uint16]$vk) { [In]::Key($vk, $false); [In]::Key($vk, $true) }
function Test-OverlayVisible { $h = [In]::FindWindow("TransLay.Overlay", "TransLay"); return ($h -ne [IntPtr]::Zero) -and [In]::IsWindowVisible($h) }
function Test-OverlayForeground { $h = [In]::FindWindow("TransLay.Overlay", "TransLay"); return (Test-OverlayVisible) -and ([In]::GetForegroundWindow() -eq $h) }
function Wait-Until([scriptblock]$cond, [int]$ms) {
    $end = [DateTime]::UtcNow.AddMilliseconds($ms)
    do {
        if (& $cond) { return $true }
        Start-Sleep -Milliseconds 30
    } while ([DateTime]::UtcNow -lt $end)
    return [bool](& $cond)
}
function Settle([System.Diagnostics.Stopwatch]$sw, [int]$ms) {
    $left = $ms - [int]$sw.ElapsedMilliseconds
    if ($left -gt 0) { Start-Sleep -Milliseconds $left }
}
function Drag([double]$x0, [double]$y0, [double]$x1, [double]$y1) {
    [In]::Mouse($x0, $y0, 0); Start-Sleep -Milliseconds 50
    [In]::Mouse($x0, $y0, 0x2)
    foreach ($t in 1..10) { [In]::Mouse($x0 + ($x1 - $x0) * $t / 10, $y0 + ($y1 - $y0) * $t / 10, 0); Start-Sleep -Milliseconds 15 }
    [In]::Mouse($x1, $y1, 0x4); Start-Sleep -Milliseconds 200
}
function Right-Click([double]$x, [double]$y) {
    [In]::Mouse($x, $y, 0x8); [In]::Mouse($x, $y, 0x10); Start-Sleep -Milliseconds 300
}
function Release-Modifiers {
    foreach ($vk in @(0x5B, 0x5C, 0x10, 0x11, 0x12, 0x41)) { [In]::Key([uint16]$vk, $true) }
}
function Read-Ready([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return $false }
    try { return [bool](Select-String -LiteralPath $path -Pattern "ready" -Quiet) } catch { return $false }
}

try {
    if (-not (Test-Path -LiteralPath $Exe)) {
        Check $false "1 exe not found: $Exe"
    } else {
        $log = Join-Path $root ".delegate\tmp\e2e-stderr.log"
        $log2 = Join-Path $root ".delegate\tmp\e2e-second.log"
        Remove-Item -LiteralPath $log, $log2 -ErrorAction SilentlyContinue
        $p = Start-Process -FilePath $Exe -WorkingDirectory $root -WindowStyle Hidden -RedirectStandardError $log -PassThru
        $null = $p.Handle
        $started.Add($p.Id) | Out-Null
        $up = Wait-Until { (Read-Ready $log) -and ([In]::FindWindow("TransLay.Main", "TransLay") -ne [IntPtr]::Zero) } 10000
        if ($p.HasExited) { $up = $false }
        Check $up "1 main window appeared, pid=$($p.Id)"

        if (-not $up) {
            Check $false "2 skipped because step 1 failed"
            Check $false "3 skipped because step 1 failed"
            Check $false "4 skipped because step 1 failed"
            Check $false "5 skipped because step 1 failed"
            Check $false "6 skipped because step 1 failed"
            Check $false "7 skipped because step 1 failed"
            Check $false "8 skipped because step 1 failed"
        } else {
            $p2 = Start-Process -FilePath $Exe -WorkingDirectory $root -WindowStyle Hidden -RedirectStandardError $log2 -PassThru
            $null = $p2.Handle
            $started.Add($p2.Id) | Out-Null
            $secondGone = $p2.WaitForExit(2000)
            $p2.Refresh()
            $secondCode = if ($p2.HasExited) { $p2.ExitCode } else { -1 }
            $firstAlive = -not $p.HasExited
            Check ($secondGone -and $secondCode -eq 0 -and $firstAlive) "2 second instance exited in 2s, code=$secondCode, first still running=$firstAlive"
            if (-not $p2.HasExited) { Stop-Process -Id $p2.Id -Force -ErrorAction SilentlyContinue }

            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            Hotkey
            $front = Wait-Until { Test-OverlayForeground } 1500
            if ($front) { Settle $sw 600 }
            Check $front "3 overlay visible and foreground, class=$([In]::FgClass())"

            if (-not $front) {
                Check $false "4 skipped mouse input because step 3 failed"
                Check $false "5 skipped clipboard check because step 3 failed"
            } else {
                Check $true "4 overlay is in front, sending mouse input"
                try { [System.Windows.Forms.Clipboard]::Clear() } catch {}
                Drag 0.30 0.30 0.60 0.55
                Tap 0x0D
                $img = $null
                $closed = $false
                $until = [DateTime]::UtcNow.AddMilliseconds(1500)
                do {
                    $closed = -not (Test-OverlayVisible)
                    if (-not $img) {
                        try { $img = [System.Windows.Forms.Clipboard]::GetImage() } catch { $img = $null }
                    }
                    if ($closed -and $img) { break }
                    Start-Sleep -Milliseconds 40
                } while ([DateTime]::UtcNow -lt $until)
                $wh = "NONE"
                $dw = 999
                $dh = 999
                if ($img) {
                    $wh = "$($img.Width)x$($img.Height)"
                    $dw = [Math]::Abs($img.Width - [In]::ExpW)
                    $dh = [Math]::Abs($img.Height - [In]::ExpH)
                    $img.Dispose()
                }
                $sizeOk = ($wh -ne "NONE") -and $dw -le 2 -and $dh -le 2
                Check ($closed -and $sizeOk) "5 overlay closed=$closed clipboard=$wh expected=$([In]::ExpW)x$([In]::ExpH) screen=$([In]::ScreenW)x$([In]::ScreenH) via=$([In]::SizeSource) monitors=$([In]::Monitors)"
            }

            $sw6 = [System.Diagnostics.Stopwatch]::StartNew()
            Hotkey
            $front6 = Wait-Until { Test-OverlayForeground } 1500
            if (-not $front6) {
                Check $false "6 overlay did not appear; skipped mouse input"
            } else {
                Settle $sw6 600
                Drag 0.40 0.40 0.50 0.50
                Right-Click 0.45 0.45
                $kept = Test-OverlayVisible
                $gone = $false
                if ($kept) {
                    Right-Click 0.45 0.45
                    $gone = Wait-Until { -not (Test-OverlayVisible) } 1000
                }
                Check ($kept -and $gone) "6 right-click keeps overlay=$kept, second right-click closes it=$gone"
            }

            $sw7 = [System.Diagnostics.Stopwatch]::StartNew()
            Hotkey
            $front7 = Wait-Until { Test-OverlayForeground } 1500
            $escClosed = $false
            if ($front7) {
                Settle $sw7 600
                Tap 0x1B
                $escClosed = Wait-Until { -not (Test-OverlayVisible) } 1000
                Start-Sleep -Milliseconds 300
            }
            $fgClass = [In]::FgClass()
            $fgExe = [In]::FgExe()
            $badFg = [In]::IsStartOrSearch()
            Check ($front7 -and $escClosed -and -not $badFg) "7 esc closes overlay=$escClosed, foreground class=$fgClass exe=$fgExe"

            $main = [In]::FindWindow("TransLay.Main", "TransLay")
            $posted = $false
            if ($main -ne [IntPtr]::Zero) {
                $posted = [In]::PostMessage($main, 0x0111, [IntPtr]2, [IntPtr]::Zero)
            }
            $null = $p.Handle
            $quit = $p.WaitForExit(2000)
            $p.Refresh()
            $code = if ($p.HasExited) { $p.ExitCode } else { -1 }
            Check ($posted -and $quit -and $code -eq 0) "8 WM_COMMAND ID_EXIT posted=$posted exited=$quit code=$code"
        }
    }
} catch {
    Check $false ("script error: " + $_.Exception.Message)
} finally {
    try { Release-Modifiers } catch {}
    try { [In]::ButtonsUp() } catch {}
    foreach ($id in @($started)) {
        $alive = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($alive -and -not $alive.HasExited) {
            Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
            Write-Output "KILLED $id"
        }
    }
}

Write-Output ("SUMMARY pass={0} fail={1}" -f $script:pass, $script:fail)
if ($script:fail -gt 0) { exit 1 }
exit 0
