//! `desktop.json`: the desktop-only settings (docs/ARCHITECTURE.md §6.8).
//!
//! Kept apart from the extension's `akari.settings`, whose `setSettings`
//! rejects unknown keys. Same envelope `{rev, value}` and atomic write as the
//! other files.
//!
//! - Reading ignores unknown keys and puts a value that breaks its rule back
//!   to the default. An unreadable file reads as the defaults and is left on
//!   disk until the next write moves it aside (never deleted silently).
//! - Writing takes a patch; one unknown key or one bad value rejects the whole
//!   patch and nothing is written.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::file::write_atomic;
use crate::StoreError;

pub const DESKTOP_FILE_NAME: &str = "desktop.json";
const MAX_FILE_BYTES: u64 = 64 * 1024;
const VERSION: u64 = 1;
/// Longest shortcut string accepted ("Ctrl+Shift+Alt+F24" is 18).
const MAX_SHORTCUT_LEN: usize = 32;

/// The values, always complete and valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopSettings {
    pub lock_on_session_lock: bool,
    pub lock_on_suspend: bool,
    pub app_fill: bool,
    /// `None` means the default shortcut (docs/APP-FILL.md §12).
    pub shortcut: Option<String>,
    /// The quick search window: its own shortcut, copying only.
    pub quick_search: bool,
    /// `None` means [`DEFAULT_SEARCH_SHORTCUT`].
    pub search_shortcut: Option<String>,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            lock_on_session_lock: true,
            lock_on_suspend: true,
            app_fill: true,
            shortcut: None,
            quick_search: true,
            search_shortcut: None,
        }
    }
}

impl DesktopSettings {
    pub fn to_value(&self) -> Value {
        json!({
            "version": VERSION,
            "lockOnSessionLock": self.lock_on_session_lock,
            "lockOnSuspend": self.lock_on_suspend,
            "appFill": self.app_fill,
            "shortcut": self.shortcut,
            "quickSearch": self.quick_search,
            "searchShortcut": self.search_shortcut,
        })
    }

    /// The key for filling another app, with the default filled in.
    pub fn fill_key(&self) -> &str {
        self.shortcut.as_deref().unwrap_or(DEFAULT_SHORTCUT)
    }

    /// The key for the quick search window, with the default filled in.
    pub fn search_key(&self) -> &str {
        self.search_shortcut.as_deref().unwrap_or(DEFAULT_SEARCH_SHORTCUT)
    }

    /// The two shortcuts are the same key. Checked whether or not the
    /// features are on, so switching one on never finds its key taken.
    pub fn keys_clash(&self) -> bool {
        self.fill_key() == self.search_key()
    }

    /// Lenient: unknown keys are ignored, bad values fall back to the default.
    fn from_stored(value: &Value) -> Self {
        let mut out = Self::default();
        let Some(obj) = value.as_object() else { return out };
        if let Some(b) = obj.get("lockOnSessionLock").and_then(Value::as_bool) {
            out.lock_on_session_lock = b;
        }
        if let Some(b) = obj.get("lockOnSuspend").and_then(Value::as_bool) {
            out.lock_on_suspend = b;
        }
        if let Some(b) = obj.get("appFill").and_then(Value::as_bool) {
            out.app_fill = b;
        }
        if let Some(s) = obj.get("shortcut").and_then(Value::as_str) {
            if is_valid_shortcut(s) {
                out.shortcut = Some(s.to_owned());
            }
        }
        if let Some(b) = obj.get("quickSearch").and_then(Value::as_bool) {
            out.quick_search = b;
        }
        if let Some(s) = obj.get("searchShortcut").and_then(Value::as_str) {
            if is_valid_shortcut(s) {
                out.search_shortcut = Some(s.to_owned());
            }
        }
        // A chosen search key that is the fill key goes back to the default.
        // The fill key may still be the default search key (chosen before
        // the search existed): that clash is left to the registration, which
        // reports it on the settings page.
        if out.search_shortcut.is_some() && out.keys_clash() {
            out.search_shortcut = None;
        }
        out
    }

    /// Strict: every key must be known and every value valid, or nothing changes.
    pub fn apply_patch(&self, patch: &Map<String, Value>) -> Result<Self, StoreError> {
        let mut next = self.clone();
        for (key, value) in patch {
            match key.as_str() {
                "version" if value.as_u64() == Some(VERSION) => {}
                "lockOnSessionLock" => next.lock_on_session_lock = bool_of(value)?,
                "lockOnSuspend" => next.lock_on_suspend = bool_of(value)?,
                "appFill" => next.app_fill = bool_of(value)?,
                "shortcut" => next.shortcut = shortcut_of(value)?,
                "quickSearch" => next.quick_search = bool_of(value)?,
                "searchShortcut" => next.search_shortcut = shortcut_of(value)?,
                _ => return Err(StoreError::InvalidValue("unknown or invalid setting")),
            }
        }
        // Only a patch that changes a key is held to it: a clash that is
        // already stored must not block every other setting.
        let keys_change = next.shortcut != self.shortcut || next.search_shortcut != self.search_shortcut;
        if keys_change && next.keys_clash() {
            return Err(StoreError::SameShortcut);
        }
        Ok(next)
    }
}

fn shortcut_of(v: &Value) -> Result<Option<String>, StoreError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if is_valid_shortcut(s) => Ok(Some(s.clone())),
        _ => Err(StoreError::InvalidValue("shortcut is not allowed")),
    }
}

fn bool_of(v: &Value) -> Result<bool, StoreError> {
    v.as_bool().ok_or(StoreError::InvalidValue("setting must be a boolean"))
}

/// The shortcut used when `shortcut` is `null` (docs/APP-FILL.md §12.2).
pub const DEFAULT_SHORTCUT: &str = "Ctrl+Shift+F9";
/// The quick search window's shortcut when `searchShortcut` is `null`: the
/// key next to the fill key, under the same rule.
pub const DEFAULT_SEARCH_SHORTCUT: &str = "Ctrl+Shift+F8";

/// Shortcut rule (docs/APP-FILL.md §12.1, §12.4), in one canonical spelling:
/// modifiers in the order Ctrl, Shift, Alt, each at most once, then one key.
///
/// The key is registered system-wide, so a combination that Windows or
/// nearly every app already uses would be taken away from them everywhere:
///
/// - A function key (F1-F11, F13-F24; F12 is reserved for debuggers) needs
///   Ctrl or Alt. F4 is only allowed with Ctrl and Alt together: Alt+F4
///   closes windows and Ctrl+F4 closes documents, with or without Shift.
/// - A letter or a digit needs Shift plus exactly one of Ctrl and Alt. One
///   modifier alone is Ctrl+C, Ctrl+V, Ctrl+1 ... or a menu key (Alt+F);
///   Ctrl+Alt is AltGr on many layouts and would stop characters being typed.
/// - Ctrl+Shift+L is the extension's own shortcut.
pub fn is_valid_shortcut(s: &str) -> bool {
    if s.len() > MAX_SHORTCUT_LEN {
        return false;
    }
    let parts: Vec<&str> = s.split('+').collect();
    let Some((key, mods)) = parts.split_last() else { return false };
    let order = ["Ctrl", "Shift", "Alt"];
    let mut last = None;
    for m in mods {
        let Some(i) = order.iter().position(|o| o == m) else { return false };
        if last.is_some_and(|l| i <= l) {
            return false;
        }
        last = Some(i);
    }
    let (ctrl, shift, alt) = (mods.contains(&"Ctrl"), mods.contains(&"Shift"), mods.contains(&"Alt"));
    if !ctrl && !alt {
        return false;
    }
    let is_char = key.len() == 1 && key.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let is_fkey = key
        .strip_prefix('F')
        .and_then(|n| if n.starts_with('0') { None } else { n.parse::<u8>().ok() })
        .is_some_and(|n| (1..=11).contains(&n) || (13..=24).contains(&n));
    if is_char {
        // Shift plus exactly one of Ctrl and Alt.
        if !shift || ctrl == alt {
            return false;
        }
        if ctrl && *key == "L" {
            return false; // The extension's own shortcut.
        }
        return true;
    }
    if !is_fkey {
        return false;
    }
    if *key == "F4" && !(ctrl && alt) {
        return false; // Closes windows (Alt) and documents (Ctrl).
    }
    true
}

/// The file in the data folder.
pub struct DesktopSettingsFile {
    path: PathBuf,
}

impl DesktopSettingsFile {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self { path: dir.as_ref().join(DESKTOP_FILE_NAME) }
    }

    /// Reads the file. Missing or unreadable reads as the defaults. Returns the
    /// settings and the stored revision (0 when there is no readable file).
    fn read(&self) -> Result<(DesktopSettings, u64, bool), StoreError> {
        let bytes = match fs::metadata(&self.path) {
            Ok(m) if m.is_file() && m.len() <= MAX_FILE_BYTES => fs::read(&self.path).map_err(|_| StoreError::Io)?,
            Ok(_) => return Ok((DesktopSettings::default(), 0, true)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((DesktopSettings::default(), 0, false)),
            Err(_) => return Err(StoreError::Io),
        };
        let parsed: Option<(u64, Value)> = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
            let obj = v.as_object()?;
            let rev = obj.get("rev")?.as_u64().filter(|r| *r >= 1)?;
            Some((rev, obj.get("value")?.clone()))
        });
        Ok(match parsed {
            Some((rev, value)) => (DesktopSettings::from_stored(&value), rev, false),
            None => (DesktopSettings::default(), 0, true),
        })
    }

    pub fn get(&self) -> Result<DesktopSettings, StoreError> {
        Ok(self.read()?.0)
    }

    /// Applies a patch and writes the result. Returns the new values.
    pub fn set(&self, patch: &Map<String, Value>) -> Result<DesktopSettings, StoreError> {
        let (current, rev, unreadable) = self.read()?;
        let next = current.apply_patch(patch)?;
        if unreadable && self.path.exists() {
            let mut aside = self.path.as_os_str().to_os_string();
            aside.push(".unreadable");
            let _ = fs::remove_file(&aside);
            fs::rename(&self.path, aside).map_err(|_| StoreError::Io)?;
        }
        let bytes = serde_json::to_vec(&json!({ "rev": rev + 1, "value": next.to_value() }))
            .map_err(|_| StoreError::InvalidValue("not serializable"))?;
        write_atomic(&self.path, &bytes).map_err(|_| StoreError::Io)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::tests::TempDir;

    fn patch(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn defaults_without_a_file() {
        let dir = TempDir::new("desk-default");
        let f = DesktopSettingsFile::new(&dir.0);
        assert_eq!(f.get(), Ok(DesktopSettings::default()));
        assert_eq!(
            DesktopSettings::default().to_value(),
            json!({
                "version": 1, "lockOnSessionLock": true, "lockOnSuspend": true, "appFill": true, "shortcut": null,
                "quickSearch": true, "searchShortcut": null,
            })
        );
        assert!(is_valid_shortcut(DEFAULT_SEARCH_SHORTCUT));
        assert!(!DesktopSettings::default().keys_clash());
    }

    #[test]
    fn the_search_key_is_its_own_setting_and_never_the_fill_key() {
        let dir = TempDir::new("desk-search");
        let f = DesktopSettingsFile::new(&dir.0);
        let s = f.set(&patch(json!({ "quickSearch": false, "searchShortcut": "Ctrl+Shift+F7" }))).unwrap();
        assert_eq!((s.quick_search, s.search_key()), (false, "Ctrl+Shift+F7"));
        // The same key as the other shortcut, either way round, default or chosen.
        for bad in [
            json!({ "searchShortcut": "Ctrl+Shift+F9" }),
            json!({ "shortcut": "Ctrl+Shift+F7" }),
            json!({ "shortcut": "Ctrl+Shift+F10", "searchShortcut": "Ctrl+Shift+F10" }),
        ] {
            assert_eq!(f.set(&patch(bad.clone())), Err(StoreError::SameShortcut), "{bad}");
        }
        assert_eq!(f.get().unwrap().search_key(), "Ctrl+Shift+F7", "nothing written");
        // Swapping both in one patch is fine.
        let swapped = f.set(&patch(json!({ "shortcut": "Ctrl+Shift+F7", "searchShortcut": "Ctrl+Shift+F9" }))).unwrap();
        assert_eq!((swapped.fill_key(), swapped.search_key()), ("Ctrl+Shift+F7", "Ctrl+Shift+F9"));
        assert_eq!(StoreError::SameShortcut.code(), "SHORTCUT_SAME");
    }

    #[test]
    fn a_stored_clash_does_not_block_other_settings() {
        // A fill key chosen before the search existed, on the search's default key.
        let dir = TempDir::new("desk-clash");
        fs::write(dir.0.join(DESKTOP_FILE_NAME), br#"{"rev":1,"value":{"version":1,"shortcut":"Ctrl+Shift+F8"}}"#)
            .unwrap();
        let f = DesktopSettingsFile::new(&dir.0);
        assert!(f.get().unwrap().keys_clash());
        assert!(f.set(&patch(json!({ "lockOnSuspend": false }))).is_ok());
        // Moving the search key away mends it.
        let mended = f.set(&patch(json!({ "searchShortcut": "Ctrl+Shift+F7" }))).unwrap();
        assert!(!mended.keys_clash());
        // A stored chosen search key that is the fill key reads as the default.
        fs::write(
            dir.0.join(DESKTOP_FILE_NAME),
            br#"{"rev":1,"value":{"version":1,"searchShortcut":"Ctrl+Shift+F9"}}"#,
        )
        .unwrap();
        assert_eq!(f.get().unwrap().search_shortcut, None);
    }

    #[test]
    fn set_writes_an_envelope_and_counts_revisions() {
        let dir = TempDir::new("desk-set");
        let f = DesktopSettingsFile::new(&dir.0);
        let s = f.set(&patch(json!({ "lockOnSuspend": false, "shortcut": "Ctrl+Shift+F9" }))).unwrap();
        assert!(!s.lock_on_suspend);
        f.set(&patch(json!({ "appFill": false }))).unwrap();
        let on_disk: Value = serde_json::from_slice(&fs::read(dir.0.join(DESKTOP_FILE_NAME)).unwrap()).unwrap();
        assert_eq!(on_disk["rev"], 2);
        assert_eq!(on_disk["value"]["shortcut"], "Ctrl+Shift+F9");
        assert_eq!(on_disk["value"]["appFill"], false);
        assert_eq!(f.get().unwrap().shortcut.as_deref(), Some("Ctrl+Shift+F9"));
        f.set(&patch(json!({ "shortcut": null }))).unwrap();
        assert_eq!(f.get().unwrap().shortcut, None);
    }

    #[test]
    fn one_bad_key_or_value_rejects_the_whole_patch() {
        let dir = TempDir::new("desk-bad");
        let f = DesktopSettingsFile::new(&dir.0);
        for bad in [
            json!({ "appFill": false, "unknown": 1 }),
            json!({ "appFill": "no" }),
            json!({ "lockOnSuspend": false, "shortcut": "Ctrl+Shift+L" }),
            json!({ "shortcut": 5 }),
            json!({ "version": 2 }),
            json!({ "quickSearch": "yes" }),
            json!({ "searchShortcut": "Ctrl+V" }),
        ] {
            assert!(matches!(f.set(&patch(bad.clone())), Err(StoreError::InvalidValue(_))), "{bad}");
        }
        assert!(!dir.0.join(DESKTOP_FILE_NAME).exists(), "nothing written");
    }

    #[test]
    fn reading_ignores_unknown_keys_and_resets_bad_values() {
        let dir = TempDir::new("desk-read");
        fs::write(
            dir.0.join(DESKTOP_FILE_NAME),
            br#"{"rev":3,"value":{"version":9,"lockOnSessionLock":false,"lockOnSuspend":"x","appFill":false,"shortcut":"Win+A","quickSearch":0,"searchShortcut":"Ctrl+C","future":1}}"#,
        )
        .unwrap();
        let s = DesktopSettingsFile::new(&dir.0).get().unwrap();
        assert_eq!(
            s,
            DesktopSettings {
                lock_on_session_lock: false,
                lock_on_suspend: true,
                app_fill: false,
                shortcut: None,
                quick_search: true,
                search_shortcut: None
            }
        );
    }

    #[test]
    fn an_unreadable_file_reads_as_defaults_and_is_kept_aside_on_write() {
        let dir = TempDir::new("desk-broken");
        let f = DesktopSettingsFile::new(&dir.0);
        fs::write(dir.0.join(DESKTOP_FILE_NAME), b"{ broken").unwrap();
        assert_eq!(f.get(), Ok(DesktopSettings::default()));
        assert_eq!(fs::read(dir.0.join(DESKTOP_FILE_NAME)).unwrap(), b"{ broken", "not touched by a read");
        f.set(&patch(json!({ "appFill": false }))).unwrap();
        assert_eq!(fs::read(dir.0.join("desktop.json.unreadable")).unwrap(), b"{ broken");
        assert!(!f.get().unwrap().app_fill);
    }

    #[test]
    fn shortcut_rules() {
        assert!(is_valid_shortcut(DEFAULT_SHORTCUT));
        for ok in [
            "Ctrl+Shift+F9",
            "Ctrl+Shift+F10",
            "Ctrl+F1",
            "Alt+F13",
            "Shift+Alt+F6",
            "Ctrl+Alt+F9",
            "Ctrl+Shift+Alt+F24",
            "Ctrl+Alt+F4",
            "Ctrl+Shift+A",
            "Ctrl+Shift+9",
            "Shift+Alt+K",
            "Shift+Alt+0",
            "Ctrl+F11",
            "Ctrl+F24",
        ] {
            assert!(is_valid_shortcut(ok), "{ok}");
        }
        for bad in [
            "",
            "F9",
            "Shift+F9",
            "Ctrl+F12",
            "Ctrl+F25",
            "Ctrl+F0",
            "Ctrl+F01",
            "Shift+Ctrl+F9",
            "Ctrl+Ctrl+F9",
            "Ctrl+a",
            "Ctrl+Space",
            "Ctrl+;",
            "Win+F9",
            "Ctrl+Shift+",
            "Ctrl++",
            "ctrl+F9",
            "Ctrl+Shift+F9+F10",
            "Ctrl+Shift+Alt+F24+",
            // The extension's own key.
            "Ctrl+Shift+L",
            // One modifier with a letter or a digit: copy, paste, tabs, menus (finding N-8).
            "Ctrl+C",
            "Ctrl+V",
            "Ctrl+A",
            "Ctrl+9",
            "Alt+F",
            "Alt+D",
            "Alt+1",
            // AltGr on many layouts, with or without Shift.
            "Ctrl+Alt+A",
            "Ctrl+Alt+5",
            "Ctrl+Shift+Alt+A",
            "Ctrl+Shift+Alt+7",
            // Close the window, close the document.
            "Alt+F4",
            "Shift+Alt+F4",
            "Ctrl+F4",
            "Ctrl+Shift+F4",
        ] {
            assert!(!is_valid_shortcut(bad), "{bad}");
        }
    }

    #[test]
    fn a_stored_shortcut_that_is_no_longer_allowed_reads_as_the_default() {
        // Written by a version whose rule let Ctrl+digit through (finding N-8).
        let dir = TempDir::new("desk-old-key");
        fs::write(dir.0.join(DESKTOP_FILE_NAME), br#"{"rev":1,"value":{"version":1,"shortcut":"Ctrl+9"}}"#).unwrap();
        assert_eq!(DesktopSettingsFile::new(&dir.0).get().unwrap().shortcut, None);
    }
}
