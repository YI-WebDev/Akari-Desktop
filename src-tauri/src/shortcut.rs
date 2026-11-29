//! The global shortcut that starts filling another app (docs/APP-FILL.md §12).
//!
//! Registered through `tauri-plugin-global-shortcut`, from Rust only. Rules:
//!
//! - Registered while "fill other apps" is on, with the key from
//!   `desktop.json` (`null` = [`DEFAULT_SHORTCUT`]); unregistered when off.
//! - Changing the key registers the new one first and takes the old one off
//!   only after that worked (§12.3). If it did not, the old key stays.
//! - A key that could not be registered is remembered as a code and shown on
//!   the settings page (`shortcutError`).
//! - The handler runs on Tauri's main thread (finding T-1). It only reads the
//!   foreground window and the time and hands off to the coordinator thread.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use akari_store::{is_valid_shortcut, DesktopSettings, DEFAULT_SHORTCUT};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutEvent, ShortcutState};

use crate::appfill::{AppFill, Msg};
use crate::picker;
use crate::testenv::{self, ShortcutOverride};

/// Another app (or Windows) already has the key.
pub const IN_USE: &str = "IN_USE";
/// Any other failure.
pub const FAILED: &str = "FAILED";

/// Turns a shortcut in the spelling of `desktop.json` into the plugin's type.
/// Only strings that pass [`is_valid_shortcut`] are accepted.
pub fn parse(text: &str) -> Option<Shortcut> {
    if !is_valid_shortcut(text) {
        return None;
    }
    let (mods, key) = text.rsplit_once('+')?;
    let mut modifiers = Modifiers::empty();
    for part in mods.split('+') {
        modifiers |= match part {
            "Ctrl" => Modifiers::CONTROL,
            "Shift" => Modifiers::SHIFT,
            "Alt" => Modifiers::ALT,
            _ => return None,
        };
    }
    Some(Shortcut::new(Some(modifiers), code_of(key)?))
}

fn code_of(key: &str) -> Option<Code> {
    use Code::*;
    const LETTERS: [Code; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV,
        KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [Code; 10] = [Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9];
    const F_KEYS: [Code; 24] = [
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24,
    ];
    match key.as_bytes() {
        [c @ b'A'..=b'Z'] => Some(LETTERS[usize::from(c - b'A')]),
        [c @ b'0'..=b'9'] => Some(DIGITS[usize::from(c - b'0')]),
        _ => {
            let n: usize = key.strip_prefix('F')?.parse().ok()?;
            F_KEYS.get(n.checked_sub(1)?).copied()
        }
    }
}

/// The key that should be registered for these settings, or `None` for none.
/// Tests can replace the default key or switch the registration off
/// ([`testenv::shortcut_override`]); a key the user chose is used as it is.
pub fn wanted(settings: &DesktopSettings, test: Option<&ShortcutOverride>) -> Option<String> {
    if !settings.app_fill || test == Some(&ShortcutOverride::Off) {
        return None;
    }
    match (&settings.shortcut, test) {
        (Some(chosen), _) => Some(chosen.clone()),
        (None, Some(ShortcutOverride::Key(key))) => Some(key.clone()),
        (None, _) => Some(DEFAULT_SHORTCUT.to_owned()),
    }
}

/// Registers and unregisters keys. The real one talks to the plugin.
pub trait Registrar {
    fn register(&self, key: &str) -> Result<(), &'static str>;
    fn unregister(&self, key: &str);
}

#[derive(Debug, Default)]
struct Inner {
    registered: Option<String>,
    error: Option<&'static str>,
}

/// Which key is registered right now, and why the wanted one is not.
#[derive(Debug, Default)]
pub struct Shortcuts {
    inner: Mutex<Inner>,
}

impl Shortcuts {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the registration follow `wanted`. On `Err` nothing changed: the
    /// key that was registered before (if any) still is.
    pub fn apply(&self, registrar: &dyn Registrar, wanted: Option<&str>) -> Result<(), &'static str> {
        let mut inner = self.inner();
        match wanted {
            None => {
                if let Some(old) = inner.registered.take() {
                    registrar.unregister(&old);
                }
            }
            Some(key) if inner.registered.as_deref() == Some(key) => {}
            Some(key) => {
                // The new key first; the old one goes only after that worked (§12.3).
                registrar.register(key)?;
                if let Some(old) = inner.registered.replace(key.to_owned()) {
                    registrar.unregister(&old);
                }
            }
        }
        inner.error = None;
        Ok(())
    }

    /// Like [`Self::apply`], for when the settings are already decided (the
    /// start, switching "fill other apps" on): a failure is kept for the
    /// settings page instead of being returned.
    pub fn follow(&self, registrar: &dyn Registrar, wanted: Option<&str>) {
        if let Err(code) = self.apply(registrar, wanted) {
            self.inner().error = Some(code);
        }
    }

    /// `shortcutError` for the settings page.
    pub fn error(&self) -> Option<&'static str> {
        self.inner().error
    }

    #[cfg(test)]
    fn registered(&self) -> Option<String> {
        self.inner().registered.clone()
    }
}

/// The plugin, as a [`Registrar`]. Each call is carried out on the main
/// thread by the plugin and waited for, so never call it from there.
pub struct Plugin<'a, R: Runtime>(pub &'a AppHandle<R>);

impl<R: Runtime> Registrar for Plugin<'_, R> {
    fn register(&self, key: &str) -> Result<(), &'static str> {
        let shortcut = parse(key).ok_or(FAILED)?;
        self.0.global_shortcut().register(shortcut).map_err(|e| {
            // The plugin passes the reason on as text only.
            if e.to_string().contains("already registered") {
                IN_USE
            } else {
                FAILED
            }
        })
    }

    fn unregister(&self, key: &str) {
        if let Some(shortcut) = parse(key) {
            let _ = self.0.global_shortcut().unregister(shortcut);
        }
    }
}

/// What the plugin calls for every registered key. Main thread: no UI
/// Automation, no window work, no waiting here.
pub fn on_event(app: &AppHandle, _shortcut: &Shortcut, event: ShortcutEvent) {
    // Pressed only; the release means nothing here (§12.3).
    if event.state == ShortcutState::Pressed {
        pressed(app);
    }
}

/// The whole of what happens on the main thread when the key is pressed.
pub fn pressed(app: &AppHandle) {
    // The foreground window can change at any moment, so it is read first.
    // Quiet tests never look at the windows of the person at the PC.
    let hwnd = if testenv::quiet() { None } else { picker::foreground() };
    hand_off(app, hwnd);
}

/// The debug-only test hook (`--akari-test=shortcut`): the same hand-off,
/// for the window the test names (its own) or for no window. The real
/// foreground window is not read.
///
/// Only a window that does not respond is handed on. Akari stops at such a
/// window before UI Automation; with any other window it would go on to read
/// the focused element, and that belongs to whatever app the person at the
/// PC is using.
pub fn pressed_in_test(app: &AppHandle, window: Option<isize>) {
    hand_off(app, window.map(akari_appfill::WindowId).filter(|id| picker::is_hung(*id)));
}

fn hand_off(app: &AppHandle, hwnd: Option<akari_appfill::WindowId>) {
    let pressed = Instant::now();
    if testenv::quiet() {
        let on_main = crate::MAIN_THREAD.get().is_some_and(|id| *id == std::thread::current().id());
        eprintln!("[akari] shortcut: handler on the main thread: {on_main}");
    }
    if let Some(fill) = app.try_state::<std::sync::Arc<AppFill>>() {
        fill.send(Msg::Hotkey { hwnd, pressed });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn every_allowed_key_can_be_handed_to_the_plugin() {
        assert_eq!(parse(DEFAULT_SHORTCUT), Some(Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F9)));
        assert_eq!(parse("Shift+Alt+K"), Some(Shortcut::new(Some(Modifiers::SHIFT | Modifiers::ALT), Code::KeyK)));
        assert_eq!(parse("Ctrl+Shift+0"), Some(Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Digit0)));
        assert_eq!(parse("Ctrl+Shift+Alt+F24"), Some(Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT), Code::F24)));
        assert_eq!(parse("Alt+F13"), Some(Shortcut::new(Some(Modifiers::ALT), Code::F13)));
        // Everything the rule allows parses, and to different keys.
        let mut seen = std::collections::HashSet::new();
        for mods in ["Ctrl", "Alt", "Ctrl+Shift", "Shift+Alt", "Ctrl+Alt", "Ctrl+Shift+Alt"] {
            let keys = ('A'..='Z').map(String::from).chain(('0'..='9').map(String::from)).chain((1..=24).map(|n| format!("F{n}")));
            for key in keys {
                let text = format!("{mods}+{key}");
                match parse(&text) {
                    Some(shortcut) => {
                        assert!(is_valid_shortcut(&text), "{text}");
                        assert!(seen.insert(shortcut.id()), "{text} is not the same key as another one");
                    }
                    None => assert!(!is_valid_shortcut(&text), "{text} is allowed but does not parse"),
                }
            }
        }
        assert!(seen.len() > 100);
    }

    #[test]
    fn keys_the_rule_refuses_are_never_registered() {
        for bad in ["Ctrl+C", "Alt+F4", "Ctrl+Alt+A", "Ctrl+Shift+L", "Ctrl+F12", "F9", "Win+F9", "", "Ctrl+Shift+F9+F9"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_wanted_key_follows_the_settings() {
        let on = DesktopSettings::default();
        assert_eq!(wanted(&on, None).as_deref(), Some("Ctrl+Shift+F9"), "null means the default");
        let chosen = DesktopSettings { shortcut: Some("Ctrl+Shift+F10".into()), ..on.clone() };
        assert_eq!(wanted(&chosen, None).as_deref(), Some("Ctrl+Shift+F10"));
        let off = DesktopSettings { app_fill: false, ..chosen.clone() };
        assert_eq!(wanted(&off, None), None, "off: no key at all");
        // Tests: another default, or no registration.
        let test_key = ShortcutOverride::Key("Ctrl+Shift+Alt+F24".into());
        assert_eq!(wanted(&on, Some(&test_key)).as_deref(), Some("Ctrl+Shift+Alt+F24"));
        assert_eq!(wanted(&chosen, Some(&test_key)).as_deref(), Some("Ctrl+Shift+F10"), "a chosen key is used as it is");
        assert_eq!(wanted(&on, Some(&ShortcutOverride::Off)), None);
        assert_eq!(wanted(&chosen, Some(&ShortcutOverride::Off)), None);
    }

    /// Records what was asked; keys in `taken` cannot be registered.
    #[derive(Default)]
    struct Fake {
        taken: Vec<&'static str>,
        log: RefCell<Vec<String>>,
    }

    impl Registrar for Fake {
        fn register(&self, key: &str) -> Result<(), &'static str> {
            if self.taken.contains(&key) {
                self.log.borrow_mut().push(format!("refused {key}"));
                return Err(IN_USE);
            }
            self.log.borrow_mut().push(format!("register {key}"));
            Ok(())
        }

        fn unregister(&self, key: &str) {
            self.log.borrow_mut().push(format!("unregister {key}"));
        }
    }

    #[test]
    fn a_new_key_is_registered_before_the_old_one_is_taken_off() {
        let (shortcuts, fake) = (Shortcuts::default(), Fake::default());
        shortcuts.apply(&fake, Some("Ctrl+Shift+F9")).unwrap();
        shortcuts.apply(&fake, Some("Ctrl+Shift+F9")).unwrap();
        shortcuts.apply(&fake, Some("Ctrl+Shift+F10")).unwrap();
        shortcuts.apply(&fake, None).unwrap();
        shortcuts.apply(&fake, None).unwrap();
        assert_eq!(
            *fake.log.borrow(),
            ["register Ctrl+Shift+F9", "register Ctrl+Shift+F10", "unregister Ctrl+Shift+F9", "unregister Ctrl+Shift+F10"],
            "nothing is registered twice, and off means off"
        );
        assert_eq!(shortcuts.registered(), None);
    }

    #[test]
    fn a_key_that_cannot_be_registered_leaves_the_old_one_in_place() {
        let shortcuts = Shortcuts::default();
        let fake = Fake { taken: vec!["Ctrl+Shift+F10"], ..Fake::default() };
        shortcuts.apply(&fake, Some("Ctrl+Shift+F9")).unwrap();
        assert_eq!(shortcuts.apply(&fake, Some("Ctrl+Shift+F10")), Err(IN_USE));
        assert_eq!(shortcuts.registered().as_deref(), Some("Ctrl+Shift+F9"));
        assert_eq!(shortcuts.error(), None, "the key that is saved still works");
        assert!(!fake.log.borrow().iter().any(|l| l.starts_with("unregister")));
    }

    #[test]
    fn a_failure_at_the_start_is_kept_for_the_settings_page_until_a_key_works() {
        let shortcuts = Shortcuts::default();
        let fake = Fake { taken: vec!["Ctrl+Shift+F9"], ..Fake::default() };
        shortcuts.follow(&fake, Some("Ctrl+Shift+F9"));
        assert_eq!(shortcuts.error(), Some(IN_USE));
        assert_eq!(shortcuts.registered(), None);
        // Another key that is taken too: still nothing registered, still an error.
        let both = Fake { taken: vec!["Ctrl+Shift+F9", "Ctrl+Shift+F10"], ..Fake::default() };
        assert_eq!(shortcuts.apply(&both, Some("Ctrl+Shift+F10")), Err(IN_USE));
        assert_eq!(shortcuts.error(), Some(IN_USE));
        // A key that works clears it; so does switching the feature off.
        shortcuts.apply(&fake, Some("Ctrl+Shift+F11")).unwrap();
        assert_eq!(shortcuts.error(), None);
        shortcuts.follow(&fake, Some("Ctrl+Shift+F9"));
        assert_eq!(shortcuts.error(), Some(IN_USE));
        assert_eq!(shortcuts.registered().as_deref(), Some("Ctrl+Shift+F11"), "the old key stays");
        shortcuts.follow(&fake, None);
        assert_eq!((shortcuts.error(), shortcuts.registered()), (None, None));
    }
}
