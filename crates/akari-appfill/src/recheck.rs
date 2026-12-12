//! The re-check right before a value is set (docs/APP-FILL.md §10.3): the
//! target now must be the target recorded at the shortcut. One difference and
//! nothing is entered.
//!
//! Not compared on purpose: the window title (it changes legitimately), the
//! signature and the token (same process, so same file and same privileges).

use crate::judge;
use crate::reason::{Detail, Reason, Refusal};
use crate::snapshot::{ControlKind, ElementProbe, FocusRecord, ProcessIdentity, Snapshot, WindowFacts, WindowId};
use crate::web::judge_ancestry;

/// The Win32 side of "now". `None` means the fact could not be read, which
/// counts as a difference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowWindow {
    pub foreground: Option<WindowId>,
    pub window: Option<WindowFacts>,
    pub identity: Option<ProcessIdentity>,
    pub input_desktop_default: Option<bool>,
}

fn changed(detail: Detail) -> Refusal {
    Refusal::new(Reason::TargetChanged, detail)
}

/// Window, owner, process, executable, class, minimised, desktop.
pub fn window_and_process(snap: &Snapshot, now: &NowWindow) -> Result<(), Refusal> {
    if now.foreground != Some(snap.window.hwnd) {
        return Err(changed(Detail::ForegroundDiffers));
    }
    let window = now.window.as_ref().ok_or(changed(Detail::WindowGone))?;
    if window.pid != snap.window.pid {
        return Err(changed(Detail::OwnerDiffers));
    }
    let identity = now.identity.as_ref().ok_or(changed(Detail::ProcessDiffers))?;
    // Same pid but another creation time: the id was reused by a new process.
    if identity.created != snap.process.created {
        return Err(changed(Detail::ProcessDiffers));
    }
    if identity.exe_path != snap.process.exe_path {
        return Err(changed(Detail::ExeDiffers));
    }
    if window.class != snap.window.class {
        return Err(changed(Detail::ClassDiffers));
    }
    if window.minimized {
        return Err(changed(Detail::Minimized));
    }
    judge::input_desktop(now.input_desktop_default)
}

/// True for the one difference that may just mean "the app has not put the
/// focus back yet" after being brought to the front (PROGRESS §5.4 T-4).
pub fn may_settle(refusal: &Refusal) -> bool {
    refusal.reason == Reason::TargetChanged && refusal.detail == Detail::FocusDiffers
}

/// The focused element: same element, still fillable, still not web content.
/// Returns the element as it is now (its document chain is what a password
/// field must share).
pub fn focus(snap: &Snapshot, probe: &ElementProbe) -> Result<FocusRecord, Refusal> {
    let was = &snap.focused;
    let same = probe.runtime_id == was.runtime_id
        && probe.pid == was.pid
        && probe.control == ControlKind::Edit
        && probe.is_password == was.is_password
        && probe.automation_id == was.automation_id
        && probe.class_name == was.class_name
        && probe.root_hwnd == Some(snap.window.hwnd);
    if !same {
        return Err(changed(Detail::FocusDiffers));
    }
    if judge::field_state(probe).is_err() {
        return Err(changed(Detail::FieldState));
    }
    // The page may have navigated while the user was choosing (§6.8).
    let web = judge_ancestry(&probe.ancestry);
    if let Some(detail) = web.blocked {
        return Err(Refusal::new(Reason::WebContent, detail));
    }
    Ok(FocusRecord { rect: probe.rect, framework_id: probe.framework_id.clone(), web, ..was.clone() })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::field::PasswordGuess;
    use crate::judge::tests::{edit_probe, target_window, token};
    use crate::signer::SignatureResult;
    use crate::snapshot::{ProcessFacts, RuntimeId, VersionInfo};
    use crate::web::{AncestryProbe, DocScheme, DocumentProbe};
    use std::time::Duration;

    pub(crate) fn snapshot() -> Snapshot {
        let window = target_window();
        let focused = judge::element(&edit_probe(), &window).unwrap();
        Snapshot {
            hotkey_at: Duration::ZERO,
            window,
            process: ProcessFacts {
                pid: 500,
                created: 133_000_000_000_000_000,
                token: token(),
                exe_path: r"C:\Program Files\Example\example.exe".into(),
                version: VersionInfo::default(),
            },
            signature: SignatureResult::ok("Example Corp"),
            focused,
            password_guess: PasswordGuess::Undetermined,
        }
    }

    pub(crate) fn now_same(snap: &Snapshot) -> NowWindow {
        NowWindow {
            foreground: Some(snap.window.hwnd),
            window: Some(snap.window.clone()),
            identity: Some(ProcessIdentity { created: snap.process.created, exe_path: snap.process.exe_path.clone() }),
            input_desktop_default: Some(true),
        }
    }

    fn window_detail(change: impl FnOnce(&mut NowWindow)) -> (Reason, Detail) {
        let snap = snapshot();
        let mut now = now_same(&snap);
        change(&mut now);
        let e = window_and_process(&snap, &now).expect_err("should stop");
        (e.reason, e.detail)
    }

    fn focus_detail(change: impl FnOnce(&mut ElementProbe)) -> (Reason, Detail) {
        let snap = snapshot();
        let mut probe = edit_probe();
        change(&mut probe);
        let e = focus(&snap, &probe).expect_err("should stop");
        (e.reason, e.detail)
    }

    #[test]
    fn nothing_changed_passes() {
        let snap = snapshot();
        assert_eq!(window_and_process(&snap, &now_same(&snap)), Ok(()));
        assert_eq!(focus(&snap, &edit_probe()).unwrap(), snap.focused);
    }

    #[test]
    fn title_changes_are_ignored() {
        let snap = snapshot();
        let mut now = now_same(&snap);
        now.window.as_mut().unwrap().title = "Example - another document".into();
        assert_eq!(window_and_process(&snap, &now), Ok(()));
    }

    #[test]
    fn each_window_or_process_difference_stops() {
        let t = Reason::TargetChanged;
        assert_eq!(window_detail(|n| n.foreground = Some(WindowId(0x9999))), (t, Detail::ForegroundDiffers));
        assert_eq!(window_detail(|n| n.foreground = None), (t, Detail::ForegroundDiffers));
        assert_eq!(window_detail(|n| n.window = None), (t, Detail::WindowGone));
        assert_eq!(window_detail(|n| n.window.as_mut().unwrap().pid = 501), (t, Detail::OwnerDiffers));
        assert_eq!(window_detail(|n| n.identity = None), (t, Detail::ProcessDiffers));
        assert_eq!(window_detail(|n| n.identity.as_mut().unwrap().created += 1), (t, Detail::ProcessDiffers));
        assert_eq!(
            window_detail(|n| n.identity.as_mut().unwrap().exe_path = r"C:\Temp\example.exe".into()),
            (t, Detail::ExeDiffers)
        );
        assert_eq!(window_detail(|n| n.window.as_mut().unwrap().class = "Other".into()), (t, Detail::ClassDiffers));
        assert_eq!(window_detail(|n| n.window.as_mut().unwrap().minimized = true), (t, Detail::Minimized));
        assert_eq!(
            window_detail(|n| n.input_desktop_default = Some(false)),
            (Reason::OtherDesktop, Detail::DesktopNotDefault)
        );
        assert_eq!(window_detail(|n| n.input_desktop_default = None), (Reason::OtherDesktop, Detail::DesktopUnknown));
    }

    #[test]
    fn each_focus_difference_stops() {
        let d = (Reason::TargetChanged, Detail::FocusDiffers);
        assert_eq!(focus_detail(|p| p.runtime_id = RuntimeId(vec![42, 2])), d);
        assert_eq!(focus_detail(|p| p.pid = 501), d);
        assert_eq!(focus_detail(|p| p.control = ControlKind::Other), d);
        assert_eq!(focus_detail(|p| p.is_password = true), d);
        assert_eq!(focus_detail(|p| p.automation_id = "other".into()), d);
        assert_eq!(focus_detail(|p| p.class_name = "RichEdit".into()), d);
        assert_eq!(focus_detail(|p| p.root_hwnd = Some(WindowId(0x2000))), d);
        assert_eq!(focus_detail(|p| p.root_hwnd = None), d);
    }

    #[test]
    fn a_field_that_stopped_being_fillable_stops() {
        let d = (Reason::TargetChanged, Detail::FieldState);
        assert_eq!(focus_detail(|p| p.is_enabled = false), d);
        assert_eq!(focus_detail(|p| p.is_read_only = Some(true)), d);
        assert_eq!(focus_detail(|p| p.is_read_only = None), d);
        assert_eq!(focus_detail(|p| p.has_value_pattern = false), d);
        assert_eq!(focus_detail(|p| p.is_offscreen = true), d);
    }

    #[test]
    fn web_content_that_appeared_meanwhile_stops_as_web_content() {
        let doc = |url: &str| AncestryProbe {
            documents: vec![DocumentProbe { runtime_id: RuntimeId(vec![42, 9]), scheme: DocScheme::from_value(url) }],
            reached_window: true,
        };
        assert_eq!(
            focus_detail(|p| p.ancestry = doc("https://example.com/")),
            (Reason::WebContent, Detail::DocumentScheme)
        );
        assert_eq!(focus_detail(|p| p.ancestry = doc("about:blank")), (Reason::WebContent, Detail::DocumentScheme));
        assert_eq!(focus_detail(|p| p.ancestry = doc("")), (Reason::WebContent, Detail::DocumentUnreadable));
        assert_eq!(
            focus_detail(|p| p.ancestry = AncestryProbe { documents: vec![], reached_window: false }),
            (Reason::WebContent, Detail::AncestorsTooDeep)
        );
    }

    #[test]
    fn only_a_focus_difference_may_settle() {
        assert!(may_settle(&changed(Detail::FocusDiffers)));
        assert!(!may_settle(&changed(Detail::FieldState)));
        assert!(!may_settle(&changed(Detail::ForegroundDiffers)));
        assert!(!may_settle(&Refusal::new(Reason::WebContent, Detail::DocumentScheme)));
    }

    #[test]
    fn the_fresh_record_carries_the_current_document_chain() {
        let snap = snapshot();
        let mut probe = edit_probe();
        probe.ancestry = AncestryProbe {
            documents: vec![DocumentProbe {
                runtime_id: RuntimeId(vec![42, 9]),
                scheme: DocScheme::from_value("file:///C:/a.html"),
            }],
            reached_window: true,
        };
        let fresh = focus(&snap, &probe).unwrap();
        assert_eq!(fresh.web.doc_chain, [RuntimeId(vec![42, 9])]);
    }
}
