// Akari Desktop (phase 1): one window running Akari's popup unchanged, with
// storage, session and the auto-lock timer in Rust memory.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alarms;
mod clipboard;
mod commands;
mod session;

use commands::{AppState, MAIN_LABEL};
use serde_json::json;
use tauri::webview::NewWindowResponse;
use tauri::{Manager, Url, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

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

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .setup(|app| {
            // Timers in Rust. Clipboard: clear here. Auto-lock: tell the page;
            // if no page is listening, lock in Rust.
            let handle = app.handle().clone();
            app.state::<AppState>().alarms.spawn(move |name| {
                if name == clipboard::CLIPBOARD_ALARM {
                    clipboard::clear();
                    return;
                }
                let state = handle.state::<AppState>();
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
            let main = WebviewWindowBuilder::from_config(app.handle(), &config)?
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
                // No downloads until the native save dialog exists (platform layer, phase 2).
                .on_download(|_webview, _event| false)
                .build()?;
            harden_webview2(&main)?;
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
            commands::events_subscribe,
            commands::open_external,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Akari");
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
