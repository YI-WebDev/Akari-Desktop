//! The "do not fill" decisions, one function per step of docs/APP-FILL.md
//! §6.1. The engine calls them in order and asks the next (more expensive)
//! question only after the previous step passed. Whenever something cannot be
//! determined, the answer is "do not fill".

use crate::reason::{Detail, Reason, Refusal};
use crate::snapshot::{ControlKind, ElementProbe, FocusRecord, OwnFacts, TokenFacts, WindowFacts};
use crate::web::judge_ancestry;

fn stop(reason: Reason, detail: Detail) -> Result<(), Refusal> {
    Err(Refusal::new(reason, detail))
}

/// Step 0, second line of defence: Akari refuses to start elevated, but if it
/// ever runs elevated anyway it fills nothing.
pub fn own_process(own: &OwnFacts) -> Result<(), Refusal> {
    if own.token.elevated {
        return stop(Reason::SelfElevated, Detail::None);
    }
    Ok(())
}

/// Step 1.
pub fn window(window: Option<&WindowFacts>) -> Result<&WindowFacts, Refusal> {
    let w = window.ok_or(Refusal::new(Reason::NoWindow, Detail::WindowGone))?;
    if !w.visible {
        return Err(Refusal::new(Reason::NoWindow, Detail::WindowHidden));
    }
    Ok(w)
}

/// Step 2. `None`: the check itself failed.
pub fn input_desktop(is_default: Option<bool>) -> Result<(), Refusal> {
    match is_default {
        Some(true) => Ok(()),
        Some(false) => stop(Reason::OtherDesktop, Detail::DesktopNotDefault),
        None => stop(Reason::OtherDesktop, Detail::DesktopUnknown),
    }
}

/// Step 3.
pub fn not_self(own: &OwnFacts, target_pid: u32) -> Result<(), Refusal> {
    if own.pid == target_pid {
        return stop(Reason::SelfWindow, Detail::None);
    }
    Ok(())
}

/// Step 4. `None`: the session could not be read.
pub fn same_session(own: &OwnFacts, target_session: Option<u32>) -> Result<(), Refusal> {
    match target_session {
        Some(s) if s == own.session_id => Ok(()),
        Some(_) => stop(Reason::OtherSession, Detail::None),
        None => stop(Reason::Unverifiable, Detail::SessionUnknown),
    }
}

/// Step 6 (§6.2), in the order written there. Compared with Akari's own
/// integrity level rather than with "medium", so a low-integrity target is
/// filled and a higher one never is.
pub fn privilege(own: &TokenFacts, target: &TokenFacts) -> Result<(), Refusal> {
    if target.integrity_rid > own.integrity_rid {
        return stop(Reason::Elevated, Detail::HigherIntegrity);
    }
    if target.elevated {
        return stop(Reason::Elevated, Detail::TokenElevated);
    }
    if target.ui_access {
        return stop(Reason::Elevated, Detail::UiAccess);
    }
    if target.user_sid != own.user_sid {
        return stop(Reason::OtherUser, Detail::None);
    }
    Ok(())
}

/// Step 9.
pub fn responsive(is_hung: bool) -> Result<(), Refusal> {
    if is_hung {
        return stop(Reason::Hung, Detail::HungWindow);
    }
    Ok(())
}

/// Steps 10–13 for the focused element. On success the element is reduced to
/// what the snapshot keeps (no scheme, no URL).
pub fn element(probe: &ElementProbe, target: &WindowFacts) -> Result<FocusRecord, Refusal> {
    // 10: same process, then same top-level window. A different process is
    // web content as far as we can tell (WebView2), and also how a UWP app
    // hosted by ApplicationFrameHost looks; both stop here.
    if probe.pid != target.pid {
        stop(Reason::WebContent, Detail::ElementOtherProcess)?;
    }
    match probe.root_hwnd {
        Some(root) if root == target.hwnd => {}
        Some(_) => stop(Reason::Unsupported, Detail::RootWindowDiffers)?,
        None => stop(Reason::Unsupported, Detail::RootWindowUnknown)?,
    }
    // 11: web content inside the app.
    let web = judge_ancestry(&probe.ancestry);
    if let Some(detail) = web.blocked {
        stop(Reason::WebContent, detail)?;
    }
    // 12: an input field at all.
    if probe.control != ControlKind::Edit {
        stop(Reason::NotField, Detail::NotEdit)?;
    }
    // 13: a field that can take a value.
    field_state(probe)?;
    Ok(FocusRecord {
        runtime_id: probe.runtime_id.clone(),
        pid: probe.pid,
        is_password: probe.is_password,
        automation_id: probe.automation_id.clone(),
        class_name: probe.class_name.clone(),
        framework_id: probe.framework_id.clone(),
        rect: probe.rect,
        web,
    })
}

/// Step 13 (§6.5). Also used right before a value is set.
pub fn field_state(probe: &ElementProbe) -> Result<(), Refusal> {
    if !probe.is_enabled {
        return stop(Reason::ReadOnly, Detail::Disabled);
    }
    if !probe.has_value_pattern {
        return stop(Reason::Unsupported, Detail::NoValuePattern);
    }
    // No answer about read-only counts as read-only.
    if probe.is_read_only != Some(false) {
        return stop(Reason::ReadOnly, Detail::ReadOnlyValue);
    }
    // §6.5 requires a visible field but §6.7 names no reason for it; "this
    // field cannot be filled" is the closest.
    if probe.is_offscreen {
        return stop(Reason::ReadOnly, Detail::Offscreen);
    }
    Ok(())
}

/// Chromium turns accessibility on only after a client shows up, so the first
/// read may not see the field yet (§6.5). Only this one refusal is worth one
/// re-read; the whole judgement runs again on the new element.
pub fn worth_rereading(refusal: &Refusal, window_class: &str) -> bool {
    refusal.reason == Reason::NotField && window_class.starts_with("Chrome_WidgetWin_")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::snapshot::{Rect, RuntimeId, WindowId};
    use crate::web::{AncestryProbe, DocScheme, DocumentProbe};

    pub(crate) fn token() -> TokenFacts {
        TokenFacts { integrity_rid: 0x2000, elevated: false, ui_access: false, user_sid: "S-1-5-21-1-2-3-1001".into() }
    }

    pub(crate) fn own() -> OwnFacts {
        OwnFacts { pid: 1, session_id: 1, token: token() }
    }

    pub(crate) fn target_window() -> WindowFacts {
        WindowFacts {
            hwnd: WindowId(0x1000),
            visible: true,
            minimized: false,
            pid: 500,
            title: "Example - Sign in".into(),
            class: "ExampleWindow".into(),
        }
    }

    pub(crate) fn edit_probe() -> ElementProbe {
        ElementProbe {
            runtime_id: RuntimeId(vec![42, 1]),
            pid: 500,
            control: ControlKind::Edit,
            is_password: false,
            is_enabled: true,
            is_offscreen: false,
            has_value_pattern: true,
            is_read_only: Some(false),
            automation_id: "user".into(),
            class_name: "Edit".into(),
            framework_id: "Win32".into(),
            rect: Rect { left: 10, top: 10, right: 210, bottom: 34 },
            root_hwnd: Some(WindowId(0x1000)),
            ancestry: AncestryProbe { documents: vec![], reached_window: true },
        }
    }

    fn refusal<T: std::fmt::Debug>(r: Result<T, Refusal>) -> (Reason, Detail) {
        let e = r.expect_err("should stop");
        (e.reason, e.detail)
    }

    #[test]
    fn step_0_self_elevated() {
        assert!(own_process(&own()).is_ok());
        let mut me = own();
        me.token.elevated = true;
        assert_eq!(refusal(own_process(&me)), (Reason::SelfElevated, Detail::None));
    }

    #[test]
    fn step_1_window() {
        assert!(window(Some(&target_window())).is_ok());
        assert_eq!(refusal(window(None)), (Reason::NoWindow, Detail::WindowGone));
        let hidden = WindowFacts { visible: false, ..target_window() };
        assert_eq!(refusal(window(Some(&hidden))), (Reason::NoWindow, Detail::WindowHidden));
    }

    #[test]
    fn step_2_desktop() {
        assert!(input_desktop(Some(true)).is_ok());
        assert_eq!(refusal(input_desktop(Some(false))), (Reason::OtherDesktop, Detail::DesktopNotDefault));
        assert_eq!(refusal(input_desktop(None)), (Reason::OtherDesktop, Detail::DesktopUnknown));
    }

    #[test]
    fn step_3_and_4_self_and_session() {
        assert_eq!(refusal(not_self(&own(), 1)), (Reason::SelfWindow, Detail::None));
        assert!(not_self(&own(), 500).is_ok());
        assert!(same_session(&own(), Some(1)).is_ok());
        assert_eq!(refusal(same_session(&own(), Some(2))), (Reason::OtherSession, Detail::None));
        assert_eq!(refusal(same_session(&own(), None)), (Reason::Unverifiable, Detail::SessionUnknown));
    }

    #[test]
    fn step_6_privilege() {
        let me = token();
        assert!(privilege(&me, &token()).is_ok());

        let high = TokenFacts { integrity_rid: 0x3000, ..token() };
        assert_eq!(refusal(privilege(&me, &high)), (Reason::Elevated, Detail::HigherIntegrity));
        let system = TokenFacts { integrity_rid: 0x4000, user_sid: "S-1-5-18".into(), ..token() };
        assert_eq!(refusal(privilege(&me, &system)), (Reason::Elevated, Detail::HigherIntegrity));

        // Elevated flag without a higher level still stops.
        let elevated = TokenFacts { elevated: true, ..token() };
        assert_eq!(refusal(privilege(&me, &elevated)), (Reason::Elevated, Detail::TokenElevated));
        let ui_access = TokenFacts { ui_access: true, ..token() };
        assert_eq!(refusal(privilege(&me, &ui_access)), (Reason::Elevated, Detail::UiAccess));

        let other_user = TokenFacts { user_sid: "S-1-5-21-1-2-3-1002".into(), ..token() };
        assert_eq!(refusal(privilege(&me, &other_user)), (Reason::OtherUser, Detail::None));
    }

    #[test]
    fn a_low_integrity_target_is_filled() {
        let low = TokenFacts { integrity_rid: 0x1000, ..token() };
        assert!(privilege(&token(), &low).is_ok());
        let untrusted = TokenFacts { integrity_rid: 0, ..token() };
        assert!(privilege(&token(), &untrusted).is_ok());
    }

    #[test]
    fn the_level_is_compared_with_our_own_not_with_medium() {
        // If Akari itself ran at low integrity, a medium target is "higher".
        let me = TokenFacts { integrity_rid: 0x1000, ..token() };
        assert_eq!(refusal(privilege(&me, &token())), (Reason::Elevated, Detail::HigherIntegrity));
    }

    #[test]
    fn step_9_hung() {
        assert!(responsive(false).is_ok());
        assert_eq!(refusal(responsive(true)), (Reason::Hung, Detail::HungWindow));
    }

    #[test]
    fn a_plain_edit_passes_and_keeps_no_url() {
        let f = element(&edit_probe(), &target_window()).unwrap();
        assert_eq!(f.runtime_id, RuntimeId(vec![42, 1]));
        assert!(!f.is_password);
        assert!(f.web.passes());
    }

    #[test]
    fn step_10_other_process_is_web_content_and_other_window_is_unsupported() {
        let w = target_window();
        let other_pid = ElementProbe { pid: 777, ..edit_probe() };
        assert_eq!(refusal(element(&other_pid, &w)), (Reason::WebContent, Detail::ElementOtherProcess));
        let other_root = ElementProbe { root_hwnd: Some(WindowId(0x2000)), ..edit_probe() };
        assert_eq!(refusal(element(&other_root, &w)), (Reason::Unsupported, Detail::RootWindowDiffers));
        let no_root = ElementProbe { root_hwnd: None, ..edit_probe() };
        assert_eq!(refusal(element(&no_root, &w)), (Reason::Unsupported, Detail::RootWindowUnknown));
    }

    #[test]
    fn step_11_web_content() {
        let w = target_window();
        let doc = |url: &str| AncestryProbe {
            documents: vec![DocumentProbe { runtime_id: RuntimeId(vec![42, 9]), scheme: DocScheme::from_value(url) }],
            reached_window: true,
        };
        let https = ElementProbe { ancestry: doc("https://example.com/login"), ..edit_probe() };
        assert_eq!(refusal(element(&https, &w)), (Reason::WebContent, Detail::DocumentScheme));
        let unreadable = ElementProbe { ancestry: doc(""), ..edit_probe() };
        assert_eq!(refusal(element(&unreadable, &w)), (Reason::WebContent, Detail::DocumentUnreadable));
        let deep =
            ElementProbe { ancestry: AncestryProbe { documents: vec![], reached_window: false }, ..edit_probe() };
        assert_eq!(refusal(element(&deep, &w)), (Reason::WebContent, Detail::AncestorsTooDeep));

        let file = ElementProbe { ancestry: doc("file:///C:/app/login.html"), ..edit_probe() };
        let record = element(&file, &w).unwrap();
        assert_eq!(record.web.doc_chain, [RuntimeId(vec![42, 9])]);
        assert!(!format!("{record:?}").contains("login.html"));
    }

    #[test]
    fn step_12_not_a_field() {
        let w = target_window();
        for control in [ControlKind::Other, ControlKind::Document] {
            let p = ElementProbe { control, ..edit_probe() };
            assert_eq!(refusal(element(&p, &w)), (Reason::NotField, Detail::NotEdit));
        }
    }

    #[test]
    fn step_13_field_state() {
        let w = target_window();
        let disabled = ElementProbe { is_enabled: false, ..edit_probe() };
        assert_eq!(refusal(element(&disabled, &w)), (Reason::ReadOnly, Detail::Disabled));
        let read_only = ElementProbe { is_read_only: Some(true), ..edit_probe() };
        assert_eq!(refusal(element(&read_only, &w)), (Reason::ReadOnly, Detail::ReadOnlyValue));
        let no_pattern = ElementProbe { has_value_pattern: false, is_read_only: None, ..edit_probe() };
        assert_eq!(refusal(element(&no_pattern, &w)), (Reason::Unsupported, Detail::NoValuePattern));
        let unknown = ElementProbe { is_read_only: None, ..edit_probe() };
        assert_eq!(refusal(element(&unknown, &w)), (Reason::ReadOnly, Detail::ReadOnlyValue));
        let offscreen = ElementProbe { is_offscreen: true, ..edit_probe() };
        assert_eq!(refusal(element(&offscreen, &w)), (Reason::ReadOnly, Detail::Offscreen));
    }

    #[test]
    fn element_checks_run_in_the_order_10_to_13() {
        let w = target_window();
        let https = AncestryProbe {
            documents: vec![DocumentProbe {
                runtime_id: RuntimeId(vec![1]),
                scheme: DocScheme::from_value("https://x/"),
            }],
            reached_window: true,
        };
        // Everything wrong at once: the process comes first.
        let all = ElementProbe {
            pid: 777,
            root_hwnd: None,
            ancestry: https.clone(),
            control: ControlKind::Other,
            is_enabled: false,
            ..edit_probe()
        };
        assert_eq!(refusal(element(&all, &w)).0, Reason::WebContent);
        assert_eq!(refusal(element(&all, &w)).1, Detail::ElementOtherProcess);
        let no_10a = ElementProbe { pid: 500, ..all.clone() };
        assert_eq!(refusal(element(&no_10a, &w)).0, Reason::Unsupported);
        let no_10 = ElementProbe { root_hwnd: Some(w.hwnd), ..no_10a };
        assert_eq!(refusal(element(&no_10, &w)), (Reason::WebContent, Detail::DocumentScheme));
        let no_11 = ElementProbe { ancestry: edit_probe().ancestry, ..no_10 };
        assert_eq!(refusal(element(&no_11, &w)).0, Reason::NotField);
        let no_12 = ElementProbe { control: ControlKind::Edit, ..no_11 };
        assert_eq!(refusal(element(&no_12, &w)).0, Reason::ReadOnly);
    }

    #[test]
    fn only_not_field_in_a_chromium_window_is_reread() {
        let not_field = Refusal::new(Reason::NotField, Detail::NotEdit);
        assert!(worth_rereading(&not_field, "Chrome_WidgetWin_1"));
        assert!(!worth_rereading(&not_field, "Notepad"));
        let web = Refusal::new(Reason::WebContent, Detail::DocumentScheme);
        assert!(!worth_rereading(&web, "Chrome_WidgetWin_1"));
    }
}
