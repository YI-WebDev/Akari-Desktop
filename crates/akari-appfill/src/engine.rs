//! Runs the judgement at the shortcut and the fill after a choice
//! (docs/APP-FILL.md §6.1, §10), talking to Windows only through the ports.
//!
//! Both entry points block for up to a few seconds. Call them from the
//! coordinator thread, never from the UI thread and never from the UI
//! Automation worker.

use crate::browser::{self, BrowserCheck};
use crate::clock::Clock;
use crate::field::{choose_password_field, plan_login, reads_back, PasswordGuess, PasswordTarget};
use crate::judge;
use crate::ports::{Foreground, ProcessError, ProcessInfo, ReadBack, RestoreError, SignerCheck, Uia, UiaError};
use crate::reason::{Alternative, Detail, Reason, Refusal};
use crate::recheck::{self, NowWindow};
use crate::secret::{Secret, SecretPayload};
use crate::signer::SignatureResult;
use crate::snapshot::{FocusRecord, PartialTarget, ProcessFacts, RuntimeId, Snapshot, WindowFacts, WindowId};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Upper bound for all UI Automation work of one snapshot, and again for one
/// re-check plus fill (§3.3).
pub const UIA_BUDGET: Duration = Duration::from_secs(4);
/// How long the picker may be held back for the signature (§7.3).
pub const SIGNER_WAIT: Duration = Duration::from_secs(3);
/// Chromium enables accessibility late; one re-read after this (§6.5).
pub const CHROMIUM_REREAD_WAIT: Duration = Duration::from_millis(300);
/// After the target is back in front its focus returns asynchronously; the
/// re-check waits this long for the recorded field to be focused again
/// before calling it a change (PROGRESS §5.4 T-4).
pub const FOCUS_SETTLE: Duration = Duration::from_millis(700);
pub const FOCUS_POLL: Duration = Duration::from_millis(50);

#[derive(Clone)]
pub struct Ports {
    pub clock: Arc<dyn Clock>,
    pub foreground: Arc<dyn Foreground>,
    pub process: Arc<dyn ProcessInfo>,
    pub uia: Arc<dyn Uia>,
    pub signer: Arc<dyn SignerCheck>,
}

/// A refusal at the shortcut, with whatever was learned about the target
/// before it (used to list rows for the copy hint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRefusal {
    pub refusal: Refusal,
    pub target: PartialTarget,
}

/// What happened to one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldResult {
    /// Not part of this choice, or an earlier step stopped the fill.
    NotAttempted,
    /// The login has no such value; an empty string is never entered.
    SkippedEmpty,
    /// No single password field could be determined (§10.4).
    NoField,
    Filled,
    /// Set, but reading it back did not give the same value (§10.5).
    Unverified,
    /// Another window came to the front right before the value was set.
    TargetChanged,
    Failed(UiaError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FillReport {
    pub username: FieldResult,
    pub password: FieldResult,
    pub code: FieldResult,
}

/// Which of the result texts of §10.6 applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FillSummary {
    UsernameAndPassword,
    /// User name entered; the user should repeat the shortcut on the
    /// password field.
    UsernameThenRepeat,
    UsernameOnly,
    PasswordOnly,
    Code,
    /// The user name could not be confirmed, so the password was not entered.
    UsernameUnverified,
    Failed,
}

impl FillReport {
    const NONE: FillReport = FillReport {
        username: FieldResult::NotAttempted,
        password: FieldResult::NotAttempted,
        code: FieldResult::NotAttempted,
    };

    fn all(&self) -> [FieldResult; 3] {
        [self.username, self.password, self.code]
    }

    pub fn anything_filled(&self) -> bool {
        self.all().iter().any(|r| matches!(r, FieldResult::Filled | FieldResult::Unverified))
    }

    /// True when the login counts as used (`appfill/used`): something was
    /// entered and nothing went wrong.
    pub fn succeeded(&self) -> bool {
        let bad = |r: &FieldResult| {
            matches!(r, FieldResult::Unverified | FieldResult::TargetChanged | FieldResult::Failed(_))
        };
        self.all().contains(&FieldResult::Filled) && !self.all().iter().any(bad)
    }

    pub fn summary(&self) -> FillSummary {
        use FieldResult::*;
        if !self.succeeded() {
            return if self.username == Unverified { FillSummary::UsernameUnverified } else { FillSummary::Failed };
        }
        match (self.username, self.password, self.code) {
            (_, _, Filled) => FillSummary::Code,
            (Filled, Filled, _) => FillSummary::UsernameAndPassword,
            (Filled, NoField, _) => FillSummary::UsernameThenRepeat,
            (Filled, _, _) => FillSummary::UsernameOnly,
            _ => FillSummary::PasswordOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillOutcome {
    /// Nothing was entered.
    Refused(Refusal),
    Done(FillReport),
}

/// The signature check runs beside the UI Automation work (§2.2).
struct SignerJob {
    rx: Receiver<SignatureResult>,
    started: Instant,
}

impl SignerJob {
    fn start(signer: Arc<dyn SignerCheck>, exe_path: String) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(signer.verify(&exe_path));
        });
        SignerJob { rx, started: Instant::now() }
    }

    /// The result, or `Unknown` once three seconds have passed since the start.
    fn wait(&self) -> SignatureResult {
        let left = SIGNER_WAIT.saturating_sub(self.started.elapsed());
        self.rx.recv_timeout(left).unwrap_or(SignatureResult::Unknown)
    }
}

fn uia_refusal(e: UiaError) -> Refusal {
    match e {
        UiaError::Timeout => Refusal::new(Reason::Hung, Detail::UiaTimeout),
        UiaError::NotAvailable => Refusal::new(Reason::NotField, Detail::NoFocus),
        _ => Refusal::new(Reason::Unsupported, Detail::UiaFailed),
    }
}

/// Counts down one [`UIA_BUDGET`] on the injected clock.
struct Budget<'a> {
    clock: &'a dyn Clock,
    until: Duration,
}

impl<'a> Budget<'a> {
    fn new(clock: &'a dyn Clock) -> Self {
        Budget { clock, until: clock.now() + UIA_BUDGET }
    }

    fn left(&self) -> Result<Duration, Refusal> {
        let left = self.until.saturating_sub(self.clock.now());
        if left.is_zero() {
            Err(Refusal::new(Reason::Hung, Detail::UiaTimeout))
        } else {
            Ok(left)
        }
    }
}

pub struct Engine {
    ports: Ports,
}

impl Engine {
    pub fn new(ports: Ports) -> Self {
        Engine { ports }
    }

    pub fn ports(&self) -> &Ports {
        &self.ports
    }

    /// The judgement and the snapshot (§4, §6.1). `hwnd` is what
    /// `GetForegroundWindow` returned when the shortcut arrived and
    /// `hotkey_at` the clock at that moment.
    ///
    /// `early` runs once the cheap Win32 checks (steps 0–9) have passed and
    /// before any UI Automation call, so the app can already put up an empty
    /// picker while it still may take the foreground (PROGRESS §5.4 T-2).
    pub fn capture(
        &self,
        hwnd: Option<WindowId>,
        hotkey_at: Duration,
        early: &mut dyn FnMut(&WindowFacts, &ProcessFacts),
    ) -> Result<Snapshot, Box<CaptureRefusal>> {
        let mut known = PartialTarget { hotkey_at, window: None, process: None, signature: None };
        let mut signer_job = None;
        self.capture_inner(hwnd, &mut known, &mut signer_job, early).map_err(|refusal| {
            // The signer is only worth waiting for if rows will be listed.
            if known.signature.is_none() && refusal.reason.alternative() == Alternative::Copy {
                known.signature = signer_job.as_ref().map(SignerJob::wait);
            }
            Box::new(CaptureRefusal { refusal, target: known })
        })
    }

    fn capture_inner(
        &self,
        hwnd: Option<WindowId>,
        known: &mut PartialTarget,
        signer_job: &mut Option<SignerJob>,
        early: &mut dyn FnMut(&WindowFacts, &ProcessFacts),
    ) -> Result<Snapshot, Refusal> {
        let p = &self.ports;

        // 0
        let own = p.process.own().map_err(|_| Refusal::new(Reason::Unverifiable, Detail::OwnProcess))?;
        judge::own_process(&own)?;
        // 1
        let hwnd = hwnd.ok_or(Refusal::new(Reason::NoWindow, Detail::NoForeground))?;
        let facts = p.foreground.window(hwnd);
        let window = judge::window(facts.as_ref())?.clone();
        known.window = Some(window.clone());
        // 2–4
        judge::input_desktop(p.foreground.input_desktop_is_default())?;
        judge::not_self(&own, window.pid)?;
        judge::same_session(&own, p.process.session_of(window.pid))?;
        // 5–7
        let process = match p.process.facts(window.pid) {
            Ok(facts) => facts,
            Err(ProcessError::Open) => return Err(Refusal::new(Reason::Unverifiable, Detail::OpenProcess)),
            Err(ProcessError::Token) => return Err(Refusal::new(Reason::Unverifiable, Detail::Token)),
            Err(ProcessError::Image { token }) => {
                // Step 6 comes before step 7: a readable token still decides.
                judge::privilege(&own.token, &token)?;
                return Err(Refusal::new(Reason::Unverifiable, Detail::Image));
            }
            Err(ProcessError::Timeout) => return Err(Refusal::new(Reason::Unverifiable, Detail::ProcessTimeout)),
        };
        known.process = Some(process.clone());
        // Reads the file on disk only; it does not touch the target process.
        let job = signer_job.insert(SignerJob::start(p.signer.clone(), process.exe_path.clone()));
        judge::privilege(&own.token, &process.token)?;
        // 8
        let exe = process.exe();
        let original = process.version.original_filename.as_deref();
        match browser::classify(&exe, original) {
            BrowserCheck::Browser => return Err(Refusal::bare(Reason::Browser)),
            BrowserCheck::NeedsSigner => {
                let signature = job.wait();
                let is_browser = browser::is_browser_with_signer(&exe, original, &signature);
                known.signature = Some(signature);
                if is_browser {
                    return Err(Refusal::bare(Reason::Browser));
                }
            }
            BrowserCheck::NotBrowser => {}
        }
        // 9
        judge::responsive(p.foreground.is_hung(hwnd))?;

        early(&window, &process);

        // 10–13: only now is the target asked anything through UI Automation.
        let budget = Budget::new(p.clock.as_ref());
        let mut reread = false;
        let focused = loop {
            let probe = p.uia.focused(hwnd, budget.left()?).map_err(uia_refusal)?;
            match judge::element(&probe, &window) {
                Ok(record) => break record,
                // The element read after the wait goes through every check again.
                Err(r) if !reread && judge::worth_rereading(&r, &window.class) => {
                    reread = true;
                    p.clock.sleep(CHROMIUM_REREAD_WAIT);
                }
                Err(r) => return Err(r),
            }
        };
        let password_guess = self.guess_password(hwnd, &focused, &budget);
        let signature = known.signature.clone().unwrap_or_else(|| job.wait());
        Ok(Snapshot { hotkey_at: known.hotkey_at, window, process, signature, focused, password_guess })
    }

    /// §10.4. Any trouble (too slow, too many fields) just means the password
    /// is not entered automatically.
    fn guess_password(&self, hwnd: WindowId, focused: &FocusRecord, budget: &Budget<'_>) -> PasswordGuess {
        if focused.is_password {
            return PasswordGuess::NotApplicable;
        }
        let Ok(left) = budget.left() else { return PasswordGuess::Undetermined };
        match self.ports.uia.edits(hwnd, focused, left) {
            Ok(scan) => choose_password_field(focused, &scan),
            Err(_) => PasswordGuess::Undetermined,
        }
    }

    /// After an unlock: is the recorded window still there, owned by the same
    /// process (§2.3)?
    pub fn still_there(&self, window: &WindowFacts, process: &ProcessFacts) -> bool {
        let p = &self.ports;
        let same_window = p.foreground.window(window.hwnd).is_some_and(|w| w.pid == window.pid);
        same_window && p.process.identity(window.pid).is_some_and(|id| id.created == process.created)
    }

    fn now_window(&self, snap: &Snapshot) -> NowWindow {
        let p = &self.ports;
        NowWindow {
            foreground: p.foreground.current(),
            window: p.foreground.window(snap.window.hwnd),
            identity: p.process.identity(snap.window.pid),
            input_desktop_default: p.foreground.input_desktop_is_default(),
        }
    }

    /// §10 steps 4–8: bring the target back, re-check it, decide the fields,
    /// set the values. The payload is wiped when this returns, whatever the
    /// result; nothing is kept for a retry.
    pub fn fill(&self, snap: &Snapshot, payload: SecretPayload) -> FillOutcome {
        let outcome = self.fill_inner(snap, &payload);
        drop(payload);
        match outcome {
            Ok(report) => {
                let lost_target = report.all().contains(&FieldResult::TargetChanged);
                if lost_target && !report.anything_filled() {
                    FillOutcome::Refused(Refusal::new(Reason::TargetChanged, Detail::ForegroundDiffers))
                } else {
                    FillOutcome::Done(report)
                }
            }
            Err(refusal) => FillOutcome::Refused(refusal),
        }
    }

    fn fill_inner(&self, snap: &Snapshot, payload: &SecretPayload) -> Result<FillReport, Refusal> {
        let p = &self.ports;
        let hwnd = snap.window.hwnd;

        // 10.2
        p.foreground.restore(hwnd).map_err(|e| match e {
            RestoreError::Minimized => Refusal::new(Reason::ForegroundFailed, Detail::Minimized),
            RestoreError::NotForeground => Refusal::new(Reason::ForegroundFailed, Detail::NotRestored),
        })?;

        // 10.3, waiting briefly for the focus to come back to the field.
        let budget = Budget::new(p.clock.as_ref());
        let settle_until = p.clock.now() + FOCUS_SETTLE;
        let focused = loop {
            recheck::window_and_process(snap, &self.now_window(snap))?;
            let attempt = match p.uia.focused(hwnd, budget.left()?) {
                Ok(probe) => recheck::focus(snap, &probe),
                Err(UiaError::NotAvailable) => Err(Refusal::new(Reason::TargetChanged, Detail::FocusDiffers)),
                Err(e) => return Err(uia_refusal(e)),
            };
            match attempt {
                Ok(record) => break record,
                Err(r) if recheck::may_settle(&r) && p.clock.now() + FOCUS_POLL <= settle_until => {
                    p.clock.sleep(FOCUS_POLL)
                }
                Err(r) => return Err(r),
            }
        };

        let mut report = FillReport::NONE;
        match payload {
            SecretPayload::Totp { code } => {
                report.code = if code.is_empty() {
                    FieldResult::SkippedEmpty
                } else {
                    self.set(hwnd, &focused.runtime_id, code, reads_back(focused.is_password), &budget)
                };
            }
            SecretPayload::Login { username, password } => {
                // 10.4: searched again now; it must agree with the snapshot.
                let now_guess = if focused.is_password || password.is_empty() {
                    PasswordGuess::NotApplicable
                } else {
                    self.guess_password(hwnd, &focused, &budget)
                };
                let plan = plan_login(
                    focused.is_password,
                    username.is_empty(),
                    password.is_empty(),
                    &snap.password_guess,
                    &now_guess,
                );

                // 10.5: user name first; if it fails, the password stays out.
                if plan.username_into_focused {
                    report.username = self.set(hwnd, &focused.runtime_id, username, reads_back(false), &budget);
                    if report.username != FieldResult::Filled {
                        return Ok(report);
                    }
                } else if !focused.is_password {
                    report.username = FieldResult::SkippedEmpty;
                }
                report.password = match &plan.password {
                    // A password is never read back, wherever it goes.
                    PasswordTarget::Focused => self.set(hwnd, &focused.runtime_id, password, false, &budget),
                    PasswordTarget::Other(target) => self.set(hwnd, target, password, false, &budget),
                    PasswordTarget::Skip { advise: true } => FieldResult::NoField,
                    PasswordTarget::Skip { advise: false } => FieldResult::SkippedEmpty,
                };
            }
        }
        Ok(report)
    }

    /// One `SetValue`, with the cheap foreground check right before it
    /// (§10.3 last bullet).
    fn set(
        &self,
        hwnd: WindowId,
        target: &RuntimeId,
        value: &Secret,
        read_back: bool,
        budget: &Budget<'_>,
    ) -> FieldResult {
        let p = &self.ports;
        if p.foreground.current() != Some(hwnd) {
            return FieldResult::TargetChanged;
        }
        let Ok(left) = budget.left() else { return FieldResult::Failed(UiaError::Timeout) };
        match p.uia.set_value(hwnd, target, value, read_back, left) {
            Ok(ReadBack::NotRequested | ReadBack::Match) => FieldResult::Filled,
            Ok(ReadBack::Mismatch | ReadBack::Unreadable) => FieldResult::Unverified,
            Err(e) => FieldResult::Failed(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{login, totp, World};
    use crate::snapshot::{ControlKind, RuntimeId, TokenFacts};
    use crate::web::{AncestryProbe, DocScheme, DocumentProbe};

    fn refused(r: Result<Snapshot, Box<CaptureRefusal>>) -> (Reason, Detail) {
        let e = r.expect_err("should be refused");
        (e.refusal.reason, e.refusal.detail)
    }

    fn fill_refused(o: FillOutcome) -> (Reason, Detail) {
        match o {
            FillOutcome::Refused(r) => (r.reason, r.detail),
            FillOutcome::Done(report) => panic!("should be refused, got {report:?}"),
        }
    }

    fn done(o: FillOutcome) -> FillReport {
        match o {
            FillOutcome::Done(report) => report,
            FillOutcome::Refused(r) => panic!("refused: {r}"),
        }
    }

    // ---- capture: order and reasons (§6.1) ----

    #[test]
    fn a_plain_login_window_is_captured() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        assert_eq!(snap.window.hwnd, w.hwnd());
        assert_eq!(snap.process.exe(), "example.exe");
        assert_eq!(snap.signature, SignatureResult::ok("Example Corp"));
        assert!(!snap.focused.is_password);
        assert_eq!(snap.password_guess, PasswordGuess::Found(w.rid("pass")));
        assert_eq!(
            w.calls(),
            ["own", "window", "desktop", "session", "facts", "hung", "early", "uia.focused", "uia.edits"]
        );
        assert_eq!(w.signer_calls(), 1);
    }

    #[test]
    fn checks_run_in_order_and_stop_at_the_first_failure() {
        // Every step broken at once; fix them one by one from the top.
        let w = World::login_form();
        w.edit(|s| {
            s.own.token.elevated = true;
            s.window.as_mut().unwrap().visible = false;
            s.desktop_default = Some(false);
            s.session = Some(9);
            s.process = Err(ProcessError::Open);
            s.hung = true;
        });
        assert_eq!(refused(w.capture()), (Reason::SelfElevated, Detail::None));
        assert_eq!(w.calls(), ["own"]);

        w.edit(|s| s.own.token.elevated = false);
        assert_eq!(refused(w.capture_with(None)), (Reason::NoWindow, Detail::NoForeground));
        assert_eq!(refused(w.capture()), (Reason::NoWindow, Detail::WindowHidden));
        assert_eq!(w.calls(), ["own", "window"]);

        w.edit(|s| s.window.as_mut().unwrap().visible = true);
        assert_eq!(refused(w.capture()), (Reason::OtherDesktop, Detail::DesktopNotDefault));

        w.edit(|s| {
            s.desktop_default = Some(true);
            s.own.pid = s.window.as_ref().unwrap().pid;
        });
        assert_eq!(refused(w.capture()), (Reason::SelfWindow, Detail::None));

        w.edit(|s| s.own.pid = 1);
        assert_eq!(refused(w.capture()), (Reason::OtherSession, Detail::None));
        assert_eq!(w.calls(), ["own", "window", "desktop", "session"]);

        w.edit(|s| s.session = Some(1));
        assert_eq!(refused(w.capture()), (Reason::Unverifiable, Detail::OpenProcess));

        let elevated = TokenFacts { elevated: true, integrity_rid: 0x3000, ..World::token() };
        w.edit(|s| s.process = Ok(World::process_with(elevated.clone(), r"C:\Apps\chrome.exe")));
        assert_eq!(refused(w.capture()), (Reason::Elevated, Detail::HigherIntegrity));

        w.edit(|s| s.process = Ok(World::process_with(World::token(), r"C:\Apps\chrome.exe")));
        assert_eq!(refused(w.capture()), (Reason::Browser, Detail::None));

        w.edit(|s| s.process = Ok(World::process_with(World::token(), r"C:\Apps\example.exe")));
        assert_eq!(refused(w.capture()), (Reason::Hung, Detail::HungWindow));
        // Up to here UI Automation was never asked anything.
        assert!(!w.all_calls().iter().any(|c| c.starts_with("uia.")));

        w.edit(|s| s.hung = false);
        assert!(w.capture().is_ok());
    }

    #[test]
    fn a_window_that_is_gone_is_no_window() {
        let w = World::login_form();
        w.edit(|s| s.window = None);
        assert_eq!(refused(w.capture()), (Reason::NoWindow, Detail::WindowGone));
    }

    #[test]
    fn whatever_cannot_be_checked_is_not_filled() {
        let cases: [(crate::fakes::Change, Reason, Detail); 7] = [
            (|s| s.own_fails = true, Reason::Unverifiable, Detail::OwnProcess),
            (|s| s.desktop_default = None, Reason::OtherDesktop, Detail::DesktopUnknown),
            (|s| s.session = None, Reason::Unverifiable, Detail::SessionUnknown),
            (|s| s.process = Err(ProcessError::Open), Reason::Unverifiable, Detail::OpenProcess),
            (|s| s.process = Err(ProcessError::Token), Reason::Unverifiable, Detail::Token),
            (|s| s.process = Err(ProcessError::Image { token: World::token() }), Reason::Unverifiable, Detail::Image),
            (|s| s.process = Err(ProcessError::Timeout), Reason::Unverifiable, Detail::ProcessTimeout),
        ];
        for (change, reason, detail) in cases {
            let w = World::login_form();
            w.edit(change);
            assert_eq!(refused(w.capture()), (reason, detail));
            assert!(!w.calls().iter().any(|c| c.starts_with("uia.")), "UIA must not be asked: {detail:?}");
        }
    }

    #[test]
    fn an_elevated_target_is_never_asked_through_uia() {
        for (token, detail) in [
            (TokenFacts { integrity_rid: 0x3000, ..World::token() }, Detail::HigherIntegrity),
            (TokenFacts { elevated: true, ..World::token() }, Detail::TokenElevated),
            (TokenFacts { ui_access: true, ..World::token() }, Detail::UiAccess),
        ] {
            let w = World::login_form();
            w.edit(|s| s.process = Ok(World::process_with(token.clone(), r"C:\Apps\example.exe")));
            let e = w.capture().unwrap_err();
            assert_eq!((e.refusal.reason, e.refusal.detail), (Reason::Elevated, detail));
            assert!(!w.calls().iter().any(|c| c.starts_with("uia.") || c == "hung"));
            // The copy hint can still list rows for this app.
            assert_eq!(e.target.process.unwrap().exe(), "example.exe");
            assert_eq!(e.target.signature, Some(SignatureResult::ok("Example Corp")));
        }
    }

    #[test]
    fn a_readable_token_decides_before_an_unreadable_path() {
        let w = World::login_form();
        let high = TokenFacts { integrity_rid: 0x3000, ..World::token() };
        w.edit(|s| s.process = Err(ProcessError::Image { token: high.clone() }));
        assert_eq!(refused(w.capture()), (Reason::Elevated, Detail::HigherIntegrity));
    }

    #[test]
    fn another_user_is_refused_without_a_copy_hint_and_without_waiting_for_the_signer() {
        let w = World::login_form();
        let other = TokenFacts { user_sid: "S-1-5-21-9-9-9-1002".into(), ..World::token() };
        w.edit(|s| s.process = Ok(World::process_with(other.clone(), r"C:\Apps\example.exe")));
        let e = w.capture().unwrap_err();
        assert_eq!(e.refusal.reason, Reason::OtherUser);
        assert_eq!(e.target.signature, None);
    }

    #[test]
    fn browsers_by_name_and_by_original_filename() {
        let w = World::login_form();
        w.edit(|s| {
            s.process =
                Ok(World::process_with(World::token(), r"C:\Program Files\Google\Chrome\Application\chrome.exe"))
        });
        assert_eq!(refused(w.capture()), (Reason::Browser, Detail::None));

        let w = World::login_form();
        w.edit(|s| {
            let mut p = World::process_with(World::token(), r"C:\Temp\renamed.exe");
            p.version.original_filename = Some("msedge.exe".into());
            s.process = Ok(p);
        });
        assert_eq!(refused(w.capture()), (Reason::Browser, Detail::None));
        assert!(!w.calls().iter().any(|c| c.starts_with("uia.")));
    }

    #[test]
    fn launcher_exe_is_a_browser_only_with_the_vendor_signature() {
        let w = World::login_form();
        w.edit(|s| {
            s.process = Ok(World::process_with(World::token(), r"C:\Opera\launcher.exe"));
            s.signature = SignatureResult::ok("Opera Norway AS");
        });
        assert_eq!(refused(w.capture()), (Reason::Browser, Detail::None));

        for signature in [SignatureResult::ok("Some Game Studio"), SignatureResult::None, SignatureResult::Unknown] {
            let w = World::login_form();
            w.edit(|s| {
                s.process = Ok(World::process_with(World::token(), r"C:\Game\launcher.exe"));
                s.signature = signature.clone();
            });
            let snap = w.capture().unwrap();
            assert_eq!(snap.signature, signature);
        }
    }

    #[test]
    fn the_signature_never_stops_a_capture() {
        for signature in [SignatureResult::None, SignatureResult::Invalid, SignatureResult::Unknown] {
            let w = World::login_form();
            w.edit(|s| s.signature = signature.clone());
            assert_eq!(w.capture().unwrap().signature, signature);
        }
    }

    #[test]
    fn element_reasons() {
        let cases: [(crate::fakes::Change, Reason, Detail); 9] = [
            (|s| s.el("user").probe.pid = 4242, Reason::WebContent, Detail::ElementOtherProcess),
            (|s| s.el("user").probe.root_hwnd = Some(WindowId(0x7777)), Reason::Unsupported, Detail::RootWindowDiffers),
            (|s| s.el("user").probe.control = ControlKind::Other, Reason::NotField, Detail::NotEdit),
            (|s| s.el("user").probe.is_enabled = false, Reason::ReadOnly, Detail::Disabled),
            (|s| s.el("user").probe.is_read_only = Some(true), Reason::ReadOnly, Detail::ReadOnlyValue),
            (
                |s| {
                    s.el("user").probe.has_value_pattern = false;
                    s.el("user").probe.is_read_only = None;
                },
                Reason::Unsupported,
                Detail::NoValuePattern,
            ),
            (|s| s.focus_error = Some(UiaError::Timeout), Reason::Hung, Detail::UiaTimeout),
            (|s| s.focus_error = Some(UiaError::NotAvailable), Reason::NotField, Detail::NoFocus),
            (|s| s.focus_error = Some(UiaError::Failed(-1)), Reason::Unsupported, Detail::UiaFailed),
        ];
        for (change, reason, detail) in cases {
            let w = World::login_form();
            w.edit(change);
            assert_eq!(refused(w.capture()), (reason, detail));
            // Nothing is ever set while judging.
            assert!(!w.calls().iter().any(|c| c.starts_with("uia.set")));
        }
    }

    #[test]
    fn web_content_is_refused_and_keeps_what_the_copy_hint_must_not_use() {
        let w = World::login_form();
        w.edit(|s| {
            s.el("user").probe.ancestry = AncestryProbe {
                documents: vec![DocumentProbe {
                    runtime_id: RuntimeId(vec![7]),
                    scheme: DocScheme::from_value("https://example.com/login"),
                }],
                reached_window: true,
            }
        });
        let e = w.capture().unwrap_err();
        assert_eq!((e.refusal.reason, e.refusal.detail), (Reason::WebContent, Detail::DocumentScheme));
        assert_eq!(e.refusal.reason.alternative(), Alternative::None);
        // A notice only: the signer was not waited for either.
        assert_eq!(e.target.signature, None);
    }

    #[test]
    fn a_chromium_window_gets_one_reread_and_the_new_element_is_judged_in_full() {
        // First read: not an Edit yet. Second read: an Edit, but inside an
        // https document. The web check must still apply (PROGRESS R-3).
        let w = World::login_form();
        w.edit(|s| {
            s.window.as_mut().unwrap().class = "Chrome_WidgetWin_1".into();
            s.focus_sequence = vec!["button".into(), "webuser".into()];
        });
        let before = w.now();
        assert_eq!(refused(w.capture()), (Reason::WebContent, Detail::DocumentScheme));
        assert_eq!(w.now() - before, CHROMIUM_REREAD_WAIT);
        assert_eq!(w.calls().iter().filter(|c| *c == "uia.focused").count(), 2);

        // Second read is a good Edit: captured.
        let w = World::login_form();
        w.edit(|s| {
            s.window.as_mut().unwrap().class = "Chrome_WidgetWin_1".into();
            s.focus_sequence = vec!["button".into(), "user".into()];
        });
        assert!(w.capture().is_ok());

        // Still not an Edit after the one re-read: stop, no third read.
        let w = World::login_form();
        w.edit(|s| {
            s.window.as_mut().unwrap().class = "Chrome_WidgetWin_1".into();
            s.focus_sequence = vec!["button".into(), "button".into(), "user".into()];
        });
        assert_eq!(refused(w.capture()), (Reason::NotField, Detail::NotEdit));
        assert_eq!(w.calls().iter().filter(|c| *c == "uia.focused").count(), 2);
    }

    #[test]
    fn a_non_chromium_window_is_not_reread() {
        let w = World::login_form();
        w.edit(|s| s.focus_sequence = vec!["button".into(), "user".into()]);
        assert_eq!(refused(w.capture()), (Reason::NotField, Detail::NotEdit));
        assert_eq!(w.calls().iter().filter(|c| *c == "uia.focused").count(), 1);
    }

    #[test]
    fn a_slow_field_search_only_costs_the_automatic_password() {
        let w = World::login_form();
        w.edit(|s| s.edits_error = Some(UiaError::Timeout));
        assert_eq!(w.capture().unwrap().password_guess, PasswordGuess::Undetermined);
    }

    #[test]
    fn the_uia_budget_is_four_seconds_in_total() {
        // The first read eats the whole budget (the fake clock is advanced by
        // the fake UIA), so the Chromium re-read is not attempted.
        let w = World::login_form();
        w.edit(|s| {
            s.window.as_mut().unwrap().class = "Chrome_WidgetWin_1".into();
            s.focus_sequence = vec!["button".into(), "user".into()];
            s.focus_takes = UIA_BUDGET;
        });
        assert_eq!(refused(w.capture()), (Reason::Hung, Detail::UiaTimeout));
    }

    #[test]
    fn a_focused_password_field_needs_no_search() {
        let w = World::login_form();
        w.edit(|s| s.focus_sequence = vec!["pass".into()]);
        let snap = w.capture().unwrap();
        assert!(snap.focused.is_password);
        assert_eq!(snap.password_guess, PasswordGuess::NotApplicable);
        assert!(!w.calls().contains(&"uia.edits".to_string()));
    }

    // ---- fill (§10) ----

    #[test]
    fn user_name_and_password_are_filled_in_that_order() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Filled);
        assert_eq!(report.password, FieldResult::Filled);
        assert_eq!(report.summary(), FillSummary::UsernameAndPassword);
        assert!(report.succeeded());
        assert_eq!(w.value("user"), "alice-test");
        assert_eq!(w.value("pass"), "pw-test-1");
        let sets: Vec<String> = w.calls().into_iter().filter(|c| c.starts_with("uia.set")).collect();
        assert_eq!(sets, ["uia.set user readback", "uia.set pass"]);
        // The foreground is restored first and checked again before each set.
        let calls = w.calls();
        assert_eq!(calls[0], "restore");
        let pos = |name: &str| calls.iter().position(|c| c == name).unwrap();
        assert!(pos("restore") < pos("uia.focused") && pos("uia.focused") < pos("uia.set user readback"));
    }

    #[test]
    fn the_password_field_is_never_read_back() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert!(w.readbacks().iter().all(|name| name != "pass"));
        assert_eq!(w.readbacks(), ["user"]);

        // Focused password field: password only, no read-back at all.
        let w = World::login_form();
        w.edit(|s| s.focus_sequence = vec!["pass".into()]);
        let snap = w.capture().unwrap();
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.summary(), FillSummary::PasswordOnly);
        assert_eq!(report.username, FieldResult::NotAttempted);
        assert_eq!(w.value("user"), "");
        assert_eq!(w.value("pass"), "pw-test-1");
        assert!(w.readbacks().is_empty());
    }

    #[test]
    fn a_user_name_that_reads_back_differently_keeps_the_password_out() {
        let w = World::login_form();
        w.edit(|s| s.el("user").max_len = Some(5)); // the app truncates
        let snap = w.capture().unwrap();
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Unverified);
        assert_eq!(report.password, FieldResult::NotAttempted);
        assert_eq!(report.summary(), FillSummary::UsernameUnverified);
        assert!(!report.succeeded());
        assert_eq!(w.value("pass"), "");
        assert!(!w.calls().contains(&"uia.set pass".to_string()));
    }

    #[test]
    fn a_failed_user_name_keeps_the_password_out() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.el("user").set_error = Some(UiaError::NotEnabled));
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Failed(UiaError::NotEnabled));
        assert_eq!(report.password, FieldResult::NotAttempted);
        assert_eq!(report.summary(), FillSummary::Failed);
        assert_eq!(w.value("pass"), "");
    }

    #[test]
    fn two_password_fields_get_the_user_name_only_with_advice() {
        let w = World::signup_form();
        let snap = w.capture().unwrap();
        assert_eq!(snap.password_guess, PasswordGuess::Undetermined);
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Filled);
        assert_eq!(report.password, FieldResult::NoField);
        assert_eq!(report.summary(), FillSummary::UsernameThenRepeat);
        assert!(report.succeeded());
        assert_eq!(w.value("pass"), "");
        assert_eq!(w.value("confirm"), "");
    }

    #[test]
    fn a_password_field_that_differs_from_the_snapshot_is_not_filled() {
        // At the shortcut there was one password field; now there are two.
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.add_password("confirm", 90));
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.password, FieldResult::NoField);
        assert_eq!(w.value("pass"), "");

        // The other way round: undetermined at the shortcut, one field now.
        let w = World::signup_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.remove("confirm"));
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.password, FieldResult::NoField);
        assert_eq!(w.value("pass"), "");
    }

    #[test]
    fn empty_values_are_not_entered() {
        // Empty user name: the field keeps its text, the password goes in.
        let w = World::login_form();
        w.edit(|s| s.el("user").value = "typed by the user".into());
        let snap = w.capture().unwrap();
        let report = done(w.fill(&snap, login("", "pw-test-1")));
        assert_eq!(report.username, FieldResult::SkippedEmpty);
        assert_eq!(report.password, FieldResult::Filled);
        assert_eq!(report.summary(), FillSummary::PasswordOnly);
        assert_eq!(w.value("user"), "typed by the user");

        // Empty password: user name only, no field search needed.
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.clear_calls();
        let report = done(w.fill(&snap, login("alice-test", "")));
        assert_eq!(report.password, FieldResult::SkippedEmpty);
        assert_eq!(report.summary(), FillSummary::UsernameOnly);
        assert!(!w.calls().contains(&"uia.edits".to_string()));
    }

    #[test]
    fn a_code_goes_into_the_focused_field() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        let report = done(w.fill(&snap, totp("123456")));
        assert_eq!(report.code, FieldResult::Filled);
        assert_eq!(report.summary(), FillSummary::Code);
        assert_eq!(w.value("user"), "123456");
        assert_eq!(w.value("pass"), "");
        assert_eq!(w.readbacks(), ["user"]);

        // Into a password field: not read back.
        let w = World::login_form();
        w.edit(|s| s.focus_sequence = vec!["pass".into()]);
        let snap = w.capture().unwrap();
        done(w.fill(&snap, totp("123456")));
        assert_eq!(w.value("pass"), "123456");
        assert!(w.readbacks().is_empty());
    }

    #[test]
    fn a_minimised_or_unreachable_window_is_foreground_failed() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.restore = Err(RestoreError::Minimized));
        assert_eq!(fill_refused(w.fill(&snap, login("a", "b"))), (Reason::ForegroundFailed, Detail::Minimized));
        w.edit(|s| s.restore = Err(RestoreError::NotForeground));
        assert_eq!(fill_refused(w.fill(&snap, login("a", "b"))), (Reason::ForegroundFailed, Detail::NotRestored));
        assert!(!w.all_calls().iter().any(|c| c.starts_with("uia.set")));
    }

    #[test]
    fn each_recheck_difference_stops_the_fill_with_nothing_entered() {
        let cases: [(crate::fakes::Change, Reason, Detail); 12] = [
            (|s| s.steal_foreground(), Reason::TargetChanged, Detail::ForegroundDiffers),
            (|s| s.window.as_mut().unwrap().pid = 9, Reason::TargetChanged, Detail::OwnerDiffers),
            (|s| s.identity.as_mut().unwrap().created += 1, Reason::TargetChanged, Detail::ProcessDiffers),
            (
                |s| s.identity.as_mut().unwrap().exe_path = r"C:\Temp\x.exe".into(),
                Reason::TargetChanged,
                Detail::ExeDiffers,
            ),
            (|s| s.window.as_mut().unwrap().class = "Other".into(), Reason::TargetChanged, Detail::ClassDiffers),
            (|s| s.window.as_mut().unwrap().minimized = true, Reason::TargetChanged, Detail::Minimized),
            (|s| s.desktop_default = Some(false), Reason::OtherDesktop, Detail::DesktopNotDefault),
            (|s| s.focus_sequence = vec!["pass".into()], Reason::TargetChanged, Detail::FocusDiffers),
            (|s| s.focus_sequence = vec!["button".into()], Reason::TargetChanged, Detail::FocusDiffers),
            (|s| s.el("user").probe.is_enabled = false, Reason::TargetChanged, Detail::FieldState),
            (|s| s.el("user").probe.is_read_only = Some(true), Reason::TargetChanged, Detail::FieldState),
            (
                |s| {
                    s.el("user").probe.ancestry = AncestryProbe {
                        documents: vec![DocumentProbe {
                            runtime_id: RuntimeId(vec![7]),
                            scheme: DocScheme::from_value("about:blank"),
                        }],
                        reached_window: true,
                    }
                },
                Reason::WebContent,
                Detail::DocumentScheme,
            ),
        ];
        for (change, reason, detail) in cases {
            let w = World::login_form();
            let snap = w.capture().unwrap();
            w.edit(change);
            assert_eq!(fill_refused(w.fill(&snap, login("alice-test", "pw-test-1"))), (reason, detail));
            assert_eq!(w.value("user"), "", "{detail:?}");
            assert_eq!(w.value("pass"), "", "{detail:?}");
            assert!(!w.calls().iter().any(|c| c.starts_with("uia.set")), "{detail:?}");
        }
    }

    #[test]
    fn the_focus_gets_a_moment_to_come_back_before_it_counts_as_changed() {
        // Right after the window is back in front the focus is still on the
        // window itself; two polls later it is on the field again.
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.focus_sequence = vec!["button".into(), "button".into(), "user".into()]);
        let before = w.now();
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.summary(), FillSummary::UsernameAndPassword);
        assert_eq!(w.now() - before, 2 * FOCUS_POLL);
    }

    #[test]
    fn a_focus_that_never_comes_back_is_target_changed_after_the_wait() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.focus_sequence = vec!["button".into()]);
        let before = w.now();
        assert_eq!(fill_refused(w.fill(&snap, login("a", "b"))), (Reason::TargetChanged, Detail::FocusDiffers));
        assert_eq!(w.now() - before, FOCUS_SETTLE);
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn a_focus_that_cannot_be_read_yet_also_settles() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.focus_errors_then_ok = 2);
        assert_eq!(done(w.fill(&snap, login("alice-test", "pw-test-1"))).summary(), FillSummary::UsernameAndPassword);
    }

    #[test]
    fn a_window_change_does_not_wait_for_the_settle_time() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.steal_foreground());
        let before = w.now();
        assert_eq!(fill_refused(w.fill(&snap, login("a", "b"))).1, Detail::ForegroundDiffers);
        assert_eq!(w.now(), before);
    }

    #[test]
    fn an_unresponsive_app_at_fill_time_is_hung_and_nothing_is_entered() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.focus_error = Some(UiaError::Timeout));
        assert_eq!(fill_refused(w.fill(&snap, login("a", "b"))), (Reason::Hung, Detail::UiaTimeout));
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn losing_the_foreground_right_before_the_set_enters_nothing() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        // The re-check sees the right window; the check before SetValue does not.
        w.edit(|s| s.foreground_changes_after = Some(1));
        assert_eq!(
            fill_refused(w.fill(&snap, login("alice-test", "pw-test-1"))),
            (Reason::TargetChanged, Detail::ForegroundDiffers)
        );
        assert_eq!(w.value("user"), "");
        assert_eq!(w.value("pass"), "");
    }

    #[test]
    fn losing_the_foreground_between_the_two_sets_keeps_the_password_out() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.foreground_changes_after = Some(2));
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Filled);
        assert_eq!(report.password, FieldResult::TargetChanged);
        assert_eq!(report.summary(), FillSummary::Failed);
        assert!(!report.succeeded());
        assert_eq!(w.value("pass"), "");
    }

    #[test]
    fn a_password_field_in_another_document_is_not_chosen_at_fill_time_either() {
        // Condition P on the re-search: the page navigated the password
        // frame to https while the user was choosing.
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| {
            s.el("pass").probe.ancestry = AncestryProbe {
                documents: vec![DocumentProbe {
                    runtime_id: RuntimeId(vec![7]),
                    scheme: DocScheme::from_value("https://example.com/"),
                }],
                reached_window: true,
            }
        });
        let report = done(w.fill(&snap, login("alice-test", "pw-test-1")));
        assert_eq!(report.username, FieldResult::Filled);
        assert_eq!(report.password, FieldResult::NoField);
        assert_eq!(w.value("pass"), "");
    }

    #[test]
    fn still_there_checks_window_owner_and_process_start() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        assert!(w.engine().still_there(&snap.window, &snap.process));
        w.edit(|s| s.identity.as_mut().unwrap().created += 1);
        assert!(!w.engine().still_there(&snap.window, &snap.process));
        let w = World::login_form();
        let snap = w.capture().unwrap();
        w.edit(|s| s.window = None);
        assert!(!w.engine().still_there(&snap.window, &snap.process));
    }

    #[test]
    fn reports_and_snapshots_never_contain_a_value() {
        let w = World::login_form();
        let snap = w.capture().unwrap();
        let outcome = w.fill(&snap, login("alice-test", "pw-test-1"));
        let text = format!("{outcome:?} {snap:?}");
        assert!(!text.contains("alice-test") && !text.contains("pw-test-1"), "{text}");
    }
}
