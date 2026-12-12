//! A plain Win32 login window for the integration tests (docs/APP-FILL.md
//! §13.2): standard `EDIT` controls, a password `EDIT`, a button.
//!
//! Usage: `akari-appfill-testapp [--scene NAME] [--background]`
//!
//! Scenes: `login` (default), `password-only`, `signup`, `reversed`,
//! `order-mismatch`, `disabled`, `readonly`, `totp`, `custom`.
//!
//! `--background` is what the tests use: the window is shown without being
//! activated, far outside every monitor, and without a taskbar button, so it
//! never takes the screen or the keyboard from the person using the PC.
//!
//! The app talks over its standard streams, one line each way:
//!
//! - prints `ready top=<hwnd> <field>=<hwnd> ...` once the window is up;
//! - prints `change <field>` when a field's text changed and `focus <field>`
//!   when a field got the focus;
//! - `hash <field>` answers `hash <field> <sha256 of the text, hex>`; the
//!   text itself is never printed;
//! - `focus <field>` moves the app's own focus to that field;
//! - `hang <milliseconds>` blocks the UI thread that long (an app that does
//!   not respond);
//! - `quit`, or the end of input, closes the window.

use std::io::{BufRead, Write};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetDlgCtrlID, GetDlgItem, GetMessageW,
    GetWindowTextLengthW, GetWindowTextW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, ShowWindow,
    TranslateMessage, CW_USEDEFAULT, EN_CHANGE, EN_SETFOCUS, ES_AUTOHSCROLL, ES_PASSWORD, ES_READONLY, HMENU, MSG,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_DISABLED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const WM_HASH: u32 = WM_APP + 1;
const WM_FOCUS: u32 = WM_APP + 2;
const WM_HANG: u32 = WM_APP + 3;

/// Far outside any monitor arrangement, but not the (-32000, -32000) that
/// Windows uses for minimised windows.
const OFFSCREEN: (i32, i32) = (-20000, -20000);

const FIELDS: [(&str, i32); 6] =
    [("user", 101), ("pass", 102), ("confirm", 103), ("code", 104), ("custom", 105), ("button", 110)];

fn field_id(name: &str) -> Option<i32> {
    FIELDS.iter().find(|(n, _)| *n == name).map(|(_, id)| *id)
}

fn field_name(id: i32) -> Option<&'static str> {
    FIELDS.iter().find(|(_, i)| *i == id).map(|(n, _)| *n)
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// One control of a scene. The order in the list is the creation order,
/// which is the order UI Automation walks them in.
struct Control {
    name: &'static str,
    class: PCWSTR,
    style: WINDOW_STYLE,
    y: i32,
}

fn edit(name: &'static str, y: i32, extra: u32) -> Control {
    Control { name, class: w!("EDIT"), style: WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | extra), y }
}

fn scene(name: &str) -> Option<Vec<Control>> {
    let password = ES_PASSWORD as u32;
    let button = |y| Control { name: "button", class: w!("BUTTON"), style: WS_TABSTOP, y };
    Some(match name {
        "login" => vec![edit("user", 10, 0), edit("pass", 50, password), button(90)],
        "password-only" => vec![edit("pass", 10, password), button(50)],
        "signup" => vec![edit("user", 10, 0), edit("pass", 50, password), edit("confirm", 90, password), button(130)],
        // Password above the user name, in the tree and on screen.
        "reversed" => vec![edit("pass", 10, password), edit("user", 50, 0), button(90)],
        // Created password-first, but placed below the user name: tree order
        // and position disagree.
        "order-mismatch" => vec![edit("pass", 50, password), edit("user", 10, 0), button(90)],
        "disabled" => vec![edit("user", 10, WS_DISABLED.0), edit("pass", 50, password), button(90)],
        "readonly" => vec![edit("user", 10, ES_READONLY as u32), edit("pass", 50, password), button(90)],
        "totp" => vec![edit("code", 10, 0), button(50)],
        // A field the app draws itself: no standard control behind it.
        "custom" => vec![
            Control { name: "custom", class: w!("AkariTestCustomField"), style: WS_BORDER | WS_TABSTOP, y: 10 },
            button(50),
        ],
        _ => return None,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut digest = [0u8; 32];
    // SAFETY: the output buffer has the size SHA-256 needs.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) };
    if status.is_err() {
        return "error".into();
    }
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn text_of(control: HWND) -> String {
    // SAFETY: our own window; the buffer is one longer than the text.
    unsafe {
        let len = GetWindowTextLengthW(control).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let got = GetWindowTextW(control, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(len)])
    }
}

/// The field that had the focus when the window was deactivated, so it can
/// get it back on activation (what a dialog does on its own).
static LAST_FOCUS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use std::sync::atomic::Ordering;
    // SAFETY: called by the system on the UI thread with a valid window.
    unsafe {
        match msg {
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as i32;
                let code = ((wparam.0 >> 16) & 0xffff) as u32;
                if let Some(name) = field_name(id) {
                    if code == EN_CHANGE {
                        say(&format!("change {name}"));
                    } else if code == EN_SETFOCUS {
                        say(&format!("focus {name}"));
                    }
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xffff) as u32 == WA_INACTIVE {
                    let focused = GetFocus();
                    if GetDlgCtrlID(focused) != 0 {
                        LAST_FOCUS.store(focused.0 as isize, Ordering::SeqCst);
                    }
                } else {
                    let last = LAST_FOCUS.load(Ordering::SeqCst);
                    if last != 0 {
                        let _ = SetFocus(Some(HWND(last as *mut core::ffi::c_void)));
                    }
                }
                LRESULT(0)
            }
            WM_HANG => {
                // No messages are handled meanwhile, like a busy or stuck app.
                std::thread::sleep(std::time::Duration::from_millis(wparam.0 as u64));
                say("awake");
                LRESULT(0)
            }
            WM_HASH | WM_FOCUS => {
                let id = wparam.0 as i32;
                if let (Some(name), Ok(control)) = (field_name(id), GetDlgItem(Some(hwnd), id)) {
                    if msg == WM_HASH {
                        say(&format!("hash {name} {}", sha256_hex(text_of(control).as_bytes())));
                    } else {
                        let _ = SetFocus(Some(control));
                        LAST_FOCUS.store(control.0 as isize, Ordering::SeqCst);
                    }
                } else {
                    say("error unknown-field");
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

extern "system" fn custom_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: default handling only.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let background = args.iter().any(|a| a == "--background");
    let scene_name =
        args.iter().position(|a| a == "--scene").and_then(|i| args.get(i + 1)).map_or("login", String::as_str);
    let Some(controls) = scene(scene_name) else {
        eprintln!("unknown scene: {scene_name}");
        std::process::exit(2);
    };

    // SAFETY: ordinary window creation and a message loop on this thread.
    unsafe {
        let instance = GetModuleHandleW(None).expect("module handle").into();
        for (class, procedure) in [
            (w!("AkariTestLogin"), window_proc as extern "system" fn(_, _, _, _) -> _),
            (w!("AkariTestCustomField"), custom_proc),
        ] {
            let registered = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
            assert!(registered != 0, "RegisterClassW failed");
        }

        let (ex_style, x, y, show) = if background {
            (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, OFFSCREEN.0, OFFSCREEN.1, SW_SHOWNOACTIVATE)
        } else {
            (WINDOW_EX_STYLE(0), CW_USEDEFAULT, CW_USEDEFAULT, SW_SHOWNORMAL)
        };
        let title: Vec<u16> = format!("Akari test login ({scene_name})").encode_utf16().chain([0]).collect();
        let top = CreateWindowExW(
            ex_style,
            w!("AkariTestLogin"),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            260,
            220,
            None,
            None,
            Some(instance),
            None,
        )
        .expect("CreateWindowExW");

        let font = GetStockObject(DEFAULT_GUI_FONT);
        let mut ready = format!("ready top={}", top.0 as isize);
        for control in &controls {
            let id = field_id(control.name).expect("known field");
            let label = if control.name == "button" { w!("Sign in") } else { w!("") };
            let child = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                control.class,
                label,
                WS_CHILD | WS_VISIBLE | control.style,
                10,
                control.y,
                220,
                24,
                Some(top),
                // For a child window this parameter is its control id.
                Some(HMENU(id as isize as *mut core::ffi::c_void)),
                Some(instance),
                None,
            )
            .expect("CreateWindowExW (control)");
            SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            ready.push_str(&format!(" {}={}", control.name, child.0 as isize));
        }

        let _ = ShowWindow(top, show);
        say(&ready);

        // Commands arrive on a thread of their own and are handed to the UI
        // thread as messages. When the input ends (the test is gone), close.
        let top_handle = top.0 as isize;
        std::thread::spawn(move || {
            let post = |msg: u32, wparam: usize| {
                let _ = PostMessageW(Some(HWND(top_handle as *mut core::ffi::c_void)), msg, WPARAM(wparam), LPARAM(0));
            };
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                let mut words = line.split_whitespace();
                let (command, argument) = (words.next(), words.next());
                match (command, argument.and_then(field_id)) {
                    (Some("hash"), Some(id)) => post(WM_HASH, id as usize),
                    (Some("focus"), Some(id)) => post(WM_FOCUS, id as usize),
                    (Some("hang"), _) => match argument.and_then(|ms| ms.parse::<usize>().ok()) {
                        Some(ms) if ms <= 10_000 => post(WM_HANG, ms),
                        _ => say("error bad-command"),
                    },
                    (Some("quit"), _) => break,
                    _ => say("error bad-command"),
                }
            }
            post(WM_CLOSE, 0);
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
