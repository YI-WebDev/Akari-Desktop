// A WinForms and a WPF login window for the integration tests
// (docs/APP-FILL.md 13.2).
//
// Usage: AkariTestDotnetLogin --ui winforms|wpf [--scene NAME] [--background]
//
// Scenes: login (default), password-char (WinForms: PasswordChar instead of
// UseSystemPasswordChar), signup (password and its confirmation).
//
// --background is what the tests use: the window is shown without being
// activated, far outside every monitor and without a taskbar button, so it
// never takes the screen or the keyboard from the person using the PC.
//
// The same line protocol as the Win32 test app:
//   prints  "ready top=<hwnd>"            once the window is up
//   prints  "change <field>" / "focus <field>" as they happen
//   "hash <field>" answers "hash <field> <sha256 of the text, hex>"
//           (the text itself is never printed)
//   "quit", or the end of input, closes the window.
// Fields are named user, pass and confirm; the names are also their
// AutomationId.

using System;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

namespace AkariTestDotnetLogin;

internal static class Program
{
    private const int Offscreen = -20000;
    private const int GWL_EXSTYLE = -20;
    private const long WS_EX_NOACTIVATE = 0x08000000;
    private const long WS_EX_TOOLWINDOW = 0x00000080;

    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    private static extern IntPtr GetWindowLongPtr(IntPtr hwnd, int index);

    [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    private static extern IntPtr SetWindowLongPtr(IntPtr hwnd, int index, IntPtr value);

    private static readonly object OutLock = new();

    private static void Say(string line)
    {
        lock (OutLock)
        {
            Console.Out.WriteLine(line);
            Console.Out.Flush();
        }
    }

    private static string Sha256Hex(string text) =>
        Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(text))).ToLowerInvariant();

    /// Reads commands on a thread of its own and runs them on the UI thread.
    private static void ReadCommands(Action<Action> onUiThread, Func<string, string?> textOf, Action close)
    {
        var reader = new Thread(() =>
        {
            string? line;
            while ((line = Console.In.ReadLine()) != null)
            {
                var words = line.Split(' ', StringSplitOptions.RemoveEmptyEntries);
                if (words.Length == 1 && words[0] == "quit") break;
                if (words.Length == 2 && words[0] == "hash")
                {
                    var field = words[1];
                    onUiThread(() =>
                    {
                        var text = textOf(field);
                        Say(text == null ? "error unknown-field" : $"hash {field} {Sha256Hex(text)}");
                    });
                }
                else
                {
                    Say("error bad-command");
                }
            }
            // The test is gone (or said quit): do not stay behind.
            onUiThread(close);
        })
        { IsBackground = true };
        reader.Start();
    }

    [STAThread]
    private static int Main(string[] args)
    {
        string Option(string name, string fallback)
        {
            var at = Array.IndexOf(args, name);
            return at >= 0 && at + 1 < args.Length ? args[at + 1] : fallback;
        }

        var background = args.Contains("--background");
        var scene = Option("--scene", "login");
        if (scene is not ("login" or "password-char" or "signup"))
        {
            Console.Error.WriteLine($"unknown scene: {scene}");
            return 2;
        }
        switch (Option("--ui", ""))
        {
            case "winforms":
                RunWinForms(scene, background);
                return 0;
            case "wpf":
                RunWpf(scene, background);
                return 0;
            default:
                Console.Error.WriteLine("--ui winforms|wpf is required");
                return 2;
        }
    }

    // ---- WinForms ----

    private sealed class QuietForm : System.Windows.Forms.Form
    {
        public bool Background;

        protected override bool ShowWithoutActivation => Background;

        protected override System.Windows.Forms.CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                if (Background) cp.ExStyle |= unchecked((int)(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW));
                return cp;
            }
        }
    }

    private static void RunWinForms(string scene, bool background)
    {
        var form = new QuietForm
        {
            Background = background,
            Text = $"Akari test login (winforms, {scene})",
            ClientSize = new System.Drawing.Size(260, 180),
            ShowInTaskbar = !background,
        };
        if (background)
        {
            form.StartPosition = System.Windows.Forms.FormStartPosition.Manual;
            form.Location = new System.Drawing.Point(Offscreen, Offscreen);
        }

        System.Windows.Forms.TextBox Field(string name, int top, bool password)
        {
            var box = new System.Windows.Forms.TextBox
            {
                Name = name,
                Left = 10,
                Top = top,
                Width = 220,
                TabIndex = form.Controls.Count,
            };
            if (password)
            {
                if (scene == "password-char") box.PasswordChar = '*';
                else box.UseSystemPasswordChar = true;
            }
            box.TextChanged += (_, _) => Say($"change {name}");
            box.GotFocus += (_, _) => Say($"focus {name}");
            form.Controls.Add(box);
            return box;
        }

        Field("user", 10, false);
        Field("pass", 50, true);
        if (scene == "signup") Field("confirm", 90, true);
        form.Controls.Add(new System.Windows.Forms.Button { Name = "button", Text = "Sign in", Left = 10, Top = 130, Width = 100 });

        form.Shown += (_, _) =>
        {
            Say($"ready top={form.Handle.ToInt64()}");
            ReadCommands(
                action => { try { form.BeginInvoke(action); } catch (InvalidOperationException) { } },
                field => form.Controls.Find(field, false).FirstOrDefault() is System.Windows.Forms.TextBox box ? box.Text : null,
                form.Close);
        };
        System.Windows.Forms.Application.Run(form);
    }

    // ---- WPF ----

    private static void RunWpf(string scene, bool background)
    {
        var panel = new System.Windows.Controls.StackPanel { Margin = new System.Windows.Thickness(10) };
        var window = new System.Windows.Window
        {
            Title = $"Akari test login (wpf, {scene})",
            Width = 280,
            Height = 240,
            Content = panel,
            ShowInTaskbar = !background,
        };
        if (background)
        {
            window.ShowActivated = false;
            window.WindowStartupLocation = System.Windows.WindowStartupLocation.Manual;
            window.Left = Offscreen;
            window.Top = Offscreen;
            window.SourceInitialized += (_, _) =>
            {
                var hwnd = new System.Windows.Interop.WindowInteropHelper(window).Handle;
                var style = GetWindowLongPtr(hwnd, GWL_EXSTYLE).ToInt64() | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
                SetWindowLongPtr(hwnd, GWL_EXSTYLE, new IntPtr(style));
            };
        }

        void Add(System.Windows.Controls.Control control, string name)
        {
            // Name becomes the AutomationId.
            control.Name = name;
            control.Margin = new System.Windows.Thickness(0, 0, 0, 12);
            control.GotKeyboardFocus += (_, _) => Say($"focus {name}");
            panel.Children.Add(control);
        }

        var user = new System.Windows.Controls.TextBox();
        user.TextChanged += (_, _) => Say("change user");
        Add(user, "user");

        var pass = new System.Windows.Controls.PasswordBox();
        pass.PasswordChanged += (_, _) => Say("change pass");
        Add(pass, "pass");

        System.Windows.Controls.PasswordBox? confirm = null;
        if (scene == "signup")
        {
            confirm = new System.Windows.Controls.PasswordBox();
            confirm.PasswordChanged += (_, _) => Say("change confirm");
            Add(confirm, "confirm");
        }
        Add(new System.Windows.Controls.Button { Content = "Sign in" }, "button");

        window.ContentRendered += (_, _) =>
        {
            var hwnd = new System.Windows.Interop.WindowInteropHelper(window).Handle;
            Say($"ready top={hwnd.ToInt64()}");
            ReadCommands(
                action => window.Dispatcher.BeginInvoke(action),
                field => field switch
                {
                    "user" => user.Text,
                    "pass" => pass.Password,
                    "confirm" => confirm?.Password,
                    _ => null,
                },
                window.Close);
        };
        new System.Windows.Application().Run(window);
    }
}
