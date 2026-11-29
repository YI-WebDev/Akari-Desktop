# Fills the Windows "Save As" dialog of a process and presses Save (or closes it).
# Used by webview2.test.mjs. Win32 only (no SendKeys, so no keyboard focus is
# needed and characters such as ~ or + in the path are typed as they are).
#
#   fill-save-dialog.ps1 -ProcessId <pid> -Path <full path>   -> 'saved' | 'no-dialog' | 'no-field'
#   fill-save-dialog.ps1 -ProcessId <pid> -Close              -> 'closed' | 'no-dialog'
param(
  [Parameter(Mandatory = $true)][int]$ProcessId,
  [string]$Path,
  [switch]$Close,
  [int]$TimeoutSeconds = 15
)

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class AkariDlg {
  delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc f, IntPtr p);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, string l);
  [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);

  static string Cls(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }

  public static IntPtr FindDialog(int pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, p) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner == pid && IsWindowVisible(h) && Cls(h) == "#32770") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  // The file-name box: an Edit inside a ComboBox (ComboBoxEx32 > ComboBox > Edit).
  public static IntPtr FindNameField(IntPtr dlg) {
    IntPtr found = IntPtr.Zero;
    EnumChildWindows(dlg, (h, p) => {
      if (Cls(h) == "Edit" && Cls(GetParent(h)) == "ComboBox") { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static void SetText(IntPtr h, string text) { SendMessage(h, 0x000C /* WM_SETTEXT */, IntPtr.Zero, text); }
  public static void Ok(IntPtr dlg) { PostMessage(dlg, 0x0111 /* WM_COMMAND */, (IntPtr)1 /* IDOK */, IntPtr.Zero); }
  public static void CloseDlg(IntPtr dlg) { PostMessage(dlg, 0x0111, (IntPtr)2 /* IDCANCEL */, IntPtr.Zero); }
}
'@

$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$dlg = [IntPtr]::Zero
while ($dlg -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) {
  $dlg = [AkariDlg]::FindDialog($ProcessId)
  if ($dlg -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
}
if ($dlg -eq [IntPtr]::Zero) { 'no-dialog'; exit 0 }
if ($Close) { [AkariDlg]::CloseDlg($dlg); 'closed'; exit 0 }

Start-Sleep -Milliseconds 500
$field = [AkariDlg]::FindNameField($dlg)
if ($field -eq [IntPtr]::Zero) { [AkariDlg]::CloseDlg($dlg); 'no-field'; exit 0 }
[AkariDlg]::SetText($field, $Path)
Start-Sleep -Milliseconds 200
[AkariDlg]::Ok($dlg)
'saved'
