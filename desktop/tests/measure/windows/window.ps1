param([int] $FixturePid)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes, WindowsBase
Add-Type -ReferencedAssemblies System.Drawing @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;

public static class TrialWindow {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr w, out Rectangle r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr w, ref Point p);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr w);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out Point p);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr w, uint how);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder title, int size);
    [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref Last l);
    [DllImport("kernel32.dll")] static extern uint GetTickCount();
    delegate bool Visit(IntPtr w, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(Visit visit, IntPtr data);
    public struct Last { public uint size, at; }

    public static double Idle() {
        var last = new Last(); last.size = 8;
        return GetLastInputInfo(ref last) ? unchecked(GetTickCount() - last.at) / 1000.0 : -1;
    }
    public static string Title(IntPtr window) {
        var title = new StringBuilder(160); GetWindowText(window, title, title.Capacity);
        return title.ToString();
    }
    public static uint Owner(IntPtr w) { uint pid; GetWindowThreadProcessId(w, out pid); return pid; }
    public static IntPtr[] Windows(uint own) {
        var windows = new List<IntPtr>();
        EnumWindows((w, data) => {
            if (Owner(w) == own && IsWindowVisible(w) && !IsIconic(w)) windows.Add(w);
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr w, int kind, out int value, int size);
    // Windows keeps suspended apps with a cloaked window that is not on the screen.
    public static uint[] OnScreen() {
        var owners = new List<uint>();
        EnumWindows((w, data) => {
            int cloaked; Rectangle r;
            if (IsWindowVisible(w) && !IsIconic(w) && GetClientRect(w, out r) && r.Width > 0 && r.Height > 0
                && (DwmGetWindowAttribute(w, 14, out cloaked, 4) != 0 || cloaked == 0)) owners.Add(Owner(w));
            return true;
        }, IntPtr.Zero);
        return owners.ToArray();
    }
    public static Point At(IntPtr window, int x, int y) {
        var p = new Point(x, y);
        if (!ClientToScreen(window, ref p)) throw new InvalidOperationException("No fixture window point");
        return p;
    }
    public static bool OnTop(IntPtr window, Point point) { return GetAncestor(WindowFromPoint(point), 2) == window; }
    public static string Coverage(IntPtr window) {
        Rectangle r;
        if (window == IntPtr.Zero || !GetClientRect(window, out r) || r.Width < 40 || r.Height < 40) return "hidden";
        foreach (var p in new[]{new Point(16,16), new Point(r.Width-16,16), new Point(16,r.Height-16), new Point(r.Width-16,r.Height-16), new Point(r.Width/2,r.Height/2)}) {
            if (!OnTop(window, At(window,p.X,p.Y))) return "covered";
        }
        return GetForegroundWindow() == window ? "foreground" : "visible, not foreground";
    }
}
'@
[void][TrialWindow]::SetProcessDPIAware()
if (!$FixturePid) { return }

$window = [IntPtr]::Zero
function Own-Front {
    $window -ne [IntPtr]::Zero -and [TrialWindow]::GetForegroundWindow() -eq $window -and [TrialWindow]::Owner($window) -eq $FixturePid
}
function Require-Target($title) {
    if (!(Own-Front) -or ![TrialWindow]::Title($window).StartsWith($title)) { throw 'Target tab is not in front; no key sent' }
}
function Hit-Point($x, $y) {
    if (!(Own-Front)) { throw 'Fixture lost foreground' }
    $p = [TrialWindow]::At($window, $x, $y)
    if (![TrialWindow]::OnTop($window, $p)) { throw 'Fixture click point is covered' }
    if (![TrialWindow]::SetCursorPos($p.X, $p.Y)) { throw 'Cannot move the pointer to the fixture' }
    $actual = [Drawing.Point]::Empty
    if (![TrialWindow]::GetCursorPos([ref]$actual) -or !$actual.Equals($p)) { throw 'Pointer is not at the fixture click point' }
    if (!(Own-Front) -or ![TrialWindow]::OnTop($window, $actual)) { throw 'Fixture lost foreground or the point is covered' }
}
function Click($x, $y) {
    Hit-Point $x $y
    [TrialWindow]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
    try { Start-Sleep -Milliseconds 80 }
    finally { [TrialWindow]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero) }
}
function Shot($file) {
    if (!(Own-Front) -or [TrialWindow]::Coverage($window) -ne 'foreground') { throw 'Fixture window is not clear' }
    $r = [Drawing.Rectangle]::new(0,0,0,0)
    if (![TrialWindow]::GetClientRect($window, [ref]$r)) { throw 'Cannot read the fixture client rectangle' }
    $p = [TrialWindow]::At($window, 0, 0)
    $b = [Drawing.Bitmap]::new($r.Width, $r.Height)
    $g = [Drawing.Graphics]::FromImage($b)
    try { $g.CopyFromScreen($p.X, $p.Y, 0, 0, $b.Size); $b.Save($file) }
    finally { $g.Dispose(); $b.Dispose() }
}

[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
while ($null -ne ($line = [Console]::In.ReadLine())) {
    $op, $rest = $line.Split(' ', 2)
    try {
        $result = 'ok'
        switch ($op) {
            'windows' { $result = [string]::Join(' | ', @([TrialWindow]::Windows($FixturePid) | ForEach-Object { [TrialWindow]::Title($_) })) }
            'front' {
                $window = [IntPtr]::Zero
                foreach ($w in [TrialWindow]::Windows($FixturePid)) {
                    if ([TrialWindow]::Title($w) -ceq $rest) { $window = $w; break }
                }
                $result = "foreground:$(Own-Front)"
            }
            'element' {
                if (!(Own-Front)) { throw 'Fixture lost foreground' }
                $kind, $name = $rest.Split(' ', 2)
                $type = switch ($kind) {
                    'tab' { [Windows.Automation.ControlType]::TabItem }
                    'edit' { [Windows.Automation.ControlType]::Edit }
                    'button' { [Windows.Automation.ControlType]::Button }
                    default { throw 'Unknown control type' }
                }
                $scope = [Windows.Automation.AutomationElement]::FromHandle($window)
                $cond = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty, $type)
                $element = $scope.FindAll([Windows.Automation.TreeScope]::Descendants, $cond) | Where-Object {
                    !$_.Current.IsOffscreen -and $(if ($kind -eq 'edit') { $_.Current.Name -ceq $name } else { $_.Current.Name.Contains($name) })
                } | Select-Object -First 1
                $result = 'absent'
                if ($element) {
                    $r = $element.Current.BoundingRectangle
                    if (!$r.IsEmpty) {
                        $o = [TrialWindow]::At($window, 0, 0)
                        $result = "$([int]($r.X + $r.Width/2 - $o.X)) $([int]($r.Y + $r.Height/2 - $o.Y))"
                    }
                }
            }
            'click' {
                $x, $y = $rest.Split(' ')
                Click $x $y
            }
            'mark' {
                $x, $y, $target, $marker = $rest.Split(' ', 4)
                if ($marker -notmatch '^q[0-9]{3}z$') { throw 'Invalid fixture marker' }
                Click $x $y
                $timer = [Diagnostics.Stopwatch]::StartNew()
                Start-Sleep -Milliseconds 120
                $sent = $null
                foreach ($key in $marker.ToCharArray()) {
                    Require-Target $target
                    if ($null -eq $sent) { $sent = $timer.Elapsed.TotalMilliseconds }
                    [Windows.Forms.SendKeys]::SendWait([string]$key)
                }
                $result = $sent.ToString([Globalization.CultureInfo]::InvariantCulture)
            }
            'send' {
                Require-Target $rest
                [Windows.Forms.SendKeys]::SendWait('{ENTER}')
            }
            'shot' { Shot $rest }
            default { throw 'Unknown fixture action' }
        }
    } catch { $result = "error $($_.Exception.Message)" }
    [Console]::Out.WriteLine($result.Replace("`r", ' ').Replace("`n", ' ')); [Console]::Out.Flush()
}
