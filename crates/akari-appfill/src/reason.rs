//! Stable reason codes for "do not fill" (docs/APP-FILL.md §6.7).
//!
//! The code strings are a contract with the picker window and the tests. The
//! messages never contain a field value, a window title or a path.

use serde::Serialize;

/// Why nothing was filled. `code()` is the stable identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(into = "&'static str")]
pub enum Reason {
    SelfElevated,
    NoWindow,
    Hung,
    OtherDesktop,
    SelfWindow,
    OtherSession,
    OtherUser,
    Elevated,
    Unverifiable,
    Browser,
    WebContent,
    NotField,
    ReadOnly,
    Unsupported,
    TargetChanged,
    ForegroundFailed,
    Expired,
    Locked,
    /// Not in §6.7: the ticket is unknown, used, of the wrong mode, or the
    /// command came from the wrong window. Nothing to show the user.
    InvalidTicket,
    /// Not in §6.7: the picker was not in front for 500 ms yet (§5.5). The
    /// ticket stays usable.
    TooEarly,
    /// Not in §6.7: the vault side did not answer, or answered with an error.
    RelayFailed,
}

/// What to offer instead (§6.7 "代わりの案内").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alternative {
    /// Only the reason is shown. No ticket is issued.
    None,
    /// Offer to copy from the list (§11).
    Copy,
    /// Point at the browser extension.
    Extension,
}

impl Reason {
    pub const fn code(self) -> &'static str {
        match self {
            Reason::SelfElevated => "SELF_ELEVATED",
            Reason::NoWindow => "NO_WINDOW",
            Reason::Hung => "HUNG",
            Reason::OtherDesktop => "OTHER_DESKTOP",
            Reason::SelfWindow => "SELF",
            Reason::OtherSession => "OTHER_SESSION",
            Reason::OtherUser => "OTHER_USER",
            Reason::Elevated => "ELEVATED",
            Reason::Unverifiable => "UNVERIFIABLE",
            Reason::Browser => "BROWSER",
            Reason::WebContent => "WEB_CONTENT",
            Reason::NotField => "NOT_FIELD",
            Reason::ReadOnly => "READ_ONLY",
            Reason::Unsupported => "UNSUPPORTED",
            Reason::TargetChanged => "TARGET_CHANGED",
            Reason::ForegroundFailed => "FOREGROUND_FAILED",
            Reason::Expired => "EXPIRED",
            Reason::Locked => "LOCKED",
            Reason::InvalidTicket => "INVALID_TICKET",
            Reason::TooEarly => "TOO_EARLY",
            Reason::RelayFailed => "RELAY_FAILED",
        }
    }

    /// The copy hint is offered for exactly these four (PROGRESS §3.3-4).
    /// `WEB_CONTENT` gets a notice only (§3.3-11).
    pub const fn alternative(self) -> Alternative {
        match self {
            Reason::Hung | Reason::Elevated | Reason::Unverifiable | Reason::Unsupported => Alternative::Copy,
            Reason::Browser => Alternative::Extension,
            _ => Alternative::None,
        }
    }

    /// English text for logs and errors. The user-facing wording lives with
    /// the UI strings.
    pub const fn message(self) -> &'static str {
        match self {
            Reason::SelfElevated => "Akari is running as administrator",
            Reason::NoWindow => "no target window",
            Reason::Hung => "the target app is not responding",
            Reason::OtherDesktop => "input is on another desktop",
            Reason::SelfWindow => "the target is an Akari window",
            Reason::OtherSession => "the target runs in another session",
            Reason::OtherUser => "the target runs as another user",
            Reason::Elevated => "the target runs with higher privileges",
            Reason::Unverifiable => "the target's privileges could not be checked",
            Reason::Browser => "the target is a browser",
            Reason::WebContent => "the target field is web content inside an app",
            Reason::NotField => "the focused element is not an input field",
            Reason::ReadOnly => "the field cannot be filled",
            Reason::Unsupported => "the app does not support filling",
            Reason::TargetChanged => "the target changed since the shortcut",
            Reason::ForegroundFailed => "the target window could not be brought back",
            Reason::Expired => "the ticket expired",
            Reason::Locked => "Akari was locked",
            Reason::InvalidTicket => "the ticket is not valid",
            Reason::TooEarly => "the picker was not in front long enough",
            Reason::RelayFailed => "the vault did not answer",
        }
    }
}

impl From<Reason> for &'static str {
    fn from(r: Reason) -> Self {
        r.code()
    }
}

/// What exactly tripped a reason. For diagnostics, tests and, where a reason
/// covers several situations, a clearer wording (for example a UWP app stops
/// with `WEB_CONTENT` / `ELEMENT_OTHER_PROCESS`). Never carries a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(into = "&'static str")]
pub enum Detail {
    None,
    // NO_WINDOW
    NoForeground,
    WindowGone,
    WindowHidden,
    // OTHER_DESKTOP
    DesktopUnknown,
    DesktopNotDefault,
    // UNVERIFIABLE
    OwnProcess,
    SessionUnknown,
    OpenProcess,
    Token,
    Image,
    ProcessTimeout,
    // ELEVATED
    HigherIntegrity,
    TokenElevated,
    UiAccess,
    // HUNG
    HungWindow,
    UiaTimeout,
    // WEB_CONTENT
    ElementOtherProcess,
    DocumentScheme,
    DocumentUnreadable,
    AncestorsTooDeep,
    // UNSUPPORTED
    RootWindowDiffers,
    RootWindowUnknown,
    NoValuePattern,
    UiaFailed,
    // NOT_FIELD
    NoFocus,
    NotEdit,
    // READ_ONLY
    Disabled,
    ReadOnlyValue,
    Offscreen,
    // TARGET_CHANGED
    ForegroundDiffers,
    OwnerDiffers,
    ProcessDiffers,
    ExeDiffers,
    ClassDiffers,
    FocusDiffers,
    FieldState,
    // FOREGROUND_FAILED
    Minimized,
    NotRestored,
    // INVALID_TICKET
    UnknownTicket,
    WrongWindow,
    WrongMode,
    WrongState,
    UnknownItem,
    // TOO_EARLY
    PickerNotForeground,
    VisibleTooShort,
    // EXPIRED
    ChooseLimit,
    UnlockLimit,
    TotalLimit,
    // RELAY_FAILED
    RelayTimeout,
    RelayError,
    RelayShape,
}

impl Detail {
    pub const fn code(self) -> &'static str {
        match self {
            Detail::None => "",
            Detail::NoForeground => "NO_FOREGROUND",
            Detail::WindowGone => "WINDOW_GONE",
            Detail::WindowHidden => "WINDOW_HIDDEN",
            Detail::DesktopUnknown => "DESKTOP_UNKNOWN",
            Detail::DesktopNotDefault => "DESKTOP_NOT_DEFAULT",
            Detail::OwnProcess => "OWN_PROCESS",
            Detail::SessionUnknown => "SESSION_UNKNOWN",
            Detail::OpenProcess => "OPEN_PROCESS",
            Detail::Token => "TOKEN",
            Detail::Image => "IMAGE",
            Detail::ProcessTimeout => "PROCESS_TIMEOUT",
            Detail::HigherIntegrity => "HIGHER_INTEGRITY",
            Detail::TokenElevated => "TOKEN_ELEVATED",
            Detail::UiAccess => "UI_ACCESS",
            Detail::HungWindow => "HUNG_WINDOW",
            Detail::UiaTimeout => "UIA_TIMEOUT",
            Detail::ElementOtherProcess => "ELEMENT_OTHER_PROCESS",
            Detail::DocumentScheme => "DOCUMENT_SCHEME",
            Detail::DocumentUnreadable => "DOCUMENT_UNREADABLE",
            Detail::AncestorsTooDeep => "ANCESTORS_TOO_DEEP",
            Detail::RootWindowDiffers => "ROOT_WINDOW_DIFFERS",
            Detail::RootWindowUnknown => "ROOT_WINDOW_UNKNOWN",
            Detail::NoValuePattern => "NO_VALUE_PATTERN",
            Detail::UiaFailed => "UIA_FAILED",
            Detail::NoFocus => "NO_FOCUS",
            Detail::NotEdit => "NOT_EDIT",
            Detail::Disabled => "DISABLED",
            Detail::ReadOnlyValue => "READ_ONLY_VALUE",
            Detail::Offscreen => "OFFSCREEN",
            Detail::ForegroundDiffers => "FOREGROUND_DIFFERS",
            Detail::OwnerDiffers => "OWNER_DIFFERS",
            Detail::ProcessDiffers => "PROCESS_DIFFERS",
            Detail::ExeDiffers => "EXE_DIFFERS",
            Detail::ClassDiffers => "CLASS_DIFFERS",
            Detail::FocusDiffers => "FOCUS_DIFFERS",
            Detail::FieldState => "FIELD_STATE",
            Detail::Minimized => "MINIMIZED",
            Detail::NotRestored => "NOT_RESTORED",
            Detail::UnknownTicket => "UNKNOWN_TICKET",
            Detail::WrongWindow => "WRONG_WINDOW",
            Detail::WrongMode => "WRONG_MODE",
            Detail::WrongState => "WRONG_STATE",
            Detail::UnknownItem => "UNKNOWN_ITEM",
            Detail::PickerNotForeground => "PICKER_NOT_FOREGROUND",
            Detail::VisibleTooShort => "VISIBLE_TOO_SHORT",
            Detail::ChooseLimit => "CHOOSE_LIMIT",
            Detail::UnlockLimit => "UNLOCK_LIMIT",
            Detail::TotalLimit => "TOTAL_LIMIT",
            Detail::RelayTimeout => "RELAY_TIMEOUT",
            Detail::RelayError => "RELAY_ERROR",
            Detail::RelayShape => "RELAY_SHAPE",
        }
    }
}

impl From<Detail> for &'static str {
    fn from(d: Detail) -> Self {
        d.code()
    }
}

/// A reason plus what tripped it. This is the crate's error type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct Refusal {
    pub reason: Reason,
    pub detail: Detail,
}

impl Refusal {
    pub const fn new(reason: Reason, detail: Detail) -> Self {
        Refusal { reason, detail }
    }

    pub const fn bare(reason: Reason) -> Self {
        Refusal { reason, detail: Detail::None }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason.code())?;
        if self.detail != Detail::None {
            write!(f, "/{}", self.detail.code())?;
        }
        write!(f, ": {}", self.reason.message())
    }
}

impl std::error::Error for Refusal {}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Reason; 21] = [
        Reason::SelfElevated,
        Reason::NoWindow,
        Reason::Hung,
        Reason::OtherDesktop,
        Reason::SelfWindow,
        Reason::OtherSession,
        Reason::OtherUser,
        Reason::Elevated,
        Reason::Unverifiable,
        Reason::Browser,
        Reason::WebContent,
        Reason::NotField,
        Reason::ReadOnly,
        Reason::Unsupported,
        Reason::TargetChanged,
        Reason::ForegroundFailed,
        Reason::Expired,
        Reason::Locked,
        Reason::InvalidTicket,
        Reason::TooEarly,
        Reason::RelayFailed,
    ];

    #[test]
    fn codes_are_the_ones_in_the_design() {
        let codes: Vec<&str> = ALL.iter().map(|r| r.code()).collect();
        assert_eq!(
            codes,
            [
                "SELF_ELEVATED",
                "NO_WINDOW",
                "HUNG",
                "OTHER_DESKTOP",
                "SELF",
                "OTHER_SESSION",
                "OTHER_USER",
                "ELEVATED",
                "UNVERIFIABLE",
                "BROWSER",
                "WEB_CONTENT",
                "NOT_FIELD",
                "READ_ONLY",
                "UNSUPPORTED",
                "TARGET_CHANGED",
                "FOREGROUND_FAILED",
                "EXPIRED",
                "LOCKED",
                "INVALID_TICKET",
                "TOO_EARLY",
                "RELAY_FAILED",
            ]
        );
    }

    #[test]
    fn copy_is_offered_for_exactly_four_reasons() {
        let copy: Vec<&str> = ALL.iter().filter(|r| r.alternative() == Alternative::Copy).map(|r| r.code()).collect();
        assert_eq!(copy, ["HUNG", "ELEVATED", "UNVERIFIABLE", "UNSUPPORTED"]);
        assert_eq!(Reason::WebContent.alternative(), Alternative::None);
        assert_eq!(Reason::Browser.alternative(), Alternative::Extension);
    }

    #[test]
    fn display_has_code_detail_and_text() {
        let r = Refusal::new(Reason::WebContent, Detail::ElementOtherProcess);
        assert_eq!(r.to_string(), "WEB_CONTENT/ELEMENT_OTHER_PROCESS: the target field is web content inside an app");
        assert_eq!(Refusal::bare(Reason::Locked).to_string(), "LOCKED: Akari was locked");
    }

    #[test]
    fn serializes_as_the_code() {
        assert_eq!(serde_json::to_string(&Reason::SelfWindow).unwrap(), "\"SELF\"");
        assert_eq!(serde_json::to_string(&Detail::NotEdit).unwrap(), "\"NOT_EDIT\"");
    }
}
