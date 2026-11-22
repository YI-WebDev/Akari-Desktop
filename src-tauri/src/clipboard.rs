//! Clears the clipboard after the configured number of seconds.
//!
//! Runs in Rust on the alarm thread, so it works when the Akari window is not
//! focused (navigator.clipboard.writeText fails with "Document is not focused"
//! there) and survives a page reload.
//!
//! Phase 1 clears unconditionally, like the extension's background/clipboard.js.
//! Phase 2 adds the clipboard-history exclusion formats and clears only if the
//! clipboard still holds what Akari wrote (docs/ARCHITECTURE.md §11).

use std::time::Duration;

pub const CLIPBOARD_ALARM: &str = "akari-clipboard";
const MAX_SECONDS: f64 = 3600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidSeconds;

/// Same rule as the extension (clipboard.js): 0..=3600, 0 means "never".
/// Returns `None` for 0.
pub fn validate_seconds(seconds: f64) -> Result<Option<Duration>, InvalidSeconds> {
    if !seconds.is_finite() || !(0.0..=MAX_SECONDS).contains(&seconds) {
        return Err(InvalidSeconds);
    }
    if seconds == 0.0 {
        return Ok(None);
    }
    Ok(Some(Duration::from_millis((seconds * 1000.0) as u64)))
}

/// Empties the clipboard. Retries briefly if another app has it open.
#[cfg(windows)]
pub fn clear() -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
    for _ in 0..10 {
        // SAFETY: plain Win32 calls; the clipboard is closed on every path after it is opened.
        unsafe {
            if OpenClipboard(None).is_ok() {
                let ok = EmptyClipboard().is_ok();
                let _ = CloseClipboard();
                return ok;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[cfg(not(windows))]
pub fn clear() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_follow_the_extension_rule() {
        assert_eq!(validate_seconds(0.0), Ok(None));
        assert_eq!(validate_seconds(30.0), Ok(Some(Duration::from_secs(30))));
        assert_eq!(validate_seconds(3600.0), Ok(Some(Duration::from_secs(3600))));
        for bad in [-1.0, 3600.5, f64::NAN, f64::INFINITY] {
            assert_eq!(validate_seconds(bad), Err(InvalidSeconds), "{bad}");
        }
    }
}
