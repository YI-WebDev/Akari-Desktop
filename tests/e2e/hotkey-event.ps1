# Global-shortcut helpers for the E2E tests. No key is ever pressed and no
# keystroke is made up: nothing reaches the app the person at the PC is using.
#
#   hotkey-event.ps1 -Action post -ProcessId <pid> -Id <hotkey id> -Key F23|F24
#     Posts WM_HOTKEY to the hidden window of the app's shortcut plugin (class
#     "global_hotkey_app"), to that one window of that one process only. This
#     is the message Windows itself sends when the registered key is pressed,
#     so the plugin's real handler runs. Prints 'ok' or 'no-window'.
#
#   hotkey-event.ps1 -Action hold -Seconds <n>
#     Registers Ctrl+Shift+Alt+F22 (a key no keyboard has) for this process
#     and keeps it for <n> seconds, so the app's own attempt to register the
#     same key fails the way it does when another app has it. Prints 'held'
#     once the key is registered, or 'failed'.
param(
  [Parameter(Mandatory = $true)][ValidateSet('post', 'hold')][string]$Action,
  [int]$ProcessId = 0,
  [uint32]$Id = 0,
  [ValidateSet('F23', 'F24')][string]$Key = 'F24',
  [int]$Seconds = 20
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class AkariHotkey {
  delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool RegisterHotKey(IntPtr h, int id, uint mods, uint vk);
  [DllImport("user32.dll")] public static extern bool UnregisterHotKey(IntPtr h, int id);

  public static IntPtr Find(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner != pid) return true;
      var s = new StringBuilder(256); GetClassName(h, s, 256);
      if (s.ToString() == "global_hotkey_app") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
'@

if ($Action -eq 'post') {
  $h = [AkariHotkey]::Find($ProcessId)
  if ($h -eq [IntPtr]::Zero) { 'no-window'; exit 0 }
  # WM_HOTKEY = 0x0312. wParam: the id the key was registered with. lParam:
  # modifiers in the low word, the virtual key in the high word (F23 = 0x86, F24 = 0x87,
  # Alt|Ctrl|Shift = 7); the plugin only reads the key to wait for its release.
  $vk = if ($Key -eq 'F23') { 0x86 } else { 0x87 }
  if (-not [AkariHotkey]::PostMessage($h, 0x0312, [IntPtr][int64]$Id, [IntPtr]($vk * 65536 + 7))) { 'failed'; exit 1 }
  'ok'
  exit 0
}

# hold: MOD_ALT 1 + MOD_CONTROL 2 + MOD_SHIFT 4, VK_F22 = 0x85.
if (-not [AkariHotkey]::RegisterHotKey([IntPtr]::Zero, 1, 7, 0x85)) { 'failed'; exit 0 }
'held'
[Console]::Out.Flush()
Start-Sleep -Seconds $Seconds
[void][AkariHotkey]::UnregisterHotKey([IntPtr]::Zero, 1)
