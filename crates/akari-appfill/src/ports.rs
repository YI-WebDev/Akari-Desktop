//! The traits between the decision logic and Windows (docs/APP-FILL.md
//! §13.1). The real implementations are in `crate::win`; tests use fakes.
//!
//! Every method must return within a bound of its own: the engine never waits
//! on an unresponsive app longer than the budgets it passes in.

use crate::field::EditScan;
use crate::matching::{AppLink, IndexItem};
use crate::secret::{Secret, SecretPayload};
use crate::signer::SignatureResult;
use crate::snapshot::{
    ElementProbe, FocusRecord, OwnFacts, ProcessFacts, ProcessIdentity, RuntimeId, TokenFacts, WindowFacts, WindowId,
};
use serde::Deserialize;
use std::time::Duration;

/// Windows, the foreground and the desktop. Win32 only, no UI Automation.
pub trait Foreground: Send + Sync {
    /// `GetForegroundWindow`. `None` while activation is moving.
    fn current(&self) -> Option<WindowId>;
    /// `None` when the handle is no longer a window.
    fn window(&self, hwnd: WindowId) -> Option<WindowFacts>;
    /// Is the desktop that receives input the normal one (§6.6)? `None` when
    /// that cannot be determined.
    fn input_desktop_is_default(&self) -> Option<bool>;
    /// `IsHungAppWindow`. Asked before any UI Automation call.
    fn is_hung(&self, hwnd: WindowId) -> bool;
    /// Brings the target back to the front and confirms it got there (§10.2).
    /// No attaching to the target's input queue, no synthetic key presses.
    fn restore(&self, hwnd: WindowId) -> Result<(), RestoreError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreError {
    Minimized,
    /// Still not the foreground window after the wait.
    NotForeground,
}

/// Process and token facts.
pub trait ProcessInfo: Send + Sync {
    fn own(&self) -> Result<OwnFacts, ProcessError>;
    fn session_of(&self, pid: u32) -> Option<u32>;
    /// Steps 5–7 of §6.1 in one go.
    fn facts(&self, pid: u32) -> Result<ProcessFacts, ProcessError>;
    /// Creation time and path only, for the re-check.
    fn identity(&self, pid: u32) -> Option<ProcessIdentity>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessError {
    /// `OpenProcess` failed (another account, a protected process).
    Open,
    /// The token could not be opened or read.
    Token,
    /// The token was read but the path or the creation time was not. The
    /// token is passed on so the privilege check still runs first.
    Image {
        token: TokenFacts,
    },
    Timeout,
}

/// The signer of an executable. Must not use the network and must return
/// within about three seconds (`Unknown` on timeout, §7.3).
pub trait SignerCheck: Send + Sync {
    fn verify(&self, exe_path: &str) -> SignatureResult;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiaError {
    /// The app did not answer within the budget. The worker is abandoned.
    Timeout,
    /// No focused element, or it went away (`UIA_E_ELEMENTNOTAVAILABLE`).
    NotAvailable,
    /// `UIA_E_ELEMENTNOTENABLED` or a read-only field at set time.
    NotEnabled,
    /// The element is not one this worker saw in the current fill.
    UnknownElement,
    /// Any other failure. The HRESULT is kept for the log (never a value).
    Failed(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBack {
    NotRequested,
    Match,
    Mismatch,
    /// The value could not be read after it was set.
    Unreadable,
}

/// UI Automation. Elements never leave the implementation; the logic only
/// sees facts and runtime ids.
pub trait Uia: Send + Sync {
    /// The focused element of `window`. Reads no field value; the only Value
    /// read is that of Document ancestors, reduced to a scheme (§6.8).
    fn focused(&self, window: WindowId, budget: Duration) -> Result<ElementProbe, UiaError>;
    /// Every Edit under `window` in `FindAll` order (§10.4), with the
    /// ancestry walk done for the password candidates.
    fn edits(&self, window: WindowId, focused: &FocusRecord, budget: Duration) -> Result<EditScan, UiaError>;
    /// `ValuePattern.SetValue` on an element returned by the last `focused`
    /// or `edits` call. With `read_back`, the value is read again and
    /// compared inside the implementation; it must refuse to read a field
    /// whose `IsPassword` is true.
    fn set_value(
        &self,
        window: WindowId,
        target: &RuntimeId,
        value: &Secret,
        read_back: bool,
        budget: Duration,
    ) -> Result<ReadBack, UiaError>;
}

/// The `appfill/index` reply (§9.7).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub ui: UiPrefs,
    #[serde(default)]
    pub items: Vec<IndexItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
pub struct UiPrefs {
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub theme: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Login,
    Totp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayError {
    Timeout,
    Locked,
    /// The vault answered with an error, or with the wrong shape.
    Failed,
}

/// The way to the vault (the main WebView). Only these four requests exist.
/// Each call blocks until the answer or its timeout (§3.3: 5 s, 10 s when
/// the WebView has to be created first).
pub trait VaultRelay: Send + Sync {
    fn index(&self) -> Result<Index, RelayError>;
    fn secret(&self, item_id: &str, kind: SecretKind) -> Result<SecretPayload, RelayError>;
    fn used(&self, item_id: &str) -> Result<(), RelayError>;
    /// Returns whether a link was added (false: it was already there).
    fn link(&self, item_id: &str, app: &AppLink) -> Result<bool, RelayError>;
}
