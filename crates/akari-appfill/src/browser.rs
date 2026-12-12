//! Browsers are never filled (docs/APP-FILL.md §6.3). The list is fixed in
//! code; users cannot add to it.
//!
//! A name is looked up in both the file name and the version resource's
//! `OriginalFilename`, so a renamed copy of a signed browser is still caught.

use crate::signer::SignatureResult;

/// Names that mean "browser" whoever signed the file (stopping is the safe
/// side when another app happens to use the same name).
const ALWAYS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "brave.exe",
    "firefox.exe",
    "opera.exe",
    "vivaldi.exe",
    "chromium.exe",
    "iexplore.exe",
    "arc.exe",
    "duckduckgo.exe",
    "whale.exe",
];

/// Generic names that are a browser only when signed by its vendor. The
/// signer names have not been checked against real installs yet.
const BY_SIGNER: &[(&str, &[&str])] =
    &[("launcher.exe", &["Opera Norway AS", "Opera Software AS"]), ("browser.exe", &["YANDEX LLC"])];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserCheck {
    NotBrowser,
    Browser,
    /// Decide with [`is_browser_with_signer`] once the signature is known.
    NeedsSigner,
}

fn names<'a>(exe: &'a str, original_filename: Option<&'a str>) -> impl Iterator<Item = String> + 'a {
    std::iter::once(exe).chain(original_filename).map(|n| n.trim().to_lowercase())
}

/// The part that needs no signature.
pub fn classify(exe: &str, original_filename: Option<&str>) -> BrowserCheck {
    let mut needs_signer = false;
    for name in names(exe, original_filename) {
        if ALWAYS.contains(&name.as_str()) {
            return BrowserCheck::Browser;
        }
        needs_signer |= BY_SIGNER.iter().any(|(n, _)| *n == name);
    }
    if needs_signer {
        BrowserCheck::NeedsSigner
    } else {
        BrowserCheck::NotBrowser
    }
}

/// For the generic names: a browser only if the signer is the vendor. Without
/// a verified signature it is not treated as a browser (the picker then shows
/// the signature warning).
pub fn is_browser_with_signer(exe: &str, original_filename: Option<&str>, signature: &SignatureResult) -> bool {
    match classify(exe, original_filename) {
        BrowserCheck::Browser => true,
        BrowserCheck::NotBrowser => false,
        BrowserCheck::NeedsSigner => {
            let Some(signer) = signature.signer() else { return false };
            names(exe, original_filename).any(|name| {
                BY_SIGNER
                    .iter()
                    .any(|(n, signers)| *n == name && signers.iter().any(|s| s.eq_ignore_ascii_case(signer)))
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_names_are_browsers_by_file_name() {
        for name in ALWAYS {
            assert_eq!(classify(name, None), BrowserCheck::Browser, "{name}");
        }
        assert_eq!(classify("CHROME.EXE", None), BrowserCheck::Browser);
        assert_eq!(classify("notepad.exe", None), BrowserCheck::NotBrowser);
        assert_eq!(classify("code.exe", Some("electron.exe")), BrowserCheck::NotBrowser);
    }

    #[test]
    fn a_renamed_browser_is_caught_by_original_filename() {
        assert_eq!(classify("totally-not-a-browser.exe", Some("chrome.exe")), BrowserCheck::Browser);
        assert_eq!(classify("app.exe", Some("MsEdge.exe")), BrowserCheck::Browser);
        // And the other way round: the file name alone is enough.
        assert_eq!(classify("firefox.exe", Some("something.exe")), BrowserCheck::Browser);
    }

    #[test]
    fn listed_names_stay_browsers_whatever_the_signature() {
        for sig in [
            SignatureResult::ok("Someone Else"),
            SignatureResult::None,
            SignatureResult::Invalid,
            SignatureResult::Unknown,
        ] {
            assert!(is_browser_with_signer("chrome.exe", None, &sig));
        }
    }

    #[test]
    fn generic_names_need_the_vendor_signature() {
        assert_eq!(classify("launcher.exe", None), BrowserCheck::NeedsSigner);
        assert_eq!(classify("app.exe", Some("browser.exe")), BrowserCheck::NeedsSigner);

        assert!(is_browser_with_signer("launcher.exe", None, &SignatureResult::ok("Opera Norway AS")));
        assert!(is_browser_with_signer("browser.exe", None, &SignatureResult::ok("YANDEX LLC")));
        assert!(is_browser_with_signer("x.exe", Some("launcher.exe"), &SignatureResult::ok("opera norway as")));

        // Another vendor's launcher, the wrong pairing, or no usable signature.
        assert!(!is_browser_with_signer("launcher.exe", None, &SignatureResult::ok("Epic Games Inc.")));
        assert!(!is_browser_with_signer("launcher.exe", None, &SignatureResult::ok("YANDEX LLC")));
        for sig in [SignatureResult::None, SignatureResult::Invalid, SignatureResult::Unknown] {
            assert!(!is_browser_with_signer("launcher.exe", None, &sig));
            assert!(!is_browser_with_signer("browser.exe", None, &sig));
        }
    }

    #[test]
    fn a_listed_original_filename_wins_over_a_generic_file_name() {
        assert_eq!(classify("launcher.exe", Some("opera.exe")), BrowserCheck::Browser);
    }
}
