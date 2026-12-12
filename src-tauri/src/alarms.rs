//! Rust replacement for `chrome.alarms` (docs/ARCHITECTURE.md §7.3).
//!
//! Only the auto-lock alarm exists. Deadlines use the wall clock and the
//! timer thread wakes at least every 10 seconds, so an alarm that came due
//! while the PC slept fires right after it wakes, like Chrome's alarms.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

pub const AUTOLOCK_ALARM: &str = "akari-autolock";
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
struct Inner {
    deadlines: Mutex<HashMap<String, SystemTime>>,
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

    fn deadlines(&self) -> std::sync::MutexGuard<'_, HashMap<String, SystemTime>> {
        self.inner.deadlines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates or replaces an alarm (same name = new deadline).
    pub fn create(&self, name: &str, delay: Duration, now: SystemTime) {
        self.deadlines().insert(name.to_owned(), now + delay);
        self.inner.changed.notify_all();
    }

    /// Removes an alarm. Returns whether it existed.
    pub fn clear(&self, name: &str) -> bool {
        let existed = self.deadlines().remove(name).is_some();
        self.inner.changed.notify_all();
        existed
    }

    /// Wakes the timer thread so it checks the deadlines now (after the PC
    /// resumed from sleep; §8.8). Without it, the next check is up to 10 s away.
    pub fn poke(&self) {
        self.inner.changed.notify_all();
    }

    /// Removes and returns the alarms whose deadline has passed.
    pub fn take_due(&self, now: SystemTime) -> Vec<String> {
        let mut map = self.deadlines();
        let due: Vec<String> = map.iter().filter(|(_, at)| **at <= now).map(|(n, _)| n.clone()).collect();
        for name in &due {
            map.remove(name);
        }
        due
    }

    fn wait_for(map: &HashMap<String, SystemTime>, now: SystemTime) -> Duration {
        map.values()
            .map(|at| at.duration_since(now).unwrap_or(Duration::ZERO))
            .min()
            .map_or(MAX_WAIT, |d| d.min(MAX_WAIT))
    }

    /// Starts the timer thread. `on_fire` runs on that thread, once per alarm.
    pub fn spawn(&self, on_fire: impl Fn(String) + Send + 'static) {
        let inner = Arc::clone(&self.inner);
        let me = self.clone();
        std::thread::Builder::new()
            .name("akari-alarms".into())
            .spawn(move || loop {
                {
                    let map = inner.deadlines.lock().unwrap_or_else(PoisonError::into_inner);
                    let wait = Self::wait_for(&map, SystemTime::now());
                    if !wait.is_zero() {
                        drop(inner.changed.wait_timeout(map, wait).unwrap_or_else(PoisonError::into_inner));
                    }
                }
                for name in me.take_due(SystemTime::now()) {
                    on_fire(name);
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
        a.spawn(move |name| tx.send(name).unwrap());
        a.create(AUTOLOCK_ALARM, Duration::ZERO, SystemTime::now());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), AUTOLOCK_ALARM);
    }
}
