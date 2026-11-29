//! Web content inside an app is not filled (docs/APP-FILL.md §6.8).
//!
//! An allow list, not a deny list: a page an attacker opened inside a linked
//! app can move itself to `about:blank`, `blob:` and so on, so only schemes
//! known to be local pass. The custom-scheme list starts empty and stays in
//! code.

use crate::reason::Detail;
use crate::snapshot::RuntimeId;

/// Custom schemes that only ever show screens shipped with an app. Add one
/// only after checking it on a real machine.
pub const CUSTOM_SCHEME_ALLOWLIST: &[&str] = &[];

/// How far up the tree to look for the target window (§6.8 step 1).
pub const MAX_ANCESTOR_DEPTH: usize = 64;

/// How much of a document's Value is read (§6.8 step 3).
pub const MAX_URL_CHARS: usize = 2048;

/// What a Document ancestor's Value says, reduced to the scheme at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocScheme {
    /// Lower-case scheme, without the colon.
    Scheme(String),
    /// No ValuePattern, empty, not URL-shaped, or the read timed out.
    Unreadable,
}

impl DocScheme {
    /// Reduces a document Value to its scheme. The caller wipes the value.
    pub fn from_value(value: &str) -> Self {
        match scheme_of(value) {
            Some(s) => DocScheme::Scheme(s),
            None => DocScheme::Unreadable,
        }
    }
}

/// RFC 3986 scheme: a letter, then letters, digits, `+`, `-`, `.`, then `:`
/// and at least one more character.
pub fn scheme_of(value: &str) -> Option<String> {
    let (scheme, rest) = value.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || rest.is_empty() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentProbe {
    pub runtime_id: RuntimeId,
    pub scheme: DocScheme,
}

/// The walk from a field up to the target window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AncestryProbe {
    /// Every ancestor whose control type is Document, nearest first.
    pub documents: Vec<DocumentProbe>,
    /// False when the window was not reached within [`MAX_ANCESTOR_DEPTH`].
    pub reached_window: bool,
}

/// What is kept: pass or not, and the chain of document ids (compared for the
/// password field, §10.4 condition P). No URL, no scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebVerdict {
    pub blocked: Option<Detail>,
    pub doc_chain: Vec<RuntimeId>,
}

impl WebVerdict {
    pub fn passes(&self) -> bool {
        self.blocked.is_none()
    }
}

pub fn judge_ancestry(probe: &AncestryProbe) -> WebVerdict {
    judge_ancestry_with(probe, CUSTOM_SCHEME_ALLOWLIST)
}

/// The rule with the custom-scheme list as a parameter, so the "listed custom
/// scheme passes" row can be tested while the real list is empty.
pub(crate) fn judge_ancestry_with(probe: &AncestryProbe, custom: &[&str]) -> WebVerdict {
    let doc_chain = probe.documents.iter().map(|d| d.runtime_id.clone()).collect();
    let blocked = if !probe.reached_window {
        Some(Detail::AncestorsTooDeep)
    } else {
        probe.documents.iter().find_map(|d| match &d.scheme {
            DocScheme::Unreadable => Some(Detail::DocumentUnreadable),
            DocScheme::Scheme(s) if s == "file" || custom.contains(&s.as_str()) => None,
            DocScheme::Scheme(_) => Some(Detail::DocumentScheme),
        })
    };
    WebVerdict { blocked, doc_chain }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: i32, value: &str) -> DocumentProbe {
        DocumentProbe { runtime_id: RuntimeId(vec![42, id]), scheme: DocScheme::from_value(value) }
    }

    fn probe(values: &[&str]) -> AncestryProbe {
        AncestryProbe {
            documents: values.iter().enumerate().map(|(i, v)| doc(i as i32, v)).collect(),
            reached_window: true,
        }
    }

    #[test]
    fn the_custom_scheme_list_starts_empty() {
        assert!(CUSTOM_SCHEME_ALLOWLIST.is_empty());
    }

    #[test]
    fn scheme_parsing() {
        assert_eq!(scheme_of("https://example.com/login").as_deref(), Some("https"));
        assert_eq!(scheme_of("FILE:///C:/app/index.html").as_deref(), Some("file"));
        assert_eq!(scheme_of("about:blank").as_deref(), Some("about"));
        assert_eq!(scheme_of("blob:https://example.com/1234").as_deref(), Some("blob"));
        assert_eq!(scheme_of("vscode-file://vscode-app/x").as_deref(), Some("vscode-file"));
        // A drive path parses as a one-letter scheme, which is on no list.
        assert_eq!(scheme_of(r"C:\app\index.html").as_deref(), Some("c"));
        for bad in ["", "no scheme here", "://x", "1http://x", "ht tp://x", "https:", " https://x", "日本語:x"] {
            assert_eq!(scheme_of(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn passes_only_without_documents_or_with_all_allowed() {
        assert!(judge_ancestry(&probe(&[])).passes());
        assert!(judge_ancestry(&probe(&["file:///C:/app/login.html"])).passes());
        assert!(judge_ancestry(&probe(&["file:///a.html", "file:///b.html"])).passes());
        // A listed custom scheme passes; the real list is empty, so use a test list.
        let custom = probe(&["app-local://screen/login"]);
        assert!(judge_ancestry_with(&custom, &["app-local"]).passes());
        assert_eq!(judge_ancestry(&custom).blocked, Some(Detail::DocumentScheme));
    }

    #[test]
    fn every_other_scheme_is_blocked() {
        for url in [
            "http://127.0.0.1:8080/login",
            "https://example.com/login",
            "about:blank",
            "about:srcdoc",
            "blob:https://example.com/0c5c",
            "data:text/html,<input>",
            "filesystem:https://example.com/temporary/x",
            "javascript:void(0)",
            "ws://example.com/",
            "wss://example.com/",
            "ftp://example.com/",
            "vscode-file://vscode-app/login.html",
            "chrome-extension://abcdef/popup.html",
            "something-new://x",
        ] {
            assert_eq!(judge_ancestry(&probe(&[url])).blocked, Some(Detail::DocumentScheme), "{url}");
        }
    }

    #[test]
    fn one_bad_document_among_nested_ones_blocks() {
        // Field inside an https iframe inside a file: page (nearest first).
        let inner_bad = probe(&["https://example.com/frame", "file:///C:/app/index.html"]);
        assert_eq!(judge_ancestry(&inner_bad).blocked, Some(Detail::DocumentScheme));
        let outer_bad = probe(&["file:///C:/app/frame.html", "https://example.com/"]);
        assert_eq!(judge_ancestry(&outer_bad).blocked, Some(Detail::DocumentScheme));
    }

    #[test]
    fn an_unreadable_url_blocks() {
        for value in ["", "Login page", "   "] {
            assert_eq!(judge_ancestry(&probe(&[value])).blocked, Some(Detail::DocumentUnreadable), "{value:?}");
        }
        let mixed = probe(&["file:///a.html", ""]);
        assert_eq!(judge_ancestry(&mixed).blocked, Some(Detail::DocumentUnreadable));
    }

    #[test]
    fn not_reaching_the_window_blocks_even_without_documents() {
        let deep = AncestryProbe { documents: vec![], reached_window: false };
        assert_eq!(judge_ancestry(&deep).blocked, Some(Detail::AncestorsTooDeep));
        let deep_file = AncestryProbe { reached_window: false, ..probe(&["file:///a.html"]) };
        assert_eq!(judge_ancestry(&deep_file).blocked, Some(Detail::AncestorsTooDeep));
    }

    #[test]
    fn the_verdict_keeps_ids_but_no_url() {
        let v = judge_ancestry(&probe(&["https://secret-host.example/path?token=abc", "file:///C:/x.html"]));
        assert_eq!(v.doc_chain, [RuntimeId(vec![42, 0]), RuntimeId(vec![42, 1])]);
        let text = format!("{v:?}");
        for leak in ["secret-host", "token", "https", "file", "x.html"] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }
}
