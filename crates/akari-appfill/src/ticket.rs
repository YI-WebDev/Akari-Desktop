//! The one-use permission issued at the shortcut (docs/APP-FILL.md §5).
//!
//! At most one ticket is alive. It lives in memory only, expires by the
//! injected monotonic clock, and can be chosen exactly once.

use crate::clock::Clock;
use crate::reason::{Detail, Reason, Refusal};
use std::sync::Arc;
use std::time::Duration;

/// The only window allowed to use a ticket (PROGRESS §5.3 A-5: `picker`).
pub const PICKER_LABEL: &str = "picker";

/// Time to choose, from when the picker is shown.
pub const CHOOSE_LIMIT: Duration = Duration::from_secs(30);
/// Time to unlock, from the shortcut. Only while waiting for the unlock.
pub const UNLOCK_LIMIT: Duration = Duration::from_secs(90);
/// Hard limit from the shortcut, whatever the stage.
pub const TOTAL_LIMIT: Duration = Duration::from_secs(120);
/// The picker must have been in front this long before a choice counts
/// (same value as the extension's `VISIBLE_MS`, §5.5).
pub const VISIBLE_FOR: Duration = Duration::from_millis(500);

/// 128 random bits, shown to the picker as 32 hex digits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TicketId([u8; 16]);

impl TicketId {
    pub fn to_hex(self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Compares without stopping at the first difference.
    fn matches_hex(self, hex: &str) -> bool {
        let mine = self.to_hex();
        let (a, b) = (mine.as_bytes(), hex.as_bytes());
        let mut diff = a.len() ^ b.len();
        for (i, mine) in a.iter().enumerate() {
            diff |= usize::from(mine ^ b.get(i).copied().unwrap_or(0));
        }
        diff == 0
    }
}

impl std::fmt::Debug for TicketId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The id is a capability; keep it out of logs.
        f.write_str("TicketId(..)")
    }
}

/// Where ticket ids come from. The real one asks the OS.
pub trait Entropy: Send + Sync {
    fn ticket_id(&self) -> [u8; 16];
}

pub struct OsEntropy;

impl Entropy for OsEntropy {
    fn ticket_id(&self) -> [u8; 16] {
        let mut id = [0u8; 16];
        // A guessable id would be worse than no ticket, so this must not degrade.
        getrandom::fill(&mut id).expect("the OS random number generator failed");
        id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fill,
    /// The copy hint (§11): may copy any number of times, can never fill.
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeCause {
    /// Esc, the close button, or the picker lost focus before a choice.
    Cancelled,
    Locked,
    Sleep,
    Expired(Detail),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    AwaitingUnlock,
    Selecting,
    Filling,
    Done,
    Revoked(RevokeCause),
}

struct Ticket<T> {
    id: TicketId,
    mode: Mode,
    state: State,
    target: Arc<T>,
    /// The shortcut press: the unlock and total limits count from here.
    hotkey_at: Duration,
    /// When the picker was shown: the choose limit counts from here.
    shown_at: Option<Duration>,
    /// Since when the picker has been the foreground window.
    focused_at: Option<Duration>,
}

/// Holds the single live ticket. `T` is whatever the ticket protects (the
/// snapshot); it never leaves through the id alone.
pub struct TicketStore<T> {
    clock: Arc<dyn Clock>,
    entropy: Arc<dyn Entropy>,
    ticket: Option<Ticket<T>>,
}

fn invalid(detail: Detail) -> Refusal {
    Refusal::new(Reason::InvalidTicket, detail)
}

impl<T> TicketStore<T> {
    pub fn new(clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> Self {
        TicketStore { clock, entropy, ticket: None }
    }

    /// Issues a ticket and revokes the previous one. `hotkey_at` is the
    /// moment the shortcut was pressed.
    pub fn issue(&mut self, target: T, mode: Mode, hotkey_at: Duration, locked: bool) -> TicketId {
        let id = TicketId(self.entropy.ticket_id());
        let state = if locked { State::AwaitingUnlock } else { State::Selecting };
        self.ticket =
            Some(Ticket { id, mode, state, target: Arc::new(target), hotkey_at, shown_at: None, focused_at: None });
        id
    }

    /// Applies the time limits. Returns the refusal once, when it trips.
    fn expire(&mut self) -> Option<Refusal> {
        let now = self.clock.now();
        let t = self.ticket.as_mut()?;
        let over = match t.state {
            State::AwaitingUnlock if now.saturating_sub(t.hotkey_at) >= UNLOCK_LIMIT => Some(Detail::UnlockLimit),
            State::AwaitingUnlock | State::Selecting if now.saturating_sub(t.hotkey_at) >= TOTAL_LIMIT => {
                Some(Detail::TotalLimit)
            }
            State::Selecting if t.shown_at.is_some_and(|s| now.saturating_sub(s) >= CHOOSE_LIMIT) => {
                Some(Detail::ChooseLimit)
            }
            _ => None,
        }?;
        t.state = State::Revoked(RevokeCause::Expired(over));
        Some(Refusal::new(Reason::Expired, over))
    }

    /// Call on a timer. `Some` exactly once, when the ticket has just expired.
    pub fn poll_expiry(&mut self) -> Option<Refusal> {
        self.expire()
    }

    pub fn state(&mut self) -> Option<State> {
        self.expire();
        self.ticket.as_ref().map(|t| t.state)
    }

    pub fn mode(&self) -> Option<Mode> {
        self.ticket.as_ref().map(|t| t.mode)
    }

    /// The id, while the ticket can still be used by the picker.
    pub fn live_id(&mut self) -> Option<TicketId> {
        match self.state()? {
            State::AwaitingUnlock | State::Selecting => self.ticket.as_ref().map(|t| t.id),
            _ => None,
        }
    }

    /// True while a second shortcut press must be ignored (§2.4): the picker
    /// is up, or a fill is running.
    pub fn is_busy(&mut self) -> bool {
        match self.state() {
            Some(State::Filling) => true,
            Some(State::Selecting) => self.ticket.as_ref().is_some_and(|t| t.shown_at.is_some()),
            _ => false,
        }
    }

    /// The protected target of the live ticket, without using it.
    pub fn target(&mut self) -> Option<Arc<T>> {
        match self.state()? {
            State::AwaitingUnlock | State::Selecting | State::Filling => self.ticket.as_ref().map(|t| t.target.clone()),
            _ => None,
        }
    }

    /// The vault was unlocked: the ticket moves on to selecting. The choose
    /// limit starts when the picker is shown.
    pub fn unlocked(&mut self) -> Result<Arc<T>, Refusal> {
        if let Some(expired) = self.expire() {
            return Err(expired);
        }
        let t = self.ticket.as_mut().ok_or(invalid(Detail::UnknownTicket))?;
        match t.state {
            State::AwaitingUnlock => {
                t.state = State::Selecting;
                Ok(t.target.clone())
            }
            State::Revoked(cause) => Err(revoked(cause)),
            _ => Err(invalid(Detail::WrongState)),
        }
    }

    /// The picker is on screen: the 30 seconds start now.
    pub fn picker_shown(&mut self) {
        let now = self.clock.now();
        if let Some(t) = self.ticket.as_mut() {
            if t.state == State::Selecting && t.shown_at.is_none() {
                t.shown_at = Some(now);
            }
        }
    }

    /// The picker became (`true`) or stopped being (`false`) the foreground
    /// window. Losing it before a choice cancels the ticket (§2.4); after the
    /// choice Akari itself moves the foreground, so nothing is cancelled.
    pub fn picker_foreground(&mut self, foreground: bool) {
        let now = self.clock.now();
        let Some(t) = self.ticket.as_mut() else { return };
        if foreground {
            if t.focused_at.is_none() {
                t.focused_at = Some(now);
            }
        } else {
            t.focused_at = None;
            if t.state == State::Selecting && t.shown_at.is_some() {
                t.state = State::Revoked(RevokeCause::Cancelled);
            }
        }
    }

    /// Checks shared by `choose` and `copy`. Never changes the state except
    /// for expiry.
    fn check(
        &mut self,
        id_hex: &str,
        caller_label: &str,
        picker_is_foreground: bool,
        mode: Mode,
    ) -> Result<&mut Ticket<T>, Refusal> {
        if caller_label != PICKER_LABEL {
            return Err(invalid(Detail::WrongWindow));
        }
        let expired = self.expire();
        let now = self.clock.now();
        let t = self.ticket.as_mut().ok_or(invalid(Detail::UnknownTicket))?;
        if !t.id.matches_hex(id_hex) {
            return Err(invalid(Detail::UnknownTicket));
        }
        if let Some(expired) = expired {
            return Err(expired);
        }
        match t.state {
            State::Selecting => {}
            State::Revoked(cause) => return Err(revoked(cause)),
            // Includes a second `choose`: once filling, the ticket is spent
            // even if the fill then fails (§5.3).
            _ => return Err(invalid(Detail::WrongState)),
        }
        if t.mode != mode {
            return Err(invalid(Detail::WrongMode));
        }
        if !picker_is_foreground {
            return Err(Refusal::new(Reason::TooEarly, Detail::PickerNotForeground));
        }
        match t.focused_at {
            Some(since) if now.saturating_sub(since) >= VISIBLE_FOR => Ok(t),
            _ => Err(Refusal::new(Reason::TooEarly, Detail::VisibleTooShort)),
        }
    }

    /// `appfill_choose`: validates and, in the same step, spends the ticket.
    /// A `TOO_EARLY` refusal leaves it usable; every later call after a
    /// success is refused.
    pub fn choose(&mut self, id_hex: &str, caller_label: &str, picker_is_foreground: bool) -> Result<Arc<T>, Refusal> {
        let t = self.check(id_hex, caller_label, picker_is_foreground, Mode::Fill)?;
        t.state = State::Filling;
        Ok(t.target.clone())
    }

    /// `appfill_copy`: allowed any number of times until the ticket ends.
    pub fn copy(&mut self, id_hex: &str, caller_label: &str, picker_is_foreground: bool) -> Result<Arc<T>, Refusal> {
        let t = self.check(id_hex, caller_label, picker_is_foreground, Mode::Copy)?;
        Ok(t.target.clone())
    }

    /// True if the fill that `choose` started may still go ahead (the ticket
    /// was not revoked while the values were being fetched).
    pub fn still_filling(&self) -> Result<(), Refusal> {
        match self.ticket.as_ref().map(|t| t.state) {
            Some(State::Filling) => Ok(()),
            Some(State::Revoked(cause)) => Err(revoked(cause)),
            _ => Err(invalid(Detail::WrongState)),
        }
    }

    /// True if the value that `copy` fetched may still be handed out: the
    /// same copy ticket is still open (not locked, slept, cancelled, expired
    /// or replaced while the vault was answering).
    pub fn still_copying(&mut self, id_hex: &str) -> Result<(), Refusal> {
        let expired = self.expire();
        let t = self.ticket.as_ref().ok_or(invalid(Detail::UnknownTicket))?;
        if !t.id.matches_hex(id_hex) {
            return Err(invalid(Detail::UnknownTicket));
        }
        if let Some(expired) = expired {
            return Err(expired);
        }
        match (t.state, t.mode) {
            (State::Selecting, Mode::Copy) => Ok(()),
            (State::Revoked(cause), _) => Err(revoked(cause)),
            _ => Err(invalid(Detail::WrongState)),
        }
    }

    /// The fill ended, whatever the result.
    pub fn finish(&mut self) {
        if let Some(t) = self.ticket.as_mut() {
            if t.state == State::Filling {
                t.state = State::Done;
            }
        }
    }

    /// `appfill_cancel` from the picker.
    pub fn cancel(&mut self, id_hex: &str, caller_label: &str) -> Result<(), Refusal> {
        if caller_label != PICKER_LABEL {
            return Err(invalid(Detail::WrongWindow));
        }
        match self.ticket.as_ref() {
            Some(t) if t.id.matches_hex(id_hex) => {
                self.revoke(RevokeCause::Cancelled);
                Ok(())
            }
            _ => Err(invalid(Detail::UnknownTicket)),
        }
    }

    /// Lock, sleep, closing the picker. A ticket that is done or already
    /// revoked keeps its state. (A newer ticket simply replaces the old one.)
    pub fn revoke(&mut self, cause: RevokeCause) {
        if let Some(t) = self.ticket.as_mut() {
            if matches!(t.state, State::AwaitingUnlock | State::Selecting | State::Filling) {
                t.state = State::Revoked(cause);
            }
        }
    }
}

fn revoked(cause: RevokeCause) -> Refusal {
    match cause {
        RevokeCause::Locked | RevokeCause::Sleep => Refusal::bare(Reason::Locked),
        RevokeCause::Expired(detail) => Refusal::new(Reason::Expired, detail),
        RevokeCause::Cancelled => invalid(Detail::WrongState),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// Ids 1, 2, 3… so tests can tell tickets apart.
    struct Counter(AtomicU8);

    impl Entropy for Counter {
        fn ticket_id(&self) -> [u8; 16] {
            [self.0.fetch_add(1, Ordering::Relaxed) + 1; 16]
        }
    }

    /// Stands for the snapshot a ticket protects.
    #[derive(Debug, PartialEq)]
    struct Target(&'static str);

    fn store() -> (Arc<ManualClock>, TicketStore<Target>) {
        let clock = Arc::new(ManualClock::new());
        (clock.clone(), TicketStore::new(clock, Arc::new(Counter(AtomicU8::new(0)))))
    }

    const MS: Duration = Duration::from_millis(1);
    const S: Duration = Duration::from_secs(1);

    /// A fill ticket with the picker shown and in front long enough.
    fn ready(clock: &ManualClock, s: &mut TicketStore<Target>) -> String {
        let id = s.issue(Target("target"), Mode::Fill, clock.now(), false).to_hex();
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR);
        id
    }

    fn reason(r: Result<Arc<Target>, Refusal>) -> (Reason, Detail) {
        let e = r.expect_err("should be refused");
        (e.reason, e.detail)
    }

    #[test]
    fn issue_then_choose_once() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        assert_eq!(id.len(), 32);
        assert_eq!(s.state(), Some(State::Selecting));
        assert_eq!(s.choose(&id, PICKER_LABEL, true).unwrap().0, "target");
        assert_eq!(s.state(), Some(State::Filling));
        // The second choose is refused, and still is after the fill ended.
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::WrongState));
        s.finish();
        assert_eq!(s.state(), Some(State::Done));
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::WrongState));
    }

    #[test]
    fn os_entropy_gives_distinct_ids() {
        let a = OsEntropy.ticket_id();
        let b = OsEntropy.ticket_id();
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 16]);
        assert_eq!(format!("{:?}", TicketId(a)), "TicketId(..)");
    }

    #[test]
    fn wrong_id_and_wrong_window_are_refused_without_spending() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        assert_eq!(
            reason(s.choose(&"0".repeat(32), PICKER_LABEL, true)),
            (Reason::InvalidTicket, Detail::UnknownTicket)
        );
        assert_eq!(reason(s.choose("", PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::UnknownTicket));
        assert_eq!(reason(s.choose(&id[..31], PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::UnknownTicket));
        for label in ["main", "appfill", "Picker", ""] {
            assert_eq!(reason(s.choose(&id, label, true)), (Reason::InvalidTicket, Detail::WrongWindow), "{label}");
        }
        assert!(s.choose(&id, PICKER_LABEL, true).is_ok());
    }

    #[test]
    fn choose_limit_is_30_seconds_from_shown() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), false).to_hex();
        // Before the picker is shown only the total limit runs.
        clock.advance(40 * S);
        assert_eq!(s.state(), Some(State::Selecting));
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(CHOOSE_LIMIT - MS);
        assert_eq!(s.poll_expiry(), None);
        clock.advance(MS);
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::Expired, Detail::ChooseLimit));
        assert_eq!(s.state(), Some(State::Revoked(RevokeCause::Expired(Detail::ChooseLimit))));
        // The expiry is reported once by the poll, and stays a refusal.
        assert_eq!(s.poll_expiry(), None);
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::Expired, Detail::ChooseLimit));
    }

    #[test]
    fn just_inside_30_seconds_still_works() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        clock.advance(CHOOSE_LIMIT - VISIBLE_FOR - MS);
        assert!(s.choose(&id, PICKER_LABEL, true).is_ok());
    }

    #[test]
    fn unlock_limit_is_90_seconds_from_the_shortcut() {
        let (clock, mut s) = store();
        s.issue(Target("t"), Mode::Fill, clock.now(), true);
        assert_eq!(s.state(), Some(State::AwaitingUnlock));
        clock.advance(UNLOCK_LIMIT - MS);
        assert_eq!(s.poll_expiry(), None);
        clock.advance(MS);
        assert_eq!(s.poll_expiry(), Some(Refusal::new(Reason::Expired, Detail::UnlockLimit)));
        assert_eq!(s.unlocked().unwrap_err(), Refusal::new(Reason::Expired, Detail::UnlockLimit));
    }

    #[test]
    fn unlocking_restarts_the_30_seconds_but_not_the_120() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), true).to_hex();
        clock.advance(89 * S);
        assert_eq!(s.unlocked().unwrap().0, "t");
        s.picker_shown();
        s.picker_foreground(true);
        // 89 s + 30 s = 119 s: the choose limit trips first here.
        clock.advance(CHOOSE_LIMIT - MS);
        assert!(s.poll_expiry().is_none());
        assert!(s.choose(&id, PICKER_LABEL, true).is_ok());
    }

    #[test]
    fn total_limit_is_120_seconds_from_the_shortcut() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), true).to_hex();
        clock.advance(89 * S);
        s.unlocked().unwrap();
        // The picker shows late: 119.999 s is fine, 120 s is over even though
        // the 30 seconds have barely started.
        clock.advance(30 * S);
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(S - MS);
        assert!(s.poll_expiry().is_none());
        clock.advance(MS);
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::Expired, Detail::TotalLimit));
    }

    #[test]
    fn the_time_counts_from_the_shortcut_not_from_issue() {
        let (clock, mut s) = store();
        let pressed = clock.now();
        clock.advance(5 * S); // the snapshot took a while
        s.issue(Target("t"), Mode::Fill, pressed, true);
        clock.advance(UNLOCK_LIMIT - 5 * S);
        assert_eq!(s.poll_expiry(), Some(Refusal::new(Reason::Expired, Detail::UnlockLimit)));
    }

    #[test]
    fn a_choice_needs_the_picker_in_front_for_500_ms() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), false).to_hex();
        s.picker_shown();
        // Not reported as foreground yet.
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::TooEarly, Detail::VisibleTooShort));
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR - MS);
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::TooEarly, Detail::VisibleTooShort));
        clock.advance(MS);
        // Long enough, but another window is in front right now.
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, false)), (Reason::TooEarly, Detail::PickerNotForeground));
        // None of that spent the ticket.
        assert!(s.choose(&id, PICKER_LABEL, true).is_ok());
    }

    #[test]
    fn a_repeated_foreground_report_does_not_restart_the_500_ms() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), false).to_hex();
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR);
        s.picker_foreground(true);
        assert!(s.choose(&id, PICKER_LABEL, true).is_ok());
    }

    #[test]
    fn losing_the_foreground_before_a_choice_cancels() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        s.picker_foreground(false);
        assert_eq!(s.state(), Some(State::Revoked(RevokeCause::Cancelled)));
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::WrongState));
    }

    #[test]
    fn losing_the_foreground_while_filling_does_not_cancel() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        s.choose(&id, PICKER_LABEL, true).unwrap();
        s.picker_foreground(false);
        assert_eq!(s.state(), Some(State::Filling));
        assert_eq!(s.still_filling(), Ok(()));
    }

    #[test]
    fn lock_and_sleep_revoke_at_every_stage() {
        for cause in [RevokeCause::Locked, RevokeCause::Sleep] {
            let (clock, mut s) = store();
            s.issue(Target("t"), Mode::Fill, clock.now(), true);
            s.revoke(cause);
            assert_eq!(s.unlocked().unwrap_err(), Refusal::bare(Reason::Locked));

            let (clock, mut s) = store();
            let id = ready(&clock, &mut s);
            s.revoke(cause);
            assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::Locked, Detail::None));

            // Locked while the values are being fetched: the fill must not go on.
            let (clock, mut s) = store();
            let id = ready(&clock, &mut s);
            s.choose(&id, PICKER_LABEL, true).unwrap();
            s.revoke(cause);
            assert_eq!(s.still_filling(), Err(Refusal::bare(Reason::Locked)));
        }
    }

    #[test]
    fn a_new_ticket_replaces_the_old_one() {
        let (clock, mut s) = store();
        let old = ready(&clock, &mut s);
        let new = s.issue(Target("second"), Mode::Fill, clock.now(), false).to_hex();
        assert_ne!(old, new);
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR);
        assert_eq!(reason(s.choose(&old, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::UnknownTicket));
        assert_eq!(s.choose(&new, PICKER_LABEL, true).unwrap().0, "second");
    }

    #[test]
    fn cancel_needs_the_picker_and_the_id() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        assert_eq!(s.cancel(&id, "main"), Err(invalid(Detail::WrongWindow)));
        assert_eq!(s.cancel("nope", PICKER_LABEL), Err(invalid(Detail::UnknownTicket)));
        assert_eq!(s.state(), Some(State::Selecting));
        assert_eq!(s.cancel(&id, PICKER_LABEL), Ok(()));
        assert_eq!(s.state(), Some(State::Revoked(RevokeCause::Cancelled)));
    }

    #[test]
    fn a_copy_ticket_copies_repeatedly_and_never_fills() {
        let (clock, mut s) = store();
        let id = s.issue(Target("t"), Mode::Copy, clock.now(), false).to_hex();
        s.picker_shown();
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR);
        assert_eq!(reason(s.choose(&id, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::WrongMode));
        assert!(s.copy(&id, PICKER_LABEL, true).is_ok());
        assert!(s.copy(&id, PICKER_LABEL, true).is_ok());
        assert_eq!(s.state(), Some(State::Selecting));
        clock.advance(CHOOSE_LIMIT);
        assert_eq!(reason(s.copy(&id, PICKER_LABEL, true)), (Reason::Expired, Detail::ChooseLimit));
    }

    #[test]
    fn a_fill_ticket_cannot_copy() {
        let (clock, mut s) = store();
        let id = ready(&clock, &mut s);
        assert_eq!(reason(s.copy(&id, PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::WrongMode));
        assert_eq!(reason(s.copy(&id, "main", true)), (Reason::InvalidTicket, Detail::WrongWindow));
    }

    #[test]
    fn busy_only_while_the_picker_is_up_or_a_fill_runs() {
        let (clock, mut s) = store();
        assert!(!s.is_busy());
        let id = s.issue(Target("t"), Mode::Fill, clock.now(), false).to_hex();
        assert!(!s.is_busy());
        s.picker_shown();
        assert!(s.is_busy());
        s.picker_foreground(true);
        clock.advance(VISIBLE_FOR);
        s.choose(&id, PICKER_LABEL, true).unwrap();
        assert!(s.is_busy());
        s.finish();
        assert!(!s.is_busy());

        let (clock, mut s) = store();
        s.issue(Target("t"), Mode::Fill, clock.now(), true);
        assert!(!s.is_busy(), "a press while waiting for the unlock starts over");
    }

    #[test]
    fn no_ticket_at_all() {
        let (_clock, mut s) = store();
        assert_eq!(s.state(), None);
        assert_eq!(reason(s.choose("x", PICKER_LABEL, true)), (Reason::InvalidTicket, Detail::UnknownTicket));
        assert_eq!(s.unlocked().unwrap_err(), invalid(Detail::UnknownTicket));
        assert_eq!(s.poll_expiry(), None);
        assert!(s.target().is_none());
    }
}
