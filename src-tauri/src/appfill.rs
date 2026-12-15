//! Filling another app: the wiring around `akari_appfill::Coordinator`
//! (docs/APP-FILL.md §2, §3.2).
//!
//! shortcut -> coordinator -> candidate window -> vault in `main` -> fill or
//! copy -> result. One dedicated thread, the coordinator thread, makes every
//! blocking call into the coordinator (`hotkey`, `unlocked`, `choose`,
//! `copy`) and is the only owner of the candidate window. Everything else
//! (the shortcut handler, commands, window events, the lock paths) only
//! queues a [`Msg`]; the two things that must not wait for the queue go
//! straight to thread-safe parts: a reply from the page ([`AppFill::reply`],
//! the coordinator thread is waiting for exactly that) and revoking the
//! ticket when the vault locks ([`AppFill::vault_locked`]).
//!
//! How the coordinator is used (its sharp edges):
//!
//! - The `early` hook only starts creating the window, hidden, on a helper
//!   thread. The window is shown and brought to the front after `hotkey`
//!   returned: until then UI Automation still has to read the focused
//!   element, and that is the system-wide focus. A window of ours in front
//!   at that moment would be what it finds, and every target would be refused.
//! - `picker_shown` is called only after `hotkey` / `unlocked` returned a
//!   view and the window is really on screen, never from the `early` hook.
//! - Every focus change of the window, and a timer, lead to
//!   `picker_focus_changed`, once the window has been the foreground window.
//!   Until then nothing counts as "lost the focus": a window Windows did not
//!   bring to the front can still be clicked.
//! - A view without a ticket (a notice, a result) is not closed by what
//!   `picker_focus_changed` returns (it has no ticket to lose); it closes on
//!   its own rules below.
//! - A panic in any call ends with the ticket revoked, the window gone and
//!   the thread still running, so the next shortcut works.
//!
//! The quick search window is the same window and the same thread, from its
//! own shortcut: `Coordinator::search` hands out a ticket with no target that
//! allows copying only. Nothing about the app in front is read (its window
//! only picks the monitor). The same key again closes it. The coordinator
//! (and its UI Automation worker) is kept while either feature is on.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use akari_appfill::engine::Engine;
use akari_appfill::ports::UiPrefs;
use akari_appfill::snapshot::{ProcessFacts, Rect};
use akari_appfill::{
    Coordinator, CopyField, FillOutcome, HotkeyOutcome, OsEntropy, Refusal, RevokeCause, SecretKind, ViewKind,
    WindowId, PICKER_LABEL,
};
use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::commands::{AppState, CmdError, MAIN_LABEL};
use crate::lang::Lang;
use crate::lifecycle::{Destroyed, MainSeen, Op};
use crate::picker::{self, Placement};
use crate::relay::{Page, Relay};
use crate::shortcut::{self, Shortcuts};
use crate::testenv;

/// "Link this app" is not offered yet: the checkbox needs a part that is not
/// in the pinned Akari. When it is, the candidate window passes the checkbox
/// with `appfill_choose` / `appfill_copy` (see the marked place in
/// desktop/picker/picker-view.js) and this constant goes away.
const LINK_THIS_APP: bool = false;

/// How often the thread looks at the clock while a ticket or a window is up.
const TICK: Duration = Duration::from_millis(200);
const IDLE: Duration = Duration::from_secs(3600);
/// How long a result stays on screen (§10.6).
const RESULT_OK: Duration = Duration::from_millis(2500);
const RESULT_FAILED: Duration = Duration::from_secs(4);
/// A notice goes when the window loses the foreground, on Esc, or after this.
const NOTICE_LIMIT: Duration = Duration::from_secs(30);
/// How long to wait for Windows to report the destroyed window.
const DESTROY_WAIT: Duration = Duration::from_secs(5);
/// How long a command waits for the coordinator thread. A fill can take the
/// relay's and UI Automation's limits one after the other.
const COMMAND_WAIT: Duration = Duration::from_secs(60);
/// Sizes the page may report for its menu, in CSS pixels.
const MAX_LAYOUT: f64 = 4096.0;
const MAX_ID_LEN: usize = 128;
/// The app's name in the lock note is cut to this many characters.
const NOTE_NAME_CHARS: usize = 60;

type CmdResult<T> = Result<T, CmdError>;
type Reply<T> = SyncSender<Result<T, Refusal>>;

/// Work for the coordinator thread.
pub enum Msg {
    /// The start of the app, and every change of `appFill` or `shortcut`.
    Settings,
    /// The shortcut. `hwnd` is the foreground window read in the handler.
    Hotkey {
        hwnd: Option<WindowId>,
        pressed: Instant,
    },
    /// The quick search shortcut. `hwnd` only says which monitor to use.
    Search {
        hwnd: Option<WindowId>,
        pressed: Instant,
    },
    /// A data key appeared in the session.
    Unlocked,
    /// A lock (or sleep) revoked the ticket.
    Revoked,
    /// The user closed `main`.
    MainClosed,
    /// The candidate window gained or lost the focus.
    PickerFocus,
    /// The candidate window was destroyed.
    PickerGone,
    Choose {
        label: String,
        ticket: String,
        item_id: String,
        kind: SecretKind,
        reply: Reply<()>,
    },
    Copy {
        label: String,
        ticket: String,
        item_id: String,
        field: CopyField,
        reply: Reply<bool>,
    },
    Cancel {
        label: String,
        ticket: Option<String>,
    },
    /// The size of the menu in the candidate window, in CSS pixels.
    Layout {
        width: f64,
        height: f64,
    },
    /// The user is dragging the candidate window: it stays where they put it.
    Dragged,
    /// The candidate window was resized or its monitor's scale changed.
    PickerRescaled,
    /// Debug builds only: ask the vault for the index and say how it went.
    Probe,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the rest of the app holds. Nothing in here blocks.
pub struct AppFill {
    tx: Sender<Msg>,
    relay: Arc<Relay>,
    /// Created at the first shortcut, dropped when "fill other apps" is
    /// switched off (the UI Automation worker goes with it).
    coordinator: Mutex<Option<Arc<Coordinator>>>,
    /// Why the lock screen is in front, while a ticket waits for the unlock.
    lock_note: Mutex<Option<String>>,
    /// The candidate window's own channel: only "look again", never data.
    picker_events: Mutex<Option<Channel<Value>>>,
    pub picker_gone: Destroyed,
    pub shortcuts: Shortcuts,
    /// The quick search window's key.
    pub search_shortcuts: Shortcuts,
}

fn forbidden() -> CmdError {
    CmdError::new("FORBIDDEN", "not allowed from this window")
}

fn invalid(what: &'static str) -> CmdError {
    CmdError::new("INVALID", what)
}

fn require_picker(label: &str) -> CmdResult<()> {
    if label == PICKER_LABEL {
        Ok(())
    } else {
        Err(forbidden())
    }
}

/// Codes only: a refusal never carries a value.
fn refused(refusal: Refusal) -> CmdError {
    CmdError::new(refusal.reason.code(), refusal.detail.code())
}

fn check_ids(ticket: &str, item_id: &str) -> CmdResult<()> {
    if ticket.len() != 32 || !ticket.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("ticket"));
    }
    if item_id.is_empty() || item_id.len() > MAX_ID_LEN {
        return Err(invalid("itemId"));
    }
    Ok(())
}

impl AppFill {
    pub fn new(page: Arc<dyn Page>) -> (Arc<Self>, Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        let fill = AppFill {
            tx,
            relay: Arc::new(Relay::new(page, Arc::new(OsEntropy))),
            coordinator: Mutex::new(None),
            lock_note: Mutex::new(None),
            picker_events: Mutex::new(None),
            picker_gone: Destroyed::default(),
            shortcuts: Shortcuts::default(),
            search_shortcuts: Shortcuts::default(),
        };
        (Arc::new(fill), rx)
    }

    /// Queues work for the coordinator thread. Never blocks.
    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }

    fn coordinator(&self) -> Option<Arc<Coordinator>> {
        lock(&self.coordinator).clone()
    }

    fn revoke(&self, cause: RevokeCause) {
        if let Some(coordinator) = self.coordinator() {
            // At once, on the caller's thread: a fill that is waiting for the
            // vault must see it before it touches the target.
            coordinator.revoke(cause);
            self.send(Msg::Revoked);
        }
    }

    /// Every path that locks the vault ends here (the page, a forced lock,
    /// the tray, the auto-lock, Windows locking).
    pub fn vault_locked(&self) {
        self.revoke(RevokeCause::Locked);
    }

    /// The PC is going to sleep: the ticket goes, whatever the settings say.
    pub fn sleeping(&self) {
        self.revoke(RevokeCause::Sleep);
    }

    /// The note for a lock screen that is being drawn right now.
    pub fn lock_note(&self) -> Option<String> {
        lock(&self.lock_note).clone()
    }

    /// `appfill_reply`. The same answer whether the reply was taken or not.
    pub fn reply(
        &self,
        label: &str,
        req_id: &str,
        ok: bool,
        data: Option<Value>,
        error: Option<&str>,
    ) -> CmdResult<()> {
        // The relay checks the window again and wipes what it does not take.
        let from_main = label == MAIN_LABEL;
        self.relay.reply(label, req_id, ok, data, error);
        if from_main {
            Ok(())
        } else {
            Err(forbidden())
        }
    }

    /// `appfill_view`: what to draw, or `null` while the target is still
    /// being looked at. `ui` fills in the language and theme of a view that
    /// was made without asking the vault.
    pub fn view(&self, label: &str, ui: impl FnOnce() -> UiPrefs) -> CmdResult<Value> {
        require_picker(label)?;
        let Some(mut view) = self.coordinator().and_then(|c| c.view()) else { return Ok(Value::Null) };
        if view.ui.language.is_empty() || view.ui.theme.is_empty() {
            let known = ui();
            if view.ui.language.is_empty() {
                view.ui.language = known.language;
            }
            if view.ui.theme.is_empty() {
                view.ui.theme = known.theme;
            }
        }
        serde_json::to_value(&view).map_err(|_| CmdError::new("INTERNAL", "could not describe the view"))
    }

    /// `appfill_subscribe`: the window's channel for "look again".
    pub fn subscribe(&self, label: &str, channel: Channel<Value>) -> CmdResult<()> {
        require_picker(label)?;
        *lock(&self.picker_events) = Some(channel);
        Ok(())
    }

    /// `appfill_choose`. Blocks until the fill is over.
    pub fn choose(&self, label: &str, ticket: String, item_id: String, kind: &str) -> CmdResult<()> {
        require_picker(label)?;
        check_ids(&ticket, &item_id)?;
        let kind = match kind {
            "login" => SecretKind::Login,
            "totp" => SecretKind::Totp,
            _ => return Err(invalid("kind")),
        };
        let (reply, answer) = mpsc::sync_channel(1);
        self.send(Msg::Choose { label: label.to_owned(), ticket, item_id, kind, reply });
        answer.recv_timeout(COMMAND_WAIT).map_err(|_| CmdError::new("INTERNAL", "no answer"))?.map_err(refused)
    }

    /// `appfill_copy`. Blocks until the value is on the clipboard.
    pub fn copy(&self, label: &str, ticket: String, item_id: String, field: &str) -> CmdResult<()> {
        require_picker(label)?;
        check_ids(&ticket, &item_id)?;
        let field = match field {
            "password" => CopyField::Password,
            "username" => CopyField::Username,
            "totp" => CopyField::Totp,
            _ => return Err(invalid("field")),
        };
        let (reply, answer) = mpsc::sync_channel(1);
        self.send(Msg::Copy { label: label.to_owned(), ticket, item_id, field, reply });
        match answer.recv_timeout(COMMAND_WAIT).map_err(|_| CmdError::new("INTERNAL", "no answer"))? {
            Ok(true) => Ok(()),
            Ok(false) => Err(CmdError::new("CLIPBOARD", "could not write the clipboard")),
            Err(refusal) => Err(refused(refusal)),
        }
    }

    /// `appfill_cancel`: Esc or the close button. Without a ticket it only
    /// closes the window (a notice or a result has none).
    pub fn cancel(&self, label: &str, ticket: Option<String>) -> CmdResult<()> {
        require_picker(label)?;
        if ticket.as_ref().is_some_and(|t| t.len() > MAX_ID_LEN) {
            return Err(invalid("ticket"));
        }
        self.send(Msg::Cancel { label: label.to_owned(), ticket });
        Ok(())
    }

    /// `appfill_layout`: how big the menu is, so the window can be clipped
    /// to it. Two numbers; no handle, no position.
    pub fn layout(&self, label: &str, width: f64, height: f64) -> CmdResult<()> {
        require_picker(label)?;
        let ok = |n: f64| n.is_finite() && (1.0..=MAX_LAYOUT).contains(&n);
        if !ok(width) || !ok(height) {
            return Err(invalid("size"));
        }
        self.send(Msg::Layout { width, height });
        Ok(())
    }

    /// `appfill_drag`: the user pressed on the window's top or bottom band.
    /// Tells the coordinator first, so it stops placing the window; the
    /// command then starts the move (only while the button is really down).
    pub fn drag(&self, label: &str) -> CmdResult<()> {
        require_picker(label)?;
        self.send(Msg::Dragged);
        Ok(())
    }
}

/// `main`, as the relay sees it.
pub struct MainPage {
    pub app: AppHandle,
}

impl Page for MainPage {
    fn locked(&self) -> bool {
        self.app.state::<AppState>().is_locked()
    }

    fn ready(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        let state = self.app.state::<AppState>();
        if self.app.get_webview_window(MAIN_LABEL).is_none() {
            // Created by its one owner, hidden, and left hidden afterwards.
            let seen = self.app.state::<Arc<MainSeen>>();
            let ticket = seen.ticket();
            state.tell(Op::EnsureHidden(ticket));
            if !seen.wait(ticket, wait) || self.app.get_webview_window(MAIN_LABEL).is_none() {
                return false;
            }
        }
        // The page subscribes once its services are loaded.
        while !state.has_listener() {
            if Instant::now() >= deadline || state.is_locked() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    fn listening(&self) -> bool {
        self.app.state::<AppState>().has_listener()
    }

    fn post(&self, event: Value) -> bool {
        self.app.state::<AppState>().notify(event)
    }
}

/// FileDescription, else ProductName, else the file name (§9.3).
fn app_name(process: &ProcessFacts) -> String {
    let exe = process.exe();
    [&process.version.description, &process.version.product]
        .into_iter()
        .flatten()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or(&exe)
        .to_owned()
}

/// "{app} に入力するには、ロックを解除してください". The name is whatever the
/// app calls itself, so it is cut short; the page shows it as plain text.
/// Without a name (the target was stopped before it was identified, and
/// only copying will be offered) the note just says what unlocking brings.
pub fn lock_note_text(lang: Lang, app: Option<&str>) -> String {
    let name: String = app.unwrap_or("").chars().filter(|c| !c.is_control()).take(NOTE_NAME_CHARS).collect();
    let name = name.trim();
    match (lang, name.is_empty()) {
        (Lang::Ja, false) => format!("{name} に入力するには、ロックを解除してください"),
        (Lang::Ja, true) => "候補を出すには、ロックを解除してください".to_owned(),
        (Lang::En, false) => format!("Unlock Akari to fill {name}"),
        (Lang::En, true) => "Unlock Akari to show the suggestions".to_owned(),
    }
}

/// The lock note while the quick search waits for the unlock.
pub fn search_lock_note_text(lang: Lang) -> String {
    match lang {
        Lang::Ja => "検索するには、ロックを解除してください".to_owned(),
        Lang::En => "Unlock Akari to search".to_owned(),
    }
}

/// The candidate window while it exists.
struct PickerWin {
    window: WebviewWindow,
    hwnd: WindowId,
    /// `picker_shown` was called for it.
    registered: bool,
    /// It has been the foreground window at least once.
    was_foreground: bool,
    anchor: Option<Rect>,
    placement: Placement,
    work: Option<Rect>,
    /// The menu's height in physical pixels, once the page reported it.
    menu_height: Option<i32>,
    /// The menu's size in CSS pixels, as the page last reported it.
    menu_css: Option<(f64, f64)>,
    close_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// The lock screen is in front; a ticket waits for the data key.
    AwaitingUnlock {
        main_was_shown: bool,
    },
}

struct Worker {
    app: AppHandle,
    fill: Arc<AppFill>,
    picker: Option<PickerWin>,
    phase: Phase,
    /// The window that was in front at the last shortcut.
    target: Option<WindowId>,
    /// The window is the quick search: placed high on the monitor of `near`.
    searching: bool,
    /// The window that was in front at the quick search's key (its rectangle).
    near: Option<Rect>,
    /// `appFill` and `quickSearch` as last seen, to notice one going off.
    features: Option<(bool, bool)>,
}

/// Quiet tests read these lines. Codes only, never a title, a name or a value.
fn trace(text: impl FnOnce() -> String) {
    if testenv::quiet() {
        eprintln!("[akari] appfill: {}", text());
    }
}

impl Worker {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    /// The coordinator, created at the first use.
    fn coordinator(&mut self) -> Option<Arc<Coordinator>> {
        let settings = self.state().desktop_settings();
        if !settings.app_fill && !settings.quick_search {
            return None;
        }
        let mut slot = lock(&self.fill.coordinator);
        if slot.is_none() {
            #[cfg(windows)]
            {
                // Starts the UI Automation worker; kept until the feature is switched off.
                let engine = Engine::new(akari_appfill::win::ports());
                *slot = Some(Arc::new(Coordinator::new(engine, self.fill.relay.clone(), Arc::new(OsEntropy))));
            }
        }
        slot.clone()
    }

    fn set_lock_note(&self, text: Option<String>) {
        *lock(&self.fill.lock_note) = text.clone();
        // A page that is already there hears it now; a new one asks when it subscribes.
        self.state().notify(json!({ "type": "lockNote", "text": text }));
    }

    /// Tells the candidate window to ask for its view again.
    fn ping(&self) {
        let mut events = lock(&self.fill.picker_events);
        if events.as_ref().is_some_and(|channel| channel.send(json!({ "type": "view" })).is_err()) {
            *events = None;
        }
    }

    fn settings_changed(&mut self) {
        let settings = self.state().desktop_settings();
        let test = testenv::shortcut_override();
        let wanted = shortcut::wanted(&settings, test.as_ref());
        let wanted_search = shortcut::wanted_search(&settings, test.as_ref()).unwrap_or(None);
        // Not the main thread: the plugin carries the call out there and this waits.
        shortcut::follow_settings(
            &self.fill.shortcuts,
            &self.fill.search_shortcuts,
            &shortcut::Plugin(&self.app),
            &settings,
            test.as_ref(),
        );
        // The id is what Windows passes with WM_HOTKEY; a test posts that message.
        let id = |key: &Option<String>| key.as_deref().and_then(shortcut::parse).map_or(0, |s| s.id());
        trace(|| {
            let error = self.fill.shortcuts.error();
            format!(
                "shortcut registered={} id={} error={}",
                wanted.is_some() && error.is_none(),
                id(&wanted),
                error.unwrap_or("-")
            )
        });
        trace(|| {
            let error = self.fill.search_shortcuts.error();
            format!(
                "search key registered={} id={} error={}",
                wanted_search.is_some() && error.is_none(),
                id(&wanted_search),
                error.unwrap_or("-")
            )
        });
        let now = (settings.app_fill, settings.quick_search);
        let switched_off = self.features.is_some_and(|(fill, search)| (fill && !now.0) || (search && !now.1));
        self.features = Some(now);
        if !now.0 && !now.1 {
            self.stop();
        } else if switched_off {
            // Whatever is open goes, whichever feature it belongs to; the one
            // that is still on starts afresh at its key.
            if let Some(coordinator) = self.fill.coordinator() {
                coordinator.revoke(RevokeCause::Cancelled);
                coordinator.picker_closed();
            }
            self.destroy_window();
            self.end_unlock_wait();
        }
    }

    /// "Fill other apps" was switched off: nothing of it stays.
    fn stop(&mut self) {
        let coordinator = lock(&self.fill.coordinator).take();
        if let Some(coordinator) = coordinator {
            coordinator.revoke(RevokeCause::Cancelled);
            coordinator.picker_closed();
        }
        self.destroy_window();
        self.end_unlock_wait();
    }

    // ---- the candidate window -------------------------------------------

    /// Takes over a window that was just built (still hidden).
    fn adopt(&mut self, window: WebviewWindow) {
        let Some(hwnd) = picker::id(&window) else {
            let _ = window.destroy();
            return;
        };
        let placement = Placement { x: 0, y: 0, above: false };
        self.picker = Some(PickerWin {
            window,
            hwnd,
            registered: false,
            was_foreground: false,
            anchor: None,
            placement,
            work: None,
            menu_height: None,
            menu_css: None,
            close_at: None,
        });
    }

    /// Places the window (creating it if the `early` hook did not) and puts
    /// it on screen, in front.
    fn open_picker(&mut self, anchor: Option<Rect>) -> bool {
        if self.picker.is_none() {
            // A window left behind by a call that panicked while its helper
            // was still building is taken over rather than tripped on.
            let window = match self.app.get_webview_window(PICKER_LABEL) {
                Some(stray) => stray,
                None => match picker::build(&self.app) {
                    Ok(window) => window,
                    Err(_) => return false,
                },
            };
            self.adopt(window);
        }
        self.place(anchor);
        self.picker.as_ref().is_some_and(|p| picker::show(&p.window))
    }

    fn place(&mut self, anchor: Option<Rect>) {
        let fallback = self.target.and_then(picker::window_rect);
        let Some(p) = self.picker.as_mut() else { return };
        let near = match (self.searching, self.near) {
            // The middle of the window in front: a maximized one starts off its monitor.
            (true, Some(r)) => (r.left + (r.right - r.left) / 2, r.top + (r.bottom - r.top) / 2),
            (true, None) => picker::cursor().unwrap_or((0, 0)),
            (false, _) => anchor.or(fallback).map_or((0, 0), |r| (r.left, r.top)),
        };
        let Some(work) = picker::work_area(near.0, near.1) else { return };
        let Ok(size) = p.window.outer_size() else { return };
        let (width, height) = (size.width as i32, size.height as i32);
        let menu_height = p.menu_height.unwrap_or_else(|| picker::menu_max_height(height));
        p.placement = if self.searching {
            picker::place_search(work, width, menu_height)
        } else {
            picker::place(anchor, fallback, work, width, menu_height)
        };
        p.anchor = anchor;
        p.work = Some(work);
        picker::move_to(&p.window, p.placement.x, p.placement.y);
    }

    /// The page measured its menu: clip the window to it, and if the menu
    /// sits above the field, move it down to end right above the field.
    fn layout(&mut self, width: f64, height: f64) {
        let Some(p) = self.picker.as_mut() else { return };
        p.menu_css = Some((width, height));
        let scale = p.window.scale_factor().unwrap_or(1.0);
        let (width, height) = picker::clip_size((width, height), scale);
        picker::clip(&p.window, width, height);
        p.menu_height = Some(height);
        if let (true, Some(anchor), Some(work)) = (p.placement.above, p.anchor, p.work) {
            p.placement.y = picker::above_y(anchor, work, height);
            picker::move_to(&p.window, p.placement.x, p.placement.y);
        }
    }

    /// The window was resized or moved to a monitor with another scale: the
    /// menu has the same CSS size (so the page reports nothing), but the
    /// region is in physical pixels and must follow the new scale. Done as if
    /// the page had reported the same size again (a window placed above the
    /// field, and not dragged, keeps ending right above it).
    fn rescaled(&mut self) {
        if let Some((width, height)) = self.picker.as_ref().and_then(|p| p.menu_css) {
            self.layout(width, height);
        }
    }

    /// The user moved the window: a later size change of the menu no longer
    /// moves it back above the field.
    fn dragged(&mut self) {
        if let Some(p) = self.picker.as_mut() {
            p.placement.above = false;
        }
    }

    /// Destroys the window and waits until it is gone, so the next one can
    /// be created under the same label. Does not touch the ticket.
    fn destroy_window(&mut self) {
        let Some(p) = self.picker.take() else { return };
        *lock(&self.fill.picker_events) = None;
        let before = self.fill.picker_gone.count();
        if p.window.destroy().is_ok() {
            self.fill.picker_gone.wait_past(before, DESTROY_WAIT);
        }
    }

    /// The window goes and whatever ticket it served ends.
    fn close_picker(&mut self) {
        self.destroy_window();
        if let Some(coordinator) = self.fill.coordinator() {
            coordinator.picker_closed();
        }
    }

    /// A view is ready: the window (created by now, or created here) is
    /// placed, shown in front, and only then registered with the coordinator.
    fn present(&mut self, coordinator: &Coordinator, kind: ViewKind, pressed: Option<Instant>) {
        let on_screen = self.open_picker(coordinator.anchor());
        let Some(p) = self.picker.as_mut().filter(|_| on_screen) else {
            // No window, no choice: the ticket must not stay behind.
            coordinator.revoke(RevokeCause::Cancelled);
            self.close_picker();
            return;
        };
        coordinator.picker_shown(p.hwnd);
        p.registered = true;
        p.close_at = (kind == ViewKind::Info).then(|| Instant::now() + NOTICE_LIMIT);
        trace(|| {
            let view = coordinator.view();
            let reason = view.as_ref().and_then(|v| v.reason).map_or("-", |r| r.code());
            let detail = view.as_ref().and_then(|v| v.detail).map_or("-", |d| d.code());
            let after = pressed.map_or(0, |at| at.elapsed().as_millis());
            format!("picker shown kind={kind:?} reason={reason} detail={detail} after_ms={after}")
        });
        self.ping();
    }

    // ---- the flow ---------------------------------------------------------

    fn hotkey(&mut self, hwnd: Option<WindowId>, pressed: Instant) {
        if !self.state().desktop_settings().app_fill {
            return;
        }
        let Some(coordinator) = self.coordinator() else { return };
        // A notice or a result that is still up makes room for the new press.
        // A live list stays (the quick search's too): the coordinator ignores
        // the press (§2.4).
        let live =
            matches!(coordinator.view().map(|v| v.kind), Some(ViewKind::Fill | ViewKind::Copy | ViewKind::Search));
        if self.picker.is_some() && !live {
            self.close_picker();
        }
        self.target = hwnd;
        self.searching = false;
        self.near = None;
        let locked = self.state().is_locked();
        let mut name = None;
        let mut building = None;
        let outcome = coordinator.hotkey(hwnd, &mut |_window, process| {
            name = Some(app_name(process));
            // The slow part, creating the window and its WebView, starts now
            // and runs beside the look at the target (finding T-2). Hidden:
            // UI Automation is about to read the system-wide focus, which
            // must still be the target's field, so nothing may be shown in
            // front before `hotkey` returns. Not when the lock screen is what
            // will be shown.
            if !locked && self.picker.is_none() {
                let app = self.app.clone();
                building = std::thread::Builder::new()
                    .name("akari-picker-build".into())
                    .spawn(move || picker::build(&app))
                    .ok();
            }
        });
        // The helper only builds; from here on this thread owns the window again.
        if let Some(Ok(Ok(window))) = building.map(|helper| helper.join()) {
            self.adopt(window);
        }
        match outcome {
            HotkeyOutcome::Ignored => trace(|| "shortcut ignored".to_owned()),
            HotkeyOutcome::Show(view) => {
                self.end_unlock_wait();
                self.present(&coordinator, view.kind, Some(pressed));
            }
            HotkeyOutcome::NeedsUnlock => {
                let note = lock_note_text(self.state().lang(), name.as_deref());
                self.needs_unlock(note);
            }
        }
    }

    /// The lock screen comes to the front with `note`; the ticket waits.
    fn needs_unlock(&mut self, note: String) {
        // A window that was built ahead goes, unseen; the ticket stays.
        self.destroy_window();
        let main_was_shown = match self.phase {
            Phase::AwaitingUnlock { main_was_shown } => main_was_shown,
            Phase::Idle => self.app.state::<Arc<MainSeen>>().shown(),
        };
        self.phase = Phase::AwaitingUnlock { main_was_shown };
        self.set_lock_note(Some(note));
        self.state().tell(Op::Open);
        trace(|| "needs unlock".to_owned());
    }

    /// The quick search key. The same key again closes the search; a fill
    /// list that is up stays.
    fn search(&mut self, hwnd: Option<WindowId>, pressed: Instant) {
        if !self.state().desktop_settings().quick_search {
            return;
        }
        let Some(coordinator) = self.coordinator() else { return };
        if self.picker.is_some() {
            match coordinator.view().map(|v| v.kind) {
                Some(ViewKind::Search) => {
                    trace(|| "search closed by its key".to_owned());
                    return self.close_picker();
                }
                Some(ViewKind::Fill | ViewKind::Copy) => return trace(|| "search ignored".to_owned()),
                _ => self.close_picker(),
            }
        }
        self.target = None;
        self.searching = true;
        self.near = hwnd.and_then(picker::window_rect);
        // The window is built beside the question to the vault. Hidden and
        // without the focus, like the fill's: nothing is shown before the view.
        let building = (!self.state().is_locked() && self.picker.is_none())
            .then(|| {
                let app = self.app.clone();
                std::thread::Builder::new().name("akari-picker-build".into()).spawn(move || picker::build(&app)).ok()
            })
            .flatten();
        let outcome = coordinator.search();
        if let Some(Ok(Ok(window))) = building.map(|helper| helper.join()) {
            self.adopt(window);
        }
        match outcome {
            HotkeyOutcome::Ignored => trace(|| "search ignored".to_owned()),
            HotkeyOutcome::Show(view) => {
                self.end_unlock_wait();
                self.present(&coordinator, view.kind, Some(pressed));
            }
            HotkeyOutcome::NeedsUnlock => {
                let note = search_lock_note_text(self.state().lang());
                self.needs_unlock(note);
            }
        }
    }

    fn end_unlock_wait(&mut self) {
        if self.phase != Phase::Idle {
            self.phase = Phase::Idle;
            self.set_lock_note(None);
        }
    }

    fn unlocked(&mut self) {
        let Phase::AwaitingUnlock { main_was_shown } = self.phase else { return };
        let Some(coordinator) = self.fill.coordinator() else { return self.end_unlock_wait() };
        match coordinator.unlocked() {
            // The page is not open yet after all: keep waiting.
            HotkeyOutcome::NeedsUnlock => {}
            HotkeyOutcome::Ignored => self.end_unlock_wait(),
            HotkeyOutcome::Show(view) => {
                self.end_unlock_wait();
                // The candidate window first, while this app is in front;
                // only then `main` goes back where it was (finding T-3).
                self.present(&coordinator, view.kind, None);
                if !main_was_shown {
                    self.state().tell(Op::Hide);
                }
            }
        }
    }

    /// A lock path revoked the ticket (already done, on that path's thread).
    fn revoked(&mut self) {
        if self.picker.is_some() {
            self.close_picker();
        }
        self.end_unlock_wait();
    }

    fn main_closed(&mut self) {
        if self.phase == Phase::Idle {
            return;
        }
        // Closing the lock screen is "no": the waiting ticket ends.
        if let Some(coordinator) = self.fill.coordinator() {
            coordinator.picker_closed();
        }
        self.end_unlock_wait();
    }

    /// A focus event, or the timer: has the window lost the foreground?
    fn focus_check(&mut self) {
        let Some(coordinator) = self.fill.coordinator() else { return };
        let Some(p) = self.picker.as_mut().filter(|p| p.registered) else { return };
        let foreground = picker::foreground() == Some(p.hwnd);
        if !p.was_foreground {
            if !foreground {
                return;
            }
            p.was_foreground = true;
        }
        let ticket_alive = coordinator.picker_focus_changed();
        let close = match coordinator.view().map(|v| v.kind) {
            Some(ViewKind::Fill | ViewKind::Copy | ViewKind::Search) => !ticket_alive,
            // No ticket to lose: a notice goes when the user turns away.
            Some(ViewKind::Info) => !foreground,
            // The target is in front on purpose; the timer closes it.
            Some(ViewKind::Result) => false,
            None => true,
        };
        if close {
            trace(|| "picker closed: lost the foreground".to_owned());
            self.close_picker();
        }
    }

    fn picker_gone(&mut self) {
        // Only if it is really gone, and not by this thread's own doing.
        if self.picker.is_some() && self.app.get_webview_window(PICKER_LABEL).is_none() {
            self.picker = None;
            *lock(&self.fill.picker_events) = None;
            if let Some(coordinator) = self.fill.coordinator() {
                coordinator.picker_closed();
            }
        }
    }

    fn choose(&mut self, label: &str, ticket: &str, item_id: &str, kind: SecretKind) -> Result<(), Refusal> {
        let coordinator = self.fill.coordinator().ok_or(Refusal::bare(akari_appfill::Reason::InvalidTicket))?;
        let chosen = coordinator.choose(ticket, item_id, kind, LINK_THIS_APP, label)?;
        let ok = matches!(&chosen.outcome, FillOutcome::Done(report) if report.succeeded());
        trace(|| {
            format!("fill done result={:?} reason={}", chosen.view.result, chosen.view.reason.map_or("-", |r| r.code()))
        });
        if let Some(p) = self.picker.as_mut() {
            p.close_at = Some(Instant::now() + if ok { RESULT_OK } else { RESULT_FAILED });
        }
        self.ping();
        Ok(())
    }

    fn copy(&mut self, label: &str, ticket: &str, item_id: &str, field: CopyField) -> Result<bool, Refusal> {
        let coordinator = self.fill.coordinator().ok_or(Refusal::bare(akari_appfill::Reason::InvalidTicket))?;
        let value = coordinator.copy(ticket, item_id, field, LINK_THIS_APP, label)?;
        // History and cloud exclusion plus the timed clear, like Akari's own copy.
        Ok(self.state().copy_secret(value.expose()))
    }

    fn cancel(&mut self, label: &str, ticket: Option<&str>) {
        if let (Some(coordinator), Some(ticket)) = (self.fill.coordinator(), ticket) {
            let _ = coordinator.cancel(ticket, label);
        }
        self.close_picker();
    }

    fn probe(&self) {
        if cfg!(debug_assertions) {
            use akari_appfill::VaultRelay;
            let line = match self.fill.relay.index() {
                Ok(index) => {
                    format!("ok locked={} items={} language={}", index.locked, index.items.len(), index.ui.language)
                }
                Err(e) => format!("error {e:?}"),
            };
            eprintln!("[akari] appfill relay: index {line}");
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Settings => self.settings_changed(),
            Msg::Hotkey { hwnd, pressed } => self.hotkey(hwnd, pressed),
            Msg::Search { hwnd, pressed } => self.search(hwnd, pressed),
            Msg::Unlocked => self.unlocked(),
            Msg::Revoked => self.revoked(),
            Msg::MainClosed => self.main_closed(),
            Msg::PickerFocus => self.focus_check(),
            Msg::PickerGone => self.picker_gone(),
            Msg::Choose { label, ticket, item_id, kind, reply } => {
                let _ = reply.send(self.choose(&label, &ticket, &item_id, kind));
            }
            Msg::Copy { label, ticket, item_id, field, reply } => {
                let _ = reply.send(self.copy(&label, &ticket, &item_id, field));
            }
            Msg::Cancel { label, ticket } => self.cancel(&label, ticket.as_deref()),
            Msg::Layout { width, height } => self.layout(width, height),
            Msg::Dragged => self.dragged(),
            Msg::PickerRescaled => self.rescaled(),
            Msg::Probe => self.probe(),
        }
    }

    /// The clock: expiry, the foreground, and windows whose time is up.
    fn tick(&mut self) {
        let Some(coordinator) = self.fill.coordinator() else { return };
        if coordinator.tick().is_some() {
            if self.phase != Phase::Idle {
                // Nobody unlocked in time: nothing happens (§2.3).
                coordinator.picker_closed();
                self.end_unlock_wait();
            } else if let Some(p) = self.picker.as_mut() {
                p.close_at = Some(Instant::now() + RESULT_FAILED);
                self.ping();
            }
        }
        self.focus_check();
        if self.picker.as_ref().is_some_and(|p| p.close_at.is_some_and(|at| Instant::now() >= at)) {
            self.close_picker();
        }
    }

    /// After a panic: no ticket, no window, no lock note, and on we go.
    fn recover(&mut self) {
        if let Some(coordinator) = self.fill.coordinator() {
            coordinator.revoke(RevokeCause::Cancelled);
            coordinator.picker_closed();
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            self.destroy_window();
            self.end_unlock_wait();
        }));
        self.picker = None;
        self.phase = Phase::Idle;
    }

    fn run(mut self, queue: Receiver<Msg>) {
        loop {
            let busy = self.picker.is_some() || self.phase != Phase::Idle;
            let msg = match queue.recv_timeout(if busy { TICK } else { IDLE }) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                if let Some(msg) = msg {
                    self.handle(msg);
                }
                self.tick();
            }));
            if outcome.is_err() {
                self.recover();
            }
        }
    }
}

/// Starts the coordinator thread.
pub fn spawn(app: AppHandle, fill: Arc<AppFill>, queue: Receiver<Msg>) -> std::io::Result<()> {
    std::thread::Builder::new().name("akari-appfill".into()).spawn(move || {
        Worker {
            app,
            fill,
            picker: None,
            phase: Phase::Idle,
            target: None,
            searching: false,
            near: None,
            features: None,
        }
        .run(queue);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::ipc::InvokeResponseBody;

    /// A page nobody is behind.
    struct NoPage;

    impl Page for NoPage {
        fn locked(&self) -> bool {
            true
        }
        fn ready(&self, _wait: Duration) -> bool {
            false
        }
        fn listening(&self) -> bool {
            false
        }
        fn post(&self, _event: Value) -> bool {
            false
        }
    }

    const TICKET: &str = "0123456789abcdef0123456789abcdef";

    fn fill() -> (Arc<AppFill>, Receiver<Msg>) {
        AppFill::new(Arc::new(NoPage))
    }

    fn channel() -> Channel<Value> {
        Channel::new(|_: InvokeResponseBody| Ok(()))
    }

    #[test]
    fn every_picker_command_refuses_another_window_before_doing_anything() {
        let (fill, queue) = fill();
        for label in ["main", "appfill", "Picker", "picker2", ""] {
            let code = |r: CmdResult<()>| r.unwrap_err().code;
            assert_eq!(fill.view(label, UiPrefs::default).unwrap_err().code, "FORBIDDEN", "{label}");
            assert_eq!(code(fill.subscribe(label, channel())), "FORBIDDEN", "{label}");
            assert_eq!(code(fill.choose(label, TICKET.into(), "a".into(), "login")), "FORBIDDEN", "{label}");
            assert_eq!(code(fill.copy(label, TICKET.into(), "a".into(), "password")), "FORBIDDEN", "{label}");
            assert_eq!(code(fill.cancel(label, Some(TICKET.into()))), "FORBIDDEN", "{label}");
            assert_eq!(code(fill.layout(label, 300.0, 200.0)), "FORBIDDEN", "{label}");
            assert_eq!(code(fill.drag(label)), "FORBIDDEN", "{label}");
        }
        assert!(queue.try_recv().is_err(), "nothing reached the coordinator thread");
        assert!(lock(&fill.picker_events).is_none(), "and nobody else's channel was taken");
    }

    #[test]
    fn the_reply_command_is_for_main_only() {
        let (fill, _queue) = fill();
        for label in ["picker", "appfill", ""] {
            let refused =
                fill.reply(label, TICKET, true, Some(json!({ "password": "secret-test" })), None).unwrap_err();
            assert_eq!(refused.code, "FORBIDDEN", "{label}");
            assert!(!refused.message.contains("secret-test"));
        }
        // From main: accepted as a call, even though no request is open.
        assert_eq!(fill.reply("main", TICKET, true, Some(json!({})), None), Ok(()));
    }

    #[test]
    fn the_picker_window_gets_through_and_bad_arguments_do_not() {
        let (fill, queue) = fill();
        assert_eq!(fill.view(PICKER_LABEL, UiPrefs::default), Ok(Value::Null), "nothing to show yet");
        assert_eq!(fill.subscribe(PICKER_LABEL, channel()), Ok(()));
        assert_eq!(fill.cancel(PICKER_LABEL, None), Ok(()));
        assert!(matches!(queue.try_recv(), Ok(Msg::Cancel { ticket: None, .. })));
        assert_eq!(fill.layout(PICKER_LABEL, 320.5, 180.0), Ok(()));
        assert!(matches!(queue.try_recv(), Ok(Msg::Layout { .. })));
        assert_eq!(fill.drag(PICKER_LABEL), Ok(()));
        assert!(matches!(queue.try_recv(), Ok(Msg::Dragged)));

        let invalid = |r: CmdResult<()>| assert_eq!(r.unwrap_err().code, "INVALID");
        for size in [(0.0, 10.0), (10.0, -1.0), (f64::NAN, 10.0), (f64::INFINITY, 10.0), (10.0, 99999.0)] {
            invalid(fill.layout(PICKER_LABEL, size.0, size.1));
        }
        invalid(fill.choose(PICKER_LABEL, "short".into(), "a".into(), "login"));
        invalid(fill.choose(PICKER_LABEL, "z".repeat(32), "a".into(), "login"));
        invalid(fill.choose(PICKER_LABEL, TICKET.into(), String::new(), "login"));
        invalid(fill.choose(PICKER_LABEL, TICKET.into(), "a".repeat(129), "login"));
        invalid(fill.choose(PICKER_LABEL, TICKET.into(), "a".into(), "password"));
        invalid(fill.copy(PICKER_LABEL, TICKET.into(), "a".into(), "note"));
        invalid(fill.cancel(PICKER_LABEL, Some("x".repeat(200))));
        assert!(queue.try_recv().is_err(), "nothing that was refused was queued");
    }

    #[test]
    fn a_refusal_becomes_codes_only() {
        let e = refused(Refusal::new(akari_appfill::Reason::TooEarly, akari_appfill::Detail::VisibleTooShort));
        assert_eq!((e.code, e.message.as_str()), ("TOO_EARLY", "VISIBLE_TOO_SHORT"));
    }

    #[test]
    fn locking_without_a_coordinator_is_harmless() {
        let (fill, queue) = fill();
        fill.vault_locked();
        fill.sleeping();
        assert!(queue.try_recv().is_err());
        assert_eq!(fill.lock_note(), None);
    }

    #[test]
    fn the_lock_note_names_the_app_in_plain_text() {
        assert_eq!(lock_note_text(Lang::Ja, Some("メモ帳")), "メモ帳 に入力するには、ロックを解除してください");
        assert_eq!(lock_note_text(Lang::En, Some("Notepad")), "Unlock Akari to fill Notepad");
        assert_eq!(lock_note_text(Lang::Ja, None), "候補を出すには、ロックを解除してください");
        assert_eq!(lock_note_text(Lang::En, Some("  ")), "Unlock Akari to show the suggestions");
        // The name is the app's own claim: cut, and no control characters.
        let long = lock_note_text(Lang::En, Some(&"x".repeat(500)));
        assert_eq!(long.chars().count(), "Unlock Akari to fill ".chars().count() + NOTE_NAME_CHARS);
        assert_eq!(lock_note_text(Lang::En, Some("A\u{0}B\nC")), "Unlock Akari to fill ABC");
        assert_eq!(search_lock_note_text(Lang::Ja), "検索するには、ロックを解除してください");
        assert_eq!(search_lock_note_text(Lang::En), "Unlock Akari to search");
    }
}
