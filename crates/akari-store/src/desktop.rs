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
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self { lock_on_session_lock: true, lock_on_suspend: true, app_fill: true, shortcut: None }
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
        })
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
                "shortcut" => {
                    next.shortcut = match value {
                        Value::Null => None,
                        Value::String(s) if is_valid_shortcut(s) => Some(s.clone()),
                        _ => return Err(StoreError::InvalidValue("shortcut is not allowed")),
                    }
                }
                _ => return Err(StoreError::InvalidValue("unknown or invalid setting")),
            }
        }
        Ok(next)
    }
}

fn bool_of(v: &Value) -> Result<bool, StoreError> {
    v.as_bool().ok_or(StoreError::InvalidValue("setting must be a boolean"))
}

/// Shortcut rule (docs/APP-FILL.md §12.1, §12.4), in one canonical spelling:
/// modifiers in the order Ctrl, Shift, Alt, each at most once, at least Ctrl
/// or Alt; then one key: A-Z, 0-9, F1-F11 or F13-F24. Not allowed: the
/// extension's Ctrl+Shift+L, Ctrl+Alt+letter/digit (AltGr on many layouts),
/// and OS combinations such as Alt+F4.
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
    if !is_char && !is_fkey {
        return false;
    }
    if ctrl && alt && is_char {
        return false; // AltGr on many layouts.
    }
    if ctrl && shift && !alt && *key == "L" {
        return false; // The extension's own shortcut.
    }
    if alt && !ctrl && !shift && *key == "F4" {
        return false; // Closes windows.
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
            json!({ "version": 1, "lockOnSessionLock": true, "lockOnSuspend": true, "appFill": true, "shortcut": null })
        );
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
            br#"{"rev":3,"value":{"version":9,"lockOnSessionLock":false,"lockOnSuspend":"x","appFill":false,"shortcut":"Win+A","future":1}}"#,
        )
        .unwrap();
        let s = DesktopSettingsFile::new(&dir.0).get().unwrap();
        assert_eq!(s, DesktopSettings { lock_on_session_lock: false, lock_on_suspend: true, app_fill: false, shortcut: None });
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
        for ok in ["Ctrl+Shift+F9", "Ctrl+Shift+F10", "Ctrl+F1", "Alt+F13", "Ctrl+Shift+A", "Shift+Alt+K", "Ctrl+Shift+Alt+F24", "Ctrl+9"] {
            assert!(is_valid_shortcut(ok), "{ok}");
        }
        for bad in [
            "", "F9", "Shift+F9", "Ctrl+Shift+L", "Ctrl+Alt+A", "Ctrl+Alt+5", "Alt+F4", "Ctrl+F12", "Ctrl+F25", "Ctrl+F0",
            "Ctrl+F01", "Shift+Ctrl+F9", "Ctrl+Ctrl+F9", "Ctrl+a", "Ctrl+Space", "Ctrl+;", "Win+F9", "Ctrl+Shift+", "Ctrl++",
            "ctrl+F9", "Ctrl+Shift+F9+F10",
        ] {
            assert!(!is_valid_shortcut(bad), "{bad}");
        }
    }
}
