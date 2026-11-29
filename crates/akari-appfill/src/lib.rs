//! Filling a login into another Windows app (docs/APP-FILL.md).
//!
//! The user presses a global shortcut while a field in some app has the
//! focus. Akari records the target, shows candidates in its picker window,
//! and after a choice sets the user name and password into that app's fields
//! with UI Automation's `ValuePattern.SetValue`. It never sends keystrokes,
//! never submits, and never acts without the shortcut plus a choice.
//!
//! Layout:
//!
//! - Decision logic with no Windows types, testable anywhere: [`judge`]
//!   (who is not filled, §6), [`web`] (web content inside apps, §6.8),
//!   [`browser`] (§6.3), [`signer`] (§7), [`matching`] (§8), [`ticket`] (§5),
//!   [`field`] (§10.4), [`recheck`] (§10.3).
//! - [`ports`]: the traits the logic needs from Windows and from the vault.
//! - [`engine`]: the snapshot at the shortcut and the fill after a choice.
//! - [`coordinator`]: tickets + relay + engine; what the app calls.
//! - [`win`] (Windows only): the real implementations of the ports.
//!
//! This crate does not register the shortcut, create windows or touch the
//! clipboard, and it does not depend on Tauri.

pub mod browser;
pub mod clock;
pub mod coordinator;
pub mod engine;
pub mod field;
pub mod judge;
pub mod matching;
pub mod ports;
pub mod reason;
pub mod recheck;
pub mod secret;
pub mod signer;
pub mod snapshot;
pub mod ticket;
pub mod web;

#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod fakes;

pub use clock::{Clock, ManualClock, SystemClock};
pub use coordinator::{Chosen, Coordinator, CopyField, HotkeyOutcome, PickerView, ViewKind};
pub use engine::{CaptureRefusal, Engine, FieldResult, FillOutcome, FillReport, FillSummary, Ports};
pub use ports::{Foreground, Index, ProcessInfo, RelayError, SecretKind, SignerCheck, Uia, VaultRelay};
pub use reason::{Alternative, Detail, Reason, Refusal};
pub use secret::{Secret, SecretPayload};
pub use signer::SignatureResult;
pub use snapshot::{Snapshot, WindowId};
pub use ticket::{OsEntropy, RevokeCause, PICKER_LABEL};
