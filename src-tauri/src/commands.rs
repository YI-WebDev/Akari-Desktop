//! Tauri commands used by the chrome.* shim (docs/ARCHITECTURE.md §5.2).
//!
//! Every command checks, in Rust, that it was called from the `main` window
//! (on top of the capability), and checks its input. Error messages never
//! contain stored values.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use akari_store::{DesktopSettingsFile, KeepFile, Store, StoreError};
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::ipc::{Channel, InvokeBody, Request};
use tauri::{AppHandle, Runtime, State, Url, Webview};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

use crate::alarms::{self, Alarms, AlarmError};
use crate::clipboard::{self, Owned};
use crate::session::{decode_dek, DekValue, Session, SessionError, SessionInput, SessionValue};

pub const MAIN_LABEL: &str = "main";
const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CmdError {
    pub code: &'static str,
    pub message: String,
}

impl CmdError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl From<StoreError> for CmdError {
    fn from(e: StoreError) -> Self {
        Self::new(e.code(), e.message())
    }
}

impl From<SessionError> for CmdError {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::InvalidKey => Self::new("INVALID", "session key is not allowed"),
            SessionError::InvalidValue => Self::new("INVALID", "session value has the wrong shape"),
        }
    }
}

impl From<AlarmError> for CmdError {
    fn from(e: AlarmError) -> Self {
        match e {
            AlarmError::UnknownName => Self::new("INVALID", "unknown alarm"),
            AlarmError::InvalidDelay => Self::new("INVALID", "alarm delay is out of range"),
        }
    }
}

type CmdResult<T> = Result<T, CmdError>;

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct AppState {
    /// Every storage operation, including a whole migration, runs under this
    /// one lock, in order (docs/ARCHITECTURE.md §6.3, §10.1).
    store: Mutex<Box<dyn Store>>,
    session: Mutex<Session>,
    keep: Mutex<KeepFile>,
    desktop: Mutex<DesktopSettingsFile>,
    pub alarms: Alarms,
    events: Mutex<Option<Channel<Value>>>,
    clipboard: Mutex<Owned>,
}

impl AppState {
    pub fn new(store: Box<dyn Store>, keep: KeepFile, desktop: DesktopSettingsFile) -> Self {
        Self {
            store: Mutex::new(store),
            session: Mutex::new(Session::default()),
            keep: Mutex::new(keep),
            desktop: Mutex::new(desktop),
            alarms: Alarms::new(),
            events: Mutex::new(None),
            clipboard: Mutex::new(Owned::default()),
        }
    }

    /// Sends an event to the main window. Returns false if nobody is listening.
    pub fn notify(&self, event: Value) -> bool {
        let mut events = lock(&self.events);
        match events.as_ref().map(|ch| ch.send(event)) {
            Some(Ok(())) => true,
            Some(Err(_)) => {
                *events = None;
                false
            }
            None => false,
        }
    }

    /// The session's generation now. Pass it to [`Self::lock_still_pending`].
    pub fn session_generation(&self) -> u64 {
        lock(&self.session).generation()
    }

    /// True if the page did not lock since `generation` was taken: the data
    /// key is still there and nothing set or removed it in between.
    pub fn lock_still_pending(&self, generation: u64) -> bool {
        let s = lock(&self.session);
        s.has_dek() && s.generation() == generation
    }

    /// Locks without the WebView: forgets the session and removes the kept
    /// key, like vault-service's lock() does.
    pub fn force_lock(&self) {
        lock(&self.session).clear();
        let _ = lock(&self.keep).remove();
        self.alarms.clear(alarms::AUTOLOCK_ALARM);
        // A pending clear runs now, with the same "only our own value" rule (§11.2).
        self.clear_clipboard_now();
    }

    /// On exit: wipe the data key from memory. `keep.bin` stays, like the
    /// extension's `akari.keep` survives closing the browser (§8.3).
    pub fn wipe_session(&self) {
        lock(&self.session).clear();
    }

    /// Everything that happens at exit: a pending clipboard clear runs now,
    /// then the session is wiped.
    pub fn wipe_on_exit(&self) {
        self.clear_clipboard_now();
        self.wipe_session();
    }

    /// The clipboard alarm fired: clear it if it still holds our value.
    pub fn clear_clipboard(&self) {
        let seq = lock(&self.clipboard).scheduled.take();
        if let Some(seq) = seq {
            clipboard::clear_if(seq);
        }
    }

    /// On lock and exit: run a pending clear now instead of waiting for its
    /// alarm (§8.3 step 3, §11.2). Does nothing if none is pending. At most
    /// about 0.5 s (opening the clipboard is retried while another app holds it).
    pub fn clear_clipboard_now(&self) {
        self.alarms.clear(clipboard::CLIPBOARD_ALARM);
        self.clear_clipboard();
    }
}

fn require_main<R: Runtime>(webview: &Webview<R>) -> CmdResult<()> {
    if webview.label() == MAIN_LABEL {
        Ok(())
    } else {
        Err(CmdError::new("FORBIDDEN", "not allowed from this window"))
    }
}

/// Only absolute http(s) URLs with a host, at most 2,048 characters.
pub fn validate_external_url(url: &str) -> CmdResult<Url> {
    let bad = || CmdError::new("INVALID", "only http and https links can be opened");
    if url.len() > MAX_URL_LEN {
        return Err(bad());
    }
    let parsed = Url::parse(url).map_err(|_| bad())?;
    let host_ok = parsed.host_str().is_some_and(|h| !h.is_empty());
    if !matches!(parsed.scheme(), "http" | "https") || !host_ok {
        return Err(bad());
    }
    Ok(parsed)
}

#[tauri::command]
pub async fn storage_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, keys: Vec<String>) -> CmdResult<Map<String, Value>> {
    require_main(&webview)?;
    Ok(lock(&state.store).get(&keys)?)
}

#[tauri::command]
pub async fn storage_get_keys<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    require_main(&webview)?;
    Ok(lock(&state.store).keys()?)
}

#[derive(Serialize)]
pub struct SetResult {
    rev: u64,
}

#[tauri::command]
pub async fn storage_set<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    key: String,
    value: Value,
    expected_rev: Option<u64>,
) -> CmdResult<SetResult> {
    require_main(&webview)?;
    let rev = lock(&state.store).set(&key, value, expected_rev)?;
    Ok(SetResult { rev })
}

#[tauri::command]
pub async fn storage_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, keys: Vec<String>) -> CmdResult<()> {
    require_main(&webview)?;
    Ok(lock(&state.store).remove(&keys)?)
}

/// `keep.bin` (DPAPI). `null` when there is none or it could not be opened
/// (then it is removed and the vault stays locked; docs/ARCHITECTURE.md §6.7).
#[tauri::command]
pub async fn keep_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<Option<DekValue>> {
    require_main(&webview)?;
    Ok(lock(&state.keep).get()?.map(|dek| DekValue::new(&dek)))
}

/// `dek`: the base64 data key. Received into a zeroizing string.
#[tauri::command]
pub async fn keep_set<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, dek: Zeroizing<String>) -> CmdResult<()> {
    require_main(&webview)?;
    let dek = decode_dek(&dek)?;
    Ok(lock(&state.keep).set(&dek)?)
}

#[tauri::command]
pub async fn keep_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<()> {
    require_main(&webview)?;
    Ok(lock(&state.keep).remove()?)
}

#[tauri::command]
pub async fn session_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String) -> CmdResult<Option<SessionValue>> {
    require_main(&webview)?;
    Ok(lock(&state.session).get(&key)?)
}

#[tauri::command]
pub async fn session_set<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String, value: SessionInput) -> CmdResult<()> {
    require_main(&webview)?;
    Ok(lock(&state.session).set(&key, &value)?)
}

#[tauri::command]
pub async fn session_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String) -> CmdResult<()> {
    require_main(&webview)?;
    Ok(lock(&state.session).remove(&key)?)
}

#[tauri::command]
pub async fn alarm_create<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, name: String, delay_ms: f64) -> CmdResult<()> {
    require_main(&webview)?;
    let delay = alarms::validate(&name, delay_ms)?;
    state.alarms.create(&name, delay, SystemTime::now());
    Ok(())
}

#[tauri::command]
pub async fn alarm_clear<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, name: String) -> CmdResult<bool> {
    require_main(&webview)?;
    if name != alarms::AUTOLOCK_ALARM {
        return Err(AlarmError::UnknownName.into());
    }
    Ok(state.alarms.clear(&name))
}

/// Schedules a clipboard clear (replaces the extension's offscreen document).
#[tauri::command]
pub async fn clipboard_schedule_clear<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, seconds: f64) -> CmdResult<()> {
    require_main(&webview)?;
    match clipboard::validate_seconds(seconds) {
        Ok(Some(delay)) => {
            lock(&state.clipboard).schedule(clipboard::sequence_number());
            state.alarms.create(clipboard::CLIPBOARD_ALARM, delay, SystemTime::now());
        }
        Ok(None) => {}
        Err(_) => return Err(CmdError::new("INVALID", "Invalid seconds")),
    }
    Ok(())
}

/// Writes text to the clipboard (`platform.copy`). Secrets get the formats
/// that keep them out of the clipboard history and cloud clipboard.
#[tauri::command]
pub async fn clipboard_copy<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    text: Zeroizing<String>,
    secret: bool,
    clear_seconds: f64,
) -> CmdResult<()> {
    require_main(&webview)?;
    if text.len() > clipboard::MAX_TEXT_BYTES {
        return Err(CmdError::new("QUOTA", "text is too large"));
    }
    let delay = clipboard::validate_seconds(clear_seconds).map_err(|_| CmdError::new("INVALID", "Invalid seconds"))?;
    let seq = tauri::async_runtime::spawn_blocking(move || clipboard::write_text(&text, secret))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| CmdError::new("INTERNAL", "could not write the clipboard"))?;
    let mut owned = lock(&state.clipboard);
    owned.last_copy = Some(seq);
    if let Some(delay) = delay {
        owned.schedule(seq);
        state.alarms.create(clipboard::CLIPBOARD_ALARM, delay, SystemTime::now());
    }
    Ok(())
}

/// The largest file `save_file` writes (docs/ARCHITECTURE.md §6.6).
pub const MAX_SAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FILE_NAME_CHARS: usize = 255;
pub const FILE_NAME_HEADER: &str = "x-akari-file-name";

/// Decodes `%XX` escapes (the page sends `encodeURIComponent(name)`).
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A suggested file name: no path separators, no characters Windows does not
/// allow in names, no control characters, at most 255 characters, not empty,
/// not only dots and spaces.
pub fn validate_file_name(name: &str) -> CmdResult<&str> {
    let bad = || CmdError::new("INVALID", "invalid file name");
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_FILE_NAME_CHARS || name.trim_matches(['.', ' ']).is_empty() {
        return Err(bad());
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return Err(bad());
    }
    Ok(name)
}

#[derive(Serialize)]
pub struct SaveResult {
    saved: bool,
}

/// Shows the native save dialog and writes the bytes there (`platform.saveFile`).
/// The page passes the bytes as the raw body and only a suggested name; the
/// path is chosen by the user in the dialog, never by the page.
#[tauri::command]
pub async fn save_file<R: Runtime>(app: AppHandle<R>, webview: Webview<R>, request: Request<'_>) -> CmdResult<SaveResult> {
    require_main(&webview)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(CmdError::new("INVALID", "file contents must be bytes"));
    };
    if bytes.len() > MAX_SAVE_BYTES {
        return Err(CmdError::new("QUOTA", "file is too large"));
    }
    let name = request
        .headers()
        .get(FILE_NAME_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(percent_decode)
        .ok_or_else(|| CmdError::new("INVALID", "invalid file name"))?;
    let name = validate_file_name(&name)?.to_owned();

    let window = webview.window();
    let mut dialog = app.dialog().file().set_file_name(&name).set_parent(&window);
    if let Some((_, ext)) = name.rsplit_once('.').filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty()) {
        dialog = dialog.add_filter(ext.to_ascii_uppercase(), &[ext]);
    }
    let chosen = tauri::async_runtime::spawn_blocking(move || dialog.blocking_save_file())
        .await
        .map_err(|_| CmdError::new("INTERNAL", "the save dialog failed"))?;
    let Some(path) = chosen.and_then(|p| p.into_path().ok()) else {
        return Ok(SaveResult { saved: false });
    };
    akari_store::write_atomic(&path, bytes).map_err(|_| CmdError::new("INTERNAL", "could not write the file"))?;
    Ok(SaveResult { saved: true })
}

/// `desktop.json` values plus `shortcutError`: why the shortcut could not be
/// registered. Always `null` until the shortcut exists (phase 4).
fn desktop_settings_value(settings: &akari_store::DesktopSettings) -> Value {
    let mut v = settings.to_value();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("shortcutError".into(), Value::Null);
    }
    v
}

/// The desktop-only settings (docs/ARCHITECTURE.md §6.8).
#[tauri::command]
pub async fn desktop_settings_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<Value> {
    require_main(&webview)?;
    let settings = lock(&state.desktop).get()?;
    Ok(desktop_settings_value(&settings))
}

/// Applies `patch`. Any unknown key or bad value rejects the whole patch.
#[tauri::command]
pub async fn desktop_settings_set<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    patch: Map<String, Value>,
) -> CmdResult<Value> {
    require_main(&webview)?;
    let settings = lock(&state.desktop).set(&patch)?;
    Ok(desktop_settings_value(&settings))
}

#[derive(Serialize)]
pub struct MigrateResult {
    skipped: usize,
}

/// First run, "start from an Akari backup": stores the backup's record and
/// attachment boxes unchanged, only if there is no vault yet, deleting
/// nothing (docs/ARCHITECTURE.md §10.1). The store lock is held for the whole
/// call, so only one migration (or write) runs at a time.
#[tauri::command]
pub async fn migrate_adopt<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    record: Value,
    attachments: Map<String, Value>,
) -> CmdResult<MigrateResult> {
    require_main(&webview)?;
    let mut store = lock(&state.store);
    let skipped = akari_store::migrate::adopt(store.as_mut(), record, attachments)?;
    Ok(MigrateResult { skipped })
}


#[tauri::command]
pub async fn events_subscribe<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, channel: Channel<Value>) -> CmdResult<()> {
    require_main(&webview)?;
    *lock(&state.events) = Some(channel);
    Ok(())
}

#[tauri::command]
pub async fn open_external<R: Runtime>(app: AppHandle<R>, webview: Webview<R>, url: String) -> CmdResult<()> {
    require_main(&webview)?;
    let url = validate_external_url(&url)?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|_| CmdError::new("INTERNAL", "could not open the link"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_urls_must_be_http_or_https_with_a_host() {
        assert!(validate_external_url("https://example.com/path?q=1").is_ok());
        assert!(validate_external_url("http://example.com").is_ok());
        for bad in [
            "",
            "example.com",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "mailto:a@example.com",
            "tel:123",
            "ms-settings:privacy",
            "https://",
            "data:text/html,hi",
        ] {
            assert!(validate_external_url(bad).is_err(), "{bad}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        assert!(validate_external_url(&long).is_err());
    }

    use crate::session::tests::{input, DEK};

    /// A state on a fresh temporary folder, removed on drop.
    struct TestState {
        state: AppState,
        dir: std::path::PathBuf,
    }

    impl Drop for TestState {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn test_state(tag: &str) -> TestState {
        let dir = std::env::temp_dir().join(format!("akari-cmd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = akari_store::FileStore::open(&dir).unwrap();
        TestState { state: AppState::new(Box::new(store), KeepFile::new(&dir), DesktopSettingsFile::new(&dir)), dir }
    }

    #[cfg(windows)]
    #[test]
    fn force_lock_forgets_the_session_and_removes_keep_bin() {
        let t = test_state("forcelock");
        let state = &t.state;
        lock(&state.session).set(crate::session::SESSION_KEY, &input(serde_json::json!({ "dek": DEK }))).unwrap();
        lock(&state.keep).set(&decode_dek(DEK).unwrap()).unwrap();
        assert!(t.dir.join("keep.bin").is_file());
        state.force_lock();
        assert_eq!(lock(&state.session).get(crate::session::SESSION_KEY), Ok(None));
        assert!(!t.dir.join("keep.bin").exists());
    }

    #[cfg(windows)]
    #[test]
    fn exit_wipes_the_session_but_keeps_keep_bin() {
        let t = test_state("exit");
        let state = &t.state;
        lock(&state.session).set(crate::session::SESSION_KEY, &input(serde_json::json!({ "dek": DEK }))).unwrap();
        lock(&state.keep).set(&decode_dek(DEK).unwrap()).unwrap();
        state.wipe_session();
        assert_eq!(lock(&state.session).get(crate::session::SESSION_KEY), Ok(None));
        assert!(lock(&state.keep).get().unwrap().is_some(), "never-lock survives a restart");
    }

    #[test]
    fn lock_and_exit_run_a_pending_clipboard_clear_at_once() {
        let t = test_state("clipnow");
        let state = &t.state;
        // seq 0 never matches a real clipboard, so nothing on this PC is emptied.
        lock(&state.clipboard).schedule(0);
        state.alarms.create(clipboard::CLIPBOARD_ALARM, std::time::Duration::from_secs(600), SystemTime::now());
        state.force_lock();
        assert_eq!(lock(&state.clipboard).scheduled, None, "the pending clear was taken and run");
        assert!(!state.alarms.clear(clipboard::CLIPBOARD_ALARM), "its alarm is gone");

        lock(&state.clipboard).schedule(0);
        state.alarms.create(clipboard::CLIPBOARD_ALARM, std::time::Duration::from_secs(600), SystemTime::now());
        state.wipe_on_exit();
        assert_eq!(lock(&state.clipboard).scheduled, None);
        assert!(!state.alarms.clear(clipboard::CLIPBOARD_ALARM));
    }

    #[test]
    fn file_names_for_the_save_dialog() {
        for ok in ["akari-backup-20261122.json", "akari-export-20261122.csv.pgp", "写真 1.png", "a"] {
            assert!(validate_file_name(ok).is_ok(), "{ok}");
        }
        let long = "a".repeat(256);
        for bad in ["", "..", " . ", "a/b", "a\\b", "C:x", "a\u{0}b", "a\nb", "a*b", "a?b", "a<b", "a|b", "a\"b", long.as_str()] {
            assert!(validate_file_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(percent_decode("akari%20%E5%86%99.json").as_deref(), Some("akari 写.json"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%E5"), None, "not UTF-8");
        assert_eq!(percent_decode("a%2"), None);
    }

    #[test]
    fn a_lock_is_pending_until_the_page_removes_the_session() {
        let t = test_state("pending");
        let state = &t.state;
        let dek = input(serde_json::json!({ "dek": DEK }));
        lock(&state.session).set(crate::session::SESSION_KEY, &dek).unwrap();
        let g = state.session_generation();
        assert!(state.lock_still_pending(g), "the page has not locked yet");
        lock(&state.session).remove(crate::session::SESSION_KEY).unwrap();
        assert!(!state.lock_still_pending(g), "the page locked");
        lock(&state.session).set(crate::session::SESSION_KEY, &dek).unwrap();
        assert!(!state.lock_still_pending(g), "locked and unlocked again: not the same session");
    }

    #[test]
    fn notify_without_a_listener_reports_false() {
        assert!(!test_state("notify").state.notify(serde_json::json!({ "type": "lock" })));
    }
}
