//! The real implementations of the ports on Windows (docs/APP-FILL.md §3,
//! §4, §7, §10).
//!
//! Rules that hold for everything in here:
//!
//! - UI Automation is only called on the dedicated worker thread
//!   ([`uia::UiaWorker`]); elements never leave it.
//! - Anything that can block on another process or on a file runs with a
//!   timeout, and a timeout always ends on the "do not fill" side.
//! - No keystroke or mouse synthesis, no input-queue attaching, no network.

use crate::clock::SystemClock;
use crate::engine::Ports;
use crate::snapshot::WindowId;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::HWND;

pub mod foreground;
pub mod process;
pub mod signer;
pub mod uia;

pub use foreground::WinForeground;
pub use process::WinProcess;
pub use signer::WinSigner;
pub use uia::UiaWorker;

/// The ports for the running app. Create once and keep: the UI Automation
/// worker thread and the signature cache live in here.
pub fn ports() -> Ports {
    Ports {
        clock: Arc::new(SystemClock::new()),
        foreground: Arc::new(WinForeground),
        process: Arc::new(WinProcess),
        uia: Arc::new(UiaWorker::new()),
        signer: Arc::new(WinSigner::new()),
    }
}

pub(crate) fn to_hwnd(id: WindowId) -> HWND {
    HWND(id.0 as *mut core::ffi::c_void)
}

pub(crate) fn to_window_id(hwnd: HWND) -> WindowId {
    WindowId(hwnd.0 as isize)
}

/// NUL-terminated UTF-16.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Up to the first NUL.
pub(crate) fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Runs `work` on a scratch thread and gives up waiting after `limit`. The
/// thread is left to finish on its own; its result is then dropped.
pub(crate) fn with_timeout<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(limit).ok()
}
