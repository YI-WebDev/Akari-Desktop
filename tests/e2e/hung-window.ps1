# A window of an app that does not respond, for the E2E test of filling
# another app. Akari stops at such a window before it asks UI Automation
# anything ("the app is not responding") and offers to copy instead, so the
# test reaches the list of candidates without any app having to be in front.
#
#   hung-window.ps1 -Action hold -Seconds <n>
#     Creates the window far off screen, without activation and without a
#     taskbar button, on a thread of its own that then never handles a
#     message (a plain thread: PowerShell's own thread would handle some
#     while it sleeps). Windows counts the window as not responding five
#     seconds later. Prints the window handle (a number) and stays <n> seconds.
#
#   hung-window.ps1 -Action check -Handle <handle>
#     Prints 'hung' if Windows counts that window as not responding right
#     now, else 'responding'. The test presses the shortcut only on 'hung':
#     otherwise Akari would go on and ask UI Automation for the focused field
#     of whatever app the person at the PC is using.
param(
  [Parameter(Mandatory = $true)][ValidateSet('hold', 'check')][string]$Action,
  [long]$Handle = 0,
  [int]$Seconds = 60
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Threading;

public static class AkariHung {
  [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  static extern IntPtr CreateWindowExW(uint exStyle, string cls, string title, uint style, int x, int y, int w, int h,
    IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
  [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);

  // WS_EX_TOOLWINDOW 0x80 | WS_EX_NOACTIVATE 0x08000000; WS_POPUP 0x80000000; SW_SHOWNOACTIVATE 4.
  public static long Create() {
    IntPtr handle = IntPtr.Zero;
    var created = new ManualResetEvent(false);
    var owner = new Thread(() => {
      handle = CreateWindowExW(0x08000080, "STATIC", "Akari E2E hung window", 0x80000000, -20000, -20000, 200, 100,
        IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
      if (handle != IntPtr.Zero) ShowWindow(handle, 4);
      created.Set();
      // No message loop, ever: that is the point. The window goes with the process.
      Thread.Sleep(Timeout.Infinite);
    });
    owner.IsBackground = true;
    owner.Start();
    created.WaitOne();
    return handle.ToInt64();
  }
}
'@

if ($Action -eq 'check') {
  if ([AkariHung]::IsHungAppWindow([IntPtr]$Handle)) { 'hung' } else { 'responding' }
  exit 0
}

$h = [AkariHung]::Create()
if ($h -eq 0) { 'failed'; exit 1 }
$h
[Console]::Out.Flush()
Start-Sleep -Seconds $Seconds
