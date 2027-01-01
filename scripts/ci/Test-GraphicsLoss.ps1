<#
.SYNOPSIS
  Runs a test build of the app that loses its graphics device, and checks that it comes back (#131).

.DESCRIPTION
  The exe must be built with the Cargo feature graphics-loss-test. It removes its own DX12
  device (ID3D12Device5::RemoveDevice) THL_TEST_GRAPHICS_LOSS times, 3 s after each window is
  built, which is what the app sees when Windows restarts the graphics driver. Works with the
  software renderer of a CI runner.

  Clears the logs in the app's real data folder and moves the focus around, so it refuses to
  run outside CI. -Force overrides that, for a test PC.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
if (-not $env:CI -and -not $Force) {
    throw 'This test deletes the logs of the Teams HA Link of this user. It runs in CI only; use -Force on a test PC.'
}
$exePath = (Resolve-Path $Exe).Path
$logs = Join-Path $env:LOCALAPPDATA 'TeamsHaLink\logs'

# Not Process.MainWindowHandle: winit's helper window counts as visible there, so it is never 0.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class AppWindows {
    private delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumProc proc, IntPtr param);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int max);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hwnd, int command);
    [DllImport("user32.dll")] private static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr hwnd, ref Point point);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr wp, IntPtr lp);
    private struct Rect { public int Left, Top, Right, Bottom; }
    private struct Point { public int X, Y; }

    // The camera popup, while it is on the screen; zero otherwise.
    public static IntPtr Popup() {
        IntPtr hwnd = FindWindow("TeamsHaLinkPopup", null);
        return IsWindowVisible(hwnd) ? hwnd : IntPtr.Zero;
    }
    public static string Text(IntPtr hwnd) {
        var text = new StringBuilder(256);
        GetWindowText(hwnd, text, text.Capacity);
        return text.ToString();
    }
    // A click on the only button of the popup, which is along its bottom. The real mouse goes
    // there too: a mouse elsewhere ends a press.
    public static void ClickPopupButton(IntPtr hwnd) {
        Rect r;
        GetClientRect(hwnd, out r);
        int x = r.Right / 2, y = r.Bottom - 24;
        var at = new Point { X = x, Y = y };
        ClientToScreen(hwnd, ref at);
        SetCursorPos(at.X, at.Y);
        System.Threading.Thread.Sleep(50);
        foreach (uint msg in new uint[] { 0x200, 0x201, 0x202 }) PostMessage(hwnd, msg, IntPtr.Zero, (IntPtr)(y << 16 | x));
        System.Threading.Thread.Sleep(150);
    }

    public static IntPtr Find(uint pid, string title) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, param) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            var text = new StringBuilder(256);
            GetWindowText(hwnd, text, text.Capacity);
            if (owner == pid && text.ToString() == title) { found = hwnd; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static uint ForegroundPid() {
        uint pid;
        GetWindowThreadProcessId(GetForegroundWindow(), out pid);
        return pid;
    }
    // Windows lets a process take the foreground only after input; an Alt press counts.
    public static void Activate(IntPtr hwnd) {
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, 2, UIntPtr.Zero);
        SetForegroundWindow(hwnd);
    }
    public static string Place(IntPtr hwnd) {
        Rect r;
        return GetWindowRect(hwnd, out r) ? r.Left + "," + r.Top + "," + r.Right + "," + r.Bottom : "none";
    }
    public static void Move(IntPtr hwnd, int x, int y, int w, int h) { SetWindowPos(hwnd, IntPtr.Zero, x, y, w, h, 0x14); }
    public static void Maximize(IntPtr hwnd) { ShowWindow(hwnd, 3); }
    public static bool Maximized(IntPtr hwnd) { return IsZoomed(hwnd); }

    // Windows of the process with exactly this title: how many exist, and how many are visible.
    public static int[] Count(uint pid, string title) {
        int all = 0, visible = 0;
        EnumWindows((hwnd, param) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            var text = new StringBuilder(256);
            GetWindowText(hwnd, text, text.Capacity);
            if (owner == pid && text.ToString() == title) {
                all++;
                if (IsWindowVisible(hwnd)) visible++;
            }
            return true;
        }, IntPtr.Zero);
        return new[] { all, visible };
    }
}
'@

$title = 'Teams HA Link'
$ready = 'graphics device ready'
$rebuilt = 'built again after the lost graphics device'

# Waits until $Condition holds without a break for $HoldSeconds; throws $Message after the limit.
function Wait-Until([scriptblock]$Condition, [string]$Message, [int]$HoldSeconds = 0, [int]$LimitSeconds = 30) {
    $deadline = (Get-Date).AddSeconds($LimitSeconds)
    $since = $null
    while ($true) {
        if (& $Condition) {
            if (-not $since) { $since = Get-Date }
            if (((Get-Date) - $since).TotalSeconds -ge $HoldSeconds) { return }
        }
        else { $since = $null }
        if ((Get-Date) -ge $deadline) { throw $Message }
        Start-Sleep -Milliseconds 250
    }
}

# Exactly one window of the app exists (a lost one is really gone), and it stays visible or hidden.
function Assert-Window($App, [int]$Visible, [string]$Message) {
    try {
        Wait-Until -HoldSeconds 2 -Message $Message -Condition {
            $count = [AppWindows]::Count($App.Id, $title)
            $count[0] -eq 1 -and $count[1] -eq $Visible
        }
    }
    catch {
        $count = [AppWindows]::Count($App.Id, $title)
        throw "$Message (windows: $($count[0]), visible: $($count[1]))"
    }
}

function Read-AppLog {
    (Get-ChildItem $logs -File -ErrorAction SilentlyContinue | Sort-Object Name | Get-Content -Raw) -join "`n"
}

function Measure-Text([string]$Text, [string]$Pattern) {
    ([regex]::Matches($Text, [regex]::Escape($Pattern))).Count
}

# Starts the app with so many losses, waits until every window has its device (or the app ends),
# and runs the check. $Prepare runs when the first window is there, before its loss.
function Invoke-Scenario([string]$Name, [int]$Losses, [string[]]$Arguments, [scriptblock]$Check, [int]$WaitSeconds, [int]$LossAfter = 3, [string]$LossAt, [scriptblock]$Prepare) {
    Write-Output "=== $Name"
    if (Test-Path $logs) { Remove-Item (Join-Path $logs '*') -Force }
    $env:THL_TEST_GRAPHICS_LOSS = "$Losses"
    $env:THL_TEST_GRAPHICS_LOSS_AFTER = "$LossAfter"
    $env:THL_TEST_GRAPHICS_LOSS_AT = $LossAt
    $start = @{ FilePath = $exePath; PassThru = $true }
    if ($Arguments) { $start.ArgumentList = $Arguments }
    $app = Start-Process @start
    $null = $app.Handle # keeps the exit code readable
    $ok = $false
    try {
        if ($Prepare) {
            $hidden = $Arguments -contains '--autostart'
            Wait-Until -Message 'the first window did not open' -Condition {
                $count = [AppWindows]::Count($app.Id, $title)
                $count[0] -eq 1 -and ($hidden -or $count[1] -eq 1) -and (Read-AppLog) -match $ready
            }
            & $Prepare $app
            if ($LossAt -ne 'show' -and (Read-AppLog) -match 'the graphics device is lost') { throw 'the device was lost before the test was ready; raise LossAfter' }
        }
        Wait-Until -LimitSeconds $WaitSeconds -Message "no '$ready' for every window in $WaitSeconds s" -Condition {
            $log = Read-AppLog
            $app.HasExited -or ((Measure-Text $log $ready) -gt $Losses -and (Measure-Text $log $rebuilt) -ge $Losses)
        }
        # A crash in native code leaves nothing in the app's log.
        if ($app.HasExited) { Write-Output ('the app exited with code 0x{0:X8}' -f $app.ExitCode) }
        & $Check $app
        $ok = $true
        Write-Output "ok: $Name"
    }
    finally {
        if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
        if (-not $ok) { Write-Output '--- app log ---' }
        Read-AppLog
        Remove-Item Env:THL_TEST_GRAPHICS_LOSS, Env:THL_TEST_GRAPHICS_LOSS_AFTER, Env:THL_TEST_GRAPHICS_LOSS_AT -ErrorAction SilentlyContinue
    }
}

# The Windows error code behind the loss is in the log, and errors do not flood it.
function Assert-Reason([string]$Log) {
    if ($Log -notmatch 'the graphics device is lost.*reason=.*0x887A0005') { throw 'the log does not say why Windows removed the device' }
    if ($Log -notmatch 'window: graphics error.*0x887A0005') { throw 'the log does not have the Windows error code of the loss' }
    $lines = Measure-Text $Log 'window: graphics error'
    if ($lines -gt 40) { throw "$lines graphics errors in the log" }
}

function Assert-Survived($App, [int]$Losses) {
    if ($App.HasExited) { throw "the app exited with code $($App.ExitCode)" }
    $log = Read-AppLog
    $built = Measure-Text $log $rebuilt
    if ($built -ne $Losses) { throw "the window was built again $built times, expected $Losses" }
    if ((Measure-Text $log 'Failed to create staging buffer') -ne $Losses) { throw 'the log does not show the panic of #131 once per loss' }
    if ((Measure-Text $log 'Teams HA Link starting') -ne 1) { throw 'the app started more than once' }
    if ($Losses -gt 0) { Assert-Reason $log }
}

function Invoke-SecondLaunch {
    $second = Start-Process -FilePath $exePath -PassThru
    if (-not $second.WaitForExit(20000)) { $second.Kill(); throw 'the second launch kept running' }
}

# Gives the window of another program the focus, as when the user works there.
function Enter-OtherApp {
    Wait-Until -Message 'the other program did not get the focus' -Condition {
        [AppWindows]::Activate([AppWindows]::Find($other.Id, 'THL other program'))
        [AppWindows]::ForegroundPid() -eq $other.Id
    }
}

Invoke-Scenario 'hidden, no loss (what the checks compare with)' 0 @('--autostart') -WaitSeconds 60 -Check {
    param($App)
    Assert-Window $App 0 'the window is not hidden after a start in the tray'
    Assert-Survived $App 0
}

Invoke-Scenario 'the window is open' 2 @() -WaitSeconds 90 -Check {
    param($App)
    Assert-Window $App 1 'the window did not come back'
    Assert-Survived $App 2
}

# The call that gives the window its new size then fails before wgpu has noticed the loss, with
# an ordinary error (#139).
Invoke-Scenario 'the device is lost while the window changes size' 2 @() -WaitSeconds 90 -LossAt 'resize' -Check {
    param($App)
    Assert-Window $App 1 'the window did not come back'
    Assert-Survived $App 2
    if ((Measure-Text (Read-AppLog) 'ResizeBuffers failed') -lt 1) { throw 'the loss did not come while the window got its new size' }
}

Invoke-Scenario 'hidden in the tray' 2 @('--autostart') -WaitSeconds 90 -Check {
    param($App)
    Assert-Window $App 0 'the hidden window came up by itself'
    Assert-Survived $App 2
    # The new window works: a second launch brings it up.
    Invoke-SecondLaunch
    Assert-Window $App 1 'the window does not open any more'
    if ($App.HasExited) { throw 'the app exited when its window was opened' }
}

# A camera popup is open, and its button is clicked and off, while the window is lost twice.
# The popup has its own thread and is drawn without the graphics device: it must not notice.
Add-Type -AssemblyName System.Drawing
$bitmap = New-Object System.Drawing.Bitmap 320, 180
$stream = New-Object System.IO.MemoryStream
$bitmap.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
# Long enough for two losses, which take about 30 s, also on a slow runner.
$keepOpen = 60
# The app opens this popup at its start.
function Use-TestPopup([hashtable]$Button) {
    $env:THL_TEST_GRAPHICS_LOSS_POPUP = @{
        id = 'test'; title = 'Door'; image = [Convert]::ToBase64String($stream.ToArray()); timeout = 120; keep_open_time = $keepOpen
        buttons = @(@{ id = 'open'; title = 'Open' } + $Button)
    } | ConvertTo-Json -Compress -Depth 4
}
# When the app logged the first line with this text.
function Get-LogTime([string]$Text) {
    if ((Read-AppLog) -notmatch "(?m)^(\S+Z) .*$([regex]::Escape($Text))") { throw "not in the log: $Text" }
    [DateTimeOffset]::Parse($Matches[1], [cultureinfo]::InvariantCulture)
}
$stays = 'camera popup button clicked; the popup stays open'
try {
    Use-TestPopup @{ confirm = $true; keep_open = $true }
    Invoke-Scenario 'a camera popup stays open after a click' 2 @() -WaitSeconds 90 -LossAfter 10 -Prepare {
        Wait-Until { [AppWindows]::Popup() -ne [IntPtr]::Zero } 'the popup did not open' -LimitSeconds 8
        $script:popup = [AppWindows]::Popup()
        # Clicks count only after 0.7 s; the first one asks, the second one is the answer.
        foreach ($i in 1, 2) {
            Start-Sleep -Seconds 1
            [AppWindows]::ClickPopupButton($script:popup)
        }
        Wait-Until { (Measure-Text (Read-AppLog) $stays) -eq 1 } 'the click on the button did not count' -LimitSeconds 3
    } -Check {
        param($App)
        Assert-Window $App 1 'the window did not come back'
        Assert-Survived $App 2
        if ([AppWindows]::Popup() -ne $script:popup) { throw 'the popup did not stay open' }
        $text = [AppWindows]::Text($script:popup)
        if ($text -notlike 'Open: *') { throw "the popup does not show that its button was used: $text" }
        foreach ($i in 1, 2, 3) {
            Start-Sleep -Seconds 1
            [AppWindows]::ClickPopupButton($script:popup)
        }
        if ([AppWindows]::Popup() -ne $script:popup) { throw 'a click on the used button closed the popup' }
        if ([AppWindows]::Text($script:popup) -ne $text) { throw 'a click on the used button changed it' }
        if ((Measure-Text (Read-AppLog) $stays) -ne 1) { throw 'the used button counted again' }
        Wait-Until { [AppWindows]::Popup() -eq [IntPtr]::Zero } 'the popup stays open for ever' -LimitSeconds 90
        # Both times from the log of the app, so a slow check does not count.
        $open = ((Get-LogTime 'camera popup closed: its time is up') - (Get-LogTime $stays)).TotalSeconds
        Write-Output "the popup closed $open s after the click"
        if ([Math]::Abs($open - $keepOpen) -gt 4) { throw "expected about $keepOpen s" }
    }

    # The click says how long ago the popup was asked for, also when the window was built again
    # in between (#144).
    Use-TestPopup @{}
    Invoke-Scenario 'a click in a camera popup after the window was built again' 1 @() -WaitSeconds 90 -LossAfter 6 -Check {
        param($App)
        Assert-Window $App 1 'the window did not come back'
        Assert-Survived $App 1
        [AppWindows]::ClickPopupButton([AppWindows]::Popup())
        Wait-Until { [AppWindows]::Popup() -eq [IntPtr]::Zero } 'the click did not count' -LimitSeconds 5
        if ((Read-AppLog) -notmatch 'TEST: popup/result.*"elapsed_ms\\*":(\d+)') { throw 'no answer with elapsed_ms' }
        $elapsed = [int]$Matches[1] / 1000
        $click = Get-LogTime 'TEST: popup/result'
        $asked = ($click - (Get-LogTime 'camera popup requested')).TotalSeconds
        $built = ($click - (Get-LogTime $rebuilt)).TotalSeconds
        Write-Output "elapsed_ms: $elapsed s; asked for $asked s before the click, window built again $built s before it"
        if ($asked - $built -lt 5) { throw 'the window was built again too early for this check' }
        if ([Math]::Abs($elapsed - $asked) -gt 1) { throw 'elapsed_ms does not count from the request' }
    }
}
finally {
    Remove-Item Env:THL_TEST_GRAPHICS_LOSS_POPUP -ErrorAction SilentlyContinue
}

# A window of another program, for the focus.
$form = 'Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.Form; $f.Text = ''THL other program''; [void]$f.ShowDialog()'
$other = Start-Process powershell.exe -ArgumentList '-NoProfile', '-STA', '-Command', "`"$form`"" -PassThru
try {
    Wait-Until { [AppWindows]::Find($other.Id, 'THL other program') -ne [IntPtr]::Zero } 'the other program did not start'
    # The loss shows in the very frame that should bring the window up (#139).
    Invoke-Scenario 'the user opens the window from the tray while the device is lost' 1 @('--autostart') -WaitSeconds 90 -LossAfter 0 -LossAt 'show' -Prepare {
        Enter-OtherApp
        Invoke-SecondLaunch
    } -Check {
        param($App)
        Assert-Window $App 1 'the window did not come up'
        Assert-Survived $App 1
        if ([AppWindows]::ForegroundPid() -ne $App.Id) { throw 'the window the user opened does not have the focus' }
    }
    foreach ($maximized in $false, $true) {
        $kind = if ($maximized) { 'maximised' } else { 'moved' }
        Invoke-Scenario "the user works in another program ($kind window)" 1 @() -WaitSeconds 90 -LossAfter 15 -Prepare {
            param($App)
            $hwnd = [AppWindows]::Find($App.Id, $title)
            [AppWindows]::Move($hwnd, 130, 40, 640, 560)
            $script:place = [AppWindows]::Place($hwnd)
            Write-Output "place before the loss: $script:place"
            if ($maximized) { [AppWindows]::Maximize($hwnd) }
            Enter-OtherApp
        } -Check {
            param($App)
            Assert-Window $App 1 'the window did not come back'
            Assert-Survived $App 1
            $hwnd = [AppWindows]::Find($App.Id, $title)
            $now = [AppWindows]::Place($hwnd)
            if ($now -ne $script:place) { throw "the window is at $now, expected $script:place" }
            if ([AppWindows]::ForegroundPid() -ne $other.Id) { throw 'the window took the focus' }
            if ($maximized) {
                # Going to the window maximises it again.
                Invoke-SecondLaunch
                Wait-Until { [AppWindows]::Maximized($hwnd) } 'the window is not maximised again once it has the focus'
            }
        }
    }
}
finally {
    if (-not $other.HasExited) { $other.Kill() }
}

# As the first start after an update, with every window lost at once: the start is confirmed
# to the update watch before the app gives up, so the update is not undone (#139).
$token = '0123456789abcdef'
$confirmed = New-Object System.Threading.EventWaitHandle $false, ManualReset, "Local\TeamsHaLink-start-$token"
Invoke-Scenario 'a driver that keeps failing' 999 @('--autostart', '--confirm-start', $token) -WaitSeconds 120 -LossAfter 0 -Check {
    param($App)
    if (-not $App.HasExited) { throw 'the app keeps trying for ever' }
    if ($App.ExitCode -ne 2) { throw "exit code $($App.ExitCode), expected 2" }
    $log = Read-AppLog
    $built = Measure-Text $log $rebuilt
    if ($built -ne 5) { throw "the window was built again $built times, expected 5" }
    if ($log -notmatch 'the app stops: the graphics device was lost too often') { throw 'the log does not say why the app stopped' }
    if (-not $confirmed.WaitOne(0)) { throw 'the app stopped before it confirmed its start to the update watch' }
    # Whether Windows shows it depends on the runner; the app must have tried, and not hang on it.
    if ($log -notmatch 'told the user with a notification|the stop notification') { throw 'the app did not try to tell the user' }
    Assert-Reason $log
}
