//! The clipboard (docs/ARCHITECTURE.md §11).
//!
//! - Writing (`clipboard_copy`): `CF_UNICODETEXT`, plus, for secrets, the three
//!   formats that keep the value out of Windows' clipboard history and cloud
//!   clipboard (`ExcludeClipboardContentFromMonitorProcessing`,
//!   `CanIncludeInClipboardHistory` = 0, `CanUploadToCloudClipboard` = 0).
//! - Clearing runs in Rust on the alarm thread, so it works when the Akari
//!   window is not focused and survives a page reload. It empties the
//!   clipboard **only if it still holds what Akari wrote**: the clipboard
//!   sequence number recorded after the write must be unchanged. If the user
//!   or another app copied something since, nothing is cleared.

use std::time::Duration;

pub const CLIPBOARD_ALARM: &str = "akari-clipboard";
const MAX_SECONDS: f64 = 3600.0;
/// Largest text `clipboard_copy` accepts (UTF-8 bytes).
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
const OPEN_ATTEMPTS: u32 = 10;
const OPEN_RETRY_WAIT: Duration = Duration::from_millis(50);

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

/// What Akari last put on the clipboard, by sequence number.
#[derive(Debug, Default)]
pub struct Owned {
    /// Set by `clipboard_copy`; taken by the next `clipboard_schedule_clear`.
    pub last_copy: Option<u32>,
    /// The value the pending clear is for.
    pub scheduled: Option<u32>,
}

impl Owned {
    /// The value a new clear is for: what `clipboard_copy` wrote, or, when the
    /// page wrote the clipboard itself (navigator.clipboard, before the
    /// platform layer), whatever is on the clipboard now.
    pub fn schedule(&mut self, now: u32) -> u32 {
        let seq = self.last_copy.take().unwrap_or(now);
        self.scheduled = Some(seq);
        seq
    }
}

#[cfg(windows)]
mod win {
    use super::{OPEN_ATTEMPTS, OPEN_RETRY_WAIT};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
        SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use zeroize::Zeroizing;

    const CF_UNICODETEXT: u32 = 13;

    pub fn sequence_number() -> u32 {
        // SAFETY: no arguments, no side effects.
        unsafe { GetClipboardSequenceNumber() }
    }

    /// A message-only window to own the clipboard while we write it
    /// (`SetClipboardData` fails when the clipboard was opened without one).
    /// Created and destroyed on the calling thread.
    struct Owner(HWND);

    impl Owner {
        fn new() -> Option<Self> {
            // SAFETY: a plain message-only STATIC window, destroyed in Drop.
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    PCWSTR::null(),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            }
            .ok()
            .map(Owner)
        }
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            // SAFETY: the window was created on this thread.
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    /// Opens the clipboard, retrying briefly if another app has it open.
    /// Closed again when the guard is dropped.
    struct Open;

    impl Open {
        fn new(owner: Option<HWND>) -> Option<Self> {
            for _ in 0..OPEN_ATTEMPTS {
                // SAFETY: closed in Drop on every path after it succeeds.
                if unsafe { OpenClipboard(owner) }.is_ok() {
                    return Some(Open);
                }
                std::thread::sleep(OPEN_RETRY_WAIT);
            }
            None
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: we opened it.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    /// Copies `bytes` into a movable global block for `SetClipboardData`.
    /// On success the system owns the block.
    fn set_data(format: u32, bytes: &[u8]) -> bool {
        // SAFETY: the block is at least `bytes.len()` long; it is freed here
        // unless SetClipboardData took ownership of it.
        unsafe {
            let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else { return false };
            let ptr = GlobalLock(mem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(format, Some(HANDLE(mem.0))).is_ok() {
                true
            } else {
                let _ = GlobalFree(Some(HGLOBAL(mem.0)));
                false
            }
        }
    }

    fn register(name: PCWSTR) -> u32 {
        // SAFETY: a NUL-terminated literal.
        unsafe { RegisterClipboardFormatW(name) }
    }

    /// Writes `text`. Returns the sequence number after the write.
    pub fn write_text(text: &str, secret: bool) -> Option<u32> {
        let owner = Owner::new()?;
        let mut utf16: Zeroizing<Vec<u16>> = Zeroizing::new(text.encode_utf16().collect());
        utf16.push(0);
        // SAFETY: reinterpreting a u16 slice as bytes of twice the length.
        let bytes = unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), utf16.len() * 2) };
        {
            let _open = Open::new(Some(owner.0))?;
            // SAFETY: the clipboard is open and owned by our window.
            unsafe { EmptyClipboard() }.ok()?;
            if !set_data(CF_UNICODETEXT, bytes) {
                return None;
            }
            if secret {
                let zero = 0u32.to_le_bytes();
                let ok = set_data(register(w!("ExcludeClipboardContentFromMonitorProcessing")), &zero)
                    && set_data(register(w!("CanIncludeInClipboardHistory")), &zero)
                    && set_data(register(w!("CanUploadToCloudClipboard")), &zero);
                if !ok {
                    // Never leave a secret on the clipboard without the exclusions.
                    // SAFETY: the clipboard is still open.
                    let _ = unsafe { EmptyClipboard() };
                    return None;
                }
            }
        }
        Some(sequence_number())
    }

    /// Empties the clipboard if its sequence number is still `seq`. The check
    /// is made while the clipboard is open, so nobody can write in between.
    pub fn clear_if(seq: u32) -> bool {
        if seq == 0 {
            return false;
        }
        let Some(_open) = Open::new(None) else { return false };
        if sequence_number() != seq {
            return false;
        }
        // SAFETY: the clipboard is open.
        unsafe { EmptyClipboard() }.is_ok()
    }
}

#[cfg(windows)]
pub use win::{clear_if, sequence_number, write_text};

#[cfg(not(windows))]
pub fn sequence_number() -> u32 {
    0
}

#[cfg(not(windows))]
pub fn write_text(_text: &str, _secret: bool) -> Option<u32> {
    None
}

#[cfg(not(windows))]
pub fn clear_if(_seq: u32) -> bool {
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

    #[test]
    fn a_clear_is_for_the_last_copy_or_for_what_is_there_now() {
        let mut o = Owned::default();
        assert_eq!(o.schedule(7), 7, "page wrote it itself");
        o.last_copy = Some(3);
        assert_eq!(o.schedule(9), 3, "what clipboard_copy wrote, even if something changed since");
        assert_eq!(o.last_copy, None, "taken");
        assert_eq!(o.scheduled, Some(3));
    }

    /// Touches the real clipboard: run with `cargo test -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn clears_only_its_own_value() {
        let seq = write_text("akari-test-value", true).expect("write");
        assert!(clear_if(seq), "still ours");
        let seq = write_text("akari-test-value", false).expect("write");
        let other = write_text("someone else", false).expect("write");
        assert!(!clear_if(seq), "replaced by someone else");
        assert!(clear_if(other));
    }
}
