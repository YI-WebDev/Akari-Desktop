//! Which fields get which value (docs/APP-FILL.md §10.4, §10.5).
//!
//! The password field is only filled automatically when there is exactly one
//! candidate after the focused field, both by tree order and by position on
//! screen, and both agree. Anything else (a sign-up form with two password
//! fields, a mismatch, too many fields) means "ask the user to do it there".

use crate::snapshot::{FocusRecord, Rect, RuntimeId};
use crate::web::{judge_ancestry, AncestryProbe};

/// More Edit elements than this and the search gives up (§10.4).
pub const MAX_EDITS: usize = 500;

/// One Edit element found under the target window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditFacts {
    pub runtime_id: RuntimeId,
    pub pid: u32,
    pub is_password: bool,
    pub is_enabled: bool,
    pub is_offscreen: bool,
    pub has_value_pattern: bool,
    pub rect: Rect,
    /// The walk up to the window. It is expensive, so the Windows layer only
    /// does it for elements that pass [`cheap_candidate`]; `None` otherwise.
    pub ancestry: Option<AncestryProbe>,
}

/// All Edit elements under the window, in the order `FindAll` returned them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditScan {
    pub edits: Vec<EditFacts>,
    /// Where the focused element is in `edits`.
    pub focused_index: Option<usize>,
    /// True when there were more than [`MAX_EDITS`].
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordGuess {
    /// Exactly one password field follows the focused field.
    Found(RuntimeId),
    /// None, several, or the two orders disagree.
    Undetermined,
    /// The focused field is itself the password field.
    NotApplicable,
}

/// The parts of condition P that need no tree walk.
pub fn cheap_candidate(edit: &EditFacts, focused_pid: u32) -> bool {
    edit.is_password && edit.is_enabled && !edit.is_offscreen && edit.has_value_pattern && edit.pid == focused_pid
}

/// Condition P in full: the cheap part, the web-content rule for this very
/// field, and the same chain of documents as the focused field (so a password
/// field in another document, iframe or view is never picked).
fn is_candidate(edit: &EditFacts, focused: &FocusRecord) -> bool {
    if !cheap_candidate(edit, focused.pid) {
        return false;
    }
    let Some(ancestry) = &edit.ancestry else { return false };
    let verdict = judge_ancestry(ancestry);
    verdict.passes() && verdict.doc_chain == focused.web.doc_chain
}

/// Below the focused field, or on the same row to its right.
fn is_after_on_screen(candidate: &Rect, focused: &Rect) -> bool {
    candidate.top > focused.top || (candidate.top == focused.top && candidate.left > focused.left)
}

/// §10.4 steps 3–6.
pub fn choose_password_field(focused: &FocusRecord, scan: &EditScan) -> PasswordGuess {
    if focused.is_password {
        return PasswordGuess::NotApplicable;
    }
    if scan.truncated || scan.edits.len() > MAX_EDITS {
        return PasswordGuess::Undetermined;
    }
    let Some(at) = scan.focused_index.filter(|&i| i < scan.edits.len()) else {
        return PasswordGuess::Undetermined;
    };
    let candidates: Vec<(usize, &EditFacts)> =
        scan.edits.iter().enumerate().filter(|(i, e)| *i != at && is_candidate(e, focused)).collect();

    let mut by_tree = candidates.iter().filter(|(i, _)| *i > at);
    let mut by_screen = candidates.iter().filter(|(_, e)| is_after_on_screen(&e.rect, &focused.rect));
    match (by_tree.next(), by_tree.next(), by_screen.next(), by_screen.next()) {
        (Some((a, edit)), None, Some((b, _)), None) if a == b => PasswordGuess::Found(edit.runtime_id.clone()),
        _ => PasswordGuess::Undetermined,
    }
}

/// Where the password of a login goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordTarget {
    /// The focused field is the password field.
    Focused,
    /// The one password field found after the user-name field.
    Other(RuntimeId),
    /// Not entered. `advise`: tell the user to repeat the shortcut on the
    /// password field.
    Skip { advise: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPlan {
    pub username_into_focused: bool,
    pub password: PasswordTarget,
}

/// §10.4 table for a login. An empty value is never entered (it would clear
/// the field). The password goes to another field only if the search gave
/// the same single field at the shortcut and again now.
pub fn plan_login(
    focused_is_password: bool,
    username_empty: bool,
    password_empty: bool,
    at_snapshot: &PasswordGuess,
    now: &PasswordGuess,
) -> LoginPlan {
    if focused_is_password {
        let password = if password_empty { PasswordTarget::Skip { advise: false } } else { PasswordTarget::Focused };
        return LoginPlan { username_into_focused: false, password };
    }
    let password = if password_empty {
        PasswordTarget::Skip { advise: false }
    } else {
        match (at_snapshot, now) {
            (PasswordGuess::Found(a), PasswordGuess::Found(b)) if a == b => PasswordTarget::Other(a.clone()),
            _ => PasswordTarget::Skip { advise: true },
        }
    };
    LoginPlan { username_into_focused: !username_empty, password }
}

/// §10.5: a value entered into a password field is never read back; anything
/// else is read back and compared.
pub fn reads_back(target_is_password: bool) -> bool {
    !target_is_password
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::{DocScheme, DocumentProbe, WebVerdict};

    const PID: u32 = 100;

    fn rid(n: i32) -> RuntimeId {
        RuntimeId(vec![42, n])
    }

    fn rect(left: i32, top: i32) -> Rect {
        Rect { left, top, right: left + 200, bottom: top + 24 }
    }

    fn no_docs() -> AncestryProbe {
        AncestryProbe { documents: vec![], reached_window: true }
    }

    fn docs(list: &[(i32, &str)]) -> AncestryProbe {
        AncestryProbe {
            documents: list
                .iter()
                .map(|(id, url)| DocumentProbe { runtime_id: rid(*id), scheme: DocScheme::from_value(url) })
                .collect(),
            reached_window: true,
        }
    }

    fn edit(n: i32, is_password: bool, r: Rect) -> EditFacts {
        EditFacts {
            runtime_id: rid(n),
            pid: PID,
            is_password,
            is_enabled: true,
            is_offscreen: false,
            has_value_pattern: true,
            rect: r,
            ancestry: Some(no_docs()),
        }
    }

    fn focus(n: i32, is_password: bool, r: Rect, doc_chain: Vec<RuntimeId>) -> FocusRecord {
        FocusRecord {
            runtime_id: rid(n),
            pid: PID,
            is_password,
            automation_id: String::new(),
            class_name: "Edit".into(),
            framework_id: "Win32".into(),
            rect: r,
            web: WebVerdict { blocked: None, doc_chain },
        }
    }

    fn scan(edits: Vec<EditFacts>, focused_index: usize) -> EditScan {
        EditScan { edits, focused_index: Some(focused_index), truncated: false }
    }

    /// user name at (10, 10), focused, first in the tree.
    fn user() -> (FocusRecord, EditFacts) {
        (focus(1, false, rect(10, 10), vec![]), edit(1, false, rect(10, 10)))
    }

    #[test]
    fn one_password_field_below_is_found() {
        let (f, u) = user();
        let s = scan(vec![u, edit(2, true, rect(10, 50))], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Found(rid(2)));
    }

    #[test]
    fn same_row_to_the_right_counts_as_after() {
        let (f, u) = user();
        let s = scan(vec![u, edit(2, true, rect(300, 10))], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Found(rid(2)));
    }

    #[test]
    fn no_password_field_is_undetermined() {
        let (f, u) = user();
        let s = scan(vec![u, edit(2, false, rect(10, 50))], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);
    }

    #[test]
    fn two_password_fields_like_a_sign_up_form_are_undetermined() {
        let (f, u) = user();
        let s = scan(vec![u, edit(2, true, rect(10, 50)), edit(3, true, rect(10, 90))], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);
    }

    #[test]
    fn password_above_the_user_name_is_undetermined() {
        // Reversed layout: the password comes first in the tree and on screen.
        let f = focus(2, false, rect(10, 50), vec![]);
        let s = scan(vec![edit(1, true, rect(10, 10)), edit(2, false, rect(10, 50))], 1);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);
    }

    #[test]
    fn tree_order_and_position_must_agree() {
        // After in the tree but above on screen.
        let f = focus(1, false, rect(10, 50), vec![]);
        let s = scan(vec![edit(1, false, rect(10, 50)), edit(2, true, rect(10, 10))], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);

        // Below on screen but before in the tree.
        let f = focus(2, false, rect(10, 10), vec![]);
        let s = scan(vec![edit(1, true, rect(10, 50)), edit(2, false, rect(10, 10))], 1);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);

        // One after in the tree, a different one after on screen.
        let f = focus(2, false, rect(10, 50), vec![]);
        let s = scan(vec![edit(1, true, rect(10, 90)), edit(2, false, rect(10, 50)), edit(3, true, rect(10, 10))], 1);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Undetermined);
    }

    #[test]
    fn a_focused_password_field_needs_no_search() {
        let f = focus(2, true, rect(10, 50), vec![]);
        let s = scan(vec![edit(1, false, rect(10, 10)), edit(2, true, rect(10, 50))], 1);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::NotApplicable);
    }

    #[test]
    fn too_many_edits_or_an_unknown_focus_position_is_undetermined() {
        let (f, u) = user();
        let pw = edit(2, true, rect(10, 50));

        let truncated = EditScan { truncated: true, ..scan(vec![u.clone(), pw.clone()], 0) };
        assert_eq!(choose_password_field(&f, &truncated), PasswordGuess::Undetermined);

        let mut many = vec![u.clone(), pw.clone()];
        many.extend((0..MAX_EDITS as i32).map(|i| edit(1000 + i, false, rect(10, 100 + i))));
        assert_eq!(choose_password_field(&f, &scan(many, 0)), PasswordGuess::Undetermined);

        // Exactly at the limit still works.
        let mut at_limit = vec![u.clone(), pw.clone()];
        at_limit.extend((0..(MAX_EDITS as i32 - 2)).map(|i| edit(1000 + i, false, rect(10, 100 + i))));
        assert_eq!(choose_password_field(&f, &scan(at_limit, 0)), PasswordGuess::Found(rid(2)));

        let lost = EditScan { focused_index: None, ..scan(vec![u.clone(), pw.clone()], 0) };
        assert_eq!(choose_password_field(&f, &lost), PasswordGuess::Undetermined);
        let out_of_range = scan(vec![u, pw], 7);
        assert_eq!(choose_password_field(&f, &out_of_range), PasswordGuess::Undetermined);
    }

    #[test]
    fn condition_p_cheap_parts() {
        let (f, u) = user();
        let check = |change: fn(&mut EditFacts)| {
            let mut pw = edit(2, true, rect(10, 50));
            change(&mut pw);
            choose_password_field(&f, &scan(vec![u.clone(), pw], 0))
        };
        assert_eq!(check(|_| {}), PasswordGuess::Found(rid(2)));
        assert_eq!(check(|e| e.is_enabled = false), PasswordGuess::Undetermined);
        assert_eq!(check(|e| e.is_offscreen = true), PasswordGuess::Undetermined);
        assert_eq!(check(|e| e.has_value_pattern = false), PasswordGuess::Undetermined);
        assert_eq!(check(|e| e.pid = PID + 1), PasswordGuess::Undetermined);
        // The walk was not done for it (the layer skips non-candidates).
        assert_eq!(check(|e| e.ancestry = None), PasswordGuess::Undetermined);
    }

    #[test]
    fn a_disabled_second_password_field_does_not_make_it_ambiguous() {
        let (f, u) = user();
        let mut confirm = edit(3, true, rect(10, 90));
        confirm.is_enabled = false;
        let s = scan(vec![u, edit(2, true, rect(10, 50)), confirm], 0);
        assert_eq!(choose_password_field(&f, &s), PasswordGuess::Found(rid(2)));
    }

    #[test]
    fn a_password_field_in_blocked_web_content_is_never_chosen() {
        // User name on the app's own window, password inside an https page.
        let (f, u) = user();
        let mut pw = edit(2, true, rect(10, 50));
        pw.ancestry = Some(docs(&[(900, "https://example.com/login")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u.clone(), pw.clone()], 0)), PasswordGuess::Undetermined);

        // Unreadable URL, and a walk that did not reach the window.
        pw.ancestry = Some(docs(&[(900, "")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u.clone(), pw.clone()], 0)), PasswordGuess::Undetermined);
        pw.ancestry = Some(AncestryProbe { documents: vec![], reached_window: false });
        assert_eq!(choose_password_field(&f, &scan(vec![u, pw], 0)), PasswordGuess::Undetermined);
    }

    #[test]
    fn the_document_chain_must_be_the_same_as_the_focused_field() {
        // Both in the same file: document → found.
        let f = focus(1, false, rect(10, 10), vec![rid(900)]);
        let mut u = edit(1, false, rect(10, 10));
        u.ancestry = Some(docs(&[(900, "file:///C:/app/login.html")]));
        let mut pw = edit(2, true, rect(10, 50));
        pw.ancestry = Some(docs(&[(900, "file:///C:/app/login.html")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u.clone(), pw.clone()], 0)), PasswordGuess::Found(rid(2)));

        // Password in another file: document of the same window.
        pw.ancestry = Some(docs(&[(901, "file:///C:/app/other.html")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u.clone(), pw.clone()], 0)), PasswordGuess::Undetermined);

        // Password in a file: iframe nested in the focused field's document.
        pw.ancestry = Some(docs(&[(902, "file:///C:/app/frame.html"), (900, "file:///C:/app/login.html")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u.clone(), pw.clone()], 0)), PasswordGuess::Undetermined);

        // Focused field has documents, the password field has none.
        pw.ancestry = Some(no_docs());
        assert_eq!(choose_password_field(&f, &scan(vec![u, pw], 0)), PasswordGuess::Undetermined);

        // Focused field has none, the password field is inside a file: document.
        let (f, u) = user();
        let mut pw = edit(2, true, rect(10, 50));
        pw.ancestry = Some(docs(&[(900, "file:///C:/app/login.html")]));
        assert_eq!(choose_password_field(&f, &scan(vec![u, pw], 0)), PasswordGuess::Undetermined);
    }

    #[test]
    fn plan_for_a_user_name_field() {
        let found = PasswordGuess::Found(rid(2));
        let p = plan_login(false, false, false, &found, &found);
        assert_eq!(p, LoginPlan { username_into_focused: true, password: PasswordTarget::Other(rid(2)) });

        // Undetermined at either time: user name only, with the advice.
        for (then, now) in [
            (PasswordGuess::Undetermined, PasswordGuess::Undetermined),
            (found.clone(), PasswordGuess::Undetermined),
            (PasswordGuess::Undetermined, found.clone()),
            // A different field now than at the shortcut.
            (found.clone(), PasswordGuess::Found(rid(3))),
        ] {
            let p = plan_login(false, false, false, &then, &now);
            assert_eq!(p, LoginPlan { username_into_focused: true, password: PasswordTarget::Skip { advise: true } });
        }
    }

    #[test]
    fn empty_values_are_never_entered() {
        let found = PasswordGuess::Found(rid(2));
        // Empty user name: only the password, into the found field.
        let p = plan_login(false, true, false, &found, &found);
        assert_eq!(p, LoginPlan { username_into_focused: false, password: PasswordTarget::Other(rid(2)) });
        // Empty password: only the user name, and no advice to repeat.
        let p = plan_login(false, false, true, &found, &found);
        assert_eq!(p, LoginPlan { username_into_focused: true, password: PasswordTarget::Skip { advise: false } });
        // Focused password field with an empty password: nothing at all.
        let n = PasswordGuess::NotApplicable;
        let p = plan_login(true, false, true, &n, &n);
        assert_eq!(p, LoginPlan { username_into_focused: false, password: PasswordTarget::Skip { advise: false } });
    }

    #[test]
    fn plan_for_a_password_field_is_the_password_only() {
        let n = PasswordGuess::NotApplicable;
        let p = plan_login(true, false, false, &n, &n);
        assert_eq!(p, LoginPlan { username_into_focused: false, password: PasswordTarget::Focused });
    }

    #[test]
    fn only_non_password_fields_are_read_back() {
        assert!(reads_back(false));
        assert!(!reads_back(true));
    }
}
