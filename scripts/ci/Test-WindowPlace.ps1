<#
.SYNOPSIS
  Checks that the window keeps its size and place when the display falls back to another
  scale while the graphics device is lost, as when Windows restarts the graphics driver.

.DESCRIPTION
  The exe must be built with the Cargo feature graphics-loss-test. The test sets the real
  scale of the display to 150%, lets the app lose its device just after the scale drops to
  100%, and puts the scale back before or after the window is built again. Last, it drags
  the window between the scale coming back and the loss: then the new place counts.

  A display without 150% is an error in CI, so the test cannot drop out unseen; on a test
  PC it is a warning.

  Changes the display settings and clears the logs in the app's real data folder, so it
  refuses to run outside CI. -Force overrides that, for a test PC.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
if (-not $env:CI -and -not $Force) {
    throw 'This test changes the display settings and deletes the logs of the Teams HA Link of this user. It runs in CI only; use -Force on a test PC.'
}
$exePath = (Resolve-Path $Exe).Path
$logs = Join-Path $env:LOCALAPPDATA 'TeamsHaLink\logs'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Screen {
    [StructLayout(LayoutKind.Sequential)] private struct Header { public int Type, Size, AdapterLow, AdapterHigh; public uint Id; }
    [StructLayout(LayoutKind.Sequential)] private struct GetScale { public Header Head; public int Min, Current, Max; }
    [StructLayout(LayoutKind.Sequential)] private struct SetScale { public Header Head; public int Value; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct Mode {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Device;
        public short SpecVersion, DriverVersion, Size, DriverExtra;
        public int Fields, X, Y, Orientation, FixedOutput;
        public short Color, Duplex, YResolution, TTOption, Collate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Form;
        public short LogPixels;
        public int BitsPerPel, Width, Height, Flags, Frequency, IcmMethod, IcmIntent, MediaType, DitherType, R1, R2, PanWidth, PanHeight;
    }
    private struct Rect { public int Left, Top, Right, Bottom; }
    private delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern int GetDisplayConfigBufferSizes(uint flags, out uint paths, out uint modes);
    [DllImport("user32.dll")] private static extern int QueryDisplayConfig(uint flags, ref uint paths, byte[] path, ref uint modes, byte[] mode, IntPtr id);
    [DllImport("user32.dll")] private static extern int DisplayConfigGetDeviceInfo(ref GetScale info);
    [DllImport("user32.dll")] private static extern int DisplayConfigSetDeviceInfo(ref SetScale info);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool EnumDisplaySettings(string device, int index, ref Mode mode);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int ChangeDisplaySettings(ref Mode mode, int flags);
    [DllImport("user32.dll")] private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc proc, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool SystemParametersInfo(uint action, uint param, ref int value, uint flags);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern void mouse_event(uint flags, int x, int y, uint data, IntPtr extra);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);

    private static void Aware() { SetThreadDpiAwarenessContext((IntPtr)(-4)); }

    public static string Resolution(int width, int height) {
        var mode = new Mode();
        mode.Size = (short)Marshal.SizeOf(typeof(Mode));
        string all = "";
        for (int i = 0; EnumDisplaySettings(null, i, ref mode); i++) {
            string size = mode.Width + "x" + mode.Height;
            if (!all.Contains(size)) all += size + " ";
            if (mode.Width == width && mode.Height == height) return "set: " + ChangeDisplaySettings(ref mode, 0);
        }
        return "not available, only " + all;
    }
    private static Header First(int type, int size) {
        uint paths, modes;
        GetDisplayConfigBufferSizes(2, out paths, out modes);
        var path = new byte[72 * paths];
        QueryDisplayConfig(2, ref paths, path, ref modes, new byte[64 * modes], IntPtr.Zero);
        // The source of the first path: its adapter and id.
        return new Header { Type = type, Size = size, AdapterLow = BitConverter.ToInt32(path, 0), AdapterHigh = BitConverter.ToInt32(path, 4), Id = BitConverter.ToUInt32(path, 8) };
    }
    // Steps of the scale, relative to what Windows recommends. This is what the Settings app uses.
    public static int[] Scales() {
        var info = new GetScale { Head = First(-3, Marshal.SizeOf(typeof(GetScale))) };
        return new[] { DisplayConfigGetDeviceInfo(ref info), info.Min, info.Current, info.Max };
    }
    public static int SetStep(int value) {
        var info = new SetScale { Head = First(-4, Marshal.SizeOf(typeof(SetScale))), Value = value };
        return DisplayConfigSetDeviceInfo(ref info);
    }
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, param) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            var text = new StringBuilder(64);
            GetWindowText(hwnd, text, 64);
            if (owner == pid && text.ToString() == "Teams HA Link") { found = hwnd; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static void Move(IntPtr hwnd, int x, int y) { Aware(); SetWindowPos(hwnd, IntPtr.Zero, x, y, 0, 0, 0x15); }
    // Whether a dragged window moves along with the mouse, as on a PC, or only its outline.
    public static bool DragsContents() { int on = 0; SystemParametersInfo(0x26, 0, ref on, 0); return on != 0; }
    // For this session only.
    public static void SetDragsContents(bool on) { int unused = 0; SystemParametersInfo(0x25, on ? 1u : 0u, ref unused, 0); }
    // Drags the window by its title bar with the mouse.
    public static void Drag(IntPtr hwnd, int dx, int dy) {
        Aware();
        Rect o;
        if (!GetWindowRect(hwnd, out o)) return;
        int x = o.Left + 300, y = o.Top + 20;
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(100);
        mouse_event(2, 0, 0, 0, IntPtr.Zero);
        for (int i = 1; i <= 10; i++) {
            System.Threading.Thread.Sleep(30);
            SetCursorPos(x + dx * i / 10, y + dy * i / 10);
        }
        System.Threading.Thread.Sleep(100);
        mouse_event(4, 0, 0, 0, IntPtr.Zero);
    }
    // Scale, corner and inner size, in physical pixels.
    public static int[] Window(IntPtr hwnd) {
        Aware();
        Rect o, c;
        if (!GetWindowRect(hwnd, out o) || !GetClientRect(hwnd, out c)) return null;
        return new[] { (int)GetDpiForWindow(hwnd), o.Left, o.Top, c.Right, c.Bottom };
    }
}
'@

function Read-AppLog { (Get-ChildItem $logs -File -ErrorAction SilentlyContinue | Sort-Object Name | Get-Content -Raw) -join "`n" }
function Measure-Log([string]$Text) { ([regex]::Matches((Read-AppLog), [regex]::Escape($Text))).Count }
function Wait-Until([scriptblock]$Condition, [string]$Message, [int]$LimitSeconds = 30) {
    $deadline = (Get-Date).AddSeconds($LimitSeconds)
    while (-not (& $Condition)) {
        if ((Get-Date) -ge $deadline) { throw $Message }
        Start-Sleep -Milliseconds 100
    }
}
function Get-Place { ([Screen]::Window([Screen]::Find($app.Id))) -join ' ' }

Write-Output "1920x1080 $([Screen]::Resolution(1920, 1080))"
Start-Sleep -Seconds 2
$scales = [Screen]::Scales()
Write-Output "scales (result, lowest, current, highest): $scales"
$normal = $scales[1] + 2
if ($scales[0] -ne 0 -or $normal -gt $scales[3]) {
    $message = 'this display has no scale of 150%, which the test of the window place needs'
    if ($env:CI) { throw $message }
    Write-Output "::warning::$message; skipped"
    return
}
$lost = 'the graphics device is lost'
$built = 'built again after the lost graphics device'
# The loss comes so long after the window was built. The scale drops at $dropAfter: more than
# 10 s after the last change, so the app sees a new one, and well within 10 s of the loss, so
# the two belong together (core/place.rs). That leaves seconds on both sides on a slow machine.
$lossAfter = 17
$dropAfter = 12
# As on a PC; on a CI machine it is off.
$contents = [Screen]::DragsContents()
[Screen]::SetDragsContents($true)
Write-Output "a dragged window shows its contents: $contents, now $([Screen]::DragsContents())"
function Wait-Place([string]$Expected) {
    # Lets Windows finish first, then waits for the place, and checks that it stays.
    Start-Sleep -Milliseconds 1500
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Place) -ne $Expected -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    Start-Sleep -Milliseconds 1000
    Get-Place
}
try {
    foreach ($name in 'the scale is back before the window', 'the window is back before the scale', 'the user drags the window before the loss') {
        $backFirst = $name -like 'the scale *'
        $drag = $name -like 'the user *'
        Write-Output "=== $name"
        if ([Screen]::SetStep($normal) -ne 0) { throw 'the scale could not be set' }
        Start-Sleep -Seconds 2
        if (Test-Path $logs) { Remove-Item (Join-Path $logs '*') -Force }
        $env:THL_TEST_GRAPHICS_LOSS = '2'
        $env:THL_TEST_GRAPHICS_LOSS_AFTER = "$lossAfter"
        $app = Start-Process $exePath -PassThru
        try {
            Wait-Until { [Screen]::Find($app.Id) -ne [IntPtr]::Zero -and (Measure-Log 'graphics device ready') -eq 1 } 'the window did not open'
            $builtAt = Get-Date
            Start-Sleep -Seconds 1
            [Screen]::Move([Screen]::Find($app.Id), 300, 40)
            Start-Sleep -Seconds 1
            $start = Get-Place
            Write-Output "start (dpi, left, top, inner width, inner height): $start"
            if ($start -notlike '144 *') { throw 'the window is not at 150%' }
            foreach ($round in 1, 2) {
                $wait = ($builtAt.AddSeconds($dropAfter) - (Get-Date)).TotalMilliseconds
                if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
                if ([Screen]::SetStep($scales[1]) -ne 0) { throw 'the scale could not be set' }
                Start-Sleep -Milliseconds 800
                Write-Output "round ${round}, at 100%: $(Get-Place)"
                if ($drag) {
                    $null = [Screen]::SetStep($normal)
                    Start-Sleep -Milliseconds 1000
                    [Screen]::Drag([Screen]::Find($app.Id), 120, 60)
                    Start-Sleep -Milliseconds 300
                    $before = $start
                    $start = Get-Place
                    Write-Output "round ${round}, dragged: $start"
                    if ($start -eq $before -or $start -notlike '144 *') { throw 'the window could not be dragged' }
                }
                if ((Measure-Log $lost) -ge $round) { throw 'the device was lost too early' }
                Wait-Until { (Measure-Log $lost) -ge $round } 'the device was not lost'
                if ($backFirst) { $null = [Screen]::SetStep($normal) }
                Wait-Until { (Measure-Log $built) -ge $round } 'the window was not built again'
                $builtAt = Get-Date
                if (-not $backFirst -and -not $drag) { Start-Sleep -Milliseconds 500; Write-Output "built again at 100%: $(Get-Place)"; $null = [Screen]::SetStep($normal) }
                $now = Wait-Place $start
                Write-Output "round ${round}, after: $now"
                if ($now -ne $start) { Write-Output "FAILED: expected $start"; $failed = $true }
            }
        }
        finally {
            if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
            if ($failed) { Read-AppLog }
        }
    }
}
finally {
    $null = [Screen]::SetStep($scales[2])
    [Screen]::SetDragsContents($contents)
    Remove-Item Env:THL_TEST_GRAPHICS_LOSS, Env:THL_TEST_GRAPHICS_LOSS_AFTER -ErrorAction SilentlyContinue
}
if ($failed) { throw 'the window did not keep its size and place' }
Write-Output 'ok: the window keeps its size and place'
