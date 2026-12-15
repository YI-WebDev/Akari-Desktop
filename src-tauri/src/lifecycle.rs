//! The one owner of the `main` window (docs/ARCHITECTURE.md §2.4, §4.4, §8).
//!
//! Every create / show / hide / destroy of `main` happens on one worker
//! thread, fed by a queue, so a create and a destroy can never interleave
//! (finding A-4). The tray, the close button, a second launch, the commands
//! and the timers only queue an [`Op`]; none of them touches the window.
//! Building a window from the worker is safe: it is neither a sync command
//! nor an event handler (§2.4).
//!
//! Rules the worker keeps:
//! - Locked and hidden: `main` is destroyed, so no WebView is left (§8.7).
//!   "Locked" is [`AppState::is_locked`]: no key in the session and no `keep.bin`.
//! - Before Rust destroys a page it finishes the lock itself and shuts the
//!   page out, so nothing the page still had in flight can be lost or undo
//!   the lock (finding A-2).
//! - A lock the page did not confirm within two seconds ends with `main`
//!   destroyed, and created again if it was on screen so the lock screen
//!   shows (finding N-7). A page that does not answer is not trusted.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::commands::{AppState, LockGeneration, PageLock, MAIN_LABEL};
use crate::lang::Problem;
use crate::startup;
use crate::tray::{self, Tray};
use crate::window::{self, Show};

/// How long the page gets to confirm a lock before Rust locks by itself.
pub const LOCK_CONFIRM_WAIT: Duration = Duration::from_secs(2);
/// How often the worker looks whether the page has locked.
const LOCK_POLL: Duration = Duration::from_millis(25);
/// How long saving the window state may hold up hiding, destroying or quitting.
const SAVE_STATE_WAIT: Duration = Duration::from_millis(500);
/// How long to wait for Windows to report a destroyed window.
const DESTROY_WAIT: Duration = Duration::from_secs(5);

/// What happens to a hidden `main` while the vault is unlocked (§8.7).
///
/// `true` is "U1": the hidden WebView stays, so opening again is instant.
/// "U2" (destroy it after some minutes; the key stays in Rust and the next
/// page resumes without the password) would be added here, in
/// [`destroy_when_hidden`], once the memory use has been measured.
const KEEP_HIDDEN_WHILE_UNLOCKED: bool = true;

/// Whether a hidden `main` is destroyed, given the vault's state.
pub fn destroy_when_hidden(locked: bool) -> bool {
    locked || !KEEP_HIDDEN_WHILE_UNLOCKED
}

/// What a lock forced by Rust does to the window that was there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterForcedLock {
    /// No window: nothing to do.
    Nothing,
    /// A hidden window: destroy it.
    Destroy,
    /// A window on screen: destroy it and create a new one, unfocused, so
    /// the lock screen shows.
    Replace,
}

pub fn after_forced_lock(main_exists: bool, shown: bool) -> AfterForcedLock {
    match (main_exists, shown) {
        (false, _) => AfterForcedLock::Nothing,
        (true, false) => AfterForcedLock::Destroy,
        (true, true) => AfterForcedLock::Replace,
    }
}

/// Work for the lifecycle worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Tray "Open", a left click on the tray icon, a second launch, the start:
    /// show `main` in front, creating it if there is none.
    Open,
    /// The window's close button: hide instead of closing (§8.2).
    Hide,
    /// Tray "Lock".
    Lock,
    /// The auto-lock alarm was sent to the page at `sent`; see that it locks.
    AwaitPageLock { generation: LockGeneration, sent: Instant },
    /// Rust has locked and shut the page out ([`AppState::force_lock_blocking`]):
    /// replace the window.
    ForcedLock,
    /// The session key or `keep.bin` changed.
    Changed,
    /// `akari.settings` was written (the tray's language may have changed).
    Settings,
    /// Tray "Quit" (§8.3).
    Quit,
    /// Debug builds only (`--akari-test=peek`): create `main` without showing it.
    Peek,
    /// Filling another app needs the vault and there is no `main`: create it
    /// hidden and leave it hidden (docs/APP-FILL.md §9.7). The number is
    /// reported back through [`MainSeen::wait`] when the worker is done.
    EnsureHidden(u64),
}

/// What other threads may know about `main` without touching it: whether it
/// is on screen, and which [`Op::EnsureHidden`] requests the worker has done.
#[derive(Default)]
pub struct MainSeen {
    shown: AtomicBool,
    next: AtomicU64,
    done: Mutex<u64>,
    changed: Condvar,
}

impl MainSeen {
    /// `main` exists and is on screen (as far as the worker knows).
    pub fn shown(&self) -> bool {
        self.shown.load(Ordering::SeqCst)
    }

    /// A number for an [`Op::EnsureHidden`]. They only go up.
    pub fn ticket(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn finished(&self, ticket: u64) {
        let mut done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        *done = (*done).max(ticket);
        self.changed.notify_all();
    }

    /// Waits until the worker has dealt with `ticket`. Returns whether it did.
    pub fn wait(&self, ticket: u64, wait: Duration) -> bool {
        let guard = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) =
            self.changed.wait_timeout_while(guard, wait, |n| *n < ticket).unwrap_or_else(PoisonError::into_inner);
        *guard >= ticket
    }
}

/// Counts destroyed `main` windows, so the worker can wait for Windows to
/// finish destroying one before it creates the next.
#[derive(Default)]
pub struct Destroyed {
    count: Mutex<u64>,
    changed: Condvar,
}

impl Destroyed {
    /// Called from the run loop when `main` was destroyed.
    pub fn note(&self) {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.changed.notify_all();
    }

    pub(crate) fn count(&self) -> u64 {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until the count is past `before`. Returns whether it got there.
    pub(crate) fn wait_past(&self, before: u64, wait: Duration) -> bool {
        let guard = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) =
            self.changed.wait_timeout_while(guard, wait, |n| *n <= before).unwrap_or_else(PoisonError::into_inner);
        *guard > before
    }
}

struct Worker {
    app: AppHandle,
    destroyed: Arc<Destroyed>,
    seen: Arc<MainSeen>,
    /// Whether `main` is on screen (a minimized window counts as on screen).
    /// Tracked here instead of asked from the window: in the E2E quiet mode
    /// the window is shown behind Tauri's back.
    shown: bool,
    quitting: bool,
    /// A native message box is open (shown from its own thread, so the
    /// worker can go on locking while the user reads it).
    dialog_open: Arc<AtomicBool>,
}

impl Worker {
    fn state(&self) -> tauri::State<'_, AppState> {
        self.app.state::<AppState>()
    }

    fn main(&self) -> Option<WebviewWindow> {
        self.app.get_webview_window(MAIN_LABEL)
    }

    fn handle(&mut self, op: Op) {
        if self.quitting {
            return;
        }
        match op {
            Op::Open => self.open(Show::Focused),
            Op::Peek => self.open(Show::Hidden),
            Op::Hide => self.hide(),
            Op::Lock => self.lock(),
            Op::AwaitPageLock { generation, sent } => self.await_page_lock(generation, sent + LOCK_CONFIRM_WAIT),
            Op::ForcedLock => self.replace_after_forced_lock(),
            Op::Changed => self.settle(),
            Op::Settings => {
                if let Some(tray) = self.app.try_state::<Tray>() {
                    tray.set_language(self.state().lang());
                }
            }
            Op::EnsureHidden(ticket) => {
                if self.main().is_none() {
                    self.create(Show::Hidden);
                }
                self.seen.finished(ticket);
            }
            // The app is on its way out: nothing more to do, the tray goes with it.
            Op::Quit => return self.quit(),
        }
        self.seen.shown.store(self.shown && self.main().is_some(), Ordering::SeqCst);
        self.refresh_tray();
    }

    fn refresh_tray(&self) {
        if let Some(tray) = self.app.try_state::<Tray>() {
            let state = self.state();
            tray.set_lock_enabled(tray::lock_enabled(
                state.has_session_key(),
                state.has_keep_file(),
                state.passwordless(),
            ));
        }
    }

    /// Shows a message box without holding up the worker. One at a time.
    fn say(&self, problem: Option<Problem>) {
        if self.dialog_open.swap(true, Ordering::SeqCst) {
            return;
        }
        let lang = self.state().lang();
        let open = Arc::clone(&self.dialog_open);
        let spawned = std::thread::Builder::new().name("akari-dialog".into()).spawn(move || {
            match problem {
                Some(problem) => startup::report(lang, problem),
                None => startup::report_webview2_missing(lang),
            }
            open.store(false, Ordering::SeqCst);
        });
        if spawned.is_err() {
            self.dialog_open.store(false, Ordering::SeqCst);
        }
    }

    fn open(&mut self, show: Show) {
        match self.main() {
            Some(main) => {
                // A window that exists is only ever shown because the user asked: in front.
                if show != Show::Hidden {
                    let _ = window::show(&main);
                    self.shown = true;
                }
            }
            None => self.create(show),
        }
    }

    fn create(&mut self, show: Show) {
        // The runtime can be uninstalled while Akari sits in the tray (§9-3).
        if !startup::webview2_present() {
            self.say(None);
            return;
        }
        match window::build_main(&self.app, show) {
            Ok(_) => self.shown = show != Show::Hidden,
            Err(_) => self.say(Some(Problem::Window)),
        }
    }

    /// Destroys `main` (not `close()`, which would only ask and come back as
    /// a close request) and waits until it is really gone.
    fn destroy(&mut self) {
        let Some(main) = self.main() else { return };
        window::save_window_state(&self.app, SAVE_STATE_WAIT);
        self.state().drop_listener();
        let before = self.destroyed.count();
        if main.destroy().is_ok() && self.destroyed.wait_past(before, DESTROY_WAIT) {
            self.shown = false;
        } else {
            // Should not happen. Out of sight at least; `main()` stays Some,
            // so nothing tries to create a second window.
            let _ = window::hide(&main);
            self.shown = false;
        }
    }

    fn hide(&mut self) {
        let Some(main) = self.main() else { return };
        window::save_window_state(&self.app, SAVE_STATE_WAIT);
        let _ = window::hide(&main);
        self.shown = false;
        self.settle();
    }

    /// The vault's state or the window's visibility changed: apply
    /// "locked and hidden means no WebView".
    fn settle(&mut self) {
        let app = self.app.clone();
        let state = app.state::<AppState>();
        if self.main().is_none() || self.shown {
            if state.is_locked() {
                // Locking clears our own clipboard value, whoever locked (§11.2).
                state.clear_clipboard_now();
            }
            return;
        }
        let locked = state.block_page_if_locked();
        if locked {
            // The page may still be sending its keep_remove and alarm_clear:
            // do them here, then nothing is lost with the page (A-2).
            state.force_lock();
        }
        if destroy_when_hidden(locked) {
            self.destroy();
        }
        if locked && self.main().is_none() {
            state.unblock_page();
        }
    }

    /// Waits until `deadline` for the page to remove the session key.
    fn wait_for_page_lock(&self, generation: LockGeneration, deadline: Instant) -> PageLock {
        loop {
            match self.state().settle_page_lock(generation) {
                PageLock::Pending if Instant::now() < deadline => std::thread::sleep(LOCK_POLL),
                outcome => return outcome,
            }
        }
    }

    fn await_page_lock(&mut self, generation: LockGeneration, deadline: Instant) {
        match self.wait_for_page_lock(generation, deadline) {
            PageLock::Done => self.settle(),
            PageLock::UnlockedAgain => {}
            PageLock::Pending => self.force_lock(),
        }
    }

    /// Tray "Lock": through the page if one is listening and holds the key,
    /// otherwise (or if it does not confirm in time) in Rust.
    fn lock(&mut self) {
        let app = self.app.clone();
        let state = app.state::<AppState>();
        // Without a master password the page would open the vault again at once.
        if state.is_locked() || state.passwordless() {
            return;
        }
        let generation = state.lock_generation();
        if self.main().is_some() && state.has_session_key() && state.notify(json!({ "type": "lock" })) {
            return self.await_page_lock(generation, Instant::now() + LOCK_CONFIRM_WAIT);
        }
        self.force_lock();
    }

    fn force_lock(&mut self) {
        self.state().force_lock_blocking();
        self.replace_after_forced_lock();
    }

    /// Rust locked without the page: the page goes, and comes back as a
    /// fresh lock screen if it was on screen.
    fn replace_after_forced_lock(&mut self) {
        let app = self.app.clone();
        let state = app.state::<AppState>();
        if !state.page_is_blocked() {
            // Another forced lock was queued twice and is already dealt with.
            return;
        }
        let action = after_forced_lock(self.main().is_some(), self.shown);
        if action != AfterForcedLock::Nothing {
            self.destroy();
        }
        if self.main().is_some() {
            // The old page could not be removed: stay shut rather than trust it.
            return;
        }
        state.unblock_page();
        if action == AfterForcedLock::Replace {
            self.create(Show::Unfocused);
        }
    }

    /// Tray "Quit" (§8.3). At most about three seconds: two for the page,
    /// half of one each for the clipboard and the window state.
    fn quit(&mut self) {
        self.quitting = true;
        let app = self.app.clone();
        let state = app.state::<AppState>();
        if state.never_lock() {
            // "Never lock": the key leaves memory, keep.bin stays, like the
            // extension's kept key survives closing the browser.
            state.wipe_on_exit();
        } else {
            let generation = state.lock_generation();
            if self.main().is_some() && state.has_session_key() && state.notify(json!({ "type": "lock" })) {
                let _ = self.wait_for_page_lock(generation, Instant::now() + LOCK_CONFIRM_WAIT);
            }
            // Whatever the page did: locked for good, and nothing comes back.
            state.force_lock_blocking();
        }
        window::save_window_state(&self.app, SAVE_STATE_WAIT);
        self.app.exit(0);
    }
}

/// Starts the worker thread and returns its queue.
pub fn spawn(app: AppHandle, destroyed: Arc<Destroyed>, seen: Arc<MainSeen>) -> std::io::Result<Sender<Op>> {
    let (tx, rx): (Sender<Op>, Receiver<Op>) = mpsc::channel();
    std::thread::Builder::new().name("akari-lifecycle".into()).spawn(move || {
        let mut worker = Worker {
            app,
            destroyed,
            seen,
            shown: false,
            quitting: false,
            dialog_open: Arc::new(AtomicBool::new(false)),
        };
        for op in rx {
            worker.handle(op);
        }
    })?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_window_goes_when_the_vault_is_locked_and_stays_while_unlocked() {
        assert!(destroy_when_hidden(true), "locked and hidden: zero WebViews");
        assert!(!destroy_when_hidden(false), "U1: the hidden WebView stays while unlocked");
    }

    #[test]
    fn a_forced_lock_replaces_a_visible_window_and_only_destroys_a_hidden_one() {
        assert_eq!(after_forced_lock(false, false), AfterForcedLock::Nothing);
        assert_eq!(after_forced_lock(false, true), AfterForcedLock::Nothing, "no window, whatever the flag says");
        assert_eq!(after_forced_lock(true, false), AfterForcedLock::Destroy);
        assert_eq!(after_forced_lock(true, true), AfterForcedLock::Replace, "the lock screen must show");
    }

    #[test]
    fn the_worker_waits_for_the_destroyed_report() {
        let d = Arc::new(Destroyed::default());
        assert!(!d.wait_past(0, Duration::from_millis(20)), "nothing destroyed yet");
        let before = d.count();
        let other = Arc::clone(&d);
        let t = std::thread::spawn(move || other.note());
        assert!(d.wait_past(before, Duration::from_secs(5)));
        t.join().unwrap();
        assert!(!d.wait_past(d.count(), Duration::from_millis(20)), "an old report does not count for the next window");
    }

    #[test]
    fn a_request_for_a_hidden_main_is_reported_back_by_its_number() {
        let seen = Arc::new(MainSeen::default());
        let (first, second) = (seen.ticket(), seen.ticket());
        assert!(second > first);
        assert!(!seen.wait(first, Duration::from_millis(20)), "the worker has not done it yet");
        let other = Arc::clone(&seen);
        let t = std::thread::spawn(move || other.finished(first));
        assert!(seen.wait(first, Duration::from_secs(5)));
        t.join().unwrap();
        assert!(!seen.wait(second, Duration::from_millis(20)), "a later request is not done by an earlier one");
        seen.finished(second);
        assert!(seen.wait(first, Duration::ZERO) && seen.wait(second, Duration::ZERO));
        assert!(!seen.shown(), "no window yet");
    }
}
