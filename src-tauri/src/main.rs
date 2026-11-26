// Akari Desktop (phase 2): one window running Akari's popup unchanged.
// Storage is on disk under %APPDATA%\Akari\ (akari-store); the session and
// the auto-lock timer stay in Rust memory.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alarms;
mod clipboard;
mod commands;
mod session;

use std::path::PathBuf;

use akari_store::{DesktopSettingsFile, FileStore, KeepFile};
use commands::{AppState, MAIN_LABEL};
use serde_json::json;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

/// How long the page gets to finish an auto-lock before Rust locks by itself.
const LOCK_CONFIRM_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The app's own pages: https://tauri.localhost/... (useHttpsScheme: true).
/// Compare scheme and host exactly; never by prefix (cf. GHSA-7gmj-67g7-phm9).
fn is_app_url(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("tauri.localhost") && url.port().is_none()
}

/// WebView2 settings that Tauri does not expose (docs/ARCHITECTURE.md §17.7):
/// no password saving or general autofill, and no browser shortcuts such as
/// F5 / Ctrl+R (reload), Ctrl+P (print) or Ctrl+F (find). Akari's own keyboard
/// shortcuts are handled by the page and keep working.
#[cfg(windows)]
fn harden_webview2(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Settings3, ICoreWebView2Settings4};
        use windows::core::Interface;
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
        }
    })
}

#[cfg(not(windows))]
fn harden_webview2(_window: &tauri::WebviewWindow) -> tauri::Result<()> {
    Ok(())
}

/// The folder name under %APPDATA% (FOLDERID_RoamingAppData). Fixed; not
/// derived from the app identifier (docs/ARCHITECTURE.md §6.1).
const DATA_FOLDER: &str = "Akari";

/// Size, position and maximized only. Not VISIBLE: a window hidden at exit
/// would otherwise start hidden (§8.5).
fn window_state_flags() -> StateFlags {
    StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED
}

/// Debug builds only: tests point the data folder (and the window-state file)
/// at a temporary folder. Release builds ignore the variable.
fn test_data_dir() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os("AKARI_DESKTOP_DATA_DIR").map(PathBuf::from).filter(|p| p.is_absolute())
    } else {
        None
    }
}

/// Debug builds only: the E2E tests run without disturbing the person at the
/// PC. The window opens off-screen, is not focused, has no taskbar button, and
/// a second launch does not take the focus. Release builds ignore the variable.
fn e2e_quiet() -> bool {
    // Only "1": an empty value still counts as set when a parent passes it on.
    cfg!(debug_assertions) && std::env::var_os("AKARI_DESKTOP_E2E_QUIET").is_some_and(|v| v == "1")
}

/// Far outside any monitor, but not (-32000, -32000), which Windows uses for
/// minimized windows.
const E2E_QUIET_POSITION: (f64, f64) = (-20000.0, -20000.0);

/// E2E quiet mode: move the hidden window off-screen, then show it with
/// SW_SHOWNOACTIVATE so it never comes to the front.
#[cfg(windows)]
fn show_quietly(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};
    window.set_position(tauri::PhysicalPosition::new(E2E_QUIET_POSITION.0 as i32, E2E_QUIET_POSITION.1 as i32))?;
    let hwnd = window.hwnd()?;
    // SAFETY: the window's own handle, on the thread that owns it (setup runs on the main thread).
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

#[cfg(not(windows))]
fn show_quietly(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.set_position(tauri::PhysicalPosition::new(E2E_QUIET_POSITION.0 as i32, E2E_QUIET_POSITION.1 as i32))?;
    window.show()
}

fn data_dir(app: &AppHandle) -> tauri::Result<PathBuf> {
    match test_data_dir() {
        Some(dir) => Ok(dir),
        None => Ok(app.path().data_dir()?.join(DATA_FOLDER)),
    }
}

/// A second launch: bring the existing window forward (unless it was started
/// minimized at sign-in).
fn show_main(app: &AppHandle, args: &[String]) {
    if args.iter().any(|a| a == "--minimized") {
        return;
    }
    if let Some(main) = app.get_webview_window(MAIN_LABEL) {
        let _ = main.unminimize();
        let _ = main.show();
        if !e2e_quiet() {
            let _ = main.set_focus();
        }
    }
}

fn main() {
    let mut window_state = tauri_plugin_window_state::Builder::new().with_state_flags(window_state_flags());
    if let Some(dir) = test_data_dir() {
        window_state = window_state.with_filename(dir.join("window-state.json").to_string_lossy());
    }
    tauri::Builder::default()
        // First, as the plugin requires (§8.4).
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| show_main(app, &args)))
        .plugin(window_state.build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = data_dir(app.handle())?;
            let store = FileStore::open(&dir)?;
            app.manage(AppState::new(Box::new(store), KeepFile::new(&dir), DesktopSettingsFile::new(&dir)));

            // Timers in Rust. Clipboard: clear here. Auto-lock: tell the page;
            // if no page is listening, lock in Rust.
            let handle = app.handle().clone();
            app.state::<AppState>().alarms.spawn(move |name| {
                let state = handle.state::<AppState>();
                if name == clipboard::CLIPBOARD_ALARM {
                    state.clear_clipboard();
                    return;
                }
                let generation = state.session_generation();
                if !state.notify(json!({ "type": "alarm", "name": name })) {
                    state.force_lock();
                    return;
                }
                // A sent message is not proof that the page locked (it may be
                // reloading, or its lock may have failed). Check in Rust.
                let handle = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(LOCK_CONFIRM_WAIT);
                    let state = handle.state::<AppState>();
                    if state.lock_still_pending(generation) {
                        state.force_lock();
                        // Reloading drops the decrypted data the page still holds.
                        if let Some(main) = handle.get_webview_window(MAIN_LABEL) {
                            let _ = main.reload();
                        }
                    }
                });
            });

            let config = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == MAIN_LABEL)
                .cloned()
                .expect("tauri.conf.json has no main window");
            let opener = app.handle().clone();
            let mut builder = WebviewWindowBuilder::from_config(app.handle(), &config)?;
            if e2e_quiet() {
                // Created hidden; moved off-screen and shown without activation below
                // (a position given here is not honoured for the first show).
                builder = builder.visible(false).focused(false).skip_taskbar(true);
            }
            let main = builder
                // Do not let Chromium remember what is typed into Akari's fields.
                .general_autofill_enabled(false)
                .zoom_hotkeys_enabled(false)
                // Stay on our own pages.
                .on_navigation(|url| is_app_url(url))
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
            harden_webview2(&main)?;
            if e2e_quiet() {
                show_quietly(&main)?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::storage_get,
            commands::storage_get_keys,
            commands::storage_set,
            commands::storage_remove,
            commands::keep_get,
            commands::keep_set,
            commands::keep_remove,
            commands::session_get,
            commands::session_set,
            commands::session_remove,
            commands::alarm_create,
            commands::alarm_clear,
            commands::clipboard_schedule_clear,
            commands::clipboard_copy,
            commands::save_file,
            commands::migrate_adopt,
            commands::desktop_settings_get,
            commands::desktop_settings_set,
            commands::events_subscribe,
            commands::open_external,
        ])
        .on_window_event(|window, event| {
            // Closing the window ends the app for now (the tray comes in phase 4).
            // Save the window state here too, not only at exit (§8.5).
            if window.label() == MAIN_LABEL && matches!(event, WindowEvent::CloseRequested { .. }) {
                let _ = window.app_handle().save_window_state(window_state_flags());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Akari")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // A pending clipboard clear runs now (§8.3), and the data key
                // never outlives the process (P-3). keep.bin stays.
                if let Some(state) = app.try_state::<AppState>() {
                    state.wipe_on_exit();
                }
            }
        });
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
}
