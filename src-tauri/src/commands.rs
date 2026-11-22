//! Tauri commands used by the chrome.* shim (docs/ARCHITECTURE.md §5.2).
//!
//! Every command checks, in Rust, that it was called from the `main` window
//! (on top of the capability), and checks its input. Error messages never
//! contain stored values.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use akari_store::{MemoryStore, Store, StoreError};
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::ipc::Channel;
use tauri::{AppHandle, Runtime, State, Url, Webview};
use tauri_plugin_opener::OpenerExt;

use crate::alarms::{self, Alarms, AlarmError};
use crate::session::{Keep, Session, SessionError};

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
    store: Mutex<Box<dyn Store>>,
    session: Mutex<Session>,
    keep: Mutex<Keep>,
    pub alarms: Alarms,
    events: Mutex<Option<Channel<Value>>>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            // Phase 1: memory only (requirement: "保存はまずメモリ").
            store: Mutex::new(Box::new(MemoryStore::new())),
            session: Mutex::new(Session::default()),
            keep: Mutex::new(Keep::default()),
            alarms: Alarms::new(),
            events: Mutex::new(None),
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

    /// Locks without the WebView: forgets the session and the kept key.
    pub fn force_lock(&self) {
        lock(&self.session).clear();
        lock(&self.keep).clear();
        self.alarms.clear(alarms::AUTOLOCK_ALARM);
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
    Ok(lock(&state.store).keys())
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

#[tauri::command]
pub async fn keep_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<Option<Value>> {
    require_main(&webview)?;
    Ok(lock(&state.keep).get())
}

#[tauri::command]
pub async fn keep_set<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, dek: String) -> CmdResult<()> {
    require_main(&webview)?;
    Ok(lock(&state.keep).set(&dek)?)
}

#[tauri::command]
pub async fn keep_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<()> {
    require_main(&webview)?;
    lock(&state.keep).clear();
    Ok(())
}

#[tauri::command]
pub async fn session_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String) -> CmdResult<Option<Value>> {
    require_main(&webview)?;
    Ok(lock(&state.session).get(&key)?)
}

#[tauri::command]
pub async fn session_set<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String, value: Value) -> CmdResult<()> {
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
    match crate::clipboard::validate_seconds(seconds) {
        Ok(Some(delay)) => state.alarms.create(crate::clipboard::CLIPBOARD_ALARM, delay, SystemTime::now()),
        Ok(None) => {}
        Err(_) => return Err(CmdError::new("INVALID", "Invalid seconds")),
    }
    Ok(())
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

    #[test]
    fn force_lock_forgets_the_session_and_the_kept_key() {
        let state = AppState::new();
        let dek = serde_json::json!({ "dek": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=" });
        lock(&state.session).set(crate::session::SESSION_KEY, &dek).unwrap();
        lock(&state.keep).set("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap();
        state.force_lock();
        assert_eq!(lock(&state.session).get(crate::session::SESSION_KEY), Ok(None));
        assert_eq!(lock(&state.keep).get(), None);
    }

    #[test]
    fn a_lock_is_pending_until_the_page_removes_the_session() {
        let state = AppState::new();
        let dek = serde_json::json!({ "dek": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=" });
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
        assert!(!AppState::new().notify(serde_json::json!({ "type": "lock" })));
    }
}
