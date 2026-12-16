# End-to-end test for TransLay.
# This script shows the capture overlay, moves the mouse, and OVERWRITES the clipboard.
# If you are using the computer it waits up to 60s for 20s of idle, then skips
# every input and exits with code 2.
param([string]$Exe = "target\release\translay.exe")
$ErrorActionPreference = "Stop"
if ([System.Threading.Thread]::CurrentThread.ApartmentState -ne "STA") {
    Write-Output "FAIL not STA; run with powershell -STA -File tools\e2e.ps1"
    Write-Output "SUMMARY pass=0 fail=1 skip=0"
    exit 1
}
$root = Split-Path -Parent $PSScriptRoot
if (-not [System.IO.Path]::IsPathRooted($Exe)) {
    $Exe = Join-Path $root $Exe
}

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
public static class In {
    [StructLayout(LayoutKind.Sequential)] public struct MI { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] public struct KI { public ushort vk, scan; public uint flags, time; public IntPtr extra; public int pad1, pad2; }
    [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MI mi; [FieldOffset(8)] public KI ki; }
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int l, t, r, b; }
    [StructLayout(LayoutKind.Sequential)] public struct LASTINPUTINFO { public uint cbSize; public uint dwTime; }
    [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO {
        public int cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags;
    }
    public class Mon { public int L, T, R, B; public bool Primary; }
    public class Match { public int Same, N; public double Ratio; public bool Ok; }
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    public delegate bool MonProc(IntPtr m, IntPtr dc, ref RECT r, IntPtr p);
    [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] i, int cb);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr p);
    [DllImport("user32.dll")] public static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr clip, MonProc f, IntPtr p);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool GetMonitorInfo(IntPtr h, ref MONITORINFO mi);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("kernel32.dll")] public static extern uint GetTickCount();
    [DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref LASTINPUTINFO p);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);
    public static bool IsDown(int vk) { return (GetAsyncKeyState(vk) & 0x8000) != 0; }
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr h, int flags, StringBuilder s, ref int n);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    public static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
    public static string FgClass() { return Cls(GetForegroundWindow()); }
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
        string path = sb.ToString();
        int slash = path.LastIndexOf('\\');
        return slash >= 0 ? path.Substring(slash + 1) : path;
    }
    public static uint WindowThread(IntPtr h) { uint pid; return GetWindowThreadProcessId(h, out pid); }
    public static int IdleMs() {
        var li = new LASTINPUTINFO();
        li.cbSize = (uint)Marshal.SizeOf(typeof(LASTINPUTINFO));
        if (!GetLastInputInfo(ref li)) return -1;
        // The input timestamp can be a few ms ahead of GetTickCount right after input: treat as 0
        int d = (int)(GetTickCount() - li.dwTime);
        return d < 0 ? 0 : d;
    }
    public static uint Tick() { return GetTickCount(); }
    public static uint Since(uint start) { return GetTickCount() - start; }
    public static List<IntPtr> Overlays() {
        var list = new List<IntPtr>();
        EnumWindows((IntPtr h, IntPtr p) => { if (Cls(h) == "TransLay.Overlay") list.Add(h); return true; }, IntPtr.Zero);
        return list;
    }
    public static List<Mon> Monitors() {
        var list = new List<Mon>();
        EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, (IntPtr m, IntPtr dc, ref RECT r, IntPtr p) => {
            var mon = new Mon();
            mon.L = r.l; mon.T = r.t; mon.R = r.r; mon.B = r.b;
            var mi = new MONITORINFO();
            mi.cbSize = Marshal.SizeOf(typeof(MONITORINFO));
            if (GetMonitorInfo(m, ref mi)) {
                mon.L = mi.rcMonitor.l; mon.T = mi.rcMonitor.t; mon.R = mi.rcMonitor.r; mon.B = mi.rcMonitor.b;
                mon.Primary = (mi.dwFlags & 1) != 0;
            }
            list.Add(mon);
            return true;
        }, IntPtr.Zero);
        return list;
    }
    public static void Key(ushort vk, bool up) {
        var i = new INPUT[1];
        i[0].type = 1; i[0].ki.vk = vk; i[0].ki.flags = up ? 2u : 0u;
        SendInput(1, i, Marshal.SizeOf(typeof(INPUT)));
    }
    public static void Btn(uint flags) {
        var i = new INPUT[1];
        i[0].type = 0; i[0].mi.flags = flags;
        SendInput(1, i, Marshal.SizeOf(typeof(INPUT)));
    }
    public static Bitmap Pattern(int w, int h) {
        var bmp = new Bitmap(w, h, PixelFormat.Format24bppRgb);
        var data = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.WriteOnly, PixelFormat.Format24bppRgb);
        try {
            int stride = data.Stride;
            byte[] bytes = new byte[stride * h];
            for (int y = 0; y < h; y++) {
                int row = y * stride;
                int gch = y & 255;
                int yh = (y >> 8) * 90;
                for (int x = 0; x < w; x++) {
                    int i = row + x * 3;
                    bytes[i] = (byte)(((x >> 8) * 40 + yh + 30) & 255);
                    bytes[i + 1] = (byte)gch;
                    bytes[i + 2] = (byte)(x & 255);
                }
            }
            Marshal.Copy(bytes, 0, data.Scan0, bytes.Length);
        } finally { bmp.UnlockBits(data); }
        return bmp;
    }
    static void Read32(Image src, out byte[] bytes, out int stride) {
        using (var bmp = new Bitmap(src.Width, src.Height, PixelFormat.Format32bppArgb)) {
            using (var g = Graphics.FromImage(bmp)) g.DrawImage(src, 0, 0, src.Width, src.Height);
            var data = bmp.LockBits(new Rectangle(0, 0, bmp.Width, bmp.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            try {
                stride = data.Stride;
                bytes = new byte[stride * bmp.Height];
                Marshal.Copy(data.Scan0, bytes, 0, bytes.Length);
            } finally { bmp.UnlockBits(data); }
        }
    }
    public static Match Compare(Image a, Image b) {
        var m = new Match();
        if (a == null || b == null || a.Width != b.Width || a.Height != b.Height || a.Width <= 0 || a.Height <= 0) return m;
        byte[] ba, bb; int sa, sb;
        Read32(a, out ba, out sa);
        Read32(b, out bb, out sb);
        int same = 0, n = 0;
        for (int y = 0; y < a.Height; y += 2) {
            int ra = y * sa, rb = y * sb;
            for (int x = 0; x < a.Width; x += 2) {
                int ia = ra + x * 4, ib = rb + x * 4;
                n++;
                int db = Math.Abs(ba[ia] - bb[ib]);
                int dg = Math.Abs(ba[ia + 1] - bb[ib + 1]);
                int dr = Math.Abs(ba[ia + 2] - bb[ib + 2]);
                if (db <= 2 && dg <= 2 && dr <= 2) same++;
            }
        }
        m.Same = same; m.N = n;
        m.Ratio = n > 0 ? (double)same / n : 0;
        m.Ok = n > 0 && (long)same * 100 >= (long)n * 99;
        return m;
    }
}
'@
# Physical pixels: set this before any window exists.
$script:dpiOk = [In]::SetProcessDpiAwarenessContext([IntPtr](-4))

$script:pass = 0
$script:fail = 0
$script:skip = 0
$script:form = $null
$script:bmp = $null
$script:focusFg = ""
$script:idleMs = 0

function Wait-UserIdle {
    $start = [In]::Tick()
    $told = $false
    while ($true) {
        $idle = [In]::IdleMs()
        if ($idle -lt 0) { return 1 }
        if ($idle -ge 20000) { $script:idleMs = $idle; return 0 }
        if (-not $told) {
            Write-Output "waiting for 20s idle, currently ${idle}ms"
            $told = $true
        }
        $waited = [In]::Since($start)
        if ($waited -ge 60000) { return 2 }
        $slice = 1000
        $remain = 60000 - [int]$waited
        if ($remain -lt $slice) { $slice = $remain }
        if ($slice -lt 1) { $slice = 1 }
        Start-Sleep -Milliseconds $slice
    }
}

$idleCode = Wait-UserIdle
if ($idleCode -eq 2) {
    Write-Output "SKIP user is using the computer"
    Write-Output "SUMMARY pass=0 fail=0 skip=1"
    exit 2
}
if ($idleCode -ne 0) {
    Write-Output "FAIL 1 GetLastInputInfo failed"
    Write-Output "SUMMARY pass=0 fail=1 skip=0"
    exit 1
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

function Check([bool]$ok, [string]$msg) {
    if ($ok) { $script:pass++; Write-Output "PASS $msg" }
    else { $script:fail++; Write-Output "FAIL $msg" }
}
function Skip([string]$msg) {
    $script:skip++; Write-Output "SKIP $msg"
}
function Wait([int]$ms) {
    $end = [DateTime]::UtcNow.AddMilliseconds($ms)
    while ([DateTime]::UtcNow -lt $end) {
        [System.Windows.Forms.Application]::DoEvents()
        [System.Threading.Thread]::Sleep(10)
    }
}
function Wait-Until([scriptblock]$cond, [int]$ms) {
    $end = [DateTime]::UtcNow.AddMilliseconds($ms)
    do {
        if (& $cond) { return $true }
        [System.Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 20
    } while ([DateTime]::UtcNow -lt $end)
    return [bool](& $cond)
}
function Hotkey {
    [In]::Key(0x5B, $false); [In]::Key(0x10, $false); [In]::Key(0x41, $false)
    [In]::Key(0x41, $true); [In]::Key(0x10, $true); [In]::Key(0x5B, $true)
}
function Tap([uint16]$vk) { [In]::Key($vk, $false); [In]::Key($vk, $true) }
# Release only what is still held down. A stray right-button "up" would open a context menu
# in whatever window is under the cursor.
function Release-All {
    foreach ($vk in @(0x5B, 0x5C, 0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x41)) {
        if ([In]::IsDown($vk)) { [In]::Key([uint16]$vk, $true) }
    }
    if ([In]::IsDown(0x01)) { [In]::Btn(0x0004) }
    if ([In]::IsDown(0x02)) { [In]::Btn(0x0010) }
    if ([In]::IsDown(0x04)) { [In]::Btn(0x0040) }
}
function Read-Log([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return "" }
    try {
        $fs = New-Object System.IO.FileStream $path, ([IO.FileMode]::Open), ([IO.FileAccess]::Read), ([IO.FileShare]::ReadWrite)
        try {
            $sr = New-Object System.IO.StreamReader $fs
            return $sr.ReadToEnd()
        } finally { $fs.Close() }
    } catch { return "" }
}
function Read-Ready([string]$path) { return ((Read-Log $path) -match '\[app\] ready') }
function Count-Rebuilt([string]$path) { return ([regex]::Matches((Read-Log $path), 'overlay rebuilt')).Count }
function Test-AllVisible {
    $hs = @([In]::Overlays())
    if ($hs.Count -ne $script:monCount) { return $false }
    foreach ($h in $hs) { if (-not [In]::IsWindowVisible([IntPtr]$h)) { return $false } }
    return $true
}
function Test-AllHidden {
    $hs = @([In]::Overlays())
    if ($hs.Count -ne $script:monCount) { return $false }
    foreach ($h in $hs) { if ([In]::IsWindowVisible([IntPtr]$h)) { return $false } }
    return $true
}
function Any-Visible {
    foreach ($h in @([In]::Overlays())) { if ([In]::IsWindowVisible([IntPtr]$h)) { return $true } }
    return $false
}
function Dismiss-Overlay {
    if (-not (Any-Visible)) { return }
    Tap 0x1B
    [void](Wait-Until { -not (Any-Visible) } 1000)
}
function Focus-Harness {
    [In]::Key(0xE8, $false); [In]::Key(0xE8, $true)
    [void][In]::SetForegroundWindow($script:form.Handle)
    Wait 150
    if ([In]::GetForegroundWindow().ToInt64() -eq $script:form.Handle.ToInt64()) { return $true }
    $fg = [In]::GetForegroundWindow()
    $fgThread = [In]::WindowThread($fg)
    $me = [In]::GetCurrentThreadId()
    $attached = $false
    if ($fgThread -ne 0 -and $fgThread -ne $me) {
        $attached = [In]::AttachThreadInput($me, $fgThread, $true)
    }
    [In]::Key(0xE8, $false); [In]::Key(0xE8, $true)
    [void][In]::SetForegroundWindow($script:form.Handle)
    Wait 200
    $ok = ([In]::GetForegroundWindow().ToInt64() -eq $script:form.Handle.ToInt64())
    if ($attached) { [void][In]::AttachThreadInput($me, $fgThread, $false) }
    if (-not $ok) {
        $script:focusFg = ("class=" + [In]::FgClass() + " exe=" + [In]::FgExe())
        # A VM window holding input swallows the injected keys and blocks foreground changes
        if ([In]::FgClass() -eq "VMUIFrame") { $script:focusFg += "; VMware is holding input, press Ctrl+Alt to release it and rerun" }
    }
    return $ok
}
function Begin-Input([int]$x, [int]$y) {
    if (-not (Focus-Harness)) { return $false }
    [void][In]::SetCursorPos($x, $y)
    Wait 150
    return $true
}
function Drag([int]$x0, [int]$y0, [int]$x1, [int]$y1) {
    [void][In]::SetCursorPos($x0, $y0); Wait 50
    [In]::Btn(0x0002)
    foreach ($t in 1..10) {
        $x = [int]($x0 + ($x1 - $x0) * $t / 10.0)
        $y = [int]($y0 + ($y1 - $y0) * $t / 10.0)
        [void][In]::SetCursorPos($x, $y)
        Wait 15
    }
    [In]::Btn(0x0004); Wait 200
}
function Right-Click([int]$x, [int]$y) {
    [void][In]::SetCursorPos($x, $y); Wait 40
    [In]::Btn(0x0008); [In]::Btn(0x0010); Wait 250
}
function Raise-Harness {
    if (-not $script:form) { return }
    [void][In]::SetWindowPos($script:form.Handle, [IntPtr]::Zero, $script:hx, $script:hy, $script:hw, $script:hh, 0x0050)
    $script:form.Invalidate()
    $script:form.Update()
    Wait 150
}
function Test-HarnessPlaced {
    $rc = New-Object In+RECT
    [void][In]::GetWindowRect($script:form.Handle, [ref]$rc)
    $script:harnessGot = "($($rc.l),$($rc.t))-($($rc.r),$($rc.b))"
    return ($rc.l -eq $script:hx -and $rc.t -eq $script:hy -and $rc.r -eq ($script:hx + $script:hw) -and $rc.b -eq ($script:hy + $script:hh))
}
function Grab-Gdi([int]$l, [int]$t, [int]$w, [int]$h) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($l, $t, 0, 0, (New-Object System.Drawing.Size $w, $h))
    $g.Dispose()
    return $bmp
}
function Confirm-Selection([int]$x0, [int]$y0, [int]$x1, [int]$y1, $ref) {
    Drag $x0 $y0 $x1 $y1
    Tap 0x0D
    $img = $null
    $closed = $false
    $deadline = [DateTime]::UtcNow.AddMilliseconds(2000)
    do {
        [System.Windows.Forms.Application]::DoEvents()
        $closed = Test-AllHidden
        if (-not $img) {
            try { $img = [System.Windows.Forms.Clipboard]::GetImage() } catch { $img = $null }
        }
        if ($closed -and $img) { break }
        Start-Sleep -Milliseconds 30
    } while ([DateTime]::UtcNow -lt $deadline)
    $expW = [Math]::Abs($x1 - $x0) + 1
    $expH = [Math]::Abs($y1 - $y0) + 1
    $got = "NONE"
    $ratio = "-"
    $sizeOk = $false
    $contentOk = $false
    if ($img) {
        $got = "$($img.Width)x$($img.Height)"
        $sizeOk = ($img.Width -eq $expW -and $img.Height -eq $expH)
        try {
            $cmp = [In]::Compare($ref, $img)
            if ($cmp.N -gt 0) { $ratio = ("{0:P1}" -f $cmp.Ratio) } else { $ratio = "size" }
            $contentOk = [bool]$cmp.Ok
        } catch { $ratio = "compare-error"; $contentOk = $false }
        $img.Dispose()
    }
    if ($ref) { $ref.Dispose() }
    return @{ Closed = [bool]$closed; Got = $got; Exp = "${expW}x${expH}"; Ratio = $ratio; SizeOk = [bool]$sizeOk; ContentOk = [bool]$contentOk }
}
function Invoke-Select([int]$x0, [int]$y0, [int]$x1, [int]$y1, [int]$cx, [int]$cy, $fgHwnd, [bool]$requireFg) {
    Dismiss-Overlay
    Raise-Harness
    $l = [Math]::Min($x0, $x1); $t = [Math]::Min($y0, $y1)
    $w = [Math]::Abs($x1 - $x0) + 1; $h = [Math]::Abs($y1 - $y0) + 1
    $ref = Grab-Gdi $l $t $w $h
    try { [System.Windows.Forms.Clipboard]::Clear() } catch {}
    $empty = @{ Focused = $false; Shown = $false; FgOk = $false; FgAtShow = ""; Closed = $false; SizeOk = $false; ContentOk = $false; Got = "NONE"; Exp = "${w}x${h}"; Ratio = "-" }
    if (-not (Begin-Input $cx $cy)) { if ($ref) { $ref.Dispose() }; return $empty }
    Hotkey
    $shown = Wait-Until { Test-AllVisible } 1500
    $fgOk = $true
    $need = [int64]0
    if ($null -ne $fgHwnd) { $need = [int64]$fgHwnd.ToInt64() }
    $fgAtShow = [In]::FgClass()
    if ($requireFg -and $need -eq 0) {
        $fgOk = $false
    } elseif ($need -ne 0) {
        if ($shown) {
            $fgOk = ([In]::GetForegroundWindow().ToInt64() -eq $need)
            if (-not $fgOk) { $fgOk = Wait-Until { [In]::GetForegroundWindow().ToInt64() -eq $need } 600 }
            $fgAtShow = [In]::FgClass()
        } else { $fgOk = $false }
    }
    $doDrag = $shown -and ((-not $requireFg) -or $fgOk)
    if (-not $doDrag) {
        if ($ref) { $ref.Dispose() }
        if ($shown) { Dismiss-Overlay }
        $empty.Focused = $true; $empty.Shown = [bool]$shown; $empty.FgOk = [bool]$fgOk; $empty.FgAtShow = $fgAtShow
        return $empty
    }
    Wait 300
    $c = Confirm-Selection $x0 $y0 $x1 $y1 $ref
    $c.Focused = $true; $c.Shown = $true; $c.FgOk = [bool]$fgOk; $c.FgAtShow = $fgAtShow
    return $c
}
function Find-Overlay($mon) {
    if (-not $mon) { return [IntPtr]::Zero }
    foreach ($h in @([In]::Overlays())) {
        $rc = New-Object In+RECT
        [void][In]::GetWindowRect([IntPtr]$h, [ref]$rc)
        if ($rc.l -eq $mon.L -and $rc.t -eq $mon.T -and $rc.r -eq $mon.R -and $rc.b -eq $mon.B) { return [IntPtr]$h }
    }
    return [IntPtr]::Zero
}
function Test-OverlayLayout {
    $mons = @([In]::Monitors())
    $hs = @([In]::Overlays())
    if ($hs.Count -ne $mons.Count -or $mons.Count -eq 0) { return $false }
    foreach ($m in $mons) {
        $found = $false
        foreach ($h in $hs) {
            $rc = New-Object In+RECT
            [void][In]::GetWindowRect([IntPtr]$h, [ref]$rc)
            if ($rc.l -eq $m.L -and $rc.t -eq $m.T -and $rc.r -eq $m.R -and $rc.b -eq $m.B) { $found = $true; break }
        }
        if (-not $found) { return $false }
    }
    return $true
}
function Format-Mon($m) { if (-not $m) { return "none" }; return "($($m.L),$($m.T))-($($m.R),$($m.B))" }
function Rect([int]$l, [int]$t, [int]$r, [int]$b) {
    return (New-Object psobject -Property @{ L = $l; T = $t; R = $r; B = $b })
}
function Intersect($a, $b) {
    if (-not $a -or -not $b) { return $null }
    $l = [Math]::Max([int]$a.L, [int]$b.L); $t = [Math]::Max([int]$a.T, [int]$b.T)
    $r = [Math]::Min([int]$a.R, [int]$b.R); $bb = [Math]::Min([int]$a.B, [int]$b.B)
    if (($r - $l) -lt 40 -or ($bb - $t) -lt 40) { return $null }
    return (Rect $l $t $r $bb)
}
function Inset-Rect($a, [int]$m) {
    if (-not $a) { return $null }
    if (($a.R - $a.L) -le (2 * $m + 20) -or ($a.B - $a.T) -le (2 * $m + 20)) { return $a }
    return (Rect ($a.L + $m) ($a.T + $m) ($a.R - $m) ($a.B - $m))
}
function Center-Box($a, [int]$maxW, [int]$maxH) {
    if (-not $a) { return $null }
    $aw = [int]($a.R - $a.L); $ah = [int]($a.B - $a.T)
    $w = [Math]::Min($maxW, $aw); $hh = [Math]::Min($maxH, $ah)
    if ($w -lt 20 -or $hh -lt 20) { return $null }
    $l = [int]$a.L + [int](($aw - $w) / 2); $t = [int]$a.T + [int](($ah - $hh) / 2)
    return (Rect $l $t ($l + $w) ($t + $hh))
}

Check $true "1 idle $($script:idleMs)ms"
if (-not $script:dpiOk) { Write-Output "dpi awareness call returned false" }

$started = New-Object System.Collections.Generic.List[int]
$proc = $null
try {
    if (-not (Test-Path -LiteralPath $Exe)) {
        Check $false "2 exe not found: $Exe"
        foreach ($n in 3..13) { Check $false "$n skipped because step 2 failed" }
    } else {
        $mons = @([In]::Monitors())
        $script:monCount = @($mons).Count
        $primary = $null
        foreach ($m in $mons) { if ($m.Primary) { $primary = $m; break } }
        if (-not $primary -and $script:monCount -gt 0) { $primary = $mons[0] }
        $secondary = $null
        foreach ($m in $mons) {
            if ($primary -and -not ($m.L -eq $primary.L -and $m.T -eq $primary.T -and $m.R -eq $primary.R -and $m.B -eq $primary.B)) {
                $secondary = $m; break
            }
        }
        if ($secondary) {
            $script:hx = [int]($secondary.L - 700); $script:hy = [int]($secondary.T + 100)
            $script:hw = 1400; $script:hh = 600
        } else {
            $pw = [int]($primary.R - $primary.L); $ph = [int]($primary.B - $primary.T)
            $script:hw = 1200; $script:hh = 600
            if ($script:hw -gt ($pw - 40)) { $script:hw = [Math]::Max(200, $pw - 40) }
            if ($script:hh -gt ($ph - 40)) { $script:hh = [Math]::Max(200, $ph - 40) }
            $script:hx = [int]$primary.L + [int](($pw - $script:hw) / 2)
            $script:hy = [int]$primary.T + [int](($ph - $script:hh) / 2)
        }
        $harness = Rect $script:hx $script:hy ($script:hx + $script:hw) ($script:hy + $script:hh)
        $script:bmp = [In]::Pattern($script:hw, $script:hh)
        $script:form = New-Object System.Windows.Forms.Form
        $script:form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
        $script:form.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
        $script:form.AutoScaleMode = [System.Windows.Forms.AutoScaleMode]::None
        $script:form.ShowInTaskbar = $true
        $script:form.TopMost = $false
        $script:form.Text = "TransLay e2e harness"
        $script:form.BackColor = [System.Drawing.Color]::Black
        $script:form.BackgroundImage = $script:bmp
        $script:form.BackgroundImageLayout = [System.Windows.Forms.ImageLayout]::None
        $script:form.ClientSize = New-Object System.Drawing.Size $script:hw, $script:hh
        $script:form.Location = New-Object System.Drawing.Point $script:hx, $script:hy
        $script:form.Show()
        Raise-Harness
        Wait 250
        $placed = Test-HarnessPlaced
        $priArea = Inset-Rect (Intersect $harness $primary) 16
        $priBox = Center-Box $priArea 420 240
        $secArea = $null; $secBox = $null
        if ($secondary) {
            $secArea = Inset-Rect (Intersect $harness $secondary) 16
            $secBox = Center-Box $secArea 420 240
        }
        $priText = Format-Mon $primary
        $secText = Format-Mon $secondary
        Write-Output "layout monitors=$($script:monCount) primary=$priText secondary=$secText harness=($($script:hx),$($script:hy))-($($script:hx+$script:hw),$($script:hy+$script:hh)) got=$($script:harnessGot) placed=$placed"

        $log = Join-Path $root ".delegate\tmp\e2e-stderr.log"
        $log2 = Join-Path $root ".delegate\tmp\e2e-second.log"
        Remove-Item -LiteralPath $log, $log2 -ErrorAction SilentlyContinue
        $proc = Start-Process -FilePath $Exe -WorkingDirectory $root -WindowStyle Hidden -RedirectStandardError $log -PassThru
        $null = $proc.Handle
        $started.Add($proc.Id) | Out-Null
        $up = Wait-Until { (Read-Ready $log) -and ([In]::FindWindow("TransLay.Main", "TransLay") -ne [IntPtr]::Zero) } 10000
        if ($proc.HasExited) { $up = $false }
        Check $up "2 main window appeared, pid=$($proc.Id)"

        if (-not $up) {
            foreach ($n in 3..13) { Check $false "$n skipped because step 2 failed" }
        } else {
            $proc2 = Start-Process -FilePath $Exe -WorkingDirectory $root -WindowStyle Hidden -RedirectStandardError $log2 -PassThru
            $null = $proc2.Handle
            $started.Add($proc2.Id) | Out-Null
            $secondGone = $proc2.WaitForExit(2000)
            $proc2.Refresh()
            $secondCode = if ($proc2.HasExited) { $proc2.ExitCode } else { -1 }
            $firstAlive = -not $proc.HasExited
            Check ($secondGone -and $secondCode -eq 0 -and $firstAlive) "3 second instance exited in 2s, code=$secondCode, first still running=$firstAlive"
            if (-not $proc2.HasExited) { Stop-Process -Id $proc2.Id -Force -ErrorAction SilentlyContinue }

            $ovCount = @([In]::Overlays()).Count
            $layoutOk = Test-OverlayLayout
            Check ($layoutOk -and $ovCount -eq $script:monCount) "4 overlays=$ovCount monitors=$($script:monCount) rects=$layoutOk"

            $priHwnd = Find-Overlay $primary
            $secHwnd = Find-Overlay $secondary
            $canInput = $placed -and $priBox
            if (-not $canInput) {
                Check $false "5 harness placed=$placed box=$(-not -not $priBox) at $($script:harnessGot); no input sent"
                Check $false "6 skipped because step 5 failed"
            } else {
                $r = Invoke-Select $priBox.L $priBox.T ($priBox.R - 1) ($priBox.B - 1) ($priBox.L + 12) ($priBox.T + 12) $priHwnd $true
                if (-not $r.Focused) {
                    Check $false "5 harness not foreground ($($script:focusFg)); no input sent"
                    Check $false "6 skipped because step 5 failed"
                } else {
                    Check ($r.Shown -and $r.FgOk) "5 visible=$($r.Shown) primary-foreground=$($r.FgOk) class=$($r.FgAtShow)"
                    if ($r.Shown -and $r.FgOk) {
                        Check ($r.Closed -and $r.SizeOk -and $r.ContentOk) "6 closed=$($r.Closed) clipboard=$($r.Got) expected=$($r.Exp) match=$($r.Ratio)"
                    } else {
                        Check $false "6 skipped because step 5 failed"
                    }
                }
            }

            if (-not $secondary) {
                Skip "7 secondary screen, one monitor"
                Skip "8 cross-screen, one monitor"
            } elseif (-not $canInput -or -not $secBox) {
                Check $false "7 harness or secondary box missing; no input sent"
                Check $false "8 harness or secondary box missing; no input sent"
            } else {
                $r7 = Invoke-Select $secBox.L $secBox.T ($secBox.R - 1) ($secBox.B - 1) ($secBox.L + 12) ($secBox.T + 12) $secHwnd $true
                if (-not $r7.Focused) {
                    Check $false "7 harness not foreground ($($script:focusFg)); no input sent"
                } elseif (-not $r7.Shown) {
                    Check $false "7 overlay did not appear; no mouse input"
                } else {
                    Check ($r7.FgOk -and $r7.Closed -and $r7.SizeOk -and $r7.ContentOk) "7 foreground=$($r7.FgOk) class=$($r7.FgAtShow) closed=$($r7.Closed) clipboard=$($r7.Got) expected=$($r7.Exp) match=$($r7.Ratio)"
                }
                $yTop = [Math]::Max([int]$priArea.T, [int]$secArea.T)
                $yBot = [Math]::Min([int]$priArea.B, [int]$secArea.B)
                $x0 = [int]$priArea.L + 24
                $x1 = [int]$secArea.R - 24
                $y0 = $yTop + 12
                $y1 = [Math]::Min($yBot - 12, $y0 + 140)
                if ($y1 -le $y0 -or $x1 -le $x0 -or -not $secArea -or -not $priArea) {
                    Check $false "8 cross region does not fit in the harness"
                } elseif (-not $r7.Focused) {
                    Check $false "8 skipped because harness could not take foreground"
                } else {
                    $r8 = Invoke-Select $x0 $y0 $x1 $y1 $x0 $y0 ([IntPtr]::Zero) $false
                    if (-not $r8.Focused) {
                        Check $false "8 harness not foreground ($($script:focusFg)); no input sent"
                    } elseif (-not $r8.Shown) {
                        Check $false "8 overlay did not appear; no mouse input"
                    } else {
                        Check ($r8.Closed -and $r8.SizeOk -and $r8.ContentOk) "8 closed=$($r8.Closed) clipboard=$($r8.Got) expected=$($r8.Exp) match=$($r8.Ratio)"
                    }
                }
            }

            if (-not $canInput) {
                Check $false "9 harness not usable; no input sent"
                Check $false "10 harness not usable; no input sent"
            } else {
                Dismiss-Overlay
                if (-not (Begin-Input ($priBox.L + 30) ($priBox.T + 30))) {
                    Check $false "9 harness not foreground ($($script:focusFg)); no input sent"
                } else {
                    Hotkey
                    $shown9 = Wait-Until { Test-AllVisible } 1500
                    if (-not $shown9) {
                        Check $false "9 overlay did not appear; no mouse input"
                    } else {
                        Wait 300
                        $x0 = $priBox.L + 20; $y0 = $priBox.T + 20
                        $x1 = $priBox.L + 180; $y1 = $priBox.T + 120
                        Drag $x0 $y0 $x1 $y1
                        Right-Click ($x0 + 40) ($y0 + 40)
                        $kept = Test-AllVisible
                        $gone = $false
                        if ($kept) {
                            Right-Click ($x0 + 40) ($y0 + 40)
                            $gone = Wait-Until { Test-AllHidden } 1000
                        }
                        Check ($kept -and $gone) "9 right-click keeps overlay=$kept, second closes=$gone"
                    }
                }
                Dismiss-Overlay
                if (-not (Begin-Input ($priBox.L + 40) ($priBox.T + 40))) {
                    Check $false "10 harness not foreground ($($script:focusFg)); no input sent"
                } else {
                    Hotkey
                    $shown10 = Wait-Until { Test-AllVisible } 1500
                    if (-not $shown10) {
                        Check $false "10 overlay did not appear; no key sent"
                    } else {
                        Tap 0x1B
                        $escClosed = Wait-Until { Test-AllHidden } 1000
                        $back = Wait-Until { [In]::GetForegroundWindow().ToInt64() -eq $script:form.Handle.ToInt64() } 1000
                        Check ($escClosed -and $back) "10 esc closed=$escClosed foreground-harness=$back class=$([In]::FgClass()) exe=$([In]::FgExe())"
                    }
                }
            }

            $before11 = Count-Rebuilt $log
            $main = [In]::FindWindow("TransLay.Main", "TransLay")
            $posted11 = $false
            if ($main -ne [IntPtr]::Zero) {
                $posted11 = $true
                for ($k = 1; $k -le 3; $k++) {
                    [void][In]::PostMessage($main, 0x007E, [IntPtr]32, [IntPtr]::Zero)
                    if ($k -lt 3) { Wait 100 }
                }
                Wait 2000
            }
            $delta11 = (Count-Rebuilt $log) - $before11
            $ov11 = @([In]::Overlays()).Count
            $script:rebuiltAfter11 = Count-Rebuilt $log
            Check ($posted11 -and $delta11 -eq 1 -and $ov11 -eq $script:monCount) "11 posted=$posted11 rebuilt delta=$delta11 overlays=$ov11 monitors=$($script:monCount)"

            if (-not $script:form) {
                Check $false "12 no harness; no input sent"
            } elseif (-not (Focus-Harness)) {
                Check $false "12 harness not foreground ($($script:focusFg)); no input sent"
            } else {
                $cx = [int](($primary.L + $primary.R) / 2)
                $cy = [int](($primary.T + $primary.B) / 2)
                [void][In]::SetCursorPos($cx, $cy)
                Wait 50
                $main = [In]::FindWindow("TransLay.Main", "TransLay")
                [void][In]::PostMessage($main, 0x007E, [IntPtr]32, [IntPtr]::Zero)
                Wait 200
                Hotkey
                $vis12 = Wait-Until { Test-AllVisible } 1500
                $closed12 = $false
                if ($vis12) {
                    Tap 0x1B
                    $closed12 = Wait-Until { Test-AllHidden } 1000
                }
                Wait 2000
                $delta12 = (Count-Rebuilt $log) - $script:rebuiltAfter11
                Check ($vis12 -and $closed12 -and $delta12 -eq 1) "12 visible=$vis12 closed=$closed12 rebuilt delta=$delta12"
            }

            $main = [In]::FindWindow("TransLay.Main", "TransLay")
            $posted = $false
            if ($main -ne [IntPtr]::Zero) {
                $posted = [In]::PostMessage($main, 0x0111, [IntPtr]2, [IntPtr]::Zero)
            }
            $null = $proc.Handle
            $quit = $proc.WaitForExit(2000)
            $proc.Refresh()
            $code = if ($proc.HasExited) { $proc.ExitCode } else { -1 }
            Check ($posted -and $quit -and $code -eq 0) "13 WM_COMMAND ID_EXIT posted=$posted exited=$quit code=$code"
        }
    }
} catch {
    Check $false ("script error: " + $_.Exception.Message)
} finally {
    try { Release-All } catch {}
    if ($script:form) {
        try { $script:form.Close() } catch {}
        try { $script:form.Dispose() } catch {}
        $script:form = $null
    }
    if ($script:bmp) {
        try { $script:bmp.Dispose() } catch {}
        $script:bmp = $null
    }
    foreach ($id in @($started)) {
        $alive = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($alive -and -not $alive.HasExited) {
            $mainLeft = [In]::FindWindow("TransLay.Main", "TransLay")
            if ($mainLeft -ne [IntPtr]::Zero) {
                [void][In]::PostMessage($mainLeft, 0x0111, [IntPtr]2, [IntPtr]::Zero)
                [void]$alive.WaitForExit(1500)
                $alive.Refresh()
            }
            if (-not $alive.HasExited) {
                Stop-Process -Id $id -Force -ErrorAction SilentlyContinue
                Write-Output "KILLED $id"
            }
        }
    }
}

Write-Output ("SUMMARY pass={0} fail={1} skip={2}" -f $script:pass, $script:fail, $script:skip)
if ($script:fail -gt 0) { exit 1 }
exit 0
