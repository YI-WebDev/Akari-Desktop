//! Checks made before any WebView exists, and the native message boxes that
//! tell the user why Akari cannot start (docs/ARCHITECTURE.md §9).
//!
//! A release build has no console (`windows_subsystem = "windows"`), so a
//! start that fails must say so in a message box; it must never just vanish.

use crate::lang::{self, Lang, Problem};
use crate::testenv;

/// Process exit codes for a start that was refused.
pub const EXIT_STARTUP: i32 = 1;
pub const EXIT_ELEVATED: i32 = 2;
pub const EXIT_NO_WEBVIEW2: i32 = 3;

/// Variables that change how WebView2 starts. With
/// `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=...` anyone
/// on this PC could drive the unlocked vault, so a release build removes them
/// from its own process before the first WebView (§9-2). Debug builds keep
/// them: the E2E tests use exactly these.
pub const WEBVIEW2_ENV: [&str; 5] = [
    "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
    "WEBVIEW2_USER_DATA_FOLDER",
    "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
    "WEBVIEW2_RELEASE_CHANNEL_PREFERENCE",
    "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
];

/// Whether this build removes the WebView2 variables.
pub fn strips_webview2_env(debug_build: bool, test_switch: bool) -> bool {
    !debug_build || test_switch
}

/// Call first thing in `main`, before any thread or WebView exists.
pub fn strip_webview2_env() {
    if strips_webview2_env(cfg!(debug_assertions), testenv::strip_env()) {
        for name in WEBVIEW2_ENV {
            std::env::remove_var(name);
        }
    }
}

/// True if this process runs elevated ("as administrator").
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: our own process token, closed below; the buffer is a TOKEN_ELEVATION of the size passed.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// True if WebView2 Runtime is installed (`GetAvailableCoreWebView2BrowserVersionString`
/// returns a version; §9-3).
pub fn webview2_present() -> bool {
    version_means_present(tauri::webview_version().ok().as_deref())
}

fn version_means_present(version: Option<&str>) -> bool {
    version.is_some_and(|v| !v.trim().is_empty())
}

/// Microsoft's page for WebView2 Runtime. Opened in the default browser only
/// when the user says yes in the message box; the app itself never connects.
pub const WEBVIEW2_DOWNLOAD_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

const TITLE: &str = "Akari";

#[cfg(windows)]
fn message_box(text: &str, question: bool) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO,
    };
    let style = MB_ICONWARNING | MB_SETFOREGROUND | if question { MB_YESNO } else { MB_OK };
    // SAFETY: both strings are NUL-terminated HSTRINGs that live across the call.
    let answer = unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(TITLE), style) };
    answer == IDYES
}

#[cfg(not(windows))]
fn message_box(text: &str, _question: bool) -> bool {
    eprintln!("{TITLE}: {text}");
    false
}

/// Shows `text` and waits for the user. In the E2E quiet mode the text goes
/// to stderr and nothing is shown.
fn show(text: &str, question: bool) -> bool {
    if testenv::quiet() {
        eprintln!("[akari-dialog] {}", text.replace('\n', " "));
        return false;
    }
    message_box(text, question)
}

/// Tells the user about a problem (one OK button).
pub fn report(lang: Lang, problem: Problem) {
    show(lang::problem(lang, problem), false);
}

/// Tells the user why Akari cannot start, then ends the process.
pub fn fatal(lang: Lang, problem: Problem) -> ! {
    report(lang, problem);
    std::process::exit(match problem {
        Problem::Elevated => EXIT_ELEVATED,
        _ => EXIT_STARTUP,
    })
}

/// "WebView2 Runtime was not found. Open the download page?"
pub fn report_webview2_missing(lang: Lang) {
    if show(lang::webview2_missing(lang), true) {
        let _ = tauri_plugin_opener::open_url(WEBVIEW2_DOWNLOAD_URL, None::<&str>);
    }
}

/// The checks of §9, in order. Returns only if Akari may start.
pub fn check_or_exit() {
    strip_webview2_env();
    // settings.json is not open yet: use the Windows display language.
    let lang = lang::system();
    if is_elevated() {
        fatal(lang, Problem::Elevated);
    }
    if !webview2_present() {
        report_webview2_missing(lang);
        std::process::exit(EXIT_NO_WEBVIEW2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_builds_strip_the_webview2_variables_and_debug_builds_keep_them() {
        assert!(strips_webview2_env(false, false), "release");
        assert!(!strips_webview2_env(true, false), "debug: the E2E tests use them");
        assert!(strips_webview2_env(true, true), "debug with the test switch");
        assert!(WEBVIEW2_ENV.contains(&"WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"));
        assert!(WEBVIEW2_ENV.iter().all(|n| n.starts_with("WEBVIEW2_")));
    }

    #[test]
    fn a_missing_or_empty_version_means_no_runtime() {
        assert!(version_means_present(Some("131.0.2903.70")));
        assert!(!version_means_present(Some("")));
        assert!(!version_means_present(Some("  ")));
        assert!(!version_means_present(None));
    }

    #[test]
    fn the_download_page_is_a_plain_https_link() {
        let url = crate::commands::validate_external_url(WEBVIEW2_DOWNLOAD_URL).unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("developer.microsoft.com"));
    }

    /// The test process is not started "as administrator" (and if it were, the
    /// app itself would refuse to start for the E2E tests).
    #[cfg(windows)]
    #[test]
    fn reading_the_token_works() {
        let _ = is_elevated();
    }
}
