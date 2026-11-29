//! What is recorded about the target when the shortcut is pressed
//! (docs/APP-FILL.md §4). Plain data, no Windows types, no field values.

use crate::field::PasswordGuess;
use crate::signer::SignatureResult;
use crate::web::{AncestryProbe, WebVerdict};
use std::time::Duration;

/// A window handle as a number. Only ever compared or handed back to the
/// Windows layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub isize);

/// UI Automation's runtime id: only good for "is this the same element".
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct RuntimeId(pub Vec<i32>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFacts {
    pub hwnd: WindowId,
    pub visible: bool,
    pub minimized: bool,
    pub pid: u32,
    pub title: String,
    pub class: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenFacts {
    /// Last sub-authority of the integrity label (0x2000 = medium).
    pub integrity_rid: u32,
    pub elevated: bool,
    pub ui_access: bool,
    pub user_sid: String,
}

/// Akari's own process, for the comparisons in §6.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnFacts {
    pub pid: u32,
    pub session_id: u32,
    pub token: TokenFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionInfo {
    pub original_filename: Option<String>,
    pub description: Option<String>,
    pub product: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFacts {
    pub pid: u32,
    /// Creation time (FILETIME). Guards against a reused process id.
    pub created: u64,
    pub token: TokenFacts,
    pub exe_path: String,
    pub version: VersionInfo,
}

impl ProcessFacts {
    /// File name in lower case: the key for `apps[].exe` and the browser list.
    pub fn exe(&self) -> String {
        exe_name(&self.exe_path)
    }
}

/// Last path component in lower case.
pub fn exe_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

/// The two things that must be unchanged for "same process" (§10.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub created: u64,
    pub exe_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    Edit,
    Document,
    Other,
}

/// What UI Automation says about one element right now. The ancestry still
/// carries document schemes; it is reduced to a verdict before anything is
/// kept (§6.8: the URL is never recorded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementProbe {
    pub runtime_id: RuntimeId,
    pub pid: u32,
    pub control: ControlKind,
    pub is_password: bool,
    pub is_enabled: bool,
    pub is_offscreen: bool,
    pub has_value_pattern: bool,
    /// `None` when there is no ValuePattern to ask.
    pub is_read_only: Option<bool>,
    pub automation_id: String,
    pub class_name: String,
    pub framework_id: String,
    pub rect: Rect,
    /// Top-level window the element belongs to, if it could be found.
    pub root_hwnd: Option<WindowId>,
    pub ancestry: AncestryProbe,
}

/// The focused element as kept in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusRecord {
    pub runtime_id: RuntimeId,
    pub pid: u32,
    pub is_password: bool,
    pub automation_id: String,
    pub class_name: String,
    pub framework_id: String,
    pub rect: Rect,
    pub web: WebVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Username,
    Password,
}

impl FocusRecord {
    pub fn kind(&self) -> FieldKind {
        if self.is_password {
            FieldKind::Password
        } else {
            FieldKind::Username
        }
    }
}

/// Everything recorded at the shortcut. Lives only in memory, inside the
/// ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub hotkey_at: Duration,
    pub window: WindowFacts,
    pub process: ProcessFacts,
    pub signature: SignatureResult,
    pub focused: FocusRecord,
    pub password_guess: PasswordGuess,
}

/// What is known about a target that will not be filled but may get the copy
/// hint (§11). Anything not learned before the refusal is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialTarget {
    pub hotkey_at: Duration,
    pub window: Option<WindowFacts>,
    pub process: Option<ProcessFacts>,
    pub signature: Option<SignatureResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_name_is_the_lowercased_file_name() {
        assert_eq!(exe_name(r"C:\Program Files\Example\Example.EXE"), "example.exe");
        assert_eq!(exe_name("C:/a/b/App.exe"), "app.exe");
        assert_eq!(exe_name("plain.exe"), "plain.exe");
        assert_eq!(exe_name(""), "");
    }
}
