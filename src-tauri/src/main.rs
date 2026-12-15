// Akari Desktop (phase 4, resident core): a tray app whose `main` window runs
// Akari's popup unchanged. Storage is on disk under %APPDATA%\Akari\
// (akari-store); the session and the timers stay in Rust memory, so the
// window can be hidden, destroyed and created again (docs/ARCHITECTURE.md §8).
//
// This file only wires the parts together:
//   startup.rs        checks before any WebView exists, native message boxes
//   lifecycle.rs      the one owner of `main` (create / show / hide / destroy, lock, quit)
//   window.rs         how `main` is built and restricted
//   tray.rs           Open / Lock / Quit
//   session_watch.rs  Windows lock, sleep, sign-out
//   autostart.rs      start at sign-in
//   shortcut.rs       the global shortcuts: filling another app, the quick search
//   appfill.rs        the coordinator thread: shortcut -> candidates -> vault -> fill (or copy)
//   picker.rs         the candidate window
//   relay.rs          asking the vault in `main`
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alarms;
mod appfill;
mod appfill_commands;
mod autostart;
mod clipboard;
mod commands;
mod lang;
mod lifecycle;
mod picker;
mod relay;
mod session;
mod session_watch;
mod shortcut;
mod startup;
mod testenv;
mod tray;
mod window;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use akari_appfill::PICKER_LABEL;
use akari_store::{DesktopSettingsFile, FileStore, KeepFile};
use appfill::{AppFill, MainPage, Msg};
use commands::{AppState, VaultEvent, MAIN_LABEL};
use lang::Problem;
use lifecycle::{Destroyed, MainSeen, Op};
use serde_json::json;
use session_watch::{Reaction, SystemEvent};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

/// Tauri's main thread, so the shortcut's handler can say (in quiet tests)
/// which thread it was called on (finding T-1).
pub static MAIN_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// The folder name under %APPDATA% (FOLDERID_RoamingAppData). Fixed; not
/// derived from the app identifier (docs/ARCHITECTURE.md §6.1).
const DATA_FOLDER: &str = "Akari";

/// How long saving the window state may take when Windows is signing out.
const SIGN_OUT_SAVE_WAIT: Duration = Duration::from_secs(1);

fn data_dir(app: &AppHandle) -> tauri::Result<PathBuf> {
    match testenv::data_dir() {
        Some(dir) => Ok(dir),
        None => Ok(app.path().data_dir()?.join(DATA_FOLDER)),
    }
}

fn is_minimized_start(args: &[String]) -> bool {
    args.iter().any(|a| a == autostart::MINIMIZED_ARG)
}

/// A second launch: open the window of the running app (creating it if it
/// was destroyed), unless it was the start at sign-in (`--minimized`; §8.4).
/// Runs inside the plugin's window procedure, so it only queues the work.
fn second_launch(app: &AppHandle, args: &[String]) {
    let Some(state) = app.try_state::<AppState>() else { return };
    if let Some(hook) = testenv::hook(args) {
        state.tell(match hook {
            testenv::Hook::Open => Op::Open,
            testenv::Hook::Lock => Op::Lock,
            testenv::Hook::Quit => Op::Quit,
            testenv::Hook::Peek => Op::Peek,
            // Like the plugin's handler, this runs on the main thread.
            testenv::Hook::Shortcut => return shortcut::pressed_in_test(app, testenv::hook_window(args)),
            testenv::Hook::Search => return shortcut::search_pressed_in_test(app),
            testenv::Hook::Relay => {
                if let Some(fill) = app.try_state::<Arc<AppFill>>() {
                    fill.send(Msg::Probe);
                }
                return;
            }
        });
        return;
    }
    if !is_minimized_start(args) {
        state.tell(Op::Open);
    }
}

/// Timers in Rust. Clean up clipboard and revoked keys here. Auto-lock: tell the page and let
/// the lifecycle worker see that it locks; with no page, lock in Rust.
fn start_timers(app: &AppHandle) {
    let handle = app.clone();
    app.state::<AppState>().alarms.spawn(move |name, revision| {
        let state = handle.state::<AppState>();
        if name == clipboard::CLIPBOARD_ALARM {
            state.clear_clipboard();
            return;
        }
        if name == alarms::KEEP_RETRY_ALARM {
            state.retry_revoked_keep();
            return;
        }
        let Some(generation) = state.pending_auto_lock(revision) else { return };
        if state.notify(json!({ "type": "alarm", "name": name })) {
            // A sent message is not proof that the page locked (it may be
            // reloading, or its lock may have failed). The worker checks.
            state.tell(Op::AwaitPageLock { generation, sent: Instant::now() });
        } else {
            state.force_lock_blocking();
            state.tell(Op::ForcedLock);
        }
    });
}

/// Windows lock, sleep, resume and sign-out (§8.8, §8.9). For a lock, Rust
/// locks first, on the spot, and only then has the window replaced: the page
/// is not asked, because the PC may be asleep before it answers (finding T-6).
fn start_session_watch(app: &AppHandle) {
    let handle = app.clone();
    let _ = session_watch::spawn(move |event| {
        let state = handle.state::<AppState>();
        if event == SystemEvent::Suspend {
            // A ticket for filling another app does not survive sleep,
            // whatever the lock settings say (docs/APP-FILL.md §2.4).
            handle.state::<Arc<AppFill>>().sleeping();
        }
        match session_watch::react(event, state.lock_policy()) {
            Reaction::Lock => {
                state.force_lock_blocking();
                state.tell(Op::ForcedLock);
            }
            Reaction::RecheckTimers => state.alarms.poke(),
            Reaction::SignOut => {
                // The key and our clipboard value first; they need nobody else.
                state.wipe_on_exit();
                window::save_window_state(&handle, SIGN_OUT_SAVE_WAIT);
            }
            Reaction::Nothing => {}
        }
    });
}

/// Everything that has to be up before the first window. An error here ends
/// the app with a message box (never silently).
fn start(app: &mut tauri::App) -> Result<(), Problem> {
    let handle = app.handle().clone();
    let args: Vec<String> = std::env::args().collect();
    if testenv::has_hook_arg(&args) {
        // Debug builds only: the argument is for an app that is already
        // running. There is none, so do not leave a new one behind.
        std::process::exit(startup::EXIT_STARTUP);
    }

    let dir = data_dir(&handle).map_err(|_| Problem::DataFolder)?;
    let store = FileStore::open(&dir).map_err(|_| Problem::DataFolder)?;
    app.manage(AppState::new(Box::new(store), KeepFile::new(&dir), DesktopSettingsFile::new(&dir)));
    let state = app.state::<AppState>();

    let lock_on = tray::lock_enabled(state.has_session_key(), state.has_keep_file(), state.passwordless());
    app.manage(tray::build(&handle, state.lang(), lock_on).map_err(|_| Problem::Startup)?);

    let destroyed = Arc::new(Destroyed::default());
    app.manage(Arc::clone(&destroyed));
    let seen = Arc::new(MainSeen::default());
    app.manage(Arc::clone(&seen));
    state.set_lifecycle(lifecycle::spawn(handle.clone(), destroyed, seen).map_err(|_| Problem::Startup)?);

    // Filling another app. Managed before any window exists: the commands of
    // both windows take it as state.
    let (fill, queue) = AppFill::new(Arc::new(MainPage { app: handle.clone() }));
    app.manage(Arc::clone(&fill));
    let watcher = Arc::clone(&fill);
    state.set_watch(Box::new(move |event| match event {
        VaultEvent::Locked => watcher.vault_locked(),
        VaultEvent::Unlocked => watcher.send(Msg::Unlocked),
    }));
    appfill::spawn(handle.clone(), Arc::clone(&fill), queue).map_err(|_| Problem::Startup)?;
    // Registers the shortcut, on the coordinator thread (not this one).
    fill.send(Msg::Settings);

    start_timers(&handle);
    start_session_watch(&handle);

    // Started at sign-in: stay in the tray with no window and no WebView.
    if !is_minimized_start(&args) {
        state.tell(Op::Open);
    }
    Ok(())
}

fn main() {
    startup::check_or_exit();
    let _ = MAIN_THREAD.set(std::thread::current().id());

    // The candidate window is placed anew every time; its place is not kept.
    let mut window_state = tauri_plugin_window_state::Builder::new()
        .with_state_flags(window::window_state_flags())
        .with_denylist(&[PICKER_LABEL]);
    if let Some(dir) = testenv::data_dir() {
        window_state = window_state.with_filename(dir.join("window-state.json").to_string_lossy());
    }
    let built = tauri::Builder::default()
        // First, as the plugin requires (§8.4).
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| second_launch(app, &args)))
        .plugin(window_state.build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        // Rust only: no window gets a permission for the plugin's own commands.
        .plugin(tauri_plugin_global_shortcut::Builder::new().with_handler(shortcut::on_event).build())
        .setup(|app| {
            if let Err(problem) = start(app) {
                let lang = app.try_state::<AppState>().map_or_else(lang::system, |s| s.lang());
                startup::fatal(lang, problem);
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
            commands::autostart_get,
            commands::autostart_set,
            commands::events_subscribe,
            commands::open_external,
            appfill_commands::appfill_view,
            appfill_commands::appfill_subscribe,
            appfill_commands::appfill_choose,
            appfill_commands::appfill_copy,
            appfill_commands::appfill_cancel,
            appfill_commands::appfill_layout,
            appfill_commands::appfill_drag,
            appfill_commands::appfill_reply,
        ])
        .on_window_event(|window, event| {
            // Close = hide (§8.2). Only "Quit" in the tray ends the app.
            if window.label() == MAIN_LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if let Some(state) = window.try_state::<AppState>() {
                        state.tell(Op::Hide);
                    }
                    // Closing the lock screen ends a ticket that waits for the unlock.
                    if let Some(fill) = window.try_state::<Arc<AppFill>>() {
                        fill.send(Msg::MainClosed);
                    }
                }
            } else if window.label() == PICKER_LABEL {
                // Every focus change goes to the coordinator thread, which
                // decides from the real foreground window (finding T-5).
                if let Some(fill) = window.try_state::<Arc<AppFill>>() {
                    match event {
                        WindowEvent::Focused(_) => fill.send(Msg::PickerFocus),
                        // Moved (or dragged) to a monitor with another scale:
                        // the clip region is in physical pixels and is redone.
                        WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Resized(_) => {
                            fill.send(Msg::PickerRescaled)
                        }
                        _ => {}
                    }
                }
            }
        })
        .build(tauri::generate_context!());
    let app = match built {
        Ok(app) => app,
        Err(_) => startup::fatal(lang::system(), Problem::Startup),
    };
    app.run(|app, event| match event {
        // The last window is gone (destroyed while locked and hidden): stay
        // in the tray. `app.exit(0)` from "Quit" has a code and goes through.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } if label == MAIN_LABEL => {
            if let Some(destroyed) = app.try_state::<Arc<Destroyed>>() {
                destroyed.note();
            }
        }
        RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } if label == PICKER_LABEL => {
            if let Some(fill) = app.try_state::<Arc<AppFill>>() {
                fill.picker_gone.note();
                fill.send(Msg::PickerGone);
            }
        }
        RunEvent::Exit => {
            // A pending clipboard clear runs now (§8.3), and the data key
            // never outlives the process (P-3). keep.bin stays.
            if let Some(state) = app.try_state::<AppState>() {
                state.wipe_on_exit();
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_at_sign_in_is_recognised_by_its_argument() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_minimized_start(&args(&["Akari.exe", "--minimized"])));
        assert!(!is_minimized_start(&args(&["Akari.exe"])));
        assert!(!is_minimized_start(&args(&["Akari.exe", "--minimised"])));
        // The Run value written by autostart.rs starts the app this way.
        let line = autostart::command_line("C:\\Akari\\Akari.exe").unwrap();
        assert!(line.ends_with(&format!(" {}", autostart::MINIMIZED_ARG)));
    }
}
