//! Japanese or English for what Rust itself shows: the tray menu and the
//! native message boxes (docs/ARCHITECTURE.md §8.1, §9).
//!
//! The choice follows Akari's own `language` setting (`settings.json`):
//! `ja`, `en`, or `auto` = the Windows display language, like the page does
//! with `navigator.language`. Before the data folder is open (startup
//! checks) only the Windows display language is known.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ja,
    En,
}

/// Akari's `language` setting: `Some("ja")`, `Some("en")`, anything else is `auto`.
pub fn resolve(setting: Option<&str>, windows_is_japanese: bool) -> Lang {
    match setting {
        Some("ja") => Lang::Ja,
        Some("en") => Lang::En,
        _ if windows_is_japanese => Lang::Ja,
        _ => Lang::En,
    }
}

/// True if a Windows language id (LANGID) is Japanese: the primary language
/// is the low 10 bits, and Japanese is 0x11.
pub fn langid_is_japanese(langid: u16) -> bool {
    langid & 0x3ff == 0x11
}

#[cfg(windows)]
pub fn windows_is_japanese() -> bool {
    // SAFETY: no arguments, no side effects.
    langid_is_japanese(unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
}

#[cfg(not(windows))]
pub fn windows_is_japanese() -> bool {
    false
}

/// The language to use before `settings.json` can be read.
pub fn system() -> Lang {
    resolve(None, windows_is_japanese())
}

/// The tray menu (§8.1).
pub struct TrayText {
    pub open: &'static str,
    pub lock: &'static str,
    pub quit: &'static str,
}

pub fn tray(lang: Lang) -> TrayText {
    match lang {
        Lang::Ja => TrayText { open: "開く", lock: "ロック", quit: "終了" },
        Lang::En => TrayText { open: "Open", lock: "Lock", quit: "Quit" },
    }
}

/// Why the app cannot start or cannot open its window. Shown in a native
/// message box; never contains a path or a stored value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Started "as administrator" (§9-1).
    Elevated,
    /// The data folder could not be created or opened.
    DataFolder,
    /// Tauri itself, the tray, or another part of the app did not start.
    Startup,
    /// The main window could not be created.
    Window,
}

pub fn problem(lang: Lang, problem: Problem) -> &'static str {
    match (lang, problem) {
        (Lang::Ja, Problem::Elevated) => "Akari は「管理者として実行」では起動できません。\n\nふつうに起動してください。",
        (Lang::En, Problem::Elevated) => "Akari does not run as administrator.\n\nStart it normally.",
        (Lang::Ja, Problem::DataFolder) => "データのフォルダーを用意できませんでした。\n\n空き容量と、「AppData\\Roaming\\Akari」に書き込めるかを確かめてから、もう一度起動してください。",
        (Lang::En, Problem::DataFolder) => "Akari could not prepare its data folder.\n\nCheck the free disk space and that \"AppData\\Roaming\\Akari\" can be written to, then start Akari again.",
        (Lang::Ja, Problem::Startup) => "Akari を起動できませんでした。\n\nもう一度起動してください。直らないときは、入れ直してください。",
        (Lang::En, Problem::Startup) => "Akari could not start.\n\nStart it again. If that does not help, install it again.",
        (Lang::Ja, Problem::Window) => "Akari のウィンドウをひらけませんでした。\n\nトレイの「開く」でもう一度試してください。",
        (Lang::En, Problem::Window) => "Akari could not open its window.\n\nTry \"Open\" in the tray menu again.",
    }
}

/// WebView2 Runtime is missing (§9-3). A yes/no question: yes opens the download page.
pub fn webview2_missing(lang: Lang) -> &'static str {
    match lang {
        Lang::Ja => "WebView2 Runtime が見つかりません。Akari の画面を出すのに必要です。\n\nMicrosoft の配布ページを開きますか？\n（「いいえ」を選ぶと、何もせずに閉じます）",
        Lang::En => "WebView2 Runtime was not found. Akari needs it to show its window.\n\nOpen Microsoft's download page?\n(\"No\" closes this message and does nothing.)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_wins_and_auto_follows_windows() {
        assert_eq!(resolve(Some("ja"), false), Lang::Ja);
        assert_eq!(resolve(Some("en"), true), Lang::En);
        assert_eq!(resolve(Some("auto"), true), Lang::Ja);
        assert_eq!(resolve(Some("auto"), false), Lang::En);
        assert_eq!(resolve(None, true), Lang::Ja, "no settings yet");
        assert_eq!(resolve(Some("fr"), false), Lang::En, "unknown values count as auto");
    }

    #[test]
    fn japanese_is_recognised_by_its_primary_language() {
        assert!(langid_is_japanese(0x0411), "ja-JP");
        assert!(!langid_is_japanese(0x0409), "en-US");
        assert!(!langid_is_japanese(0x0809), "en-GB");
        assert!(!langid_is_japanese(0x0412), "ko-KR");
    }

    #[test]
    fn every_text_exists_in_both_languages() {
        for lang in [Lang::Ja, Lang::En] {
            let t = tray(lang);
            assert!(!t.open.is_empty() && !t.lock.is_empty() && !t.quit.is_empty());
            for p in [Problem::Elevated, Problem::DataFolder, Problem::Startup, Problem::Window] {
                assert!(!problem(lang, p).is_empty());
            }
            assert!(!webview2_missing(lang).is_empty());
        }
        assert_ne!(tray(Lang::Ja).lock, tray(Lang::En).lock);
    }
}
