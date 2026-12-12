//! Every switch that exists only for tests, in one place. All of them are
//! read by debug builds only; a release build ignores the variables and the
//! arguments (it does not even contain the code that acts on them).
//!
//! | Variable / argument | What it does |
//! |---|---|
//! | `AKARI_DESKTOP_DATA_DIR` | data folder (and window state, WebView2 profile) in a temporary folder |
//! | `AKARI_DESKTOP_E2E_QUIET=1` | window off-screen and never focused; message boxes go to stderr |
//! | `AKARI_DESKTOP_RUN_KEY` | registry key used instead of the real `...\CurrentVersion\Run` |
//! | `AKARI_DESKTOP_STRIP_ENV=1` | remove the `WEBVIEW2_*` variables like a release build does |
//! | `AKARI_DESKTOP_SHORTCUT` | `off`: register no global shortcut; an allowed key: use it in place of the default Ctrl+Shift+F9. Either way the quick search registers only a key chosen in the settings, never its default Ctrl+Shift+F8 |
//! | `--akari-test=open\|lock\|quit\|peek` | a second launch asks the running app to do what the tray menu does |
//! | `--akari-test=shortcut\|search\|relay` | a second launch asks the running app to act as if the fill or the quick search shortcut was pressed, or to ask the vault for the index |
//! | `--akari-test-window=<handle>` | with `--akari-test=shortcut`: the window to treat as the one in front (a test's own window) |

use std::path::PathBuf;

/// Tests point the data folder (and the window-state file) at a temporary
/// folder. Must be an absolute path.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os("AKARI_DESKTOP_DATA_DIR").map(PathBuf::from).filter(|p| p.is_absolute())
    } else {
        None
    }
}

/// The E2E tests run without disturbing the person at the PC: the window
/// opens off-screen, is not focused, has no taskbar button, and a native
/// message box is written to stderr instead of being shown.
pub fn quiet() -> bool {
    // Only "1": an empty value still counts as set when a parent passes it on.
    cfg!(debug_assertions) && std::env::var_os("AKARI_DESKTOP_E2E_QUIET").is_some_and(|v| v == "1")
}

/// Tests keep away from the real `Run` key: they name another key under
/// HKEY_CURRENT_USER. Only keys under `Software\Akari-Desktop-Test\` are
/// accepted, so a typo can never point at a real one.
pub fn run_key() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("AKARI_DESKTOP_RUN_KEY").ok().filter(|k| is_test_run_key(k))
}

const TEST_KEY_PREFIX: &str = "Software\\Akari-Desktop-Test\\";

pub fn is_test_run_key(key: &str) -> bool {
    key.strip_prefix(TEST_KEY_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest.len() <= 100
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '\\')
            && !rest.contains("\\\\")
    })
}

/// Lets a test check, with a debug build, that removing the `WEBVIEW2_*`
/// variables really keeps WebView2 from opening a debugging port.
pub fn strip_env() -> bool {
    cfg!(debug_assertions) && std::env::var_os("AKARI_DESKTOP_STRIP_ENV").is_some_and(|v| v == "1")
}

/// What tests do about the global shortcut, so they never take the real
/// Ctrl+Shift+F9 away from the person at the PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutOverride {
    /// `off`: register nothing, whatever the settings say.
    Off,
    /// A key to use in place of the default one (a key nobody presses).
    Key(String),
}

/// `AKARI_DESKTOP_SHORTCUT`. Anything but `off` or an allowed key is ignored.
pub fn shortcut_override() -> Option<ShortcutOverride> {
    if !cfg!(debug_assertions) {
        return None;
    }
    parse_shortcut_override(&std::env::var("AKARI_DESKTOP_SHORTCUT").ok()?)
}

fn parse_shortcut_override(value: &str) -> Option<ShortcutOverride> {
    match value {
        "off" => Some(ShortcutOverride::Off),
        key if akari_store::is_valid_shortcut(key) => Some(ShortcutOverride::Key(key.to_owned())),
        _ => None,
    }
}

/// What a second launch with `--akari-test=...` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    Open,
    Lock,
    Quit,
    /// Create `main` without ever showing it (to measure what a hidden,
    /// never-shown WebView does).
    Peek,
    /// Do what the shortcut's handler does. In quiet mode the handler does
    /// not look at the foreground window, so this ends in a notice.
    Shortcut,
    /// Do what the quick search shortcut's handler does.
    Search,
    /// Ask the vault in `main` for the index and write the outcome (no item
    /// data) to stderr.
    Relay,
}

const HOOK_ARG: &str = "--akari-test=";

/// The test hook among the arguments, if any. Always `None` in a release build.
pub fn hook(args: &[String]) -> Option<Hook> {
    if !cfg!(debug_assertions) {
        return None;
    }
    parse_hook(args)
}

fn parse_hook(args: &[String]) -> Option<Hook> {
    args.iter().find_map(|a| match a.strip_prefix(HOOK_ARG)? {
        "open" => Some(Hook::Open),
        "lock" => Some(Hook::Lock),
        "quit" => Some(Hook::Quit),
        "peek" => Some(Hook::Peek),
        "shortcut" => Some(Hook::Shortcut),
        "search" => Some(Hook::Search),
        "relay" => Some(Hook::Relay),
        _ => None,
    })
}

const HOOK_WINDOW_ARG: &str = "--akari-test-window=";

/// With `--akari-test=shortcut`: the window to treat as the one that was in
/// front (a test's own window, which is never really in front). Without it
/// the hook acts as if there was no window. Always `None` in a release build.
pub fn hook_window(args: &[String]) -> Option<isize> {
    if !cfg!(debug_assertions) {
        return None;
    }
    parse_hook_window(args)
}

fn parse_hook_window(args: &[String]) -> Option<isize> {
    args.iter().find_map(|a| a.strip_prefix(HOOK_WINDOW_ARG)?.parse::<isize>().ok()).filter(|handle| *handle != 0)
}

/// True if the arguments carry `--akari-test=` at all (known value or not).
/// The first instance refuses to start with it: a test that meant to talk to
/// a running app must not leave a new one behind.
pub fn has_hook_arg(args: &[String]) -> bool {
    cfg!(debug_assertions) && args.iter().any(|a| a.starts_with(HOOK_ARG))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn hooks_are_parsed_from_the_arguments() {
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=lock"])), Some(Hook::Lock));
        assert_eq!(parse_hook(&args(&["akari.exe", "--minimized", "--akari-test=quit"])), Some(Hook::Quit));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=open"])), Some(Hook::Open));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=peek"])), Some(Hook::Peek));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=shortcut"])), Some(Hook::Shortcut));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=relay"])), Some(Hook::Relay));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=search"])), Some(Hook::Search));
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test=format-disk"])), None);
        assert_eq!(
            parse_hook_window(&args(&["akari.exe", "--akari-test=shortcut", "--akari-test-window=67890"])),
            Some(67890)
        );
        for bad in
            ["--akari-test-window=", "--akari-test-window=0", "--akari-test-window=0x1A", "--akari-test-window=abc"]
        {
            assert_eq!(parse_hook_window(&args(&["akari.exe", bad])), None, "{bad}");
        }
        assert_eq!(parse_hook(&args(&["akari.exe", "--akari-test"])), None);
        assert_eq!(parse_hook(&args(&["akari.exe"])), None);
    }

    #[test]
    fn the_shortcut_can_be_switched_off_or_replaced_by_an_allowed_key() {
        assert_eq!(parse_shortcut_override("off"), Some(ShortcutOverride::Off));
        assert_eq!(
            parse_shortcut_override("Ctrl+Shift+Alt+F24"),
            Some(ShortcutOverride::Key("Ctrl+Shift+Alt+F24".into()))
        );
        for ignored in ["", "OFF", "none", "Ctrl+C", "Win+F9", "F9"] {
            assert_eq!(parse_shortcut_override(ignored), None, "{ignored}");
        }
    }

    #[test]
    fn only_keys_under_the_test_prefix_replace_the_run_key() {
        assert!(is_test_run_key("Software\\Akari-Desktop-Test\\e2e-123\\Run"));
        assert!(is_test_run_key("Software\\Akari-Desktop-Test\\x"));
        for bad in [
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "Software\\Akari-Desktop-Test\\",
            "Software\\Akari-Desktop-Test",
            "Software\\Akari-Desktop-Test\\..\\Microsoft",
            "Software\\Akari-Desktop-Test\\a\\\\b",
            "software\\akari-desktop-test\\x y",
            "",
        ] {
            assert!(!is_test_run_key(bad), "{bad}");
        }
    }
}
