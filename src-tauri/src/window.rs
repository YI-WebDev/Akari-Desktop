//! Building and showing the `main` window (docs/ARCHITECTURE.md §2.4, §12,
//! §17.7). `main` is created at start, destroyed while the vault is locked
//! and the window hidden, and created again when it is opened, so everything
//! that makes the window safe lives in [`build_main`] and runs every time.
//!
//! Only `lifecycle.rs` calls into here, from its one worker thread. Never
//! build a window in a sync command or an event handler: on Windows that
//! deadlocks (§2.4).

use std::sync::mpsc;
use std::time::Duration;

use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Url, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

use crate::commands::{self, MAIN_LABEL};
use crate::testenv;

/// The app's own pages: https://tauri.localhost/... (useHttpsScheme: true).
/// Compare scheme and host exactly; never by prefix (cf. GHSA-7gmj-67g7-phm9).
pub fn is_app_url(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("tauri.localhost") && url.port().is_none()
}

/// Size, position and maximized only. Not VISIBLE: a window hidden at exit
/// would otherwise start hidden (§8.5).
pub fn window_state_flags() -> StateFlags {
    StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED
}

/// Writes the window state to disk now. The plugin itself only writes at
/// exit, which a resident app may never reach (sign-out, power loss; §8.5).
///
/// Runs on the main thread: the plugin holds its own lock while it asks the
/// window for its size, and the main thread takes the same lock when the
/// window moves, so calling it from another thread could deadlock. Waits at
/// most `wait` for it to finish.
pub fn save_window_state(app: &AppHandle, wait: Duration) {
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    let queued = app.run_on_main_thread(move || {
        let _ = handle.save_window_state(window_state_flags());
        let _ = tx.send(());
    });
    if queued.is_ok() {
        let _ = rx.recv_timeout(wait);
    }
}

/// How a window appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    /// On screen and in front (the user asked for it).
    Focused,
    /// On screen without taking the focus (Rust put the lock screen back).
    Unfocused,
    /// Not shown at all.
    Hidden,
}

/// What the edit items of WebView2's context menu are called
/// (`ICoreWebView2ContextMenuItem::Name`). Everything else (back, reload,
/// save as, print, inspect, ...) is removed.
const EDIT_ITEMS: [&str; 4] = ["cut", "copy", "paste", "selectAll"];

/// A context menu is shown only over a field that can be edited or over
/// selected text (§12, decided 2026-11-26).
pub fn context_menu_allowed(editable: bool, has_selection: bool) -> bool {
    editable || has_selection
}

/// Whether one item of WebView2's menu stays.
pub fn keep_context_item(name: &str, is_command: bool) -> bool {
    is_command && EDIT_ITEMS.contains(&name)
}

#[cfg(windows)]
mod webview2 {
    use super::{context_menu_allowed, keep_context_item};
    use crate::testenv;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2Settings, ICoreWebView2Settings3,
        ICoreWebView2Settings4, ICoreWebView2_11, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND,
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
    };
    use webview2_com::{take_pwstr, ContextMenuRequestedEventHandler};
    use windows::core::{Interface, BOOL, PWSTR};

    /// Removes everything but the edit items from the menu and returns the
    /// names of those that stay, top to bottom. Empty when no menu should appear.
    ///
    /// SAFETY: COM calls on the event's own objects, on the WebView's thread.
    unsafe fn filter(args: &ICoreWebView2ContextMenuRequestedEventArgs) -> windows::core::Result<Vec<String>> {
        let target = args.ContextMenuTarget()?;
        let mut editable = BOOL::default();
        target.IsEditable(&mut editable)?;
        let mut selection = BOOL::default();
        target.HasSelection(&mut selection)?;
        if !context_menu_allowed(editable.as_bool(), selection.as_bool()) {
            return Ok(Vec::new());
        }
        let items = args.MenuItems()?;
        let mut count = 0u32;
        items.Count(&mut count)?;
        let mut kept = Vec::new();
        for i in (0..count).rev() {
            let item = items.GetValueAtIndex(i)?;
            let mut name = PWSTR::null();
            item.Name(&mut name)?;
            let name = take_pwstr(name);
            let mut kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
            item.Kind(&mut kind)?;
            if keep_context_item(&name, kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND) {
                kept.push(name);
            } else {
                items.RemoveValueAtIndex(i)?;
            }
        }
        kept.reverse();
        Ok(kept)
    }

    /// The context menu keeps only cut / copy / paste / select all, and only
    /// over editable fields and selections. If WebView2 is too old to let us
    /// filter the menu, or anything fails, there is no menu at all.
    ///
    /// SAFETY: COM calls on the WebView2 objects of one window, on its thread.
    unsafe fn limit_context_menu(core: &ICoreWebView2, settings: &ICoreWebView2Settings) {
        let handler = ContextMenuRequestedEventHandler::create(Box::new(|_sender, args| {
            if let Some(args) = args {
                // SAFETY: called by WebView2 on the WebView's thread with live objects.
                let kept = unsafe { filter(&args) }.unwrap_or_default();
                // E2E quiet mode: say what the menu would hold, and never pop one up.
                let quiet = testenv::quiet();
                if quiet {
                    eprintln!(
                        "[akari] context menu: {}",
                        if kept.is_empty() { "none".to_owned() } else { kept.join(",") }
                    );
                }
                if kept.is_empty() || quiet {
                    // SAFETY: as above.
                    let _ = unsafe { args.SetHandled(true) };
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        let installed =
            core.cast::<ICoreWebView2_11>().and_then(|core| core.add_ContextMenuRequested(&handler, &mut token));
        if installed.is_err() {
            let _ = settings.SetAreDefaultContextMenusEnabled(false);
        }
    }

    /// WebView2 settings that Tauri does not expose (§17.7): no password
    /// saving or general autofill, no browser shortcuts such as F5 / Ctrl+R
    /// (reload), Ctrl+P (print) or Ctrl+F (find), and a context menu with
    /// the edit items only. Akari's own keyboard shortcuts are handled by
    /// the page and keep working.
    pub fn harden(window: &tauri::WebviewWindow) -> tauri::Result<()> {
        window.with_webview(|webview| {
            // SAFETY: COM calls on the WebView2 objects owned by this window, on its thread.
            unsafe {
                let Ok(core) = webview.controller().CoreWebView2() else { return };
                let Ok(settings) = core.Settings() else { return };
                let _ = settings.SetIsZoomControlEnabled(false);
                if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                    let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
                }
                if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                }
                limit_context_menu(&core, &settings);
            }
        })
    }

    /// E2E quiet mode only: shows (without activating, SW_SHOWNOACTIVATE) or
    /// hides the window directly, behind Tauri's back.
    pub fn show_raw(window: &tauri::WebviewWindow, visible: bool) -> tauri::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE};
        let hwnd = window.hwnd()?;
        // SAFETY: a live window handle; ShowWindow may be called from any thread.
        unsafe {
            let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod webview2 {
    pub fn harden(_window: &tauri::WebviewWindow) -> tauri::Result<()> {
        Ok(())
    }

    pub fn show_raw(window: &tauri::WebviewWindow, visible: bool) -> tauri::Result<()> {
        if visible {
            window.show()
        } else {
            window.hide()
        }
    }
}

/// The WebView2 restrictions of [`build_main`], for the app's other window
/// (the candidate window, `picker.rs`).
pub fn harden(window: &WebviewWindow) -> tauri::Result<()> {
    webview2::harden(window)
}

/// Far outside any monitor, but not (-32000, -32000), which Windows uses for
/// minimized windows.
const E2E_QUIET_POSITION: (i32, i32) = (-20000, -20000);

/// Shows a window that exists, in front.
///
/// In the E2E quiet mode the window is moved off-screen and shown without
/// activating it. That is done directly with ShowWindow, so Tauri goes on
/// believing the window is hidden; in that mode showing and hiding therefore
/// both bypass Tauri ([`hide`]). Outside the quiet mode everything goes
/// through Tauri and its picture of the window stays true.
pub fn show(window: &WebviewWindow) -> tauri::Result<()> {
    if testenv::quiet() {
        window.set_position(tauri::PhysicalPosition::new(E2E_QUIET_POSITION.0, E2E_QUIET_POSITION.1))?;
        return webview2::show_raw(window, true);
    }
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

/// Hides the window (the close button; §8.2).
pub fn hide(window: &WebviewWindow) -> tauri::Result<()> {
    if testenv::quiet() {
        return webview2::show_raw(window, false);
    }
    window.hide()
}

/// Creates `main` with every restriction applied, and shows it as asked.
/// Call from the lifecycle worker thread only.
pub fn build_main(app: &AppHandle, show_as: Show) -> tauri::Result<WebviewWindow> {
    let config =
        app.config().app.windows.iter().find(|w| w.label == MAIN_LABEL).cloned().ok_or(tauri::Error::WindowNotFound)?;
    let opener = app.clone();
    let mut builder = WebviewWindowBuilder::from_config(app, &config)?;
    let quiet = testenv::quiet();
    builder = match show_as {
        // Quiet mode: created hidden, then moved off-screen and shown below
        // (a position given here is not honoured for the first show).
        _ if quiet => builder.visible(false).focused(false).skip_taskbar(true),
        Show::Focused => builder,
        // Shown by Tauri itself, without activation.
        Show::Unfocused => builder.focused(false),
        Show::Hidden => builder.visible(false).focused(false),
    };
    if let Some(dir) = testenv::data_dir() {
        // Tests never touch the real WebView2 profile.
        builder = builder.data_directory(dir.join("webview2"));
    }
    let main = builder
        // Do not let Chromium remember what is typed into Akari's fields.
        .general_autofill_enabled(false)
        .zoom_hotkeys_enabled(false)
        // Stay on our own pages.
        .on_navigation(is_app_url)
        // Links that open a new window go to the default browser if they are http(s).
        .on_new_window(move |url, _features| {
            if let Ok(url) = commands::validate_external_url(url.as_str()) {
                let _ = opener.opener().open_url(url.as_str(), None::<&str>);
            }
            NewWindowResponse::Deny
        })
        // Files are saved through save_file and the native dialog; never as downloads.
        .on_download(|_webview, _event| false)
        .build()?;
    webview2::harden(&main)?;
    if quiet && show_as != Show::Hidden {
        show(&main)?;
    }
    Ok(main)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_origin_is_an_app_url() {
        let ok = |s: &str| is_app_url(&Url::parse(s).unwrap());
        assert!(ok("https://tauri.localhost/src/popup/popup.html"));
        assert!(!ok("http://tauri.localhost/src/popup/popup.html"));
        assert!(!ok("https://tauri.localhost.evil.com/"));
        assert!(!ok("https://tauri.localhost:8443/"));
        assert!(!ok("https://evil.com/tauri.localhost"));
        assert!(!ok("https://app.tauri.localhost/"));
    }

    #[test]
    fn the_context_menu_appears_only_over_fields_and_selections() {
        assert!(context_menu_allowed(true, false), "an input");
        assert!(context_menu_allowed(false, true), "selected text");
        assert!(context_menu_allowed(true, true));
        assert!(!context_menu_allowed(false, false), "anywhere else: no menu");
    }

    #[test]
    fn only_the_edit_items_stay_in_the_context_menu() {
        for name in ["cut", "copy", "paste", "selectAll"] {
            assert!(keep_context_item(name, true), "{name}");
        }
        for name in [
            "back",
            "forward",
            "reload",
            "saveAs",
            "print",
            "inspectElement",
            "share",
            "webCapture",
            "other",
            "pasteAndMatchStyle",
            "undo",
            "",
        ] {
            assert!(!keep_context_item(name, true), "{name}");
        }
        assert!(!keep_context_item("copy", false), "not a plain command (a separator or a submenu)");
        assert!(!keep_context_item("", false), "separators go, so none is left dangling");
    }
}
