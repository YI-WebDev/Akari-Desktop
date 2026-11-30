//! Storage for Akari Desktop.
//!
//! Mirrors the keys that the Akari extension keeps in `chrome.storage.local`
//! (`extension/src/shared/storage-keys.js`), with a fixed key allowlist, per-key
//! size limits and a revision number per key for compare-and-set.
//!
//! The values are opaque JSON objects (ciphertext records, encrypted attachment
//! boxes, plain settings). This crate never decrypts anything.
//!
//! - [`MemoryStore`]: memory only (tests, and phase 1).
//! - [`FileStore`]: one JSON file per key under `%APPDATA%\Akari\`, written
//!   atomically, with the revision in the same file (docs/ARCHITECTURE.md §6).
//! - [`KeepFile`]: `keep.bin`, the "never lock" key wrapped with DPAPI (§6.7).
//! - [`migrate::adopt`]: the first-run "start from a backup" (§10.1).
//! - [`DesktopSettingsFile`]: `desktop.json`, the desktop-only settings (§6.8).

use serde_json::{Map, Value};
use std::collections::BTreeMap;

mod desktop;
mod file;
mod keep;
pub mod migrate;

pub use file::{write_atomic, FileStore};
pub use desktop::{is_valid_shortcut, DesktopSettings, DesktopSettingsFile, DEFAULT_SEARCH_SHORTCUT, DEFAULT_SHORTCUT};
pub use keep::KeepFile;

pub const VAULT_KEY: &str = "akari.vault";
pub const SETTINGS_KEY: &str = "akari.settings";
pub const BACKUP_KEY: &str = "akari.backup";
pub const ATTACHMENT_KEY_PREFIX: &str = "akari.att.";

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// Upper bound for one `get` response (sum of the serialized values).
pub const MAX_GET_TOTAL_BYTES: usize = 64 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Vault,
    Settings,
    Backup,
    Attachment,
}

impl KeyKind {
    /// Largest serialized value accepted for a key of this kind.
    pub fn max_bytes(self) -> usize {
        match self {
            // A 5 MiB attachment is about 6.99 MB of base64 plus the IV and JSON.
            KeyKind::Attachment => 7 * MIB,
            // Backups are capped at 60 Mi characters by the extension.
            KeyKind::Vault => 64 * MIB,
            KeyKind::Settings | KeyKind::Backup => 64 * KIB,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The key is not on the allowlist (includes `akari.keep` and session keys).
    InvalidKey,
    /// The value has the wrong shape for its key.
    InvalidValue(&'static str),
    /// The serialized value is larger than the limit for its key.
    TooLarge,
    /// `expected_rev` did not match the stored revision.
    Conflict { current: u64 },
    /// A `get` would return more than [`MAX_GET_TOTAL_BYTES`].
    ResponseTooLarge,
    /// The file for this key exists but is not a valid envelope. It is left
    /// on disk untouched (never deleted silently).
    Unreadable,
    /// The disk read or write failed.
    Io,
    /// The two shortcuts of `desktop.json` would be the same key.
    SameShortcut,
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::InvalidKey | StoreError::InvalidValue(_) => "INVALID",
            StoreError::TooLarge | StoreError::ResponseTooLarge => "QUOTA",
            StoreError::Conflict { .. } => "CONFLICT",
            StoreError::Unreadable => "INVALID",
            StoreError::Io => "INTERNAL",
            StoreError::SameShortcut => "SHORTCUT_SAME",
        }
    }

    /// A message without any stored value in it.
    pub fn message(&self) -> String {
        match self {
            StoreError::InvalidKey => "key is not allowed".into(),
            StoreError::InvalidValue(why) => format!("invalid value: {why}"),
            StoreError::TooLarge => "value is too large".into(),
            StoreError::Conflict { current } => format!("revision mismatch (current {current})"),
            StoreError::ResponseTooLarge => "response is too large".into(),
            StoreError::Unreadable => "stored data is unreadable".into(),
            StoreError::Io => "could not access the storage folder".into(),
            StoreError::SameShortcut => "the two shortcuts would be the same key".into(),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for StoreError {}

/// Lowercase UUID in the 8-4-4-4-12 form, the same as Akari's `ID_RE`
/// (`extension/src/lib/vault/attachments.js`). Uppercase is rejected so two keys
/// can never map to the same file on a case-insensitive file system.
fn is_lower_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    b.iter().enumerate().all(|(i, &c)| match i {
        8 | 13 | 18 | 23 => c == b'-',
        _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
    })
}

/// Classifies a storage key, or rejects it if it is not on the allowlist.
pub fn classify_key(key: &str) -> Result<KeyKind, StoreError> {
    match key {
        VAULT_KEY => Ok(KeyKind::Vault),
        SETTINGS_KEY => Ok(KeyKind::Settings),
        BACKUP_KEY => Ok(KeyKind::Backup),
        _ => match key.strip_prefix(ATTACHMENT_KEY_PREFIX) {
            Some(id) if is_lower_uuid(id) => Ok(KeyKind::Attachment),
            _ => Err(StoreError::InvalidKey),
        },
    }
}

/// Checks the shape and size of a value. Returns its serialized size.
pub fn check_value(kind: KeyKind, value: &Value) -> Result<usize, StoreError> {
    let obj = value.as_object().ok_or(StoreError::InvalidValue("not an object"))?;
    if kind == KeyKind::Attachment {
        // Akari writes attachment boxes as exactly { v, iv, ct } (attachments.js pickBox).
        let ok = obj.len() == 3
            && obj.get("v").is_some_and(Value::is_number)
            && obj.get("iv").is_some_and(Value::is_string)
            && obj.get("ct").is_some_and(Value::is_string);
        if !ok {
            return Err(StoreError::InvalidValue("attachment box must be { v, iv, ct }"));
        }
    }
    let size = serde_json::to_vec(value).map_err(|_| StoreError::InvalidValue("not serializable"))?.len();
    if size > kind.max_bytes() {
        return Err(StoreError::TooLarge);
    }
    Ok(size)
}

/// The storage interface shared by the memory store (phase 1) and the file
/// store (phase 2). All operations validate every key before doing anything.
pub trait Store: Send {
    /// Returns the values for the keys that exist. Missing keys are left out.
    fn get(&self, keys: &[String]) -> Result<Map<String, Value>, StoreError>;
    /// Returns every stored key.
    fn keys(&self) -> Result<Vec<String>, StoreError>;
    /// Writes a value. With `expected_rev`, writes only when the stored revision
    /// equals it (0 means "the key does not exist yet"). Returns the new revision.
    fn set(&mut self, key: &str, value: Value, expected_rev: Option<u64>) -> Result<u64, StoreError>;
    /// Removes keys. Keys that do not exist are not an error.
    fn remove(&mut self, keys: &[String]) -> Result<(), StoreError>;
    /// The current revision of a key, 0 if it does not exist.
    fn rev(&self, key: &str) -> Result<u64, StoreError>;
}

#[derive(Debug, Clone)]
struct Entry {
    rev: u64,
    size: usize,
    value: Value,
}

/// In-memory store. Nothing reaches the disk; everything is lost on exit.
#[derive(Debug, Default)]
pub struct MemoryStore {
    entries: BTreeMap<String, Entry>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

pub(crate) fn check_keys(keys: &[String]) -> Result<(), StoreError> {
    keys.iter().try_for_each(|k| classify_key(k).map(|_| ()))
}

impl Store for MemoryStore {
    fn get(&self, keys: &[String]) -> Result<Map<String, Value>, StoreError> {
        check_keys(keys)?;
        let mut out = Map::new();
        let mut total = 0usize;
        for key in keys {
            if out.contains_key(key) {
                continue;
            }
            if let Some(entry) = self.entries.get(key) {
                total += entry.size;
                if total > MAX_GET_TOTAL_BYTES {
                    return Err(StoreError::ResponseTooLarge);
                }
                out.insert(key.clone(), entry.value.clone());
            }
        }
        Ok(out)
    }

    fn keys(&self) -> Result<Vec<String>, StoreError> {
        Ok(self.entries.keys().cloned().collect())
    }

    fn set(&mut self, key: &str, value: Value, expected_rev: Option<u64>) -> Result<u64, StoreError> {
        let kind = classify_key(key)?;
        let size = check_value(kind, &value)?;
        let current = self.entries.get(key).map_or(0, |e| e.rev);
        if let Some(expected) = expected_rev {
            if expected != current {
                return Err(StoreError::Conflict { current });
            }
        }
        let rev = current + 1;
        self.entries.insert(key.to_owned(), Entry { rev, size, value });
        Ok(rev)
    }

    fn remove(&mut self, keys: &[String]) -> Result<(), StoreError> {
        check_keys(keys)?;
        for key in keys {
            self.entries.remove(key);
        }
        Ok(())
    }

    fn rev(&self, key: &str) -> Result<u64, StoreError> {
        classify_key(key)?;
        Ok(self.entries.get(key).map_or(0, |e| e.rev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ATT: &str = "akari.att.0123abcd-4567-89ab-cdef-0123456789ab";

    fn box_value() -> Value {
        json!({ "v": 1, "iv": "aXY=", "ct": "Y3Q=" })
    }

    #[test]
    fn allowlist_accepts_known_keys() {
        assert_eq!(classify_key("akari.vault"), Ok(KeyKind::Vault));
        assert_eq!(classify_key("akari.settings"), Ok(KeyKind::Settings));
        assert_eq!(classify_key("akari.backup"), Ok(KeyKind::Backup));
        assert_eq!(classify_key(ATT), Ok(KeyKind::Attachment));
    }

    #[test]
    fn allowlist_rejects_everything_else() {
        for key in [
            "akari.keep",
            "akari.session",
            "akari.swept",
            "",
            "akari.vault ",
            "AKARI.VAULT",
            "akari.att.",
            "akari.att.0123ABCD-4567-89ab-cdef-0123456789ab",
            "akari.att.0123abcd-4567-89ab-cdef-0123456789a",
            "akari.att.0123abcd-4567-89ab-cdef-0123456789abc",
            "akari.att.0123abcd_4567-89ab-cdef-0123456789ab",
            "akari.att.../../evil",
            "akari.att.0123abcd-4567-89ab-cdef-0123456789ag",
        ] {
            assert_eq!(classify_key(key), Err(StoreError::InvalidKey), "{key:?}");
        }
    }

    #[test]
    fn values_must_be_objects() {
        let mut s = MemoryStore::new();
        assert!(matches!(s.set("akari.settings", json!("x"), None), Err(StoreError::InvalidValue(_))));
        assert!(matches!(s.set("akari.settings", json!([1]), None), Err(StoreError::InvalidValue(_))));
        assert!(matches!(s.set("akari.settings", Value::Null, None), Err(StoreError::InvalidValue(_))));
    }

    #[test]
    fn attachment_box_shape_is_checked() {
        let mut s = MemoryStore::new();
        assert_eq!(s.set(ATT, box_value(), None), Ok(1));
        for bad in [
            json!({ "v": 1, "iv": "a" }),
            json!({ "v": 1, "iv": "a", "ct": 3 }),
            json!({ "v": "1", "iv": "a", "ct": "b" }),
            json!({ "v": 1, "iv": "a", "ct": "b", "key": "secret" }),
        ] {
            assert!(matches!(s.set(ATT, bad, None), Err(StoreError::InvalidValue(_))));
        }
    }

    #[test]
    fn size_limits_apply_per_kind() {
        let mut s = MemoryStore::new();
        let big = "x".repeat(64 * KIB);
        assert_eq!(s.set("akari.settings", json!({ "a": big }), None), Err(StoreError::TooLarge));
        let ct = "x".repeat(7 * MIB);
        assert_eq!(s.set(ATT, json!({ "v": 1, "iv": "a", "ct": ct }), None), Err(StoreError::TooLarge));
        assert_eq!(s.keys(), Ok(Vec::<String>::new()), "nothing is written on error");
    }

    #[test]
    fn revisions_and_compare_and_set() {
        let mut s = MemoryStore::new();
        assert_eq!(s.rev("akari.vault"), Ok(0));
        assert_eq!(s.set("akari.vault", json!({ "a": 1 }), Some(0)), Ok(1));
        assert_eq!(s.set("akari.vault", json!({ "a": 2 }), Some(0)), Err(StoreError::Conflict { current: 1 }));
        assert_eq!(s.set("akari.vault", json!({ "a": 3 }), None), Ok(2));
        assert_eq!(s.set("akari.vault", json!({ "a": 4 }), Some(2)), Ok(3));
        let got = s.get(&["akari.vault".into()]).unwrap();
        assert_eq!(got["akari.vault"], json!({ "a": 4 }));
        s.remove(&["akari.vault".into()]).unwrap();
        assert_eq!(s.rev("akari.vault"), Ok(0));
        assert_eq!(s.set("akari.vault", json!({ "a": 5 }), Some(0)), Ok(1));
    }

    #[test]
    fn get_leaves_out_missing_keys_and_rejects_bad_ones() {
        let mut s = MemoryStore::new();
        s.set("akari.settings", json!({ "theme": "auto" }), None).unwrap();
        let got = s.get(&["akari.settings".into(), "akari.backup".into()]).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(s.get(&["akari.keep".into()]), Err(StoreError::InvalidKey));
    }

    #[test]
    fn remove_ignores_missing_keys_but_validates_all_first() {
        let mut s = MemoryStore::new();
        s.set(ATT, box_value(), None).unwrap();
        assert_eq!(s.remove(&[ATT.into(), "akari.keep".into()]), Err(StoreError::InvalidKey));
        assert_eq!(s.keys(), Ok(vec![ATT.to_string()]), "nothing is removed when one key is invalid");
        assert_eq!(s.remove(&["akari.backup".into(), ATT.into()]), Ok(()));
        assert!(s.keys().unwrap().is_empty());
    }

    #[test]
    fn get_response_is_bounded() {
        let mut s = MemoryStore::new();
        let ct = "x".repeat(6 * MIB);
        let mut keys = Vec::new();
        for i in 0..11 {
            let key = format!("akari.att.0123abcd-4567-89ab-cdef-{i:012x}");
            s.set(&key, json!({ "v": 1, "iv": "a", "ct": ct }), None).unwrap();
            keys.push(key);
        }
        assert_eq!(s.get(&keys), Err(StoreError::ResponseTooLarge));
        assert!(s.get(&keys[..10]).is_ok());
    }

    #[test]
    fn error_messages_never_contain_values() {
        let mut s = MemoryStore::new();
        let err = s.set("akari.att.bad", json!({ "secret": "hunter2" }), None).unwrap_err();
        assert!(!err.message().contains("hunter2"));
    }
}
