//! The file-backed store (docs/ARCHITECTURE.md §6.1-6.4).
//!
//! One file per key, holding an envelope `{"rev":N,"value":...}` so a single
//! replace changes the value and its revision together. Writes go to a
//! temporary file in the same folder, are flushed, and then replace the real
//! file (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`).
//! A crash leaves either the old or the new file, never a torn one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::{
    check_keys, check_value, classify_key, KeyKind, Store, StoreError, ATTACHMENT_KEY_PREFIX, BACKUP_KEY,
    MAX_GET_TOTAL_BYTES, SETTINGS_KEY, VAULT_KEY,
};

const ATT_DIR: &str = "att";
const TEMP_MARK: &str = ".tmp-";
/// Room for `{"rev":18446744073709551615,"value":}` around the value.
const ENVELOPE_OVERHEAD: usize = 64;
const REPLACE_ATTEMPTS: u32 = 5;
const REPLACE_RETRY_WAIT: Duration = Duration::from_millis(50);

fn file_name(key: &str, kind: KeyKind) -> String {
    match kind {
        KeyKind::Vault => "vault.json".into(),
        KeyKind::Settings => "settings.json".into(),
        KeyKind::Backup => "backup.json".into(),
        // classify_key has checked the id: a lowercase UUID, no path characters.
        KeyKind::Attachment => format!("{}.json", &key[ATTACHMENT_KEY_PREFIX.len()..]),
    }
}

/// A name for a temporary file that no other writer (thread or process) picks.
fn temp_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(t.as_nanos());
    }
    format!("{:016x}", h.finish())
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both buffers are NUL-terminated UTF-16 and outlive the call.
    unsafe {
        MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Writes `bytes` to `path` atomically: a temporary file in the same folder,
/// flushed to disk (`FlushFileBuffers`), then moved over `path`. Replacing is
/// retried a few times, since antivirus or indexers may hold the file briefly.
/// On failure the temporary file is removed and `path` is left as it was.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent folder"))?;
    let name = path.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut tmp_name = name.to_os_string();
    tmp_name.push(format!("{TEMP_MARK}{}", temp_suffix()));
    let tmp = dir.join(tmp_name);
    let result = (|| {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        let mut attempt = 0;
        loop {
            match replace_file(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) if attempt + 1 < REPLACE_ATTEMPTS => {
                    let _ = e;
                    attempt += 1;
                    std::thread::sleep(REPLACE_RETRY_WAIT);
                }
                Err(e) => return Err(e),
            }
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Removes temporary files left by an interrupted write (`<name>.tmp-<hex>`).
fn remove_leftover_temp_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_temp = name.to_str().is_some_and(|n| {
            n.rsplit_once(TEMP_MARK)
                .is_some_and(|(_, hex)| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        if is_temp && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn io_err(_: io::Error) -> StoreError {
    StoreError::Io
}

/// `{"rev":N,"value":...}` without copying the value.
fn envelope_bytes(rev: u64, value: &Value) -> Result<Vec<u8>, StoreError> {
    let mut out = format!("{{\"rev\":{rev},\"value\":").into_bytes();
    serde_json::to_writer(&mut out, value).map_err(|_| StoreError::InvalidValue("not serializable"))?;
    out.push(b'}');
    Ok(out)
}

struct Envelope {
    rev: u64,
    value: Value,
    size: usize,
}

fn parse_envelope(kind: KeyKind, bytes: &[u8]) -> Result<Envelope, StoreError> {
    if bytes.len() > kind.max_bytes() + ENVELOPE_OVERHEAD {
        return Err(StoreError::Unreadable);
    }
    let parsed: Value = serde_json::from_slice(bytes).map_err(|_| StoreError::Unreadable)?;
    let Value::Object(mut obj) = parsed else { return Err(StoreError::Unreadable) };
    if obj.len() != 2 {
        return Err(StoreError::Unreadable);
    }
    let rev = obj.get("rev").and_then(Value::as_u64).filter(|r| *r >= 1).ok_or(StoreError::Unreadable)?;
    let value = obj.remove("value").ok_or(StoreError::Unreadable)?;
    let size = check_value(kind, &value).map_err(|_| StoreError::Unreadable)?;
    Ok(Envelope { rev, value, size })
}

/// The store on disk. Every operation checks the key against the allowlist
/// before touching the file system; keys map to a fixed set of file names.
pub struct FileStore {
    root: PathBuf,
    /// Revisions already read from disk (or written), so a write does not
    /// have to parse a large file only to learn its revision.
    revs: RefCell<HashMap<String, u64>>,
}

impl FileStore {
    /// Opens (and creates) the folder, and removes temporary files left by a
    /// write that was interrupted (docs/ARCHITECTURE.md §6.3, §9 step 4).
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join(ATT_DIR))?;
        remove_leftover_temp_files(&root);
        remove_leftover_temp_files(&root.join(ATT_DIR));
        Ok(Self { root, revs: RefCell::new(HashMap::new()) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, key: &str, kind: KeyKind) -> PathBuf {
        let name = file_name(key, kind);
        match kind {
            KeyKind::Attachment => self.root.join(ATT_DIR).join(name),
            _ => self.root.join(name),
        }
    }

    fn read(&self, key: &str, kind: KeyKind) -> Result<Option<Envelope>, StoreError> {
        let bytes = match fs::read(self.path_for(key, kind)) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.revs.borrow_mut().remove(key);
                return Ok(None);
            }
            Err(e) => return Err(io_err(e)),
        };
        let env = parse_envelope(kind, &bytes)?;
        self.revs.borrow_mut().insert(key.to_owned(), env.rev);
        Ok(Some(env))
    }

    fn current_rev(&self, key: &str, kind: KeyKind) -> Result<u64, StoreError> {
        if let Some(rev) = self.revs.borrow().get(key) {
            return Ok(*rev);
        }
        Ok(self.read(key, kind)?.map_or(0, |e| e.rev))
    }

    /// Moves an unreadable file aside (`<name>.unreadable-<hex>`) so that it
    /// is kept for the user and a fresh value can be written.
    fn set_aside(&self, path: &Path) -> Result<(), StoreError> {
        let mut aside = path.as_os_str().to_os_string();
        aside.push(format!(".unreadable-{}", temp_suffix()));
        fs::rename(path, aside).map_err(io_err)
    }
}

impl Store for FileStore {
    fn get(&self, keys: &[String]) -> Result<Map<String, Value>, StoreError> {
        check_keys(keys)?;
        let mut out = Map::new();
        let mut total = 0usize;
        for key in keys {
            if out.contains_key(key) {
                continue;
            }
            let kind = classify_key(key)?;
            if let Some(env) = self.read(key, kind)? {
                total += env.size;
                if total > MAX_GET_TOTAL_BYTES {
                    return Err(StoreError::ResponseTooLarge);
                }
                out.insert(key.clone(), env.value);
            }
        }
        Ok(out)
    }

    fn keys(&self) -> Result<Vec<String>, StoreError> {
        let mut keys = Vec::new();
        for key in [VAULT_KEY, SETTINGS_KEY, BACKUP_KEY] {
            let kind = classify_key(key)?;
            if self.path_for(key, kind).is_file() {
                keys.push(key.to_owned());
            }
        }
        let entries = match fs::read_dir(self.root.join(ATT_DIR)) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(keys),
            Err(e) => return Err(io_err(e)),
        };
        for entry in entries {
            let entry = entry.map_err(io_err)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let Some(id) = name.strip_suffix(".json") else { continue };
            let key = format!("{ATTACHMENT_KEY_PREFIX}{id}");
            // Only names that map back to an allowed key (a lowercase UUID).
            if classify_key(&key).is_ok() && entry.file_type().is_ok_and(|t| t.is_file()) {
                keys.push(key);
            }
        }
        keys.sort();
        Ok(keys)
    }

    fn set(&mut self, key: &str, value: Value, expected_rev: Option<u64>) -> Result<u64, StoreError> {
        let kind = classify_key(key)?;
        check_value(kind, &value)?;
        let path = self.path_for(key, kind);
        let current = match self.current_rev(key, kind) {
            Ok(rev) => rev,
            // A compare-and-set cannot know what it would replace: refuse.
            Err(StoreError::Unreadable) if expected_rev.is_some() => return Err(StoreError::Unreadable),
            // A plain write replaces it, but the old file is kept on the side.
            Err(StoreError::Unreadable) => {
                self.set_aside(&path)?;
                0
            }
            Err(e) => return Err(e),
        };
        if let Some(expected) = expected_rev {
            if expected != current {
                return Err(StoreError::Conflict { current });
            }
        }
        let rev = current + 1;
        let bytes = envelope_bytes(rev, &value)?;
        if let Err(e) = write_atomic(&path, &bytes) {
            // The file may or may not have changed: read it again next time.
            self.revs.borrow_mut().remove(key);
            return Err(io_err(e));
        }
        self.revs.borrow_mut().insert(key.to_owned(), rev);
        Ok(rev)
    }

    fn remove(&mut self, keys: &[String]) -> Result<(), StoreError> {
        check_keys(keys)?;
        for key in keys {
            let kind = classify_key(key)?;
            self.revs.borrow_mut().remove(key);
            match fs::remove_file(self.path_for(key, kind)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err(e)),
            }
        }
        Ok(())
    }

    fn rev(&self, key: &str) -> Result<u64, StoreError> {
        let kind = classify_key(key)?;
        self.current_rev(key, kind)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    const ATT: &str = "akari.att.0123abcd-4567-89ab-cdef-0123456789ab";

    /// A fresh folder under the system temp folder, removed on drop.
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("akari-store-{tag}-{}", temp_suffix()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn values_survive_reopening_with_their_revisions() {
        let dir = TempDir::new("reopen");
        let mut s = FileStore::open(&dir.0).unwrap();
        assert_eq!(s.set(VAULT_KEY, json!({ "a": 1 }), Some(0)), Ok(1));
        assert_eq!(s.set(VAULT_KEY, json!({ "a": 2 }), None), Ok(2));
        assert_eq!(s.set(ATT, json!({ "v": 1, "iv": "aXY=", "ct": "Y3Q=" }), None), Ok(1));
        drop(s);

        let mut s = FileStore::open(&dir.0).unwrap();
        assert_eq!(s.rev(VAULT_KEY), Ok(2));
        assert_eq!(s.keys(), Ok(vec![ATT.to_string(), VAULT_KEY.to_string()]));
        let got = s.get(&[VAULT_KEY.into(), ATT.into(), SETTINGS_KEY.into()]).unwrap();
        assert_eq!(got[VAULT_KEY], json!({ "a": 2 }));
        assert_eq!(got.len(), 2);
        assert_eq!(s.set(VAULT_KEY, json!({ "a": 3 }), Some(1)), Err(StoreError::Conflict { current: 2 }));
        assert_eq!(s.set(VAULT_KEY, json!({ "a": 3 }), Some(2)), Ok(3));

        let on_disk = fs::read_to_string(dir.0.join("vault.json")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&on_disk).unwrap(), json!({ "rev": 3, "value": { "a": 3 } }));
        assert!(dir.0.join("att").join("0123abcd-4567-89ab-cdef-0123456789ab.json").is_file());
    }

    #[test]
    fn remove_deletes_the_file_and_resets_the_revision() {
        let dir = TempDir::new("remove");
        let mut s = FileStore::open(&dir.0).unwrap();
        s.set(SETTINGS_KEY, json!({ "theme": "auto" }), None).unwrap();
        s.remove(&[SETTINGS_KEY.into(), BACKUP_KEY.into()]).unwrap();
        assert!(!dir.0.join("settings.json").exists());
        assert_eq!(s.rev(SETTINGS_KEY), Ok(0));
        assert_eq!(s.set(SETTINGS_KEY, json!({}), Some(0)), Ok(1));
        assert_eq!(s.remove(&[SETTINGS_KEY.into(), "akari.keep".into()]), Err(StoreError::InvalidKey));
        assert!(dir.0.join("settings.json").exists(), "nothing is removed when one key is invalid");
    }

    #[test]
    fn a_broken_envelope_is_reported_and_never_deleted() {
        let dir = TempDir::new("broken");
        let mut s = FileStore::open(&dir.0).unwrap();
        for broken in [
            &b"{ not json"[..],
            br#"{"rev":0,"value":{}}"#,
            br#"{"rev":1}"#,
            br#"{"rev":1,"value":"x"}"#,
            br#"{"rev":"1","value":{}}"#,
            br#"{"rev":1,"value":{},"extra":1}"#,
            br#"[1]"#,
        ] {
            fs::write(dir.0.join("vault.json"), broken).unwrap();
            let mut s = FileStore::open(&dir.0).unwrap();
            assert_eq!(s.get(&[VAULT_KEY.into()]), Err(StoreError::Unreadable), "{}", String::from_utf8_lossy(broken));
            assert_eq!(s.rev(VAULT_KEY), Err(StoreError::Unreadable));
            assert_eq!(s.set(VAULT_KEY, json!({}), Some(0)), Err(StoreError::Unreadable), "CAS refuses");
            assert_eq!(fs::read(dir.0.join("vault.json")).unwrap(), broken, "left untouched");
        }
        // A plain write keeps the unreadable file on the side.
        assert_eq!(s.set(VAULT_KEY, json!({ "a": 1 }), None), Ok(1));
        let aside: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("vault.json.unreadable-"))
            .collect();
        assert_eq!(aside.len(), 1);
    }

    #[test]
    fn an_attachment_file_with_the_wrong_shape_is_unreadable() {
        let dir = TempDir::new("badbox");
        let s = FileStore::open(&dir.0).unwrap();
        fs::write(dir.0.join("att").join("0123abcd-4567-89ab-cdef-0123456789ab.json"), br#"{"rev":1,"value":{"v":1}}"#)
            .unwrap();
        assert_eq!(s.get(&[ATT.into()]), Err(StoreError::Unreadable));
    }

    #[test]
    fn keys_lists_only_files_that_map_to_allowed_keys() {
        let dir = TempDir::new("keys");
        let s = FileStore::open(&dir.0).unwrap();
        for stray in ["0123ABCD-4567-89ab-cdef-0123456789ab.json", "notes.txt", "x.json"] {
            fs::write(dir.0.join("att").join(stray), b"{}").unwrap();
        }
        fs::write(dir.0.join("other.json"), b"{}").unwrap();
        assert_eq!(s.keys(), Ok(vec![]));
    }

    #[test]
    fn leftover_temp_files_are_removed_on_open() {
        let dir = TempDir::new("temp");
        fs::create_dir_all(dir.0.join("att")).unwrap();
        fs::write(dir.0.join("vault.json.tmp-0123456789abcdef"), b"partial").unwrap();
        fs::write(dir.0.join("att").join("a.json.tmp-fedcba9876543210"), b"partial").unwrap();
        fs::write(dir.0.join("keep.me.tmp-notours"), b"x").unwrap();
        FileStore::open(&dir.0).unwrap();
        assert!(!dir.0.join("vault.json.tmp-0123456789abcdef").exists());
        assert!(!dir.0.join("att").join("a.json.tmp-fedcba9876543210").exists());
        assert!(dir.0.join("keep.me.tmp-notours").exists(), "only our own pattern");
    }

    #[test]
    fn a_failed_replace_keeps_the_old_file_and_leaves_no_temp_file() {
        let dir = TempDir::new("failreplace");
        let target = dir.0.join("vault.json");
        // A folder in the way makes the final replace fail.
        fs::create_dir_all(&target).unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert!(target.is_dir(), "the target is unchanged");
        let left: Vec<_> = fs::read_dir(&dir.0).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("vault.json")], "no temporary file is left");
    }

    #[test]
    fn write_atomic_replaces_an_existing_file() {
        let dir = TempDir::new("replace");
        let target = dir.0.join("f.json");
        fs::write(&target, b"old").unwrap();
        write_atomic(&target, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn get_response_is_bounded_on_disk_too() {
        let dir = TempDir::new("bounded");
        let mut s = FileStore::open(&dir.0).unwrap();
        let ct = "x".repeat(6 * 1024 * 1024);
        let mut keys = Vec::new();
        for i in 0..11 {
            let key = format!("akari.att.0123abcd-4567-89ab-cdef-{i:012x}");
            s.set(&key, json!({ "v": 1, "iv": "a", "ct": ct }), None).unwrap();
            keys.push(key);
        }
        assert_eq!(s.get(&keys), Err(StoreError::ResponseTooLarge));
        assert!(s.get(&keys[..10]).is_ok());
    }
}
