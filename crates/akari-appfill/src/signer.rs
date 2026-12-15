//! The signer of the target's executable: result kinds and the warning rules
//! (docs/APP-FILL.md §7.3–7.5). A missing or bad signature never stops a
//! fill; it only produces warnings.

use serde::Serialize;

/// Outcome of checking the executable's signature (§7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureResult {
    /// Verified. The name is the certificate's simple display name.
    Ok(String),
    /// Neither an embedded nor a catalog signature.
    None,
    /// A signature exists but did not verify.
    Invalid,
    /// Could not be checked (unreadable file, missing function, timeout).
    Unknown,
}

impl SignatureResult {
    /// Trims the name the same way Akari's `cleanApp` will, so a stored link
    /// compares equal later. A blank name is not a usable signer.
    pub fn ok(name: &str) -> Self {
        let name = name.trim();
        if name.is_empty() {
            SignatureResult::Unknown
        } else {
            SignatureResult::Ok(name.to_string())
        }
    }

    /// For matching, `None`, `Invalid` and `Unknown` are all "no signer".
    pub fn signer(&self) -> Option<&str> {
        match self {
            SignatureResult::Ok(name) => Some(name),
            _ => None,
        }
    }

    pub const fn kind(&self) -> &'static str {
        match self {
            SignatureResult::Ok(_) => "ok",
            SignatureResult::None => "none",
            SignatureResult::Invalid => "invalid",
            SignatureResult::Unknown => "unknown",
        }
    }
}

/// A warning to show in the picker (§7.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// No usable signature this time. Shown every time.
    Unsigned,
    SignatureInvalid,
    SignatureUnknown,
    /// The link was saved with another signer.
    SignerChanged {
        previous: String,
        current: String,
    },
    /// The link was saved with a signer; now there is none. The strong one.
    SignatureLost {
        previous: String,
    },
    /// The link was saved without a signer; now there is one.
    PreviouslyUnsigned {
        current: String,
    },
}

/// Stable identifiers for the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WarningCode {
    Unsigned,
    SignatureInvalid,
    SignatureUnknown,
    SignerChanged,
    SignatureLost,
    PreviouslyUnsigned,
}

impl Warning {
    pub fn code(&self) -> WarningCode {
        match self {
            Warning::Unsigned => WarningCode::Unsigned,
            Warning::SignatureInvalid => WarningCode::SignatureInvalid,
            Warning::SignatureUnknown => WarningCode::SignatureUnknown,
            Warning::SignerChanged { .. } => WarningCode::SignerChanged,
            Warning::SignatureLost { .. } => WarningCode::SignatureLost,
            Warning::PreviouslyUnsigned { .. } => WarningCode::PreviouslyUnsigned,
        }
    }

    /// The signer saved with the link, when the warning is about a change.
    pub fn previous_signer(&self) -> Option<&str> {
        match self {
            Warning::SignerChanged { previous, .. } | Warning::SignatureLost { previous } => Some(previous),
            _ => None,
        }
    }
}

/// The warning for the app itself, whatever is linked: shown whenever there
/// is no usable signature (§7.5 first row).
pub fn app_warning(now: &SignatureResult) -> Option<Warning> {
    match now {
        SignatureResult::Ok(_) => None,
        SignatureResult::None => Some(Warning::Unsigned),
        SignatureResult::Invalid => Some(Warning::SignatureInvalid),
        SignatureResult::Unknown => Some(Warning::SignatureUnknown),
    }
}

/// The warning for one link whose `exe` matched (§7.5, §8.2). `None` means a
/// strong match.
pub fn link_warning(saved_signer: Option<&str>, now: &SignatureResult) -> Option<Warning> {
    match (saved_signer, now.signer()) {
        (Some(prev), Some(cur)) if prev == cur => None,
        (Some(prev), Some(cur)) => {
            Some(Warning::SignerChanged { previous: prev.to_string(), current: cur.to_string() })
        }
        (Some(prev), None) => Some(Warning::SignatureLost { previous: prev.to_string() }),
        (None, Some(cur)) => Some(Warning::PreviouslyUnsigned { current: cur.to_string() }),
        (None, None) => app_warning(now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_trims_and_rejects_blank_names() {
        assert_eq!(SignatureResult::ok("  Example Corp "), SignatureResult::Ok("Example Corp".into()));
        assert_eq!(SignatureResult::ok("   "), SignatureResult::Unknown);
    }

    #[test]
    fn only_ok_has_a_signer() {
        assert_eq!(SignatureResult::ok("X").signer(), Some("X"));
        for r in [SignatureResult::None, SignatureResult::Invalid, SignatureResult::Unknown] {
            assert_eq!(r.signer(), None);
        }
    }

    #[test]
    fn app_warning_is_shown_whenever_there_is_no_signature() {
        assert_eq!(app_warning(&SignatureResult::ok("X")), None);
        assert_eq!(app_warning(&SignatureResult::None), Some(Warning::Unsigned));
        assert_eq!(app_warning(&SignatureResult::Invalid), Some(Warning::SignatureInvalid));
        assert_eq!(app_warning(&SignatureResult::Unknown), Some(Warning::SignatureUnknown));
    }

    #[test]
    fn link_warning_table_7_5() {
        let x = SignatureResult::ok("X");
        let y = SignatureResult::ok("Y");
        // Signed, same as the link: no warning.
        assert_eq!(link_warning(Some("X"), &x), None);
        // Link has a signer, now a different one.
        assert_eq!(
            link_warning(Some("X"), &y),
            Some(Warning::SignerChanged { previous: "X".into(), current: "Y".into() })
        );
        // Link has a signer, now none (any of the three kinds).
        for now in [SignatureResult::None, SignatureResult::Invalid, SignatureResult::Unknown] {
            assert_eq!(link_warning(Some("X"), &now), Some(Warning::SignatureLost { previous: "X".into() }));
        }
        // Link has no signer, now there is one.
        assert_eq!(link_warning(None, &y), Some(Warning::PreviouslyUnsigned { current: "Y".into() }));
        // Neither: the plain "unsigned" warning of the right kind.
        assert_eq!(link_warning(None, &SignatureResult::None), Some(Warning::Unsigned));
        assert_eq!(link_warning(None, &SignatureResult::Invalid), Some(Warning::SignatureInvalid));
        // Signer names compare exactly.
        assert!(link_warning(Some("x"), &x).is_some());
    }

    #[test]
    fn codes_serialize_in_kebab_case() {
        assert_eq!(serde_json::to_string(&WarningCode::SignerChanged).unwrap(), "\"signer-changed\"");
        assert_eq!(serde_json::to_string(&WarningCode::PreviouslyUnsigned).unwrap(), "\"previously-unsigned\"");
    }
}
