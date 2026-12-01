//! The tray icon and its menu: Open / Lock / Quit (docs/ARCHITECTURE.md §8.1).
//!
//! A left click opens the window; the menu appears on a right click only.
//! The handlers run on Tauri's main thread, so they only queue work for the
//! lifecycle worker and never touch a window themselves (§2.4).

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::commands::AppState;
use crate::lang::{self, Lang};
use crate::lifecycle::Op;

const TRAY_ID: &str = "akari";
const OPEN_ID: &str = "open";
const LOCK_ID: &str = "lock";
const QUIT_ID: &str = "quit";

/// "Lock" can be chosen while there is something to lock: a data key in the
/// session, or `keep.bin` ("never lock": the next start opens without a
/// password). Never for a vault without a master password: it opens again
/// at once, so "Lock" would do nothing.
pub fn lock_enabled(has_session_key: bool, has_keep_file: bool, passwordless: bool) -> bool {
    !passwordless && (has_session_key || has_keep_file)
}

/// What a menu item does.
pub fn op_for(menu_id: &str) -> Option<Op> {
    match menu_id {
        OPEN_ID => Some(Op::Open),
        LOCK_ID => Some(Op::Lock),
        QUIT_ID => Some(Op::Quit),
        _ => None,
    }
}

pub struct Tray {
    open: MenuItem<tauri::Wry>,
    lock: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    _icon: TrayIcon<tauri::Wry>,
}

impl Tray {
    /// Puts the menu into `lang` (called again when `akari.settings` is written).
    pub fn set_language(&self, lang: Lang) {
        let text = lang::tray(lang);
        let _ = self.open.set_text(text.open);
        let _ = self.lock.set_text(text.lock);
        let _ = self.quit.set_text(text.quit);
    }

    pub fn set_lock_enabled(&self, enabled: bool) {
        let _ = self.lock.set_enabled(enabled);
    }
}

fn tell(app: &AppHandle, op: Op) {
    if let Some(state) = app.try_state::<AppState>() {
        state.tell(op);
    }
}

pub fn build(app: &AppHandle, lang: Lang, lock_on: bool) -> tauri::Result<Tray> {
    let text = lang::tray(lang);
    let open = MenuItem::with_id(app, OPEN_ID, text.open, true, None::<&str>)?;
    let lock = MenuItem::with_id(app, LOCK_ID, text.lock, lock_on, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT_ID, text.quit, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &lock, &quit])?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Akari")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            if let Some(op) = op_for(event.id().as_ref()) {
                tell(app, op);
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                tell(tray.app_handle(), Op::Open);
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let icon = builder.build(app)?;
    Ok(Tray { open, lock, quit, _icon: icon })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_offered_only_when_there_is_something_to_lock() {
        assert!(!lock_enabled(false, false, false), "locked: no key in memory and no keep.bin");
        assert!(lock_enabled(true, false, false), "unlocked");
        assert!(lock_enabled(false, true, false), "never-lock: opens without a password until locked");
        assert!(lock_enabled(true, true, false));
        assert!(!lock_enabled(true, true, true), "no master password: nothing a lock would keep shut");
    }

    #[test]
    fn menu_items_map_to_lifecycle_work() {
        assert_eq!(op_for("open"), Some(Op::Open));
        assert_eq!(op_for("lock"), Some(Op::Lock));
        assert_eq!(op_for("quit"), Some(Op::Quit));
        assert_eq!(op_for("other"), None);
    }
}
