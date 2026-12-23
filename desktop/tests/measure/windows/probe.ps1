$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Diagnostics;
using System.Text;
using System.Threading;
using System.Runtime.InteropServices;
public static class DesktopProbe {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("wtsapi32.dll")] static extern bool WTSQuerySessionInformationW(IntPtr server, uint session, int which, out IntPtr data, out uint bytes);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr data);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)] delegate uint Callback(IntPtr context, uint type, IntPtr setting);
    [StructLayout(LayoutKind.Sequential)] struct Subscription { public Callback callback; public IntPtr context; }
    [DllImport("powrprof.dll")] static extern uint PowerSettingRegisterNotification(ref Guid kind, uint flags, ref Subscription callback, out IntPtr registration);
    [DllImport("powrprof.dll")] static extern uint PowerSettingUnregisterNotification(IntPtr registration);

    public static string Foreground() {
        var w = GetForegroundWindow();
        if (w == IntPtr.Zero) return "none";
        uint pid; GetWindowThreadProcessId(w, out pid);
        string process;
        try { using (var p = Process.GetProcessById((int)pid)) process = p.ProcessName.ToLowerInvariant(); }
        catch (ArgumentException) { return "unknown"; }
        if (process != "explorer" && process != "lockapp" && process != "logonui") return "another app";
        var name = new StringBuilder(100); GetClassName(w, name, name.Capacity);
        return process + ".exe / " + name;
    }
    public static string Session() {
        IntPtr data; uint bytes;
        if (!WTSQuerySessionInformationW(IntPtr.Zero, uint.MaxValue, 25, out data, out bytes)) return "unknown";
        try {
            // WTSINFOEXW on x64: level at 0, aligned level-1 data at 8, flags after session ID and state.
            if (IntPtr.Size != 8 || bytes < 20 || Marshal.ReadInt32(data) != 1) return "unknown";
            int state = Marshal.ReadInt32(data, 12), flags = Marshal.ReadInt32(data, 16);
            return state != 0 ? "not active" : flags == 0 ? "locked" : flags == 1 ? "unlocked" : "unknown";
        } finally { WTSFreeMemory(data); }
    }
    public static string Display() {
        int state = -1;
        var kind = new Guid("6fe69556-704a-47a0-8f24-c28d936fda47");
        using (var received = new ManualResetEvent(false)) {
            var sub = new Subscription { callback = (context, type, info) => {
                if (type == 0x8013 && info != IntPtr.Zero && Marshal.ReadInt32(info, 16) == 4) {
                    state = Marshal.ReadInt32(info, 20); received.Set();
                }
                return 0;
            }};
            IntPtr registration;
            uint code = PowerSettingRegisterNotification(ref kind, 2, ref sub, out registration);
            if (code != 0) return "unknown (error " + code + ")";
            try { received.WaitOne(2000); }
            finally { PowerSettingUnregisterNotification(registration); GC.KeepAlive(sub.callback); }
        }
        return state == 0 ? "off" : state == 1 ? "on" : state == 2 ? "dimmed" : "unknown";
    }
}
'@
"foreground: $([DesktopProbe]::Foreground())"
"session: $([DesktopProbe]::Session())"
"console display: $([DesktopProbe]::Display())"
