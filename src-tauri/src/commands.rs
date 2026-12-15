//! Tauri commands used by the chrome.* shim (docs/ARCHITECTURE.md §5.2).
//!
//! Every command checks, in Rust, that it was called from the `main` window
//! (on top of the capability), and checks its input. Error messages never
//! contain stored values.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use akari_store::{DesktopSettings, DesktopSettingsFile, KeepFile, Store, StoreError, SETTINGS_KEY, VAULT_KEY};
use serde::Serialize;
use serde_json::{Map, Value};
use tauri::ipc::{Channel, InvokeBody, Request};
use tauri::{AppHandle, Runtime, State, Url, Webview};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

use crate::alarms::{self, AlarmError, Alarms};
use crate::appfill::{AppFill, Msg};
use crate::autostart::{self, AutostartError};
use crate::clipboard::{self, Owned};
use crate::lang::{self, Lang};
use crate::lifecycle::Op;
use crate::session::{decode_dek, Dek, DekValue, Session, SessionError, SessionInput, SessionValue, SESSION_KEY};
use crate::session_watch::LockPolicy;
use crate::shortcut;
use crate::testenv;

pub const MAIN_LABEL: &str = "main";
const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CmdError {
    pub code: &'static str,
    pub message: String,
}

impl CmdError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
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
            SessionError::Blocked => Self::new("FORBIDDEN", "the vault was locked"),
        }
    }
}

impl From<AutostartError> for CmdError {
    fn from(e: AutostartError) -> Self {
        match e {
            AutostartError::Path => Self::new("INVALID", "the app's path cannot be used to start at sign-in"),
            AutostartError::Registry => Self::new("INTERNAL", "could not read or change the start-at-sign-in setting"),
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

/// The few settings Rust itself acts on, kept in memory so that reacting to
/// Windows locking or sleeping never waits for a file (docs/ARCHITECTURE.md §8.8).
#[derive(Debug, Clone, PartialEq)]
struct SettingsCache {
    /// Akari's `language` (`settings.json`): `ja`, `en` or `auto`.
    language: Option<String>,
    /// Akari's `theme` (`settings.json`): `dark`, `light` or `auto`.
    theme: Option<String>,
    /// Akari's auto-lock is "never" (`autoLockMinutes` = -1).
    never_lock: bool,
    /// Akari's `clipboardClearSeconds`: 0 means "do not clear".
    clipboard_clear_seconds: f64,
    desktop: DesktopSettings,
}

/// Akari's value for "never lock" (`NEVER_LOCK` in shared/messages.js).
const NEVER_LOCK_MINUTES: i64 = -1;
/// Akari's defaults (`DEFAULT_SETTINGS` in shared/messages.js).
pub const DEFAULT_CLIPBOARD_CLEAR_SECONDS: f64 = 30.0;
pub const DEFAULT_LANGUAGE: &str = "auto";
pub const DEFAULT_THEME: &str = "dark";

impl SettingsCache {
    /// From the stored `akari.settings` value. Anything missing or unreadable
    /// counts as the default: language `auto`, and an auto-lock that locks.
    fn from_stored(settings: Option<&Value>, desktop: DesktopSettings) -> Self {
        let text = |key: &str| settings.and_then(|s| s.get(key)).and_then(Value::as_str).map(str::to_owned);
        Self {
            language: text("language"),
            theme: text("theme"),
            never_lock: settings.and_then(|s| s.get("autoLockMinutes")).and_then(Value::as_i64)
                == Some(NEVER_LOCK_MINUTES),
            clipboard_clear_seconds: settings
                .and_then(|s| s.get("clipboardClearSeconds"))
                .and_then(Value::as_f64)
                .filter(|seconds| clipboard::validate_seconds(*seconds).is_ok())
                .unwrap_or(DEFAULT_CLIPBOARD_CLEAR_SECONDS),
            desktop,
        }
    }
}

/// What the vault's key did, for whoever watches (filling another app).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultEvent {
    /// The vault was locked, by any path. May be reported more than once.
    Locked,
    /// The page put a data key into the session.
    Unlocked,
}

/// How a lock that Rust asked the page for turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLock {
    /// The page removed the data key; Rust finished the rest.
    Done,
    /// The key is still the same one: the page did not react.
    Pending,
    /// The page locked and the user unlocked again in the meantime.
    UnlockedAgain,
}

/// The session and alarm that were current when Rust asked the page to lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockGeneration {
    session: u64,
    auto_lock: u64,
}

pub struct AppState {
    /// Every storage operation, including a whole migration, runs under this
    /// one lock, in order (docs/ARCHITECTURE.md §6.3, §10.1).
    store: Mutex<Box<dyn Store>>,
    /// Lock order: `session` before `keep`, never the other way round.
    session: Mutex<Session>,
    keep: Mutex<KeepFile>,
    desktop: Mutex<DesktopSettingsFile>,
    pub alarms: Alarms,
    events: Mutex<Option<Channel<Value>>>,
    clipboard: Mutex<Owned>,
    settings: Mutex<SettingsCache>,
    /// The queue of the lifecycle worker (lifecycle.rs). Not set in unit tests.
    lifecycle: OnceLock<Sender<Op>>,
    /// Hears about every lock and unlock (appfill.rs). Not set in unit tests.
    watch: OnceLock<Box<dyn Fn(VaultEvent) + Send + Sync>>,
    /// The vault has no master password (`passwordless: true` on the record
    /// in `akari.vault`): the page opens it without asking, so it never locks.
    passwordless: AtomicBool,
}

/// The record in `akari.vault` is one without a master password.
fn is_passwordless_record(record: Option<&Value>) -> bool {
    record.and_then(|r| r.get("passwordless")) == Some(&Value::Bool(true))
}

impl AppState {
    pub fn new(store: Box<dyn Store>, keep: KeepFile, desktop: DesktopSettingsFile) -> Self {
        let state = Self {
            store: Mutex::new(store),
            session: Mutex::new(Session::default()),
            keep: Mutex::new(keep),
            desktop: Mutex::new(desktop),
            alarms: Alarms::new(),
            events: Mutex::new(None),
            clipboard: Mutex::new(Owned::default()),
            settings: Mutex::new(SettingsCache::from_stored(None, DesktopSettings::default())),
            lifecycle: OnceLock::new(),
            watch: OnceLock::new(),
            passwordless: AtomicBool::new(false),
        };
        state.refresh_settings();
        state.refresh_passwordless();
        state.retry_revoked_keep();
        state
    }

    /// Reads whether the vault has a master password from `akari.vault`.
    /// Called at start and after the vault is replaced by a migration.
    pub fn refresh_passwordless(&self) {
        let stored = lock(&self.store).get(&[VAULT_KEY.to_owned()]).ok();
        self.passwordless
            .store(is_passwordless_record(stored.as_ref().and_then(|m| m.get(VAULT_KEY))), Ordering::SeqCst);
    }

    /// The vault has no master password, so there is nothing to lock.
    pub fn passwordless(&self) -> bool {
        self.passwordless.load(Ordering::SeqCst)
    }

    /// Connects the watcher of locks and unlocks. It is called on whatever
    /// thread locks or unlocks, so it must return at once.
    pub fn set_watch(&self, watch: Box<dyn Fn(VaultEvent) + Send + Sync>) {
        let _ = self.watch.set(watch);
    }

    fn report(&self, event: VaultEvent) {
        if let Some(watch) = self.watch.get() {
            watch(event);
        }
    }

    /// The desktop-only settings as last read (`desktop.json`).
    pub fn desktop_settings(&self) -> DesktopSettings {
        lock(&self.settings).desktop.clone()
    }

    /// Akari's language and theme settings, for a window that cannot ask the
    /// vault service itself (the candidate window).
    pub fn ui_prefs(&self) -> (String, String) {
        let s = lock(&self.settings);
        (
            s.language.clone().unwrap_or_else(|| DEFAULT_LANGUAGE.to_owned()),
            s.theme.clone().unwrap_or_else(|| DEFAULT_THEME.to_owned()),
        )
    }

    /// The page in `main` is subscribed to events.
    pub fn has_listener(&self) -> bool {
        lock(&self.events).is_some()
    }

    /// Puts a secret on the clipboard for the candidate window, the way
    /// `clipboard_copy` plus Akari's own scheduled clear do it for `main`:
    /// kept out of the clipboard history and the cloud clipboard, and cleared
    /// after Akari's `clipboardClearSeconds` if it is still our value.
    /// Blocks for up to about 0.5 s; not for the UI thread.
    pub fn copy_secret(&self, text: &str) -> bool {
        if text.is_empty() || text.len() > clipboard::MAX_TEXT_BYTES {
            return false;
        }
        let Some(seq) = clipboard::write_text(text, true) else { return false };
        let seconds = lock(&self.settings).clipboard_clear_seconds;
        if let Ok(Some(delay)) = clipboard::validate_seconds(seconds) {
            let mut owned = lock(&self.clipboard);
            owned.last_copy = Some(seq);
            owned.schedule(seq);
            self.alarms.create(clipboard::CLIPBOARD_ALARM, delay, SystemTime::now());
        }
        true
    }

    /// Connects the lifecycle worker. Until then [`Self::tell`] does nothing.
    pub fn set_lifecycle(&self, queue: Sender<Op>) {
        let _ = self.lifecycle.set(queue);
    }

    /// Queues work for the lifecycle worker. Never blocks.
    pub fn tell(&self, op: Op) {
        if let Some(queue) = self.lifecycle.get() {
            let _ = queue.send(op);
        }
    }

    /// Reads `settings.json` and `desktop.json` again. Called at start and
    /// after every write to either.
    pub fn refresh_settings(&self) {
        let stored = lock(&self.store).get(&[SETTINGS_KEY.to_owned()]).ok();
        let desktop = lock(&self.desktop).get().unwrap_or_default();
        *lock(&self.settings) = SettingsCache::from_stored(stored.as_ref().and_then(|m| m.get(SETTINGS_KEY)), desktop);
    }

    /// The language for the tray menu and native message boxes.
    pub fn lang(&self) -> Lang {
        lang::resolve(lock(&self.settings).language.as_deref(), lang::windows_is_japanese())
    }

    /// Akari's auto-lock is "never", or the vault has no master password.
    pub fn never_lock(&self) -> bool {
        lock(&self.settings).never_lock || self.passwordless()
    }

    pub fn lock_policy(&self) -> LockPolicy {
        let never_lock = self.never_lock();
        let s = lock(&self.settings);
        LockPolicy {
            never_lock,
            on_session_lock: s.desktop.lock_on_session_lock,
            on_suspend: s.desktop.lock_on_suspend,
        }
    }

    /// The session holds a data key.
    pub fn has_session_key(&self) -> bool {
        lock(&self.session).has_dek()
    }

    /// `keep.bin` exists ("never lock": the vault opens without a password).
    pub fn has_keep_file(&self) -> bool {
        lock(&self.keep).is_present()
    }

    /// Rust's notion of "locked": no data key in the session **and** no
    /// `keep.bin`. A missing session alone is not locked: with `keep.bin` the
    /// next page opens without the master password (finding G-1). A vault
    /// without a master password is never locked: the page opens it as is.
    pub fn is_locked(&self) -> bool {
        if self.passwordless() {
            return false;
        }
        let session = lock(&self.session);
        !session.has_dek() && !lock(&self.keep).is_present()
    }

    /// Forgets the page's event channel (its window is being destroyed).
    pub fn drop_listener(&self) {
        *lock(&self.events) = None;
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

    /// Capture both before sending the request to the page.
    pub fn lock_generation(&self) -> LockGeneration {
        let session = lock(&self.session);
        LockGeneration { session: session.generation(), auto_lock: self.alarms.auto_lock_revision() }
    }

    pub fn pending_auto_lock(&self, revision: u64) -> Option<LockGeneration> {
        let generation = self.lock_generation();
        (generation.auto_lock == revision).then_some(generation)
    }

    /// Locks without the WebView: forgets the session and removes the kept
    /// key, like vault-service's lock() does.
    pub fn force_lock(&self) {
        lock(&self.session).clear();
        self.finish_lock();
    }

    /// The rest of a lock once the session is gone: `keep.bin`, the auto-lock
    /// alarm and a pending clipboard clear.
    fn finish_lock(&self) {
        self.remove_keep(&lock(&self.keep));
        // A ticket for filling another app ends with every lock.
        self.report(VaultEvent::Locked);
        self.alarms.clear(alarms::AUTOLOCK_ALARM);
        // A pending clear runs now, with the same "only our own value" rule (§11.2).
        self.clear_clipboard_now();
    }

    fn keep_warning(&self, keep: &KeepFile) -> Option<String> {
        if !keep.is_revoked() {
            return None;
        }
        Some(
            match self.lang() {
                Lang::Ja => {
                    "保存した鍵の削除が完了していません。再起動前にデータフォルダーの keep.bin を確認してください。"
                }
                Lang::En => "Saved key cleanup is incomplete. Check keep.bin in the data folder before restarting.",
            }
            .to_owned(),
        )
    }

    pub fn retry_revoked_keep(&self) {
        // Check and remove under one lock. An old timer must not delete a replacement key.
        let keep = lock(&self.keep);
        if keep.is_revoked() {
            self.remove_keep(&keep);
        }
    }

    /// A lock must remain effective even when the operating system refuses to delete the file.
    fn remove_keep(&self, keep: &KeepFile) {
        if keep.remove().is_err() {
            eprintln!("[akari] lock: kept key cleanup is incomplete");
        }
        self.notify_keep_warning(keep);
    }

    fn notify_keep_warning(&self, keep: &KeepFile) {
        let warning = self.keep_warning(keep);
        if warning.is_some() {
            self.alarms.create(alarms::KEEP_RETRY_ALARM, Duration::from_secs(60), SystemTime::now());
        } else {
            self.alarms.clear(alarms::KEEP_RETRY_ALARM);
        }
        self.notify(serde_json::json!({ "type": "keepWarning", "text": warning }));
    }

    /// Locks in Rust and shuts the page out: until [`Self::unblock_page`],
    /// `session_set` and `keep_set` fail. Used whenever Rust locks without
    /// the page's confirmation (Windows lock, sleep, a page that does not
    /// answer); the caller then tells the lifecycle worker to destroy `main`
    /// ([`Op::ForcedLock`]), which lifts the block. A page that was slow, in
    /// the middle of unlocking, or stuck can therefore not undo the lock.
    pub fn force_lock_blocking(&self) {
        {
            let mut session = lock(&self.session);
            session.block();
            session.clear();
        }
        self.finish_lock();
    }

    /// If the vault is locked (see [`Self::is_locked`]), shuts the page out
    /// and returns true. Checked and set under one lock, so the page cannot
    /// unlock in between. For destroying a hidden `main`.
    pub fn block_page_if_locked(&self) -> bool {
        let mut session = lock(&self.session);
        if self.passwordless() || session.has_dek() || lock(&self.keep).is_present() {
            return false;
        }
        session.block();
        true
    }

    pub fn page_is_blocked(&self) -> bool {
        lock(&self.session).is_blocked()
    }

    /// The page that was shut out is gone; a new one may unlock again.
    pub fn unblock_page(&self) {
        lock(&self.session).unblock();
    }

    /// After Rust asked the page to lock (tray "Lock", the auto-lock alarm):
    /// did it? `generation` is [`Self::lock_generation`] from before the
    /// request. If the page removed the key, Rust finishes the lock here
    /// (`keep.bin`, alarm, clipboard), so a `keep_remove` still on its way
    /// from the page cannot be lost (finding A-2).
    pub fn settle_page_lock(&self, generation: LockGeneration) -> PageLock {
        {
            let session = lock(&self.session);
            if session.has_dek() {
                return if session.generation() == generation.session {
                    PageLock::Pending
                } else {
                    PageLock::UnlockedAgain
                };
            }
            // Still holding the session lock: a new unlock waits until keep.bin is gone.
            self.remove_keep(&lock(&self.keep));
            self.alarms.clear_auto_lock_if_unchanged(generation.auto_lock);
        }
        self.report(VaultEvent::Locked);
        self.clear_clipboard_now();
        PageLock::Done
    }

    /// `session_set` from the page.
    fn page_session_set(&self, key: &str, value: &SessionInput) -> CmdResult<()> {
        lock(&self.session).set(key, value)?;
        if key == SESSION_KEY {
            self.report(VaultEvent::Unlocked);
        }
        Ok(())
    }

    /// `session_remove` from the page. Taking the data key away is a lock.
    fn page_session_remove(&self, key: &str) -> CmdResult<()> {
        let had_key = {
            let mut session = lock(&self.session);
            let had_key = key == SESSION_KEY && session.has_dek();
            session.remove(key)?;
            had_key
        };
        if had_key {
            self.report(VaultEvent::Locked);
        }
        Ok(())
    }

    /// `keep_set` from the page. Refused while the page is shut out.
    fn page_keep_set(&self, dek: &Dek) -> CmdResult<()> {
        let session = lock(&self.session);
        if session.is_blocked() {
            return Err(SessionError::Blocked.into());
        }
        let keep = lock(&self.keep);
        let saved = keep.set(dek);
        self.notify_keep_warning(&keep);
        Ok(saved?)
    }

    /// On exit: wipe the data key from memory. `keep.bin` stays, like the
    /// extension's `akari.keep` survives closing the browser (§8.3).
    pub fn wipe_session(&self) {
        lock(&self.session).clear();
        self.report(VaultEvent::Locked);
    }

    /// Everything that happens at exit: a pending clipboard clear runs now,
    /// then the session is wiped.
    pub fn wipe_on_exit(&self) {
        self.clear_clipboard_now();
        self.wipe_session();
        self.retry_revoked_keep();
    }

    /// `akari.vault` was written or removed. Only a change between "with" and
    /// "without a master password" matters here: the tray's "Lock" follows.
    fn vault_changed(&self, passwordless: bool) {
        if self.passwordless.swap(passwordless, Ordering::SeqCst) != passwordless {
            self.tell(Op::Changed);
        }
    }

    /// `akari.settings` was written or removed: Rust's copy and the tray
    /// menu's language follow.
    fn settings_changed(&self) {
        self.refresh_settings();
        self.tell(Op::Settings);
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
pub async fn storage_get<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> CmdResult<Map<String, Value>> {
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
    let passwordless = (key == VAULT_KEY).then(|| is_passwordless_record(Some(&value)));
    let rev = lock(&state.store).set(&key, value, expected_rev)?;
    if key == SETTINGS_KEY {
        state.settings_changed();
    }
    if let Some(passwordless) = passwordless {
        state.vault_changed(passwordless);
    }
    Ok(SetResult { rev })
}

#[tauri::command]
pub async fn storage_remove<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> CmdResult<()> {
    require_main(&webview)?;
    lock(&state.store).remove(&keys)?;
    if keys.iter().any(|k| k == SETTINGS_KEY) {
        state.settings_changed();
    }
    if keys.iter().any(|k| k == VAULT_KEY) {
        state.vault_changed(false);
    }
    Ok(())
}

/// `keep.bin` (DPAPI). `null` when there is none or it could not be opened
/// (then it is removed and the vault stays locked; docs/ARCHITECTURE.md §6.7).
#[tauri::command]
pub async fn keep_get<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<Option<DekValue>> {
    require_main(&webview)?;
    let kept = {
        let keep = lock(&state.keep);
        let kept = keep.get();
        state.notify_keep_warning(&keep);
        kept
    };
    let kept = kept?.map(|dek| DekValue::new(&dek));
    if kept.is_none() {
        // A file that could not be opened was removed: the vault may be locked now.
        state.tell(Op::Changed);
    }
    Ok(kept)
}

/// `dek`: the base64 data key. Received into a zeroizing string.
#[tauri::command]
pub async fn keep_set<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    dek: Zeroizing<String>,
) -> CmdResult<()> {
    require_main(&webview)?;
    let dek = decode_dek(&dek)?;
    state.page_keep_set(&dek)?;
    state.tell(Op::Changed);
    Ok(())
}

#[tauri::command]
pub async fn keep_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>) -> CmdResult<()> {
    require_main(&webview)?;
    let removed = {
        let keep = lock(&state.keep);
        let removed = keep.remove();
        state.notify_keep_warning(&keep);
        removed
    };
    state.tell(Op::Changed);
    removed?;
    Ok(())
}

#[tauri::command]
pub async fn session_get<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    key: String,
) -> CmdResult<Option<SessionValue>> {
    require_main(&webview)?;
    Ok(lock(&state.session).get(&key)?)
}

#[tauri::command]
pub async fn session_set<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    key: String,
    value: SessionInput,
) -> CmdResult<()> {
    require_main(&webview)?;
    state.page_session_set(&key, &value)?;
    if key == SESSION_KEY {
        state.tell(Op::Changed);
    }
    Ok(())
}

#[tauri::command]
pub async fn session_remove<R: Runtime>(webview: Webview<R>, state: State<'_, AppState>, key: String) -> CmdResult<()> {
    require_main(&webview)?;
    state.page_session_remove(&key)?;
    if key == SESSION_KEY {
        // The page locked. If its window is hidden, the worker finishes the
        // lock in Rust and destroys it (§8.7).
        state.tell(Op::Changed);
    }
    Ok(())
}

#[tauri::command]
pub async fn alarm_create<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    name: String,
    delay_ms: f64,
) -> CmdResult<()> {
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
pub async fn clipboard_schedule_clear<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    seconds: f64,
) -> CmdResult<()> {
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
pub async fn save_file<R: Runtime>(
    app: AppHandle<R>,
    webview: Webview<R>,
    request: Request<'_>,
) -> CmdResult<SaveResult> {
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

/// `desktop.json` values plus `shortcutError` and `searchShortcutError`: why
/// a saved shortcut is not registered (`IN_USE`, `FAILED`, or for the search
/// key `SAME`), or `null` when it is, or when its feature is off.
fn desktop_settings_value(
    settings: &akari_store::DesktopSettings,
    shortcut_error: Option<&str>,
    search_error: Option<&str>,
) -> Value {
    let code = |error: Option<&str>| error.map_or(Value::Null, |code| Value::String(code.to_owned()));
    let mut v = settings.to_value();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("shortcutError".into(), code(shortcut_error));
        obj.insert("searchShortcutError".into(), code(search_error));
    }
    v
}

/// The desktop-only settings (docs/ARCHITECTURE.md §6.8).
#[tauri::command]
pub async fn desktop_settings_get<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    fill: State<'_, Arc<AppFill>>,
) -> CmdResult<Value> {
    require_main(&webview)?;
    let settings = lock(&state.desktop).get()?;
    Ok(desktop_settings_value(&settings, fill.shortcuts.error(), fill.search_shortcuts.error()))
}

/// Applies `patch`. Any unknown key or bad value rejects the whole patch, and
/// so does a change that would give both shortcuts the same key
/// (`SHORTCUT_SAME`).
///
/// A new shortcut is registered before it is saved: if Windows refuses it,
/// nothing is saved and the keys that worked before stay (docs/APP-FILL.md
/// §12.3). Switching "fill other apps" or the quick search on with a key that
/// cannot be registered is saved all the same; the page shows the error.
#[tauri::command]
pub async fn desktop_settings_set<R: Runtime>(
    app: AppHandle<R>,
    webview: Webview<R>,
    state: State<'_, AppState>,
    fill: State<'_, Arc<AppFill>>,
    patch: Map<String, Value>,
) -> CmdResult<Value> {
    require_main(&webview)?;
    let before = lock(&state.desktop).get()?;
    let next = before.apply_patch(&patch)?;
    let test = testenv::shortcut_override();
    // An async command: not the main thread, where the plugin does the work.
    let plugin = shortcut::Plugin(&app);
    let (fill_keys, search_keys) = (&fill.shortcuts, &fill.search_shortcuts);
    let key_changes = next.shortcut != before.shortcut || next.search_shortcut != before.search_shortcut;
    if key_changes {
        shortcut::change_keys(fill_keys, search_keys, &plugin, &before, &next, test.as_ref()).map_err(|code| {
            CmdError::new(
                if code == shortcut::IN_USE { "SHORTCUT_IN_USE" } else { "SHORTCUT_FAILED" },
                "the shortcut could not be registered",
            )
        })?;
    }
    let saved = match lock(&state.desktop).set(&patch) {
        Ok(saved) => saved,
        Err(e) => {
            // Not saved after all: the registrations go back too.
            if key_changes {
                fill_keys.follow(&plugin, None);
                search_keys.follow(&plugin, None);
            }
            shortcut::follow_settings(fill_keys, search_keys, &plugin, &before, test.as_ref());
            return Err(e.into());
        }
    };
    state.refresh_settings();
    shortcut::follow_settings(fill_keys, search_keys, &plugin, &saved, test.as_ref());
    // Switched off: the coordinator thread lets go of what is open.
    fill.send(Msg::Settings);
    Ok(desktop_settings_value(&saved, fill_keys.error(), search_keys.error()))
}

/// Start at sign-in: read from the registry, never from a file (§8.6).
#[tauri::command]
pub async fn autostart_get<R: Runtime>(webview: Webview<R>) -> CmdResult<autostart::Status> {
    require_main(&webview)?;
    Ok(autostart::status()?)
}

/// Writes or removes this user's `Run` value. Returns the state read back.
#[tauri::command]
pub async fn autostart_set<R: Runtime>(webview: Webview<R>, enabled: bool) -> CmdResult<autostart::Status> {
    require_main(&webview)?;
    Ok(autostart::set(enabled)?)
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
    let skipped = {
        let mut store = lock(&state.store);
        akari_store::migrate::adopt(store.as_mut(), record, attachments)?
    };
    state.refresh_passwordless();
    state.tell(Op::Changed);
    Ok(MigrateResult { skipped })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockNotes {
    lock_note: Option<String>,
    keep_warning: Option<String>,
}

/// Return both notes before the first lock screen is drawn. A fill prompt must
/// not hide a cleanup failure and should reappear after that failure is cleared.
#[tauri::command]
pub async fn events_subscribe<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    fill: State<'_, Arc<AppFill>>,
    channel: Channel<Value>,
) -> CmdResult<LockNotes> {
    require_main(&webview)?;
    *lock(&state.events) = Some(channel);
    Ok(LockNotes { lock_note: fill.lock_note(), keep_warning: state.keep_warning(&lock(&state.keep)) })
}

#[tauri::command]
pub async fn open_external<R: Runtime>(app: AppHandle<R>, webview: Webview<R>, url: String) -> CmdResult<()> {
    require_main(&webview)?;
    let url = validate_external_url(&url)?;
    app.opener().open_url(url.as_str(), None::<&str>).map_err(|_| CmdError::new("INTERNAL", "could not open the link"))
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

    #[cfg(windows)]
    #[test]
    fn a_revoked_key_retries_independently_of_the_pages_auto_lock() {
        use std::os::windows::fs::OpenOptionsExt;
        for forced in [false, true] {
            let t = test_state(if forced { "retryforced" } else { "retrysettled" });
            let state = &t.state;
            let key = t.dir.join("keep.bin");
            state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
            let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(&key).unwrap();
            let before = SystemTime::now();
            state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::from_secs(60), before);
            if forced {
                state.force_lock_blocking();
                state.unblock_page();
            } else {
                assert_eq!(state.settle_page_lock(state.lock_generation()), PageLock::Done);
            }
            assert!(state.is_locked());
            state.alarms.clear(alarms::AUTOLOCK_ALARM);
            assert!(state.alarms.take_due(before + Duration::from_secs(59)).is_empty());
            let due = || state.alarms.take_due(SystemTime::now() + Duration::from_secs(61));
            assert_eq!(due(), [alarms::KEEP_RETRY_ALARM]);
            state.retry_revoked_keep();
            assert_eq!(due(), [alarms::KEEP_RETRY_ALARM], "still blocked, retry again");
            drop(handle);
            state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::from_secs(600), SystemTime::now());
            state.retry_revoked_keep();
            assert!(!key.exists() && !t.dir.join("keep.revoked").exists());
            assert!(due().is_empty());
            state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
            state.retry_revoked_keep();
            assert!(state.has_keep_file(), "a late retry leaves a newly saved key alone");
            assert!(state.alarms.clear(alarms::AUTOLOCK_ALARM), "the normal alarm is untouched");
        }
    }

    #[cfg(windows)]
    #[test]
    fn exit_retries_a_revoked_key_even_for_never_lock() {
        use std::os::windows::fs::OpenOptionsExt;

        let t = test_state("exitrevoked");
        let state = &t.state;
        let key = t.dir.join("keep.bin");
        state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
        let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(&key).unwrap();
        state.force_lock();
        assert!(state.is_locked());
        assert!(key.is_file());
        drop(handle);
        state.wipe_on_exit();
        assert!(!key.exists());
        assert!(!t.dir.join("keep.revoked").exists());
    }

    #[test]
    fn file_names_for_the_save_dialog() {
        for ok in ["akari-backup-20261122.json", "akari-export-20261122.csv.pgp", "写真 1.png", "a"] {
            assert!(validate_file_name(ok).is_ok(), "{ok}");
        }
        let long = "a".repeat(256);
        for bad in [
            "",
            "..",
            " . ",
            "a/b",
            "a\\b",
            "C:x",
            "a\u{0}b",
            "a\nb",
            "a*b",
            "a?b",
            "a<b",
            "a|b",
            "a\"b",
            long.as_str(),
        ] {
            assert!(validate_file_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(percent_decode("akari%20%E5%86%99.json").as_deref(), Some("akari 写.json"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%E5"), None, "not UTF-8");
        assert_eq!(percent_decode("a%2"), None);
    }

    #[test]
    fn an_auto_lock_cancelled_or_rearmed_before_delivery_is_ignored() {
        let t = test_state("delivery");
        let state = &t.state;
        let now = SystemTime::now();
        state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::ZERO, now);
        let due = state.alarms.auto_lock_revision();
        assert_eq!(state.alarms.take_due(now), [alarms::AUTOLOCK_ALARM]);
        assert!(state.pending_auto_lock(due).is_some());
        state.alarms.clear(alarms::AUTOLOCK_ALARM);
        assert!(state.pending_auto_lock(due).is_none());
        state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::from_secs(60), now);
        assert!(state.pending_auto_lock(due).is_none());
    }

    #[test]
    fn settling_the_previous_lock_keeps_the_next_unlocks_alarm() {
        let t = test_state("rearm");
        let state = &t.state;
        let dek = input(serde_json::json!({ "dek": DEK }));
        let now = SystemTime::now();
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::from_secs(60), now);
        let old = state.lock_generation();
        state.page_session_remove(SESSION_KEY).unwrap();
        state.alarms.clear(alarms::AUTOLOCK_ALARM);
        // startSession arms before session_set. Even an identical deadline is a different alarm.
        state.alarms.create(alarms::AUTOLOCK_ALARM, Duration::from_secs(60), now);
        assert_eq!(state.settle_page_lock(old), PageLock::Done);
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        assert_eq!(state.alarms.take_due(now + Duration::from_secs(60)), [alarms::AUTOLOCK_ALARM]);
    }

    #[test]
    fn a_lock_is_pending_until_the_page_removes_the_session() {
        let t = test_state("pending");
        let state = &t.state;
        let dek = input(serde_json::json!({ "dek": DEK }));
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        let g = state.lock_generation();
        assert_eq!(state.settle_page_lock(g), PageLock::Pending, "the page has not locked yet");
        assert!(state.has_session_key(), "waiting changes nothing");
        lock(&state.session).remove(SESSION_KEY).unwrap();
        assert_eq!(state.settle_page_lock(g), PageLock::Done, "the page locked");
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        assert_eq!(
            state.settle_page_lock(g),
            PageLock::UnlockedAgain,
            "locked and unlocked again: not the same session"
        );
        assert!(state.has_session_key(), "the new session is left alone");
    }

    /// Finding A-2: Akari's lock() sends session.remove, keep remove and
    /// alarms.clear together. Rust must not depend on the last two arriving.
    #[cfg(windows)]
    #[test]
    fn once_the_page_removed_the_key_rust_finishes_the_lock_itself() {
        let t = test_state("finish");
        let state = &t.state;
        state.page_session_set(SESSION_KEY, &input(serde_json::json!({ "dek": DEK }))).unwrap();
        state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
        state.alarms.create(alarms::AUTOLOCK_ALARM, std::time::Duration::from_secs(600), SystemTime::now());
        lock(&state.clipboard).schedule(0);
        let g = state.lock_generation();
        // Only the first of the page's three calls has arrived.
        lock(&state.session).remove(SESSION_KEY).unwrap();
        assert!(!state.is_locked(), "keep.bin still opens the vault without a password");
        assert_eq!(state.settle_page_lock(g), PageLock::Done);
        assert!(!t.dir.join("keep.bin").exists(), "keep.bin removed by Rust");
        assert!(!state.alarms.clear(alarms::AUTOLOCK_ALARM), "the auto-lock alarm is gone");
        assert_eq!(lock(&state.clipboard).scheduled, None, "the pending clipboard clear ran");
        assert!(state.is_locked());
    }

    /// Finding G-1: no key in the session is not "locked" while keep.bin exists.
    #[cfg(windows)]
    #[test]
    fn locked_means_no_session_key_and_no_keep_file() {
        let t = test_state("locked");
        let state = &t.state;
        assert!(state.is_locked(), "fresh start, no vault opened");
        state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
        assert!(!state.is_locked(), "never-lock after a restart: keep.bin only");
        assert!(state.has_keep_file() && !state.has_session_key());
        state.page_session_set(SESSION_KEY, &input(serde_json::json!({ "dek": DEK }))).unwrap();
        assert!(!state.is_locked());
        lock(&state.keep).remove().unwrap();
        assert!(!state.is_locked(), "a normal unlocked session");
        lock(&state.session).remove(SESSION_KEY).unwrap();
        assert!(state.is_locked());
    }

    #[cfg(windows)]
    #[test]
    fn a_forced_lock_shuts_the_page_out_until_it_is_replaced() {
        let t = test_state("blocked");
        let state = &t.state;
        let dek = input(serde_json::json!({ "dek": DEK }));
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
        state.force_lock_blocking();
        assert!(state.is_locked() && state.page_is_blocked());
        // A page that was slow or in the middle of unlocking writes late.
        let refused = state.page_session_set(SESSION_KEY, &dek).unwrap_err();
        assert_eq!(refused.code, "FORBIDDEN");
        assert!(!refused.message.contains(DEK), "errors never carry values");
        assert_eq!(state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap_err().code, "FORBIDDEN");
        assert!(state.is_locked(), "the lock held");
        assert!(!t.dir.join("keep.bin").exists());
        state.unblock_page();
        state.page_session_set(SESSION_KEY, &dek).unwrap();
        assert!(!state.is_locked(), "the new page can unlock");
    }

    #[test]
    fn a_forced_lock_of_a_locked_vault_stops_an_unlock_that_is_under_way() {
        // Windows was locked while the page was still deriving the key: its
        // session_set arrives afterwards and must not open the vault.
        let t = test_state("blocked-while-locked");
        let state = &t.state;
        assert!(state.is_locked());
        state.force_lock_blocking();
        let dek = input(serde_json::json!({ "dek": DEK }));
        assert_eq!(state.page_session_set(SESSION_KEY, &dek).unwrap_err().code, "FORBIDDEN");
        assert!(state.is_locked());
    }

    #[cfg(windows)]
    #[test]
    fn a_hidden_page_is_shut_out_only_when_the_vault_is_locked() {
        let t = test_state("blockif");
        let state = &t.state;
        state.page_keep_set(&decode_dek(DEK).unwrap()).unwrap();
        assert!(!state.block_page_if_locked(), "keep.bin: the hidden page stays");
        assert!(!state.page_is_blocked());
        lock(&state.keep).remove().unwrap();
        state.page_session_set(SESSION_KEY, &input(serde_json::json!({ "dek": DEK }))).unwrap();
        assert!(!state.block_page_if_locked(), "unlocked: the hidden page stays (U1)");
        lock(&state.session).remove(SESSION_KEY).unwrap();
        assert!(state.block_page_if_locked(), "locked: shut out, then destroyed");
        assert!(state.page_is_blocked());
    }

    #[test]
    fn a_vault_without_a_master_password_is_never_locked() {
        let t = test_state("passwordless");
        let state = &t.state;
        assert!(!state.passwordless() && state.is_locked());
        let record = serde_json::json!({ "version": 1, "passwordless": true });
        lock(&state.store).set(VAULT_KEY, record.clone(), None).unwrap();
        assert!(!state.passwordless(), "read once at start and kept in memory");
        state.refresh_passwordless();
        assert!(state.passwordless());
        assert!(!state.is_locked(), "nothing in the session or keep.bin, but the page opens it as is");
        assert!(!state.block_page_if_locked(), "the hidden page stays");
        assert!(state.never_lock() && state.lock_policy().never_lock, "Windows locking and sleep leave it alone");
        let reopened = AppState::new(
            Box::new(akari_store::FileStore::open(&t.dir).unwrap()),
            KeepFile::new(&t.dir),
            DesktopSettingsFile::new(&t.dir),
        );
        assert!(reopened.passwordless(), "a new start reads it from akari.vault");

        state.vault_changed(false);
        assert!(!state.passwordless() && state.is_locked() && !state.never_lock(), "a master password was set");
        assert!(is_passwordless_record(Some(&record)));
        assert!(!is_passwordless_record(Some(&serde_json::json!({ "passwordless": "true" }))));
        assert!(!is_passwordless_record(None));
    }

    #[test]
    fn rust_reads_the_language_and_never_lock_from_akaris_settings() {
        let defaults = SettingsCache::from_stored(None, DesktopSettings::default());
        assert_eq!(defaults.language, None);
        assert!(!defaults.never_lock, "no settings: the auto-lock locks");
        let never = serde_json::json!({ "autoLockMinutes": -1, "language": "en" });
        let cache = SettingsCache::from_stored(Some(&never), DesktopSettings::default());
        assert!(cache.never_lock);
        assert_eq!(cache.language.as_deref(), Some("en"));
        for minutes in [
            serde_json::json!(0),
            serde_json::json!(15),
            serde_json::json!("-1"),
            serde_json::json!(null),
            serde_json::json!(-1.5),
        ] {
            let v = serde_json::json!({ "autoLockMinutes": minutes });
            assert!(!SettingsCache::from_stored(Some(&v), DesktopSettings::default()).never_lock, "{v}");
        }
    }

    #[test]
    fn the_lock_policy_follows_settings_json_and_desktop_json() {
        let t = test_state("policy");
        let state = &t.state;
        assert_eq!(
            state.lock_policy(),
            LockPolicy { never_lock: false, on_session_lock: true, on_suspend: true },
            "defaults"
        );
        lock(&state.store)
            .set(SETTINGS_KEY, serde_json::json!({ "autoLockMinutes": -1, "language": "ja" }), None)
            .unwrap();
        let mut patch = Map::new();
        patch.insert("lockOnSuspend".into(), Value::Bool(false));
        lock(&state.desktop).set(&patch).unwrap();
        assert!(!state.never_lock(), "the copy in memory changes only when told");
        state.refresh_settings();
        assert_eq!(state.lock_policy(), LockPolicy { never_lock: true, on_session_lock: true, on_suspend: false });
        assert_eq!(state.lang(), Lang::Ja);
        lock(&state.store).remove(&[SETTINGS_KEY.to_owned()]).unwrap();
        state.refresh_settings();
        assert!(!state.never_lock(), "settings removed: back to an auto-lock that locks");
    }

    /// Filling another app revokes its ticket on every lock, so every path
    /// that locks must report it; an unlock is what a waiting ticket waits for.
    #[cfg(windows)]
    #[test]
    fn every_way_to_lock_is_reported_to_the_watcher_and_so_is_an_unlock() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let t = test_state("watch");
        let state = &t.state;
        let locked = Arc::new(AtomicUsize::new(0));
        let unlocked = Arc::new(AtomicUsize::new(0));
        let (l, u) = (Arc::clone(&locked), Arc::clone(&unlocked));
        state.set_watch(Box::new(move |event| {
            let counter = if event == VaultEvent::Locked { &l } else { &u };
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let seen = |counter: &AtomicUsize| counter.swap(0, Ordering::SeqCst);
        let dek = input(serde_json::json!({ "dek": DEK }));
        let unlock = || state.page_session_set(SESSION_KEY, &dek).unwrap();

        unlock();
        assert_eq!((seen(&unlocked), seen(&locked)), (1, 0), "the page unlocked");
        state.page_session_set(crate::session::SWEPT_KEY, &input(serde_json::json!(true))).unwrap();
        assert_eq!(seen(&unlocked), 0, "another session key is not an unlock");

        // The page locks (Akari's lock() removes the key).
        state.page_session_remove(SESSION_KEY).unwrap();
        assert_eq!(seen(&locked), 1);
        state.page_session_remove(SESSION_KEY).unwrap();
        state.page_session_remove(crate::session::SWEPT_KEY).unwrap();
        assert_eq!(seen(&locked), 0, "removing what is not there is not a lock");

        // The tray and the auto-lock, once the page has confirmed.
        unlock();
        let generation = state.lock_generation();
        lock(&state.session).remove(SESSION_KEY).unwrap();
        assert_eq!(state.settle_page_lock(generation), PageLock::Done);
        assert_eq!(seen(&locked), 1);

        // Rust locks by itself: a page that did not answer, Windows locking, sleep.
        unlock();
        state.force_lock_blocking();
        assert_eq!(seen(&locked), 1);
        state.unblock_page();
        unlock();
        state.force_lock();
        assert_eq!(seen(&locked), 1);
        // Locking what is locked already (Win+L on the lock screen) still ends a waiting ticket.
        state.force_lock_blocking();
        assert_eq!(seen(&locked), 1);
        state.unblock_page();

        // Quit and sign-out.
        unlock();
        state.wipe_on_exit();
        assert_eq!(seen(&locked), 1);
        assert_eq!(seen(&unlocked), 4);
    }

    #[test]
    fn rust_reads_the_theme_and_the_clipboard_seconds_for_the_candidate_window() {
        let t = test_state("uiprefs");
        let state = &t.state;
        assert_eq!(state.ui_prefs(), ("auto".to_owned(), "dark".to_owned()), "Akari's defaults");
        assert_eq!(lock(&state.settings).clipboard_clear_seconds, 30.0);
        let stored = serde_json::json!({ "language": "en", "theme": "light", "clipboardClearSeconds": 0 });
        lock(&state.store).set(SETTINGS_KEY, stored, None).unwrap();
        state.refresh_settings();
        assert_eq!(state.ui_prefs(), ("en".to_owned(), "light".to_owned()));
        assert_eq!(lock(&state.settings).clipboard_clear_seconds, 0.0, "0 is Akari's \"do not clear\"");
        for bad in [serde_json::json!(-1), serde_json::json!(99999), serde_json::json!("30"), serde_json::json!(null)] {
            let cache = SettingsCache::from_stored(
                Some(&serde_json::json!({ "clipboardClearSeconds": bad })),
                DesktopSettings::default(),
            );
            assert_eq!(cache.clipboard_clear_seconds, DEFAULT_CLIPBOARD_CLEAR_SECONDS, "{bad}");
        }
        assert!(!state.has_listener(), "no page yet");
        assert!(state.desktop_settings().app_fill);
    }

    #[test]
    fn a_secret_that_cannot_be_copied_is_refused_before_the_clipboard_is_touched() {
        let state = test_state("copysecret");
        assert!(!state.state.copy_secret(""), "nothing to copy");
        assert!(!state.state.copy_secret(&"x".repeat(clipboard::MAX_TEXT_BYTES + 1)));
        assert_eq!(lock(&state.state.clipboard).scheduled, None);
    }

    #[test]
    fn the_settings_page_is_told_why_the_shortcut_is_not_registered() {
        let settings = DesktopSettings::default();
        let none = desktop_settings_value(&settings, None, None);
        assert_eq!((&none["shortcutError"], &none["searchShortcutError"]), (&Value::Null, &Value::Null));
        let value = desktop_settings_value(&settings, Some(shortcut::IN_USE), Some(shortcut::SAME));
        assert_eq!(value["shortcutError"], "IN_USE");
        assert_eq!(value["searchShortcutError"], "SAME");
        assert_eq!(value["quickSearch"], true);
        assert_eq!(value["shortcut"], Value::Null, "the saved value stays what it was");
        assert_eq!(value["appFill"], true);
    }

    #[test]
    fn telling_the_worker_without_one_does_nothing() {
        test_state("tell").state.tell(Op::Changed);
    }

    #[test]
    fn notify_without_a_listener_reports_false() {
        assert!(!test_state("notify").state.notify(serde_json::json!({ "type": "lock" })));
    }
}
