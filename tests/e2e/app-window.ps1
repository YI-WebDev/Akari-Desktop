# Acts on the Akari main window of a process without bringing it to the front.
# Used by webview2.test.mjs. Finds the window by process id and window class
# ("Tauri Window"), so it also works when the window has no taskbar button.
# The app has a second window while candidates for filling another app are
# shown: -Window picker acts on that one (it is the always-on-top one).
#
#   app-window.ps1 -ProcessId <pid> -Action minimize   (SW_SHOWMINNOACTIVE)
#   app-window.ps1 -ProcessId <pid> -Action restore    (SW_SHOWNOACTIVATE)
#   app-window.ps1 -ProcessId <pid> -Action resize -Width <w> -Height <h>   (size only; no move, no activation)
#   app-window.ps1 -ProcessId <pid> -Action close      (WM_CLOSE, like the close button; the app hides the window)
#   app-window.ps1 -ProcessId <pid> -Action state      (prints 'visible' or 'hidden'; changes nothing)
#   app-window.ps1 -ProcessId <pid> -Action region     (prints 'W H' of the window's region in physical pixels, or 'none'; changes nothing)
#   app-window.ps1 -ProcessId <pid> -Action front      (SetForegroundWindow; visible mode only)
#   app-window.ps1 -ProcessId <pid> -Action minimize-deactivate | restore-activate   (visible mode only)
# Prints 'ok', 'not-foreground' (front only), 'visible' / 'hidden' (state only), or 'no-window'
# when the process has no main window (never created, or destroyed while locked and hidden).
param(
  [Parameter(Mandatory = $true)][int]$ProcessId,
  [Parameter(Mandatory = $true)][ValidateSet('minimize', 'restore', 'resize', 'close', 'state', 'region', 'front', 'minimize-deactivate', 'restore-activate')][string]$Action,
  [int]$Width = 0,
  [int]$Height = 0,
  [ValidateSet('main', 'picker')][string]$Window = 'main'
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class AkariWin {
  delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] static extern IntPtr GetWindowLongPtr(IntPtr h, int index);

  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [DllImport("user32.dll")] static extern int GetWindowRgnBox(IntPtr h, out RECT box);
  [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);

  // The box of the region the window is clipped to, in physical pixels (as
  // the app sets it); null when it has none. PowerShell is not DPI aware, and
  // Windows would scale the box down for it (360 instead of 450 at 125%).
  public static string Region(IntPtr h) {
    SetThreadDpiAwarenessContext(new IntPtr(-4)); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
    RECT box;
    return GetWindowRgnBox(h, out box) == 0 ? null : (box.Right - box.Left) + " " + (box.Bottom - box.Top);
  }

  // GWL_EXSTYLE = -20, WS_EX_TOPMOST = 0x8: only the candidate window is always on top.
  static bool Topmost(IntPtr h) { return (GetWindowLongPtr(h, -20).ToInt64() & 0x8) != 0; }

  public static IntPtr Find(int pid, bool picker) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner != pid) return true;
      var s = new StringBuilder(256); GetClassName(h, s, 256);
      if (s.ToString() == "Tauri Window" && Topmost(h) == picker) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@

$h = [AkariWin]::Find($ProcessId, $Window -eq 'picker')
if ($h -eq [IntPtr]::Zero) { 'no-window'; exit 0 }
if ($Action -eq 'state') {
  if ([AkariWin]::IsWindowVisible($h)) { 'visible' } else { 'hidden' }
  exit 0
}
if ($Action -eq 'region') {
  $box = [AkariWin]::Region($h)
  if ($box) { $box } else { 'none' }
  exit 0
}
switch ($Action) {
  'minimize' { [void][AkariWin]::ShowWindow($h, 7) }
  'restore' { [void][AkariWin]::ShowWindow($h, 4) }
  # Visible mode only: SW_MINIMIZE (activates the next window) and SW_RESTORE (activates this one).
  'minimize-deactivate' { [void][AkariWin]::ShowWindow($h, 6) }
  'restore-activate' { [void][AkariWin]::ShowWindow($h, 9) }
  # SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
  'resize' { [void][AkariWin]::SetWindowPos($h, [IntPtr]::Zero, 0, 0, $Width, $Height, 0x0002 -bor 0x0004 -bor 0x0010) }
  'close' { [void][AkariWin]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }
  'front' {
    [void][AkariWin]::SetForegroundWindow($h)
    Start-Sleep -Milliseconds 400
    if ([AkariWin]::GetForegroundWindow() -ne $h) { 'not-foreground'; exit 0 }
  }
}
'ok'
