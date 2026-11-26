# Acts on the Akari main window of a process without bringing it to the front.
# Used by webview2.test.mjs. Finds the window by process id and window class
# ("Tauri Window"), so it also works when the window has no taskbar button.
#
#   app-window.ps1 -ProcessId <pid> -Action minimize   (SW_SHOWMINNOACTIVE)
#   app-window.ps1 -ProcessId <pid> -Action restore    (SW_SHOWNOACTIVATE)
#   app-window.ps1 -ProcessId <pid> -Action resize -Width <w> -Height <h>   (size only; no move, no activation)
#   app-window.ps1 -ProcessId <pid> -Action close      (WM_CLOSE, like the close button)
#   app-window.ps1 -ProcessId <pid> -Action front      (SetForegroundWindow; visible mode only)
#   app-window.ps1 -ProcessId <pid> -Action minimize-deactivate | restore-activate   (visible mode only)
# Prints 'ok', 'not-foreground' (front only) or 'no-window'.
param(
  [Parameter(Mandatory = $true)][int]$ProcessId,
  [Parameter(Mandatory = $true)][ValidateSet('minimize', 'restore', 'resize', 'close', 'front', 'minimize-deactivate', 'restore-activate')][string]$Action,
  [int]$Width = 0,
  [int]$Height = 0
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

  public static IntPtr Find(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner != pid) return true;
      var s = new StringBuilder(256); GetClassName(h, s, 256);
      if (s.ToString() == "Tauri Window") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@

$h = [AkariWin]::Find($ProcessId)
if ($h -eq [IntPtr]::Zero) { 'no-window'; exit 0 }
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
