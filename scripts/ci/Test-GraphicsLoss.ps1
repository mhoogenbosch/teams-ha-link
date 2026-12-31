<#
.SYNOPSIS
  Runs a test build of the app that loses its graphics device, and checks that it comes back (#131).

.DESCRIPTION
  The exe must be built with the Cargo feature graphics-loss-test. It removes its own DX12
  device (ID3D12Device5::RemoveDevice) THL_TEST_GRAPHICS_LOSS times, 3 s after each window is
  built, which is what the app sees when Windows restarts the graphics driver. Works with the
  software renderer of a CI runner. Uses the app's real data folder, so not for a PC in use.
#>
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Exe)

$ErrorActionPreference = 'Stop'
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

# One window of the app exists (a lost one is really gone), and it is visible or not.
function Assert-Window($App, [int]$Visible, [string]$Message) {
    $count = [AppWindows]::Count($App.Id, 'Teams HA Link')
    if ($count[0] -ne 1 -or $count[1] -ne $Visible) {
        throw "$Message (windows: $($count[0]), visible: $($count[1]))"
    }
}

function Read-AppLog {
    (Get-ChildItem $logs -File -ErrorAction SilentlyContinue | Sort-Object Name | Get-Content -Raw) -join "`n"
}

function Measure-Text([string]$Text, [string]$Pattern) {
    ([regex]::Matches($Text, [regex]::Escape($Pattern))).Count
}

# Starts the app with so many losses, waits until $Until matches $Times more often than before
# (or the app ends), and returns the new part of the log.
function Invoke-Scenario([string]$Name, [int]$Losses, [string[]]$Arguments, [scriptblock]$Check, [int]$WaitSeconds) {
    Write-Output "=== $Name"
    if (Test-Path $logs) { Remove-Item (Join-Path $logs '*') -Force }
    $env:THL_TEST_GRAPHICS_LOSS = "$Losses"
    $start = @{ FilePath = $exePath; PassThru = $true }
    if ($Arguments) { $start.ArgumentList = $Arguments }
    $app = Start-Process @start
    $null = $app.Handle # keeps the exit code readable
    $ok = $false
    try {
        $deadline = (Get-Date).AddSeconds($WaitSeconds)
        while ((Get-Date) -lt $deadline -and -not $app.HasExited -and
            (Measure-Text (Read-AppLog) 'built again after the lost graphics device') -lt $Losses) {
            Start-Sleep -Milliseconds 500
        }
        Start-Sleep -Seconds 5
        $app.Refresh()
        & $Check $app (Read-AppLog)
        $ok = $true
        Write-Output "ok: $Name"
    }
    finally {
        if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
        if (-not $ok) { Write-Output '--- app log ---' }
        Read-AppLog
        Remove-Item Env:THL_TEST_GRAPHICS_LOSS -ErrorAction SilentlyContinue
    }
}

function Assert-Survived($App, [string]$Log, [int]$Losses) {
    if ($App.HasExited) { throw "the app exited with code $($App.ExitCode)" }
    $built = Measure-Text $Log 'built again after the lost graphics device'
    if ($built -ne $Losses) { throw "the window was built again $built times, expected $Losses" }
    if ((Measure-Text $Log 'Failed to create staging buffer') -ne $Losses) { throw 'the log does not show the panic of #131 once per loss' }
    if ((Measure-Text $Log 'Teams HA Link starting') -ne 1) { throw 'the app started more than once' }
}

Invoke-Scenario 'hidden, no loss (what the checks compare with)' 0 @('--autostart') -WaitSeconds 60 -Check {
    param($App, $Log)
    Assert-Survived $App $Log 0
    Assert-Window $App 0 'the window is not hidden after a start in the tray'
}

Invoke-Scenario 'the window is open' 2 @() -WaitSeconds 60 -Check {
    param($App, $Log)
    Assert-Survived $App $Log 2
    Assert-Window $App 1 'the window did not come back'
}

Invoke-Scenario 'hidden in the tray' 2 @('--autostart') -WaitSeconds 60 -Check {
    param($App, $Log)
    Assert-Survived $App $Log 2
    Assert-Window $App 0 'the hidden window came up by itself'
    # The new window works: a second launch brings it up.
    $second = Start-Process -FilePath $exePath -PassThru
    if (-not $second.WaitForExit(20000)) { $second.Kill(); throw 'the second launch kept running' }
    Start-Sleep -Seconds 3
    $App.Refresh()
    if ($App.HasExited) { throw 'the app exited when its window was opened' }
    Assert-Window $App 1 'the window does not open any more'
}

Invoke-Scenario 'a driver that keeps failing' 999 @('--autostart') -WaitSeconds 90 -Check {
    param($App, $Log)
    if (-not $App.HasExited) { throw 'the app keeps trying for ever' }
    if ($App.ExitCode -ne 2) { throw "exit code $($App.ExitCode), expected 2" }
    $built = Measure-Text $Log 'built again after the lost graphics device'
    if ($built -ne 5) { throw "the window was built again $built times, expected 5" }
    if ($Log -notmatch 'the app stops: the graphics device was lost too often') { throw 'the log does not say why the app stopped' }
}
