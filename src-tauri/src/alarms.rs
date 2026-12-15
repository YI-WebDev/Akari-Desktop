//! Rust replacement for `chrome.alarms` (docs/ARCHITECTURE.md §7.3).
//!
//! Only auto-lock is exposed to the page. Clipboard and saved-key cleanup
//! use separate Rust-only timers. Deadlines use the wall clock and the
//! timer thread wakes at least every 10 seconds, so an alarm that came due
//! while the PC slept fires right after it wakes, like Chrome's alarms.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

pub const AUTOLOCK_ALARM: &str = "akari-autolock";
pub const KEEP_RETRY_ALARM: &str = "akari-keep-retry";
const MIN_DELAY_MS: f64 = 1_000.0;
const MAX_DELAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1_000.0;
const MAX_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmError {
    UnknownName,
    InvalidDelay,
}

/// Checks the arguments of `alarm_create`.
pub fn validate(name: &str, delay_ms: f64) -> Result<Duration, AlarmError> {
    if name != AUTOLOCK_ALARM {
        return Err(AlarmError::UnknownName);
    }
    if !delay_ms.is_finite() || !(MIN_DELAY_MS..=MAX_DELAY_MS).contains(&delay_ms) {
        return Err(AlarmError::InvalidDelay);
    }
    Ok(Duration::from_millis(delay_ms as u64))
}

#[derive(Default)]
struct Deadlines {
    by_name: HashMap<String, SystemTime>,
    auto_lock_revision: u64,
}

impl Deadlines {
    fn invalidate(&mut self, name: &str) {
        if name == AUTOLOCK_ALARM {
            self.auto_lock_revision = self.auto_lock_revision.wrapping_add(1);
        }
    }
}

#[derive(Default)]
struct Inner {
    deadlines: Mutex<Deadlines>,
    changed: Condvar,
}

#[derive(Clone, Default)]
pub struct Alarms {
    inner: Arc<Inner>,
}

impl Alarms {
    pub fn new() -> Self {
        Self::default()
    }

    fn deadlines(&self) -> std::sync::MutexGuard<'_, Deadlines> {
        self.inner.deadlines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates or replaces an alarm (same name = new deadline).
    pub fn create(&self, name: &str, delay: Duration, now: SystemTime) {
        let mut deadlines = self.deadlines();
        deadlines.invalidate(name);
        deadlines.by_name.insert(name.to_owned(), now + delay);
        self.inner.changed.notify_all();
    }

    pub fn auto_lock_revision(&self) -> u64 {
        self.deadlines().auto_lock_revision
    }

    /// The page may already have armed the next unlock, even for the same wall-clock time.
    pub fn clear_auto_lock_if_unchanged(&self, revision: u64) {
        let mut deadlines = self.deadlines();
        if deadlines.auto_lock_revision == revision {
            deadlines.invalidate(AUTOLOCK_ALARM);
            deadlines.by_name.remove(AUTOLOCK_ALARM);
            self.inner.changed.notify_all();
        }
    }

    /// Removes an alarm. Returns whether it existed.
    pub fn clear(&self, name: &str) -> bool {
        let mut deadlines = self.deadlines();
        deadlines.invalidate(name);
        let existed = deadlines.by_name.remove(name).is_some();
        self.inner.changed.notify_all();
        existed
    }

    /// Wakes the timer thread so it checks the deadlines now (after the PC
    /// resumed from sleep; §8.8). Without it, the next check is up to 10 s away.
    pub fn poke(&self) {
        self.inner.changed.notify_all();
    }

    /// Another handler may block. Take one deadline at a time, keeping its
    /// auto-lock revision until the last check before delivery.
    fn take_next_due(&self, now: SystemTime) -> Option<(String, u64)> {
        let mut deadlines = self.deadlines();
        let name = deadlines.by_name.iter().find(|(_, at)| **at <= now)?.0.clone();
        deadlines.by_name.remove(&name);
        Some((name, deadlines.auto_lock_revision))
    }

    #[cfg(test)]
    pub fn take_due(&self, now: SystemTime) -> Vec<String> {
        std::iter::from_fn(|| self.take_next_due(now).map(|(name, _)| name)).collect()
    }

    fn wait_for(map: &HashMap<String, SystemTime>, now: SystemTime) -> Duration {
        map.values()
            .map(|at| at.duration_since(now).unwrap_or(Duration::ZERO))
            .min()
            .map_or(MAX_WAIT, |d| d.min(MAX_WAIT))
    }

    /// Starts the timer thread. `on_fire` runs on that thread, once per alarm.
    pub fn spawn(&self, on_fire: impl Fn(String, u64) + Send + 'static) {
        let inner = Arc::clone(&self.inner);
        let me = self.clone();
        std::thread::Builder::new()
            .name("akari-alarms".into())
            .spawn(move || loop {
                {
                    let map = inner.deadlines.lock().unwrap_or_else(PoisonError::into_inner);
                    let wait = Self::wait_for(&map.by_name, SystemTime::now());
                    if !wait.is_zero() {
                        drop(inner.changed.wait_timeout(map, wait).unwrap_or_else(PoisonError::into_inner));
                    }
                }
                while let Some((name, revision)) = me.take_next_due(SystemTime::now()) {
                    on_fire(name, revision);
                }
            })
            .expect("failed to start the alarm thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_autolock_alarm_with_a_sane_delay() {
        assert_eq!(validate(AUTOLOCK_ALARM, 60_000.0), Ok(Duration::from_secs(60)));
        assert_eq!(validate("akari-clipboard", 60_000.0), Err(AlarmError::UnknownName));
        assert_eq!(validate(KEEP_RETRY_ALARM, 60_000.0), Err(AlarmError::UnknownName));
        for bad in [0.0, 999.0, f64::NAN, f64::INFINITY, -1.0, MAX_DELAY_MS + 1.0] {
            assert_eq!(validate(AUTOLOCK_ALARM, bad), Err(AlarmError::InvalidDelay), "{bad}");
        }
    }

    #[test]
    fn due_alarms_fire_once_and_create_replaces() {
        let a = Alarms::new();
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        a.create(AUTOLOCK_ALARM, Duration::from_secs(60), t0);
        assert!(a.take_due(t0 + Duration::from_secs(59)).is_empty());
        a.create(AUTOLOCK_ALARM, Duration::from_secs(120), t0);
        assert!(a.take_due(t0 + Duration::from_secs(61)).is_empty(), "re-creating extends the deadline");
        assert_eq!(
            a.take_due(t0 + Duration::from_secs(600)),
            vec![AUTOLOCK_ALARM.to_string()],
            "overdue fires (after sleep)"
        );
        assert!(a.take_due(t0 + Duration::from_secs(700)).is_empty(), "fires only once");
    }

    #[test]
    fn cancellation_invalidates_an_auto_lock_waiting_for_delivery() {
        let a = Alarms::new();
        let now = SystemTime::now();
        a.create(AUTOLOCK_ALARM, Duration::ZERO, now);
        let revision = a.auto_lock_revision();
        assert_eq!(a.take_due(now), [AUTOLOCK_ALARM]);
        assert!(!a.clear(AUTOLOCK_ALARM), "the timer thread already took the alarm");
        assert_ne!(a.auto_lock_revision(), revision, "cancel a pending delivery even without a deadline");
        let cancelled = a.auto_lock_revision();
        a.create(AUTOLOCK_ALARM, Duration::from_secs(60), now);
        a.clear_auto_lock_if_unchanged(cancelled);
        assert_eq!(a.take_due(now + Duration::from_secs(60)), [AUTOLOCK_ALARM]);
    }

    #[test]
    fn clear_reports_whether_it_existed() {
        let a = Alarms::new();
        assert!(!a.clear(AUTOLOCK_ALARM));
        a.create(AUTOLOCK_ALARM, Duration::from_secs(60), SystemTime::now());
        assert!(a.clear(AUTOLOCK_ALARM));
        assert!(a.take_due(SystemTime::now() + Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn the_thread_fires_due_alarms() {
        let a = Alarms::new();
        let (tx, rx) = std::sync::mpsc::channel();
        a.spawn(move |name, revision| tx.send((name, revision)).unwrap());
        a.create(AUTOLOCK_ALARM, Duration::ZERO, SystemTime::now());
        let (name, revision) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(name, AUTOLOCK_ALARM);
        assert_eq!(revision, a.auto_lock_revision());
    }
}
