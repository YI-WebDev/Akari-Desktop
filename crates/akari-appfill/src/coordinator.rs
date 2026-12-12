//! The flow around the engine: tickets, the vault relay and what the picker
//! window is shown (docs/APP-FILL.md §2, §5, §9.7, §10, §11).
//!
//! This is what the app calls. It takes no window handle, process id or path
//! from the picker: the target only ever comes from the snapshot made at the
//! shortcut (§5.6).
//!
//! Threads: [`Coordinator::hotkey`], [`Coordinator::unlocked`],
//! [`Coordinator::choose`] and [`Coordinator::copy`] block (UI Automation, the
//! relay) and must run on the coordinator thread, never on the UI thread: the
//! relay waits for the main WebView, which needs the UI thread to answer. The
//! other methods return at once and may be called from anywhere.

use crate::engine::{Engine, FillOutcome, FillSummary};
use crate::field::PasswordGuess;
use crate::matching::{link_for, rank, AppLink, MatchTarget, Row};
use crate::ports::{Index, RelayError, SecretKind, UiPrefs, VaultRelay};
use crate::reason::{Alternative, Detail, Reason, Refusal};
use crate::secret::{Secret, SecretPayload};
use crate::signer::{app_warning, SignatureResult, WarningCode};
use crate::snapshot::{FieldKind, PartialTarget, ProcessFacts, Rect, Snapshot, WindowFacts, WindowId};
use crate::ticket::{Entropy, Mode, RevokeCause, State, TicketId, TicketStore};
use serde::Serialize;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    /// Rows to choose from; choosing fills.
    Fill,
    /// The reason plus rows; choosing copies (§11).
    Copy,
    /// The reason only. There is no ticket.
    Info,
    /// What a fill did.
    Result,
    /// The quick search window: every login, no target; choosing copies.
    Search,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppView {
    /// FileDescription, else ProductName, else the file name. Unsigned apps
    /// can claim any name; the warnings say so.
    pub name: String,
    pub path: String,
    pub signer: Option<String>,
    /// `ok`, `none`, `invalid` or `unknown`.
    pub signature: &'static str,
    pub warnings: Vec<WarningCode>,
    pub previous_signer: Option<String>,
}

/// Everything the picker window gets (§9.7). No secret is ever in here.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerView {
    pub ticket: Option<String>,
    pub kind: ViewKind,
    pub reason: Option<Reason>,
    pub detail: Option<Detail>,
    pub ui: UiPrefs,
    pub app: Option<AppView>,
    pub field: Option<FieldKind>,
    pub password_field_found: bool,
    pub linkable: bool,
    /// How many of the first rows are linked to this app.
    pub linked: usize,
    pub rows: Vec<Row>,
    pub result: Option<FillSummary>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HotkeyOutcome {
    /// The picker is already up or a fill is running (§2.4).
    Ignored,
    /// Show this in the picker window.
    Show(Box<PickerView>),
    /// The vault is locked: show the main window's lock screen and call
    /// [`Coordinator::unlocked`] once the session key is there.
    NeedsUnlock,
}

/// What the picker asks to copy (§11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyField {
    Password,
    Username,
    Totp,
}

/// A choice that was accepted and carried out.
#[derive(Debug, Clone, PartialEq)]
pub struct Chosen {
    pub outcome: FillOutcome,
    /// `Some(true)`: a link was added. `Some(false)`: it existed already or
    /// could not be saved. `None`: not asked for, or nothing was filled.
    pub linked: Option<bool>,
    /// The result to show; the picker closes shortly after (§10.6).
    pub view: PickerView,
}

/// What a ticket protects.
enum Target {
    Fill(Snapshot),
    /// Not fillable for `why`, but the copy hint is offered.
    Copy {
        target: PartialTarget,
        why: Refusal,
    },
    /// The quick search window. No app was looked at, so there is nothing to
    /// identify, link or fill: only copying.
    Search,
}

impl Target {
    fn identity(&self) -> (Option<&WindowFacts>, Option<&ProcessFacts>, Option<&SignatureResult>) {
        match self {
            Target::Fill(s) => (Some(&s.window), Some(&s.process), Some(&s.signature)),
            Target::Copy { target: p, .. } => (p.window.as_ref(), p.process.as_ref(), p.signature.as_ref()),
            Target::Search => (None, None, None),
        }
    }

    /// What "link this app" would store, if the app is identified well enough.
    fn link(&self) -> Option<AppLink> {
        let (_, process, signature) = self.identity();
        link_for(&process?.exe(), signature?).ok()
    }
}

struct Inner {
    tickets: TicketStore<Target>,
    /// The picker's own window, to check it is in front (§5.5).
    picker: Option<WindowId>,
    view: Option<PickerView>,
    /// A snapshot is being made; another shortcut press is ignored.
    capturing: bool,
}

pub struct Coordinator {
    engine: Engine,
    relay: Arc<dyn VaultRelay>,
    inner: Mutex<Inner>,
}

fn app_view(process: Option<&ProcessFacts>, signature: Option<&SignatureResult>, rows: &[Row]) -> Option<AppView> {
    let process = process?;
    let unknown = SignatureResult::Unknown;
    let signature = signature.unwrap_or(&unknown);
    let exe = process.exe();
    let name = [&process.version.description, &process.version.product]
        .into_iter()
        .flatten()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or(&exe)
        .to_string();
    let mut warnings: Vec<WarningCode> =
        app_warning(signature).iter().map(|w| w.code()).chain(rows.iter().filter_map(|r| r.warning)).collect();
    warnings.sort();
    warnings.dedup();
    Some(AppView {
        name,
        path: process.exe_path.clone(),
        signer: signature.signer().map(str::to_string),
        signature: signature.kind(),
        warnings,
        previous_signer: rows.iter().find_map(|r| r.previous_signer.clone()),
    })
}

fn info_view(refusal: Refusal, target: Option<&PartialTarget>, ui: UiPrefs) -> PickerView {
    PickerView {
        ticket: None,
        kind: ViewKind::Info,
        reason: Some(refusal.reason),
        detail: Some(refusal.detail),
        ui,
        app: target.and_then(|t| app_view(t.process.as_ref(), t.signature.as_ref(), &[])),
        field: None,
        password_field_found: false,
        linkable: false,
        linked: 0,
        // No rows, linked or not: a target that was refused must not get the
        // same values through the clipboard instead (§6.8).
        rows: Vec::new(),
        result: None,
    }
}

fn list_view(target: &Target, index: &Index, ticket: TicketId) -> PickerView {
    let (window, process, signature) = target.identity();
    let exe = process.map(ProcessFacts::exe);
    // Without a process and a signature result the app is not identified, so
    // nothing counts as linked.
    let match_target = match (&exe, signature) {
        (Some(exe), Some(signature)) => {
            Some(MatchTarget { exe, signature, window_title: window.map_or("", |w| &w.title) })
        }
        _ => None,
    };
    let (kind, refusal, field, password_field_found) = match target {
        Target::Fill(s) => {
            (ViewKind::Fill, None, Some(s.focused.kind()), matches!(s.password_guess, PasswordGuess::Found(_)))
        }
        Target::Copy { why, .. } => (ViewKind::Copy, Some(*why), None, false),
        Target::Search => (ViewKind::Search, None, None, false),
    };
    let ranked = rank(&index.items, match_target, field);
    PickerView {
        ticket: Some(ticket.to_hex()),
        kind,
        reason: refusal.map(|r| r.reason),
        detail: refusal.map(|r| r.detail),
        ui: index.ui.clone(),
        app: app_view(process, signature, &ranked.rows),
        field,
        password_field_found,
        linkable: target.link().is_some(),
        linked: ranked.matched,
        rows: ranked.rows,
        result: None,
    }
}

impl Coordinator {
    pub fn new(engine: Engine, relay: Arc<dyn VaultRelay>, entropy: Arc<dyn Entropy>) -> Self {
        let tickets = TicketStore::new(engine.ports().clock.clone(), entropy);
        Coordinator { engine, relay, inner: Mutex::new(Inner { tickets, picker: None, view: None, capturing: false }) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic elsewhere must not turn every later shortcut into a panic.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn show(&self, view: PickerView) -> HotkeyOutcome {
        self.lock().view = Some(view.clone());
        HotkeyOutcome::Show(Box::new(view))
    }

    /// The shortcut was pressed. `hwnd` is `GetForegroundWindow` taken in the
    /// shortcut handler itself, before anything else. `early` is passed on to
    /// [`Engine::capture`]. Blocks.
    pub fn hotkey(&self, hwnd: Option<WindowId>, early: &mut dyn FnMut(&WindowFacts, &ProcessFacts)) -> HotkeyOutcome {
        {
            let mut inner = self.lock();
            if inner.capturing || inner.tickets.is_busy() {
                return HotkeyOutcome::Ignored;
            }
            inner.capturing = true;
        }
        // Cleared on every way out, so a failure in here cannot leave the
        // shortcut ignored for good.
        struct Capturing<'a>(&'a Coordinator);
        impl Drop for Capturing<'_> {
            fn drop(&mut self) {
                self.0.lock().capturing = false;
            }
        }
        let _capturing = Capturing(self);
        self.hotkey_inner(hwnd, early)
    }

    fn hotkey_inner(
        &self,
        hwnd: Option<WindowId>,
        early: &mut dyn FnMut(&WindowFacts, &ProcessFacts),
    ) -> HotkeyOutcome {
        let hotkey_at = self.engine.ports().clock.now();
        // The judgement comes before the lock question: a target that will
        // not be filled never asks for the master password (§2.3).
        let (target, mode) = match self.engine.capture(hwnd, hotkey_at, early) {
            Ok(snapshot) => (Target::Fill(snapshot), Mode::Fill),
            Err(e) if e.refusal.reason.alternative() == Alternative::Copy => {
                (Target::Copy { target: e.target, why: e.refusal }, Mode::Copy)
            }
            Err(e) => {
                // An older ticket (waiting for an unlock) ends here too.
                self.lock().tickets.revoke(RevokeCause::Cancelled);
                return self.show(info_view(e.refusal, Some(&e.target), UiPrefs::default()));
            }
        };
        match self.relay.index() {
            Ok(index) if !index.locked => {
                let mut inner = self.lock();
                let id = inner.tickets.issue(target, mode, hotkey_at, false);
                let target = inner.tickets.target().expect("just issued");
                let view = list_view(&target, &index, id);
                inner.view = Some(view.clone());
                HotkeyOutcome::Show(Box::new(view))
            }
            Ok(_) | Err(RelayError::Locked) => {
                let mut inner = self.lock();
                inner.tickets.issue(target, mode, hotkey_at, true);
                inner.view = None;
                HotkeyOutcome::NeedsUnlock
            }
            Err(e) => self.show(info_view(relay_refusal(e), None, UiPrefs::default())),
        }
    }

    /// The quick search shortcut. Nothing about the app in front is read: the
    /// ticket has no target and allows copying only (the same rules as the
    /// copy hint: 500 ms in front, 30 seconds, gone on a lock). Blocks (the
    /// relay).
    pub fn search(&self) -> HotkeyOutcome {
        let at = {
            let mut inner = self.lock();
            if inner.capturing || inner.tickets.is_busy() {
                return HotkeyOutcome::Ignored;
            }
            self.engine.ports().clock.now()
        };
        match self.relay.index() {
            Ok(index) if !index.locked => {
                let mut inner = self.lock();
                let id = inner.tickets.issue(Target::Search, Mode::Copy, at, false);
                let view = list_view(&Target::Search, &index, id);
                inner.view = Some(view.clone());
                HotkeyOutcome::Show(Box::new(view))
            }
            Ok(_) | Err(RelayError::Locked) => {
                let mut inner = self.lock();
                inner.tickets.issue(Target::Search, Mode::Copy, at, true);
                inner.view = None;
                HotkeyOutcome::NeedsUnlock
            }
            Err(e) => {
                self.lock().tickets.revoke(RevokeCause::Cancelled);
                self.show(info_view(relay_refusal(e), None, UiPrefs::default()))
            }
        }
    }

    /// The vault was unlocked while a ticket was waiting. Blocks.
    pub fn unlocked(&self) -> HotkeyOutcome {
        let target = {
            let mut inner = self.lock();
            match inner.tickets.state() {
                Some(State::AwaitingUnlock) => inner.tickets.target(),
                _ => None,
            }
        };
        let Some(target) = target else { return HotkeyOutcome::Ignored };
        // The target may have gone away while the user typed the password.
        if let (Some(window), Some(process), _) = target.identity() {
            if !self.engine.still_there(window, process) {
                self.lock().tickets.revoke(RevokeCause::Cancelled);
                return self.show(info_view(
                    Refusal::new(Reason::TargetChanged, Detail::WindowGone),
                    None,
                    UiPrefs::default(),
                ));
            }
        }
        let index = match self.relay.index() {
            Ok(index) if !index.locked => index,
            Ok(_) | Err(RelayError::Locked) => return HotkeyOutcome::NeedsUnlock,
            Err(e) => {
                self.lock().tickets.revoke(RevokeCause::Cancelled);
                return self.show(info_view(relay_refusal(e), None, UiPrefs::default()));
            }
        };
        let mut inner = self.lock();
        match inner.tickets.unlocked() {
            Ok(target) => {
                let id = inner.tickets.live_id().expect("selecting");
                let view = list_view(&target, &index, id);
                inner.view = Some(view.clone());
                HotkeyOutcome::Show(Box::new(view))
            }
            Err(refusal) => {
                let view = info_view(refusal, None, index.ui.clone());
                inner.view = Some(view.clone());
                HotkeyOutcome::Show(Box::new(view))
            }
        }
    }

    /// The picker window is on screen (its handle is only used to see whether
    /// it is the foreground window). Starts the 30 seconds.
    pub fn picker_shown(&self, picker: WindowId) {
        let foreground = self.engine.ports().foreground.current() == Some(picker);
        let mut inner = self.lock();
        inner.picker = Some(picker);
        inner.tickets.picker_shown();
        if foreground {
            inner.tickets.picker_foreground(true);
        }
    }

    /// Call on every focus event of the picker window. The decision is made
    /// from the real foreground window, so a focus move between the picker
    /// and its own WebView child does not cancel anything (PROGRESS §5.4
    /// T-5). Returns false when the ticket is gone and the picker should
    /// close.
    pub fn picker_focus_changed(&self) -> bool {
        let current = self.engine.ports().foreground.current();
        let mut inner = self.lock();
        let foreground = inner.picker.is_some() && current == inner.picker;
        inner.tickets.picker_foreground(foreground);
        !matches!(inner.tickets.state(), Some(State::Revoked(_)) | None)
    }

    fn picker_is_foreground(&self, inner: &Inner) -> bool {
        inner.picker.is_some() && self.engine.ports().foreground.current() == inner.picker
    }

    /// `appfill_view`.
    pub fn view(&self) -> Option<PickerView> {
        self.lock().view.clone()
    }

    /// Where the focused field is on screen, so the app can put the picker
    /// window under it (§9.1). Only while a fill ticket is alive; the
    /// rectangle goes to the window placement in Rust and never to the picker.
    pub fn anchor(&self) -> Option<Rect> {
        match &*self.lock().tickets.target()? {
            Target::Fill(snapshot) => Some(snapshot.focused.rect),
            Target::Copy { .. } | Target::Search => None,
        }
    }

    fn listed(inner: &Inner, item_id: &str) -> Result<(), Refusal> {
        let listed = inner.view.as_ref().is_some_and(|v| v.rows.iter().any(|r| r.id == item_id));
        if listed {
            Ok(())
        } else {
            Err(Refusal::new(Reason::InvalidTicket, Detail::UnknownItem))
        }
    }

    /// `appfill_choose`. `Err`: not accepted, nothing happened (and unless the
    /// ticket itself was bad, it can still be used). `Ok`: the ticket is
    /// spent and the result says what was entered. Blocks.
    pub fn choose(
        &self,
        ticket: &str,
        item_id: &str,
        kind: SecretKind,
        link: bool,
        caller_label: &str,
    ) -> Result<Chosen, Refusal> {
        let target = {
            let mut inner = self.lock();
            Self::listed(&inner, item_id)?;
            let foreground = self.picker_is_foreground(&inner);
            inner.tickets.choose(ticket, caller_label, foreground)?
        };
        let Target::Fill(snapshot) = &*target else {
            // Cannot happen: only a fill ticket passes `choose`.
            self.lock().tickets.finish();
            return Err(Refusal::new(Reason::InvalidTicket, Detail::WrongMode));
        };

        // Values first, so the time between the re-check and SetValue is short.
        let outcome = match self.fetch(item_id, kind) {
            // Locked or cancelled while the vault was answering: the values
            // are dropped (and wiped) without touching the target.
            Ok(payload) => {
                // The lock is released before the fill starts.
                let still_filling = self.lock().tickets.still_filling();
                match still_filling {
                    Ok(()) => self.engine.fill(snapshot, payload),
                    Err(refusal) => FillOutcome::Refused(refusal),
                }
            }
            Err(refusal) => FillOutcome::Refused(refusal),
        };

        let succeeded = matches!(&outcome, FillOutcome::Done(report) if report.succeeded());
        let mut linked = None;
        if succeeded {
            // Best effort: the values are in; a failed bookkeeping call must
            // not turn that into an error.
            let _ = self.relay.used(item_id);
            if link {
                linked = Some(target.link().is_some_and(|app| self.relay.link(item_id, &app).unwrap_or(false)));
            }
        }

        let mut inner = self.lock();
        inner.tickets.finish();
        let (reason, detail, result) = match &outcome {
            FillOutcome::Refused(r) => (Some(r.reason), Some(r.detail), Some(FillSummary::Failed)),
            FillOutcome::Done(report) => (None, None, Some(report.summary())),
        };
        let base = inner.view.take();
        let view = PickerView {
            ticket: None,
            kind: ViewKind::Result,
            reason,
            detail,
            ui: base.as_ref().map(|v| v.ui.clone()).unwrap_or_default(),
            app: base.and_then(|v| v.app),
            field: Some(snapshot.focused.kind()),
            password_field_found: false,
            linkable: false,
            linked: 0,
            rows: Vec::new(),
            result,
        };
        inner.view = Some(view.clone());
        Ok(Chosen { outcome, linked, view })
    }

    fn fetch(&self, item_id: &str, kind: SecretKind) -> Result<SecretPayload, Refusal> {
        let payload = self.relay.secret(item_id, kind).map_err(relay_refusal)?;
        // The vault must answer what was asked, nothing else.
        match (kind, &payload) {
            (SecretKind::Login, SecretPayload::Login { .. }) | (SecretKind::Totp, SecretPayload::Totp { .. }) => {
                Ok(payload)
            }
            _ => Err(Refusal::new(Reason::RelayFailed, Detail::RelayShape)),
        }
    }

    /// `appfill_copy`: hands back the one value to put on the clipboard (the
    /// app's clipboard code adds the history exclusion and the timed clear).
    /// Never touches the target window. Blocks.
    pub fn copy(
        &self,
        ticket: &str,
        item_id: &str,
        field: CopyField,
        link: bool,
        caller_label: &str,
    ) -> Result<Secret, Refusal> {
        let target = {
            let mut inner = self.lock();
            Self::listed(&inner, item_id)?;
            let foreground = self.picker_is_foreground(&inner);
            inner.tickets.copy(ticket, caller_label, foreground)?
        };
        let kind = if field == CopyField::Totp { SecretKind::Totp } else { SecretKind::Login };
        let value = match (field, self.fetch(item_id, kind)?) {
            (CopyField::Password, SecretPayload::Login { password, .. }) => password,
            (CopyField::Username, SecretPayload::Login { username, .. }) => username,
            (CopyField::Totp, SecretPayload::Totp { code }) => code,
            _ => return Err(Refusal::new(Reason::RelayFailed, Detail::RelayShape)),
        };
        if value.is_empty() {
            return Err(Refusal::new(Reason::RelayFailed, Detail::RelayShape));
        }
        // Locked, cancelled or expired while the vault was answering: the
        // value is dropped (and wiped) here and never reaches the clipboard.
        self.lock().tickets.still_copying(ticket)?;
        if link {
            if let Some(app) = target.link() {
                let _ = self.relay.link(item_id, &app);
                // Saving the link is another round trip to the vault: the
                // ticket may have ended during it, too. Last check before
                // the value leaves.
                self.lock().tickets.still_copying(ticket)?;
            }
        }
        Ok(value)
    }

    /// `appfill_cancel` (Esc, the close button).
    pub fn cancel(&self, ticket: &str, caller_label: &str) -> Result<(), Refusal> {
        let mut inner = self.lock();
        inner.tickets.cancel(ticket, caller_label)?;
        inner.view = None;
        Ok(())
    }

    /// The picker window was closed by other means.
    pub fn picker_closed(&self) {
        let mut inner = self.lock();
        inner.picker = None;
        inner.view = None;
        if !matches!(inner.tickets.state(), Some(State::Filling)) {
            inner.tickets.revoke(RevokeCause::Cancelled);
        }
    }

    /// Akari locked (manual, auto-lock, Win+L) or the PC is going to sleep:
    /// the ticket is gone at every stage. Returns true if a picker should be
    /// closed.
    pub fn revoke(&self, cause: RevokeCause) -> bool {
        let mut inner = self.lock();
        inner.tickets.revoke(cause);
        inner.view.take().is_some()
    }

    /// Call on a timer (about once a second). `Some` once, when the ticket
    /// has just expired: show it, then close the picker.
    pub fn tick(&self) -> Option<PickerView> {
        let mut inner = self.lock();
        let refusal = inner.tickets.poll_expiry()?;
        let ui = inner.view.as_ref().map(|v| v.ui.clone()).unwrap_or_default();
        let view = info_view(refusal, None, ui);
        inner.view = Some(view.clone());
        Some(view)
    }
}

fn relay_refusal(e: RelayError) -> Refusal {
    match e {
        RelayError::Locked => Refusal::bare(Reason::Locked),
        RelayError::Timeout => Refusal::new(Reason::RelayFailed, Detail::RelayTimeout),
        RelayError::Failed => Refusal::new(Reason::RelayFailed, Detail::RelayError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::FieldResult;
    use crate::fakes::{item, linked_item, World, PICKER};
    use crate::matching::Strength;
    use crate::ports::ProcessError;
    use crate::snapshot::TokenFacts;
    use crate::ticket::{CHOOSE_LIMIT, PICKER_LABEL, UNLOCK_LIMIT, VISIBLE_FOR};
    use crate::web::{AncestryProbe, DocScheme, DocumentProbe};
    use std::time::Duration;

    fn show(o: HotkeyOutcome) -> PickerView {
        match o {
            HotkeyOutcome::Show(v) => *v,
            other => panic!("expected a view, got {other:?}"),
        }
    }

    /// Shortcut, picker shown and in front for 500 ms.
    fn open(w: &World) -> PickerView {
        let view = show(w.hotkey());
        w.picker_up();
        view
    }

    fn ticket(view: &PickerView) -> &str {
        view.ticket.as_deref().expect("a ticket")
    }

    fn make_elevated(w: &World) {
        let high = TokenFacts { integrity_rid: 0x3000, elevated: true, ..World::token() };
        w.edit(|s| s.process = Ok(World::process_with(high.clone(), r"C:\Program Files\Example\example.exe")));
    }

    #[test]
    fn a_shortcut_on_a_login_field_shows_ranked_rows_and_no_secret() {
        let w = World::login_form();
        w.relay_items(vec![
            item("other", "Other"),
            linked_item("warned", "Example (old signer)", Some("Old Corp")),
            linked_item("strong", "Example", Some("Example Corp")),
        ]);
        let view = show(w.hotkey());
        assert_eq!(view.kind, ViewKind::Fill);
        assert_eq!(view.ticket.as_ref().unwrap().len(), 32);
        assert_eq!(view.field, Some(FieldKind::Username));
        assert!(view.password_field_found);
        assert!(view.linkable);
        assert_eq!(view.linked, 2);
        let ids: Vec<&str> = view.rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["strong", "warned", "other"]);
        assert_eq!(view.rows[0].strength, Some(Strength::Strong));
        assert_eq!(view.rows[1].warning, Some(WarningCode::SignerChanged));
        let app = view.app.as_ref().unwrap();
        assert_eq!(app.name, "Example App");
        assert_eq!(app.signer.as_deref(), Some("Example Corp"));
        assert_eq!(app.warnings, [WarningCode::SignerChanged]);
        assert_eq!(app.previous_signer.as_deref(), Some("Old Corp"));

        let json = serde_json::to_string(&view).unwrap();
        for secret in ["pw-of-", "user-secret-of-", "code-of-"] {
            assert!(!json.contains(secret), "{json}");
        }
        assert!(json.contains("\"passwordFieldFound\":true"));
        assert_eq!(w.coordinator().view(), Some(view));
    }

    #[test]
    fn an_unsigned_app_is_warned_about_every_time() {
        let w = World::login_form();
        w.edit(|s| s.signature = SignatureResult::None);
        w.relay_items(vec![
            linked_item("was-signed", "Example", Some("Example Corp")),
            linked_item("never-signed", "Example 2", None),
        ]);
        let view = show(w.hotkey());
        let app = view.app.unwrap();
        assert_eq!(app.signature, "none");
        assert_eq!(app.signer, None);
        assert_eq!(app.warnings, [WarningCode::Unsigned, WarningCode::SignatureLost]);
        // Same name without the signer is still listed as linked, with the warning.
        assert_eq!(view.linked, 2);
        assert!(view.rows.iter().all(|r| r.strength == Some(Strength::Warned)));
    }

    #[test]
    fn web_content_gets_a_notice_only_with_no_rows_and_no_ticket() {
        let w = World::login_form();
        w.relay_items(vec![linked_item("strong", "Example", Some("Example Corp"))]);
        w.edit(|s| {
            s.el("user").probe.ancestry = AncestryProbe {
                documents: vec![DocumentProbe {
                    runtime_id: crate::snapshot::RuntimeId(vec![7]),
                    scheme: DocScheme::from_value("https://example.com/"),
                }],
                reached_window: true,
            }
        });
        let view = show(w.hotkey());
        assert_eq!(view.kind, ViewKind::Info);
        assert_eq!(view.reason, Some(Reason::WebContent));
        assert_eq!(view.ticket, None);
        assert!(view.rows.is_empty());
        assert_eq!(view.linked, 0);
        // The vault was not even asked.
        assert_eq!(w.relay_calls(), [] as [&str; 0]);
        // And nothing can be chosen or copied.
        w.picker_up();
        assert!(w.coordinator().choose("x", "strong", SecretKind::Login, false, PICKER_LABEL).is_err());
        assert!(w.coordinator().copy("x", "strong", CopyField::Password, false, PICKER_LABEL).is_err());
    }

    #[test]
    fn info_only_reasons_issue_no_ticket() {
        let cases: [(crate::fakes::Change, Reason); 4] = [
            (|s| s.own.pid = s.window.as_ref().unwrap().pid, Reason::SelfWindow),
            (|s| s.own.token.elevated = true, Reason::SelfElevated),
            (|s| s.process = Ok(World::process_with(World::token(), r"C:\Apps\firefox.exe")), Reason::Browser),
            (|s| s.el("user").probe.is_read_only = Some(true), Reason::ReadOnly),
        ];
        for (change, reason) in cases {
            let w = World::login_form();
            w.edit(change);
            let view = show(w.hotkey());
            assert_eq!((view.kind, view.reason, view.ticket.is_none()), (ViewKind::Info, Some(reason), true));
            assert!(view.rows.is_empty());
        }
    }

    #[test]
    fn copy_reasons_get_rows_and_a_copy_ticket() {
        let w = World::login_form();
        make_elevated(&w);
        w.relay_items(vec![item("other", "Other"), linked_item("strong", "Example", Some("Example Corp"))]);
        let view = open(&w);
        assert_eq!(view.kind, ViewKind::Copy);
        assert_eq!(view.reason, Some(Reason::Elevated));
        assert_eq!(view.rows[0].id, "strong");
        assert_eq!(view.field, None);

        // A copy ticket never fills.
        let e = w.coordinator().choose(ticket(&view), "strong", SecretKind::Login, false, PICKER_LABEL).unwrap_err();
        assert_eq!((e.reason, e.detail), (Reason::InvalidTicket, Detail::WrongMode));

        // It copies, more than once, and UI Automation is never involved.
        let c = w.coordinator();
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Password, false, PICKER_LABEL).unwrap().expose(),
            "pw-of-strong"
        );
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Username, false, PICKER_LABEL).unwrap().expose(),
            "user-secret-of-strong"
        );
        assert_eq!(
            c.copy(ticket(&view), "other", CopyField::Totp, false, PICKER_LABEL).unwrap().expose(),
            "code-of-other"
        );
        assert!(!w.all_calls().iter().any(|c| c.starts_with("uia.") || c == "restore"));
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Password, false, "main").unwrap_err().detail,
            Detail::WrongWindow
        );
    }

    #[test]
    fn the_quick_search_lists_every_login_and_only_copies() {
        let w = World::login_form();
        w.relay_items(vec![item("other", "Other"), linked_item("strong", "Example", Some("Example Corp"))]);
        let view = show(w.coordinator().search());
        assert_eq!(view.kind, ViewKind::Search);
        assert_eq!(
            (view.reason, view.detail, view.field, view.app.as_ref()),
            (None, None, None, None),
            "no app was looked at"
        );
        assert_eq!((view.linkable, view.linked), (false, 0), "nothing counts as linked");
        assert_eq!(view.rows.len(), 2);
        assert_eq!(w.coordinator().anchor(), None);
        // Nothing of the app in front was read: no UI Automation, no process, no signer.
        assert!(w.all_calls().is_empty(), "{:?}", w.all_calls());
        assert_eq!(w.signer_calls(), 0);
        assert!(!serde_json::to_string(&view).unwrap().contains("pw-of"), "no secret in the view");

        // The same guard as every list: half a second in front first.
        let c = w.coordinator();
        let early = c.copy(ticket(&view), "strong", CopyField::Password, false, PICKER_LABEL).unwrap_err();
        assert_eq!(early.reason, Reason::TooEarly);
        w.picker_up();
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Password, false, PICKER_LABEL).unwrap().expose(),
            "pw-of-strong"
        );
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Username, false, PICKER_LABEL).unwrap().expose(),
            "user-secret-of-strong"
        );
        assert_eq!(
            c.copy(ticket(&view), "other", CopyField::Totp, false, PICKER_LABEL).unwrap().expose(),
            "code-of-other"
        );
        // "Link this app" has no app to link to.
        c.copy(ticket(&view), "strong", CopyField::Password, true, PICKER_LABEL).unwrap();
        assert!(w.relay_links().is_empty());
        // A search ticket never fills, and only the picker may use it.
        let e = c.choose(ticket(&view), "strong", SecretKind::Login, false, PICKER_LABEL).unwrap_err();
        assert_eq!((e.reason, e.detail), (Reason::InvalidTicket, Detail::WrongMode));
        assert_eq!(
            c.copy(ticket(&view), "strong", CopyField::Password, false, "main").unwrap_err().detail,
            Detail::WrongWindow
        );
        assert!(!w.all_calls().iter().any(|c| c.starts_with("uia.") || c == "restore"));
    }

    #[test]
    fn the_quick_search_ends_like_any_list() {
        let w = World::login_form();
        w.relay_items(vec![item("other", "Other")]);
        // Lost the foreground.
        let view = show(w.coordinator().search());
        w.picker_up();
        w.edit(|s| s.foreground = Some(w.hwnd()));
        assert!(!w.coordinator().picker_focus_changed());
        assert_eq!(
            w.coordinator().copy(ticket(&view), "other", CopyField::Password, false, PICKER_LABEL).unwrap_err().reason,
            Reason::InvalidTicket
        );
        // A lock.
        let view = show(w.coordinator().search());
        w.picker_up();
        assert!(w.coordinator().revoke(RevokeCause::Locked), "the window is to close");
        assert!(w.coordinator().copy(ticket(&view), "other", CopyField::Password, false, PICKER_LABEL).is_err());
        // 30 seconds.
        let view = show(w.coordinator().search());
        w.picker_up();
        w.advance(CHOOSE_LIMIT);
        assert_eq!(w.coordinator().tick().map(|v| (v.kind, v.reason)), Some((ViewKind::Info, Some(Reason::Expired))));
        assert!(w.coordinator().copy(ticket(&view), "other", CopyField::Password, false, PICKER_LABEL).is_err());
    }

    #[test]
    fn the_quick_search_waits_for_the_unlock_and_is_not_asked_twice() {
        let w = World::login_form();
        w.relay_items(vec![item("other", "Other")]);
        w.relay_locked(true);
        assert_eq!(w.coordinator().search(), HotkeyOutcome::NeedsUnlock);
        w.relay_locked(false);
        let view = show(w.coordinator().unlocked());
        assert_eq!(view.kind, ViewKind::Search);
        w.picker_up();
        // A list that is up is not replaced, by either shortcut.
        assert_eq!(w.coordinator().search(), HotkeyOutcome::Ignored);
        assert_eq!(w.hotkey(), HotkeyOutcome::Ignored);
        assert_eq!(
            w.coordinator().copy(ticket(&view), "other", CopyField::Password, false, PICKER_LABEL).unwrap().expose(),
            "pw-of-other"
        );
        // Closed: the next search gets a new ticket.
        w.coordinator().picker_closed();
        let again = show(w.coordinator().search());
        assert_ne!(again.ticket, view.ticket);
    }

    #[test]
    fn a_vault_that_does_not_answer_the_search_is_reported() {
        let w = World::login_form();
        w.relay_fail_index(Some(RelayError::Timeout));
        let view = show(w.coordinator().search());
        assert_eq!((view.kind, view.reason, view.ticket), (ViewKind::Info, Some(Reason::RelayFailed), None));
    }

    #[test]
    fn an_unidentified_app_gets_the_plain_list_for_copying() {
        let w = World::login_form();
        w.edit(|s| s.process = Err(ProcessError::Open));
        w.relay_items(vec![linked_item("strong", "Example", Some("Example Corp"))]);
        let view = show(w.hotkey());
        assert_eq!((view.kind, view.reason), (ViewKind::Copy, Some(Reason::Unverifiable)));
        assert_eq!(view.linked, 0);
        assert_eq!(view.app, None);
        assert!(!view.linkable);
        assert_eq!(view.rows[0].strength, None);
    }

    #[test]
    fn choosing_fills_marks_the_login_used_and_spends_the_ticket() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.view.kind, ViewKind::Result);
        assert_eq!(chosen.view.result, Some(FillSummary::UsernameAndPassword));
        assert_eq!(chosen.view.ticket, None);
        assert_eq!(chosen.linked, None);
        assert_eq!(w.value("user"), "user-secret-of-a");
        assert_eq!(w.value("pass"), "pw-of-a");
        assert_eq!(w.relay_calls(), ["index", "secret a login", "used a"]);

        // The same ticket again: refused, and nothing is fetched or entered.
        let e = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err();
        assert_eq!(e.reason, Reason::InvalidTicket);
        assert_eq!(w.relay_calls().len(), 3);
        let text = format!("{chosen:?}");
        assert!(!text.contains("pw-of-a") && !text.contains("user-secret-of-a"), "{text}");
    }

    #[test]
    fn a_code_is_fetched_as_a_code() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Totp, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::Code));
        assert_eq!(w.value("user"), "code-of-a");
        assert_eq!(w.relay_calls()[1], "secret a totp");
    }

    #[test]
    fn link_stores_exe_and_signer_from_the_snapshot_with_no_title() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, true, PICKER_LABEL).unwrap();
        assert_eq!(chosen.linked, Some(true));
        assert_eq!(
            w.relay_links(),
            [(
                "a".to_string(),
                AppLink { exe: "example.exe".into(), signer: Some("Example Corp".into()), title: None }
            )]
        );
    }

    #[test]
    fn a_failed_fill_is_not_marked_used_and_not_linked() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        w.edit(|s| s.el("user").max_len = Some(3));
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, true, PICKER_LABEL).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::UsernameUnverified));
        assert_eq!(chosen.linked, None);
        assert_eq!(w.relay_calls(), ["index", "secret a login"]);
        // Failed or not, the ticket is spent.
        assert!(w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_err());
    }

    #[test]
    fn a_target_that_changed_is_reported_and_nothing_is_entered() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        w.edit(|s| s.focus_sequence = vec!["pass".into()]);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.outcome, FillOutcome::Refused(Refusal::new(Reason::TargetChanged, Detail::FocusDiffers)));
        assert_eq!(chosen.view.reason, Some(Reason::TargetChanged));
        assert_eq!(chosen.view.result, Some(FillSummary::Failed));
        assert_eq!((w.value("user"), w.value("pass")), (String::new(), String::new()));
        assert!(!w.relay_calls().iter().any(|c| c.starts_with("used")));
    }

    #[test]
    fn the_wrong_window_a_wrong_id_or_an_unlisted_item_do_not_spend_the_ticket() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let c = w.coordinator();
        for label in ["main", "appfill", ""] {
            assert_eq!(
                c.choose(ticket(&view), "a", SecretKind::Login, false, label).unwrap_err().detail,
                Detail::WrongWindow
            );
        }
        assert_eq!(
            c.choose(&"f".repeat(32), "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err().detail,
            Detail::UnknownTicket
        );
        assert_eq!(
            c.choose(ticket(&view), "not-listed", SecretKind::Login, false, PICKER_LABEL).unwrap_err().detail,
            Detail::UnknownItem
        );
        assert_eq!(w.relay_calls(), ["index"]);
        assert!(c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_ok());
    }

    #[test]
    fn a_choice_needs_the_picker_in_front_for_500_ms() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = show(w.hotkey());
        let c = w.coordinator();
        // Shown and in front, but only just.
        w.edit(|s| s.foreground = Some(PICKER));
        c.picker_shown(PICKER);
        w.advance(VISIBLE_FOR - Duration::from_millis(1));
        assert_eq!(
            c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err().reason,
            Reason::TooEarly
        );
        w.advance(Duration::from_millis(1));
        // Long enough, but another app's window covers it right now.
        w.edit(|s| s.foreground = Some(WindowId(0x4444)));
        assert_eq!(
            c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err().detail,
            Detail::PickerNotForeground
        );
        assert_eq!(w.relay_calls(), ["index"]);
    }

    #[test]
    fn losing_the_foreground_before_choosing_cancels() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let c = w.coordinator();
        // A focus event while the picker is still the foreground window
        // (focus moved to its WebView child) changes nothing.
        assert!(c.picker_focus_changed());
        w.edit(|s| s.foreground = Some(WindowId(0x4444)));
        assert!(!c.picker_focus_changed());
        w.edit(|s| s.foreground = Some(PICKER));
        assert!(c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_err());
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn a_second_shortcut_is_ignored_while_the_picker_is_up() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        assert_eq!(w.hotkey(), HotkeyOutcome::Ignored);
        // The first ticket is untouched.
        assert!(w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_ok());
        // After the fill a new shortcut works again.
        w.edit(|s| s.foreground = Some(s.window.as_ref().unwrap().hwnd));
        assert!(matches!(w.hotkey(), HotkeyOutcome::Show(_)));
    }

    #[test]
    fn the_ticket_expires_after_30_seconds() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let c = w.coordinator();
        w.advance(CHOOSE_LIMIT - VISIBLE_FOR - Duration::from_millis(1));
        assert_eq!(c.tick(), None);
        w.advance(Duration::from_millis(1));
        let expired = c.tick().unwrap();
        assert_eq!((expired.kind, expired.reason), (ViewKind::Info, Some(Reason::Expired)));
        assert_eq!(c.tick(), None);
        let e = c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err();
        // The rows are gone with the view, so the item is no longer listed.
        assert_eq!(e.reason, Reason::InvalidTicket);
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn locked_waits_for_the_unlock_then_shows_the_rows() {
        let w = World::login_form();
        w.relay_items(vec![linked_item("strong", "Example", Some("Example Corp"))]);
        w.relay_locked(true);
        assert_eq!(w.hotkey(), HotkeyOutcome::NeedsUnlock);
        assert_eq!(w.coordinator().view(), None);
        // Still locked: keep waiting.
        assert_eq!(w.coordinator().unlocked(), HotkeyOutcome::NeedsUnlock);
        w.advance(Duration::from_secs(60));
        w.relay_locked(false);
        let view = show(w.coordinator().unlocked());
        assert_eq!(view.kind, ViewKind::Fill);
        assert_eq!(view.rows[0].id, "strong");
        w.picker_up();
        // 60 s were spent unlocking; the 30 s to choose started afterwards.
        w.advance(Duration::from_secs(20));
        assert!(w.coordinator().choose(ticket(&view), "strong", SecretKind::Login, false, PICKER_LABEL).is_ok());
        assert_eq!(w.value("pass"), "pw-of-strong");
    }

    #[test]
    fn waiting_more_than_90_seconds_for_the_unlock_cancels() {
        let w = World::login_form();
        w.relay_locked(true);
        assert_eq!(w.hotkey(), HotkeyOutcome::NeedsUnlock);
        w.advance(UNLOCK_LIMIT);
        let expired = w.coordinator().tick().unwrap();
        assert_eq!((expired.reason, expired.detail), (Some(Reason::Expired), Some(Detail::UnlockLimit)));
        w.relay_locked(false);
        assert_eq!(w.coordinator().unlocked(), HotkeyOutcome::Ignored);
    }

    #[test]
    fn a_target_that_went_away_during_the_unlock_is_not_offered() {
        let w = World::login_form();
        w.relay_locked(true);
        assert_eq!(w.hotkey(), HotkeyOutcome::NeedsUnlock);
        w.relay_locked(false);
        w.edit(|s| s.window = None);
        let view = show(w.coordinator().unlocked());
        assert_eq!((view.kind, view.reason), (ViewKind::Info, Some(Reason::TargetChanged)));
    }

    #[test]
    fn a_refused_target_does_not_ask_for_the_master_password() {
        let w = World::login_form();
        w.relay_locked(true);
        w.edit(|s| s.process = Ok(World::process_with(World::token(), r"C:\Apps\chrome.exe")));
        let view = show(w.hotkey());
        assert_eq!(view.reason, Some(Reason::Browser));
        assert_eq!(w.relay_calls(), [] as [&str; 0]);
    }

    #[test]
    fn locking_while_the_vault_answers_enters_nothing() {
        for cause in [RevokeCause::Locked, RevokeCause::Sleep] {
            let w = World::login_form();
            w.relay_items(vec![item("a", "A")]);
            let view = open(&w);
            let c = w.coordinator();
            let on_secret = c.clone();
            w.relay_on_secret(move || {
                on_secret.revoke(cause);
            });
            let chosen = c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap();
            assert_eq!(chosen.outcome, FillOutcome::Refused(Refusal::bare(Reason::Locked)));
            assert_eq!((w.value("user"), w.value("pass")), (String::new(), String::new()));
            assert!(!w.all_calls().iter().any(|c| c == "restore" || c.starts_with("uia.set")));
        }
    }

    #[test]
    fn locking_while_the_vault_answers_copies_nothing() {
        for cause in [RevokeCause::Locked, RevokeCause::Sleep] {
            let w = World::login_form();
            make_elevated(&w);
            w.relay_items(vec![linked_item("strong", "Example", Some("Example Corp"))]);
            let view = open(&w);
            assert_eq!(view.kind, ViewKind::Copy);
            let c = w.coordinator();
            let on_secret = c.clone();
            w.relay_on_secret(move || {
                on_secret.revoke(cause);
            });
            let refused = c.copy(ticket(&view), "strong", CopyField::Password, true, PICKER_LABEL).unwrap_err();
            assert_eq!(refused, Refusal::bare(Reason::Locked));
            assert!(
                !w.relay_calls().iter().any(|c| c.starts_with("link")),
                "nothing is linked for a copy that did not happen"
            );
        }
    }

    #[test]
    fn locking_while_the_link_is_saved_copies_nothing() {
        for cause in [RevokeCause::Locked, RevokeCause::Sleep] {
            let w = World::login_form();
            make_elevated(&w);
            w.relay_items(vec![item("other", "Other")]);
            let view = open(&w);
            assert_eq!(view.kind, ViewKind::Copy);
            let c = w.coordinator();
            let on_link = c.clone();
            w.relay_on_link(move || {
                on_link.revoke(cause);
            });
            let refused = c.copy(ticket(&view), "other", CopyField::Password, true, PICKER_LABEL).unwrap_err();
            assert_eq!(refused, Refusal::bare(Reason::Locked));
            assert!(
                w.relay_calls().iter().any(|c| c.starts_with("link")),
                "the lock came while the link was being saved"
            );
        }
    }

    #[test]
    fn cancelling_while_the_vault_answers_copies_nothing() {
        let w = World::login_form();
        make_elevated(&w);
        w.relay_items(vec![linked_item("strong", "Example", Some("Example Corp"))]);
        let view = open(&w);
        let c = w.coordinator();
        let on_secret = c.clone();
        w.relay_on_secret(move || {
            on_secret.picker_closed();
        });
        assert!(c.copy(ticket(&view), "strong", CopyField::Password, false, PICKER_LABEL).is_err());
    }

    #[test]
    fn lock_and_sleep_revoke_the_ticket() {
        for cause in [RevokeCause::Locked, RevokeCause::Sleep] {
            let w = World::login_form();
            w.relay_items(vec![item("a", "A")]);
            let view = open(&w);
            assert!(w.coordinator().revoke(cause), "the picker should close");
            assert_eq!(w.coordinator().view(), None);
            assert!(w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_err());
            assert_eq!(w.relay_calls(), ["index"]);
        }
    }

    #[test]
    fn cancel_ends_the_ticket() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        let c = w.coordinator();
        assert!(c.cancel(ticket(&view), "main").is_err());
        assert!(c.cancel(ticket(&view), PICKER_LABEL).is_ok());
        assert!(c.choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_err());
        assert_eq!(w.relay_calls(), ["index"]);
    }

    #[test]
    fn a_vault_that_does_not_answer_is_reported() {
        let w = World::login_form();
        w.relay_fail_index(Some(RelayError::Timeout));
        let view = show(w.hotkey());
        assert_eq!(
            (view.kind, view.reason, view.detail),
            (ViewKind::Info, Some(Reason::RelayFailed), Some(Detail::RelayTimeout))
        );

        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        w.relay_fail_secret(Some(RelayError::Failed));
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.outcome, FillOutcome::Refused(Refusal::new(Reason::RelayFailed, Detail::RelayError)));
        assert_eq!(w.value("user"), "");
        // Spent all the same: start again from the shortcut.
        w.relay_fail_secret(None);
        assert!(w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).is_err());
    }

    #[test]
    fn a_reply_of_the_wrong_kind_is_not_entered() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        let view = open(&w);
        w.relay_answer_wrong_kind(true);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Totp, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.outcome, FillOutcome::Refused(Refusal::new(Reason::RelayFailed, Detail::RelayShape)));
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn the_password_only_result_on_a_password_field() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        w.edit(|s| s.focus_sequence = vec!["pass".into()]);
        let view = open(&w);
        assert_eq!(view.field, Some(FieldKind::Password));
        assert!(!view.password_field_found);
        let chosen = w.coordinator().choose(ticket(&view), "a", SecretKind::Login, false, PICKER_LABEL).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::PasswordOnly));
        let FillOutcome::Done(report) = chosen.outcome else { panic!() };
        assert_eq!(report.username, FieldResult::NotAttempted);
        assert_eq!(w.value("user"), "");
    }

    #[test]
    fn the_anchor_is_the_focused_field_of_a_live_fill_ticket_only() {
        let w = World::login_form();
        w.relay_items(vec![item("a", "A")]);
        assert_eq!(w.coordinator().anchor(), None, "no ticket yet");
        let view = open(&w);
        assert!(w.coordinator().anchor().is_some());
        w.coordinator().cancel(ticket(&view), PICKER_LABEL).unwrap();
        assert_eq!(w.coordinator().anchor(), None, "gone with the ticket");

        // The copy hint has no field to sit under.
        let w = World::login_form();
        make_elevated(&w);
        assert_eq!(open(&w).kind, ViewKind::Copy);
        assert_eq!(w.coordinator().anchor(), None);
    }
}
