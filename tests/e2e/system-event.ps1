# Sends a made-up Windows session or power message to the app's hidden
# "AkariSessionWatch" window, so the E2E tests can check what Akari does on
# Win+L, a remote disconnect, sleep, resume and sign-out without locking,
# suspending or signing out of the PC the tests run on.
#
# The message is posted to that one window of that one process only; nothing
# is broadcast and Windows itself does nothing.
#
#   system-event.ps1 -ProcessId <pid> -Event lock | disconnect | suspend | resume | endsession
# Prints 'ok' or 'no-window'.
param(
  [Parameter(Mandatory = $true)][int]$ProcessId,
  [Parameter(Mandatory = $true)][ValidateSet('lock', 'disconnect', 'suspend', 'resume', 'endsession')][string]$Event
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class AkariWatch {
  delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);

  public static IntPtr Find(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner != pid) return true;
      var s = new StringBuilder(256); GetClassName(h, s, 256);
      if (s.ToString() == "AkariSessionWatch") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@

$h = [AkariWatch]::Find($ProcessId)
if ($h -eq [IntPtr]::Zero) { 'no-window'; exit 0 }
# WM_WTSSESSION_CHANGE = 0x02B1 (WTS_SESSION_LOCK 7, WTS_REMOTE_DISCONNECT 4),
# WM_POWERBROADCAST = 0x0218 (PBT_APMSUSPEND 4, PBT_APMRESUMEAUTOMATIC 0x12),
# WM_ENDSESSION = 0x0016 (wParam TRUE = the session is ending).
switch ($Event) {
  'lock' { [void][AkariWatch]::PostMessage($h, 0x02B1, [IntPtr]7, [IntPtr]::Zero) }
  'disconnect' { [void][AkariWatch]::PostMessage($h, 0x02B1, [IntPtr]4, [IntPtr]::Zero) }
  'suspend' { [void][AkariWatch]::PostMessage($h, 0x0218, [IntPtr]4, [IntPtr]::Zero) }
  'resume' { [void][AkariWatch]::PostMessage($h, 0x0218, [IntPtr]0x12, [IntPtr]::Zero) }
  'endsession' { [void][AkariWatch]::PostMessage($h, 0x0016, [IntPtr]1, [IntPtr]::Zero) }
}
'ok'
