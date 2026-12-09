param(
    [Parameter(Mandatory)] [string]$Installer,
    [Parameter(Mandatory)] [ValidateSet('Settings', 'Usage', 'Hover')] [string]$Scenario
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class DesktopTest {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    delegate bool EnumWindowProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowProc callback, IntPtr param);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int capacity);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect bounds);
    [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr info);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr info);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr wp, IntPtr lp, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr wp, IntPtr lp);

    public static IntPtr FindWindow(uint pid, string windowTitle, IntPtr exclude) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, param) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != pid || hwnd == exclude || !IsWindowVisible(hwnd)) return true;
            var title = new StringBuilder(128);
            GetWindowText(hwnd, title, title.Capacity);
            if (title.ToString() != windowTitle) return true;
            found = hwnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    public static bool Responds(IntPtr hwnd) {
        IntPtr reply;
        return SendMessageTimeout(hwnd, 0, IntPtr.Zero, IntPtr.Zero, 3, 1500, out reply) != IntPtr.Zero;
    }

    public static void OpenPopover() {
        byte[] keys = { 0x11, 0x12, 0x54 }; // Ctrl+Alt+T
        foreach (byte key in keys) keybd_event(key, 0, 0, UIntPtr.Zero);
        Array.Reverse(keys);
        foreach (byte key in keys) keybd_event(key, 0, 2, UIntPtr.Zero);
    }

    public static void Click() {
        mouse_event(2, 0, 0, 0, UIntPtr.Zero);
        mouse_event(4, 0, 0, 0, UIntPtr.Zero);
    }

    public static bool MoveIntoPopover(IntPtr hwnd) {
        Rect bounds;
        return GetWindowRect(hwnd, out bounds) &&
            SetCursorPos(bounds.Left + (bounds.Right - bounds.Left) / 2, bounds.Top + 20);
    }
}
'@

function Wait-For([string]$Description, [scriptblock]$Check) {
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        $result = & $Check
        if ($result) { return $result }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out waiting for $Description"
}

function Find-Control([IntPtr]$Window, [string]$Label, [switch]$Visible, [switch]$Button) {
    if (![DesktopTest]::Responds($Window)) { throw "Window stopped responding before rendering '$Label'" }
    $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
    $name = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $Label)
    try {
        $root.FindAll([Windows.Automation.TreeScope]::Descendants, $name) | Where-Object {
            (!$Visible -or (!$_.Current.IsOffscreen -and !$_.Current.BoundingRectangle.IsEmpty)) -and
            (!$Button -or $_.Current.ControlType -eq [Windows.Automation.ControlType]::Button)
        } | Select-Object -First 1
    } catch [Windows.Automation.ElementNotAvailableException] { }
}

function Write-WindowLabels([IntPtr]$Window) {
    if (![DesktopTest]::Responds($Window)) { return }
    $root = [Windows.Automation.AutomationElement]::FromHandle($Window)
    $labels = $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        ForEach-Object { $_.Current.Name } | Where-Object { $_ } | Select-Object -Unique -First 25
    Write-Host "::notice::Visible UI snapshot $($labels -join ', ')"
}

function Move-To($Control) {
    $bounds = $Control.Current.BoundingRectangle
    if ($bounds.IsEmpty -or ![DesktopTest]::SetCursorPos([int]($bounds.X + $bounds.Width / 2), [int]($bounds.Y + $bounds.Height / 2))) {
        throw "Could not move the mouse to '$($Control.Current.Name)'"
    }
}

function Click-Control([IntPtr]$Window, [string]$Label, [switch]$Button) {
    $control = Wait-For "the '$Label' control" { Find-Control $Window $Label -Visible -Button:$Button }
    Move-To $control
    Start-Sleep -Milliseconds 180
    [DesktopTest]::Click()
}

function Invoke-SettingsTab([IntPtr]$Window, [string]$Label) {
    $button = Wait-For "the '$Label' button" { Find-Control $Window $Label -Visible -Button }
    $invoke = $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern)
    $invoke.Invoke()
}

function Open-Popover {
    $retry = @{ After = [DateTime]::MinValue }
    $popover = Wait-For 'the focused tray popover' {
        $hwnd = [DesktopTest]::FindWindow($app.Id, 'TokenBar', [IntPtr]::Zero)
        if ($hwnd -ne [IntPtr]::Zero -and $hwnd -eq [DesktopTest]::GetForegroundWindow()) { $hwnd }
        elseif ($hwnd -eq [IntPtr]::Zero -and [DateTime]::UtcNow -ge $retry.After) {
            [DesktopTest]::OpenPopover()
            $retry.After = [DateTime]::UtcNow.AddSeconds(2)
        }
    }
    if (![DesktopTest]::MoveIntoPopover($popover)) { throw 'Could not move the cursor into the popover' }
    $null = Wait-For 'the rendered tray popover' { Find-Control $popover 'Settings (⌘,)' -Visible -Button }
    Start-Sleep -Milliseconds 450
    $popover
}

function Verify-Flyout([IntPtr]$Popover) {
    foreach ($provider in @('Claude', 'ChatGPT', 'Claude')) {
        try {
            $row = Wait-For "the visible $provider row" { Find-Control $Popover $provider -Visible }
        } catch {
            Write-WindowLabels $Popover
            throw
        }
        Move-To $row
        Write-Host "Hovered $provider at $($row.Current.BoundingRectangle)"
        $flyout = Wait-For "the $provider details window" {
            $hwnd = [DesktopTest]::FindWindow($app.Id, 'TokenBar', $Popover)
            if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
        }
        $null = Wait-For "$provider details to render" { Find-Control $flyout $provider }
        if ($Popover -ne [DesktopTest]::GetForegroundWindow()) { throw "Hovering $provider took focus from the popover" }
    }
    Write-Host 'Claude and ChatGPT details rendered while the tray popover kept focus.'
    $flyout = [DesktopTest]::FindWindow($app.Id, 'TokenBar', $Popover)
    $entry = Wait-For 'the Reap entry in the details panel' { Find-Control $flyout 'Leftover processes · Reap' -Visible -Button }
    Move-To $entry
    $cleanup = Wait-For 'the third-level Reap window after hovering' {
        $hwnd = [DesktopTest]::FindWindow($app.Id, 'TokenBar Reap', [IntPtr]::Zero)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    }
    $null = Wait-For 'the cleanup scan result' { Find-Control $cleanup 'No verified leftovers' }
    if ($Popover -ne [DesktopTest]::GetForegroundWindow()) { throw 'The Reap panel took focus from the popover' }
    Click-Control $cleanup 'Close' -Button
    $null = Wait-For 'the Reap panel to hide' { ![DesktopTest]::IsWindowVisible($cleanup) }
    Write-Host 'The Reap panel opened on hover, rendered its scan result and closed without taking focus.'
}

function Verify-Window([string]$Kind, [IntPtr]$Popover) {
    $button, $title = if ($Kind -eq 'Settings') { 'Settings (⌘,)', 'TokenBar Settings' } else { 'Usage & Spend (⌘U)', 'Usage & Spend' }
    Click-Control $Popover $button -Button
    $window = Wait-For "the '$title' window" {
        $hwnd = [DesktopTest]::FindWindow($app.Id, $title, [IntPtr]::Zero)
        if ($hwnd -ne [IntPtr]::Zero) { $hwnd }
    }
    if ($Kind -eq 'Settings') {
        $null = Wait-For 'the settings form' { Find-Control $window 'Language' }
        $null = Wait-For 'the settings window to take focus' { $window -eq [DesktopTest]::GetForegroundWindow() }
        Invoke-SettingsTab $window 'Notifications'
        try {
            $null = Wait-For 'the notifications form after clicking the tab' { Find-Control $window 'Thresholds' }
        } catch {
            Write-WindowLabels $window
            throw
        }
        Invoke-SettingsTab $window 'General'
        $null = Wait-For 'the general form after switching back' { Find-Control $window 'Language' }
    } else {
        $null = Wait-For 'the usage page content' { Find-Control $window 'Local time, API-equivalent prices' }
        $null = Wait-For 'the older model in the 30-day report' { Find-Control $window 'claude-smoke-older' }
        Click-Control $window '7 days'
        $null = Wait-For 'the 7-day report to show only recent records' {
            (Find-Control $window 'claude-smoke-recent') -and !(Find-Control $window 'claude-smoke-older')
        }
    }
    if (![DesktopTest]::PostMessage($window, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)) { throw "Could not close '$title'" }
    $null = Wait-For "'$title' to close" { ![DesktopTest]::IsWindowVisible($window) }
    Write-Host "$title rendered, responded to clicks and closed."
}

$app = $null
try {
    $destination = Join-Path $env:RUNNER_TEMP 'TokenBarDesktopTest'
    $installed = Start-Process -FilePath (Resolve-Path $Installer).Path -ArgumentList '/S', "/D=$destination" -Wait -PassThru
    if ($installed.ExitCode -ne 0) { throw "Installer exited with code $($installed.ExitCode)" }
    $config = Join-Path $env:APPDATA 'com.tokencostsai.tokenbar'
    if (Test-Path $config) { throw 'The desktop test requires a fresh Windows runner profile' }
    $env:CLAUDE_CONFIG_DIR = Join-Path $env:RUNNER_TEMP 'claude-desktop-fixture'
    $env:CODEX_HOME = Join-Path $env:RUNNER_TEMP 'codex-desktop-fixture'
    New-Item -ItemType Directory -Force $config, (Join-Path $env:CLAUDE_CONFIG_DIR 'projects'), (Join-Path $env:CODEX_HOME 'sessions') | Out-Null
    Set-Content -Path (Join-Path $config 'prefs.json') -Value '{"onboarded":true,"language":"en","refreshMode":"manual","statusPages":false}'
    python "$PSScriptRoot/windows-desktop-fixture.py" $config
    if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the local usage fixtures' }
    $app = Start-Process -FilePath (Join-Path $destination 'tokenbar.exe') -PassThru
    Start-Sleep -Seconds 3
    if ($app.HasExited) { throw "TokenBar exited before input with code $($app.ExitCode)" }
    if ($Scenario -eq 'Hover') {
        Verify-Flyout (Open-Popover)
    } else {
        Verify-Window $Scenario (Open-Popover)
        Verify-Window $Scenario (Open-Popover)
    }
} catch {
    Write-Host "::error::$($_.Exception.Message)"
    throw
} finally {
    if ($app) { Stop-Process -Id $app.Id -ErrorAction SilentlyContinue }
}
