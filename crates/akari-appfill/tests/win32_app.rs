//! Integration tests against the Win32 test app, with the real process,
//! signer and UI Automation code and a fake vault (docs/APP-FILL.md §13.3,
//! §13.4).
//!
//! These never take the screen or the keyboard: see `support/mod.rs`. The
//! few checks that need the real foreground window, an elevated process or a
//! second signer are `#[ignore]`d at the bottom, for a manual pass.

#![cfg(windows)]

mod support;

use akari_appfill::coordinator::{CopyField, HotkeyOutcome, PickerView, ViewKind};
use akari_appfill::engine::{FieldResult, FillOutcome, FillSummary};
use akari_appfill::field::PasswordGuess;
use akari_appfill::matching::{AppLink, Strength};
use akari_appfill::ports::{Foreground, ProcessInfo, ReadBack, RestoreError, SecretKind, SignerCheck, Uia, UiaError};
use akari_appfill::signer::WarningCode;
use akari_appfill::snapshot::{ControlKind, FieldKind, WindowId};
use akari_appfill::ticket::{CHOOSE_LIMIT, PICKER_LABEL};
use akari_appfill::win::{WinForeground, WinProcess, WinSigner};
use akari_appfill::{Detail, Reason, Refusal, Secret, SecretPayload, SignatureResult};
use std::time::{Duration, Instant};
use support::*;

const UIA: Duration = Duration::from_secs(4);

fn info(outcome: HotkeyOutcome) -> PickerView {
    let view = match outcome {
        HotkeyOutcome::Show(view) => *view,
        other => panic!("expected a view, got {other:?}"),
    };
    assert_eq!(view.kind, ViewKind::Info, "{view:?}");
    assert_eq!(view.ticket, None);
    assert!(view.rows.is_empty());
    view
}

fn refused(outcome: &FillOutcome) -> (Reason, Detail) {
    match outcome {
        FillOutcome::Refused(r) => (r.reason, r.detail),
        FillOutcome::Done(report) => panic!("expected a refusal, got {report:?}"),
    }
}

fn login() -> SecretPayload {
    SecretPayload::Login { username: Secret::new(USERNAME.into()), password: Secret::new(PASSWORD.into()) }
}

// ---- filling ----

#[test]
fn fills_user_name_and_password_into_a_win32_login_window() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let view = rig.open();
    assert_eq!(view.kind, ViewKind::Fill);
    assert_eq!(view.field, Some(FieldKind::Username));
    assert!(view.password_field_found);
    let app = view.app.as_ref().expect("the app is identified");
    assert_eq!(app.name, "akari-appfill-testapp.exe");
    assert!(app.path.ends_with("akari-appfill-testapp.exe"));
    // The test app is not signed: that is a warning, never a refusal.
    assert_eq!((app.signature, app.signer.as_deref()), ("none", None));
    assert_eq!(app.warnings, [WarningCode::Unsigned]);

    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::UsernameAndPassword));
    let FillOutcome::Done(report) = chosen.outcome else { panic!("{:?}", chosen.outcome) };
    assert_eq!((report.username, report.password), (FieldResult::Filled, FieldResult::Filled));

    // The app itself reports what arrived, as hashes only.
    assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME));
    assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD));
    assert_eq!(rig.relay.calls(), ["index", "secret a", "used a"]);
    assert_eq!(rig.foreground.restores(), 1);

    // The app noticed both changes, and its focus was not moved.
    let events = rig.app.drain_events();
    assert!(events.contains(&"change user".to_string()) && events.contains(&"change pass".to_string()), "{events:?}");
    assert!(!events.iter().any(|e| e.starts_with("focus")), "{events:?}");

    // Nothing that left the crate carries a value.
    let text = format!("{:?} {:?} {}", chosen.view, report, serde_json::to_string(&view).unwrap());
    assert!(!text.contains(USERNAME) && !text.contains(PASSWORD), "{text}");
}

#[test]
fn a_focused_password_field_gets_the_password_only() {
    for scene in ["login", "password-only"] {
        let mut rig = Rig::new(scene);
        rig.focus("pass");
        let view = rig.open();
        assert_eq!(view.field, Some(FieldKind::Password));
        let chosen = rig.choose(&view, SecretKind::Login).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::PasswordOnly), "{scene}");
        assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD));
        if scene == "login" {
            assert_eq!(rig.app.hash("user"), empty_hash());
        }
    }
}

#[test]
fn a_code_goes_into_the_focused_field() {
    let mut rig = Rig::new("totp");
    rig.focus("code");
    let view = rig.open();
    let chosen = rig.choose(&view, SecretKind::Totp).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::Code));
    assert_eq!(rig.app.hash("code"), sha256_hex(CODE));
}

#[test]
fn a_sign_up_form_gets_the_user_name_only() {
    let mut rig = Rig::new("signup");
    rig.focus("user");
    let view = rig.open();
    assert!(!view.password_field_found);
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::UsernameThenRepeat));
    assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME));
    assert_eq!(rig.app.hash("pass"), empty_hash());
    assert_eq!(rig.app.hash("confirm"), empty_hash());
}

#[test]
fn layouts_where_the_password_does_not_clearly_follow_get_the_user_name_only() {
    // `reversed`: the password is above the user name. `order-mismatch`: it
    // is below on screen but comes first in the tree.
    for scene in ["reversed", "order-mismatch"] {
        let mut rig = Rig::new(scene);
        rig.focus("user");
        let snapshot = rig.engine().capture(Some(rig.app.top), rig.now(), &mut |_, _| {}).unwrap();
        assert_eq!(snapshot.password_guess, PasswordGuess::Undetermined, "{scene}");
        let FillOutcome::Done(report) = rig.engine().fill(&snapshot, login()) else { panic!("{scene}") };
        assert_eq!((report.username, report.password), (FieldResult::Filled, FieldResult::NoField), "{scene}");
        assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME));
        assert_eq!(rig.app.hash("pass"), empty_hash(), "{scene}");
    }
}

#[test]
fn an_empty_user_name_does_not_clear_the_field() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    // Something is already in the field (put there through the same layer).
    let probe = rig.uia.focused(rig.app.top, UIA).unwrap();
    rig.uia.set_value(rig.app.top, &probe.runtime_id, &Secret::new("typed-before".into()), false, UIA).unwrap();
    rig.relay.set_username("");
    let view = rig.open();
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::PasswordOnly));
    assert_eq!(rig.app.hash("user"), sha256_hex("typed-before"));
    assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD));
}

// ---- fields that are refused ----

#[test]
fn a_read_only_field_is_refused() {
    let mut rig = Rig::new("readonly");
    rig.focus("user");
    let view = info(rig.hotkey());
    assert_eq!((view.reason, view.detail), (Some(Reason::ReadOnly), Some(Detail::ReadOnlyValue)));
    assert_eq!(rig.relay.calls(), [] as [&str; 0]);
    assert_eq!(rig.app.hash("user"), empty_hash());
}

#[test]
fn a_disabled_field_is_refused() {
    let mut rig = Rig::new("disabled");
    rig.focus("user");
    let view = info(rig.hotkey());
    assert_eq!((view.reason, view.detail), (Some(Reason::ReadOnly), Some(Detail::Disabled)));
    assert_eq!(rig.app.hash("user"), empty_hash());

    // And the layer itself will not set it either, whoever asks.
    let probe = rig.uia.focused(rig.app.top, UIA).unwrap();
    assert!(!probe.is_enabled);
    let set = rig.uia.set_value(rig.app.top, &probe.runtime_id, &Secret::new("x".into()), false, UIA);
    assert_eq!(set, Err(UiaError::NotEnabled));
    assert_eq!(rig.app.hash("user"), empty_hash());
}

#[test]
fn the_layer_refuses_to_set_a_read_only_field() {
    let mut rig = Rig::new("readonly");
    rig.focus("user");
    let probe = rig.uia.focused(rig.app.top, UIA).unwrap();
    assert_eq!(probe.is_read_only, Some(true));
    let set = rig.uia.set_value(rig.app.top, &probe.runtime_id, &Secret::new("x".into()), false, UIA);
    assert_eq!(set, Err(UiaError::NotEnabled));
    assert_eq!(rig.app.hash("user"), empty_hash());
}

#[test]
fn things_that_are_not_input_fields_are_refused() {
    // A button, the window itself, and a field the app draws itself (no
    // standard control, so UI Automation does not see an Edit).
    for (scene, focus_on) in [("login", "button"), ("custom", "custom")] {
        let rig = Rig::new(scene);
        rig.focus(focus_on);
        let view = info(rig.hotkey());
        assert_eq!((view.reason, view.detail), (Some(Reason::NotField), Some(Detail::NotEdit)), "{scene}/{focus_on}");
    }
    let rig = Rig::new("login");
    rig.uia.set_focus_override(Some(rig.app.top));
    let view = info(rig.hotkey());
    assert_eq!((view.reason, view.detail), (Some(Reason::NotField), Some(Detail::NotEdit)));
}

// ---- the target changed between the shortcut and the fill (§13.4) ----

#[test]
fn focus_moving_to_another_field_while_choosing_stops_the_fill() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let view = rig.open();
    // The app moved its focus to the password field in the meantime.
    rig.focus("pass");
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(refused(&chosen.outcome), (Reason::TargetChanged, Detail::FocusDiffers));
    assert_eq!(chosen.view.reason, Some(Reason::TargetChanged));
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert_eq!(rig.app.hash("pass"), empty_hash());
    assert!(!rig.relay.calls().iter().any(|c| c.starts_with("used")));
    assert!(!rig.app.drain_events().iter().any(|e| e.starts_with("change")));
}

#[test]
fn another_window_in_front_stops_the_fill() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let view = rig.open();
    rig.foreground.steal_after_restore(OTHER_WINDOW);
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(refused(&chosen.outcome), (Reason::TargetChanged, Detail::ForegroundDiffers));
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert_eq!(rig.app.hash("pass"), empty_hash());
}

#[test]
fn a_window_that_cannot_be_brought_back_stops_the_fill() {
    for (error, detail) in
        [(RestoreError::NotForeground, Detail::NotRestored), (RestoreError::Minimized, Detail::Minimized)]
    {
        let mut rig = Rig::new("login");
        rig.focus("user");
        let view = rig.open();
        rig.foreground.fail_restore(error);
        let chosen = rig.choose(&view, SecretKind::Login).unwrap();
        assert_eq!(refused(&chosen.outcome), (Reason::ForegroundFailed, detail));
        assert_eq!(rig.app.hash("user"), empty_hash());
    }
}

#[test]
fn a_target_that_closed_while_choosing_stops_the_fill() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let view = rig.open();
    rig.app.close();
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(refused(&chosen.outcome), (Reason::TargetChanged, Detail::WindowGone));
}

#[test]
fn a_snapshot_of_one_app_cannot_fill_another_instance() {
    // Same exe, same scene, another process: the recorded window is still the
    // only possible target, and the second instance is never touched.
    let mut first = Rig::new("login");
    let mut second = TestApp::start("login");
    wait_until_the_app_answers(&first.uia, second.top);
    first.focus("user");
    let snapshot = first.engine().capture(Some(first.app.top), first.now(), &mut |_, _| {}).unwrap();
    // "Focus" is now in the other instance, and that one is in front.
    first.uia.set_focus_override(Some(second.field("user")));
    first.foreground.steal_after_restore(second.top);
    let outcome = first.engine().fill(&snapshot, login());
    assert_eq!(refused(&outcome), (Reason::TargetChanged, Detail::ForegroundDiffers));
    // Even with the first window back in front, the focused element belongs
    // to another process and window.
    first.foreground.steal_after_restore(first.app.top);
    let outcome = first.engine().fill(&snapshot, login());
    assert_eq!(refused(&outcome), (Reason::TargetChanged, Detail::FocusDiffers));
    for app in [&mut first.app, &mut second] {
        assert_eq!(app.hash("user"), empty_hash());
        assert_eq!(app.hash("pass"), empty_hash());
    }
}

// ---- read-back and the password field (§10.5) ----

#[test]
fn a_password_field_is_never_read_back_even_when_asked() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let user = rig.uia.focused(rig.app.top, UIA).unwrap();
    let record = akari_appfill::judge::element(&user, &WinForeground.window(rig.app.top).unwrap()).unwrap();
    let scan = rig.uia.edits(rig.app.top, &record, UIA).unwrap();
    let pass = scan.edits.iter().find(|e| e.is_password).expect("the password field").runtime_id.clone();

    // A normal field: set, read back, compared inside the layer.
    let secret = Secret::new(USERNAME.into());
    assert_eq!(rig.uia.set_value(rig.app.top, &user.runtime_id, &secret, true, UIA), Ok(ReadBack::Match));
    // The password field: the value is set, but a read-back request is
    // answered with "unreadable" without reading anything.
    let secret = Secret::new(PASSWORD.into());
    assert_eq!(rig.uia.set_value(rig.app.top, &pass, &secret, true, UIA), Ok(ReadBack::Unreadable));
    assert_eq!(rig.uia.set_value(rig.app.top, &pass, &secret, false, UIA), Ok(ReadBack::NotRequested));
    assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD));
}

#[test]
fn only_elements_seen_in_this_fill_can_be_set() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let user = rig.uia.focused(rig.app.top, UIA).unwrap();
    // The password field was not looked at since the last `focused`.
    rig.focus("pass");
    let pass = rig.uia.focused(rig.app.top, UIA).unwrap();
    let set = rig.uia.set_value(rig.app.top, &user.runtime_id, &Secret::new("x".into()), false, UIA);
    assert_eq!(set, Err(UiaError::UnknownElement));
    let made_up = akari_appfill::snapshot::RuntimeId(vec![42, 1]);
    assert_eq!(
        rig.uia.set_value(rig.app.top, &made_up, &Secret::new("x".into()), false, UIA),
        Err(UiaError::UnknownElement)
    );
    assert!(pass.is_password);
    assert_eq!(rig.app.hash("user"), empty_hash());
}

// ---- an app that does not answer (§3.3) ----

#[test]
fn an_unresponsive_app_times_out_and_nothing_arrives_late() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let user = rig.uia.focused(rig.app.top, UIA).unwrap();

    rig.app.hang(Duration::from_millis(2500));
    std::thread::sleep(Duration::from_millis(150));

    // The value is refused quickly, long before the app wakes up.
    let started = Instant::now();
    let set = rig.uia.set_value(
        rig.app.top,
        &user.runtime_id,
        &Secret::new("late-value".into()),
        true,
        Duration::from_secs(1),
    );
    println!("set_value on a hung app: {set:?} after {:?}", started.elapsed());
    assert_eq!(set, Err(UiaError::Timeout));
    assert!(started.elapsed() < Duration::from_millis(1400), "took {:?}", started.elapsed());

    // A read with a short budget gives up on time as well.
    let started = Instant::now();
    let read = rig.uia.focused(rig.app.top, Duration::from_millis(300)).map(|_| "answered");
    println!("focused on a hung app: {read:?} after {:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_millis(1200), "took {:?}", started.elapsed());

    rig.app.wait_awake(Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(500));
    // Nothing was queued up behind the app's back.
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert!(!rig.app.drain_events().iter().any(|e| e.starts_with("change")));

    // And the layer works again afterwards.
    let user = rig.uia.focused(rig.app.top, UIA).unwrap();
    assert_eq!(
        rig.uia.set_value(rig.app.top, &user.runtime_id, &Secret::new("ok".into()), true, UIA),
        Ok(ReadBack::Match)
    );
}

// ---- tickets with the real layer (§13.4) ----

#[test]
fn a_ticket_works_once() {
    let mut rig = Rig::new("login");
    rig.focus("pass");
    let view = rig.open();
    assert!(rig.choose(&view, SecretKind::Login).is_ok());
    assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD));

    // Second use of the same ticket, now pointing at the user-name field.
    rig.focus("user");
    rig.foreground.set(Some(PICKER));
    let again = rig.coordinator.choose(view.ticket.as_deref().unwrap(), "a", SecretKind::Login, false, PICKER_LABEL);
    assert_eq!(again.unwrap_err().reason, Reason::InvalidTicket);
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert_eq!(rig.relay.calls().iter().filter(|c| c.starts_with("secret")).count(), 1);
}

#[test]
fn an_expired_ticket_fills_nothing() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let view = rig.open();
    rig.clock.advance(CHOOSE_LIMIT);
    let late = rig.choose(&view, SecretKind::Login).unwrap_err();
    assert_eq!(late.reason, Reason::Expired);
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert_eq!(rig.relay.calls(), ["index"]);
}

#[test]
fn a_command_from_another_window_or_too_early_fills_nothing() {
    let mut rig = Rig::new("login");
    rig.focus("user");
    let HotkeyOutcome::Show(view) = rig.hotkey() else { panic!() };
    let ticket = view.ticket.as_deref().unwrap();
    // The picker has only just appeared.
    rig.foreground.set(Some(PICKER));
    rig.coordinator.picker_shown(PICKER);
    let early = rig.coordinator.choose(ticket, "a", SecretKind::Login, false, PICKER_LABEL).unwrap_err();
    assert_eq!(early.reason, Reason::TooEarly);
    rig.clock.advance(Duration::from_millis(500));
    let wrong = rig.coordinator.choose(ticket, "a", SecretKind::Login, false, "main").unwrap_err();
    assert_eq!(wrong, Refusal::new(Reason::InvalidTicket, Detail::WrongWindow));
    // A fill ticket cannot be used to copy values out.
    let copy = rig.coordinator.copy(ticket, "a", CopyField::Password, false, PICKER_LABEL).unwrap_err();
    assert_eq!(copy, Refusal::new(Reason::InvalidTicket, Detail::WrongMode));
    assert_eq!(rig.app.hash("user"), empty_hash());
    assert_eq!(rig.relay.calls(), ["index"]);
}

// ---- who is not filled (§13.4) ----

#[test]
fn an_app_named_like_a_browser_is_not_filled() {
    // The test app copied to `chrome.exe`: stopped by the name alone.
    let dir = std::env::temp_dir().join(format!("akari-appfill-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_browser = dir.join("chrome.exe");
    std::fs::copy(testapp_path(), &fake_browser).unwrap();
    {
        let mut rig = Rig::with(TestApp::start_exe(&fake_browser, "login"), vec![item("a", vec![])]);
        rig.focus("user");
        let view = info(rig.hotkey());
        assert_eq!(view.reason, Some(Reason::Browser));
        // The vault was not asked and the field was not touched.
        assert_eq!(rig.relay.calls(), [] as [&str; 0]);
        assert_eq!(rig.app.hash("user"), empty_hash());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn our_own_window_is_not_filled() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, ShowWindow, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    // A window of this very process stands in for an Akari window. Shown
    // without activation and off screen, like the test app.
    // SAFETY: created, used and destroyed on this thread.
    let own = unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("own window"),
            WS_POPUP,
            -20000,
            -20000,
            100,
            50,
            None,
            None,
            None,
            None,
        )
        .expect("create a window");
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        hwnd
    };
    let rig = Rig::new("login");
    rig.focus("user");
    let outcome = rig.coordinator.hotkey(Some(WindowId(own.0 as isize)), &mut |_, _| {});
    // SAFETY: our own window.
    unsafe {
        let _ = DestroyWindow(own);
    }
    assert_eq!(info(outcome).reason, Some(Reason::SelfWindow));
}

#[test]
fn a_window_that_does_not_exist_or_no_window_at_all_is_refused() {
    let rig = Rig::new("login");
    rig.focus("user");
    let none = info(rig.coordinator.hotkey(None, &mut |_, _| {}));
    assert_eq!((none.reason, none.detail), (Some(Reason::NoWindow), Some(Detail::NoForeground)));
    let gone = info(rig.coordinator.hotkey(Some(WindowId(0x7fff_0003)), &mut |_, _| {}));
    assert_eq!((gone.reason, gone.detail), (Some(Reason::NoWindow), Some(Detail::WindowGone)));
}

// ---- signer (§13.4) ----

#[test]
fn a_link_saved_with_a_signer_warns_when_the_app_is_unsigned() {
    // The login was linked to this exe name when it was signed by "Test
    // Signer Corp"; the test app has no signature.
    let link = |signer: Option<&str>| AppLink {
        exe: "akari-appfill-testapp.exe".into(),
        signer: signer.map(Into::into),
        title: None,
    };
    let items = vec![
        item("other", vec![]),
        item("a", vec![link(Some("Test Signer Corp"))]),
        item("unsigned-link", vec![link(None)]),
    ];
    let mut rig = Rig::with(TestApp::start("login"), items);
    rig.focus("user");
    let view = rig.open();
    assert_eq!(view.linked, 2);
    assert_eq!(view.rows[0].id, "a");
    assert_eq!(
        (view.rows[0].strength, view.rows[0].warning),
        (Some(Strength::Warned), Some(WarningCode::SignatureLost))
    );
    assert_eq!(view.rows[0].previous_signer.as_deref(), Some("Test Signer Corp"));
    assert_eq!(view.rows[1].warning, Some(WarningCode::Unsigned));
    assert_eq!(view.rows[2].strength, None);
    let app = view.app.as_ref().unwrap();
    assert_eq!(app.warnings, [WarningCode::Unsigned, WarningCode::SignatureLost]);
    assert_eq!(app.previous_signer.as_deref(), Some("Test Signer Corp"));

    // A warning does not stop the fill, and "link this app" stores what the
    // snapshot says: the exe name and no signer.
    let chosen =
        rig.coordinator.choose(view.ticket.as_deref().unwrap(), "a", SecretKind::Login, true, PICKER_LABEL).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::UsernameAndPassword));
    assert_eq!(chosen.linked, Some(true));
    assert_eq!(rig.relay.links(), [("a".to_string(), link(None))]);
    assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME));
}

#[test]
fn signatures_of_real_files() {
    let signer = WinSigner::new();
    // No signature at all.
    assert_eq!(signer.verify(testapp_path().to_str().unwrap()), SignatureResult::None);
    // Catalog-signed (no embedded signature): the name comes from the catalog.
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    for file in [r"System32\notepad.exe", "explorer.exe", r"System32\kernel32.dll"] {
        let path = format!(r"{windows}\{file}");
        let result = signer.verify(&path);
        // "Microsoft Windows" on the machine this was written on.
        assert!(matches!(&result, SignatureResult::Ok(name) if name.starts_with("Microsoft")), "{path}: {result:?}");
        // The second answer comes from the cache and is the same.
        assert_eq!(signer.verify(&path), result);
    }
    // A file that cannot be opened cannot be checked.
    assert_eq!(signer.verify(r"C:\no\such\folder\app.exe"), SignatureResult::Unknown);
}

// ---- what the layer reports about the test app ----

#[test]
fn process_and_window_facts() {
    let rig = Rig::new("login");
    let own = WinProcess.own().unwrap();
    // The tests must run unelevated; elevated, Akari would fill nothing.
    assert!(!own.token.elevated, "run the tests without administrator rights");
    assert_eq!(own.pid, std::process::id());

    let facts = WinProcess.facts(rig.app.pid()).unwrap();
    assert_eq!(facts.exe(), "akari-appfill-testapp.exe");
    assert_eq!(facts.token.user_sid, own.token.user_sid);
    assert_eq!(facts.token.integrity_rid, own.token.integrity_rid);
    assert!(!facts.token.elevated && !facts.token.ui_access);
    assert_eq!(WinProcess.session_of(rig.app.pid()), Some(own.session_id));
    let identity = WinProcess.identity(rig.app.pid()).unwrap();
    assert_eq!((identity.created, &identity.exe_path), (facts.created, &facts.exe_path));
    // A pid that is not in use cannot be opened.
    assert!(WinProcess.identity(0xFFFF_FFF0).is_none());
    assert!(WinProcess.facts(0xFFFF_FFF0).is_err());

    let window = WinForeground.window(rig.app.top).unwrap();
    assert_eq!(window.pid, rig.app.pid());
    assert_eq!(window.class, "AkariTestLogin");
    assert_eq!(window.title, "Akari test login (login)");
    assert!(window.visible && !window.minimized);
    assert!(!WinForeground.is_hung(rig.app.top));
    assert_eq!(WinForeground.input_desktop_is_default(), Some(true));
    assert!(WinForeground.window(WindowId(0x7fff_0003)).is_none());
}

#[test]
fn uia_facts_of_win32_edit_controls() {
    let rig = Rig::new("login");
    rig.focus("user");
    let user = rig.uia.focused(rig.app.top, UIA).unwrap();
    assert_eq!(user.control, ControlKind::Edit);
    assert_eq!(user.pid, rig.app.pid());
    assert_eq!(
        (user.framework_id.as_str(), user.class_name.as_str(), user.automation_id.as_str()),
        ("Win32", "Edit", "101")
    );
    assert!(user.has_value_pattern && user.is_enabled && !user.is_password);
    assert_eq!(user.is_read_only, Some(false));
    assert_eq!(user.root_hwnd, Some(rig.app.top));
    assert!(user.ancestry.reached_window && user.ancestry.documents.is_empty());
    // The window is far off screen, yet the element is not "offscreen".
    assert!(!user.is_offscreen);

    rig.focus("pass");
    let pass = rig.uia.focused(rig.app.top, UIA).unwrap();
    assert!(pass.is_password);
    assert_eq!(pass.automation_id, "102");
    assert!(pass.rect.top > user.rect.top);

    // FindAll returns the controls in creation order.
    let record = akari_appfill::judge::element(&user, &WinForeground.window(rig.app.top).unwrap()).unwrap();
    let scan = rig.uia.edits(rig.app.top, &record, UIA).unwrap();
    let ids: Vec<_> = scan.edits.iter().map(|e| &e.runtime_id).collect();
    assert_eq!(ids, [&user.runtime_id, &pass.runtime_id]);
    assert_eq!(scan.focused_index, Some(0));
    // The expensive walk was done for the password candidate only.
    assert!(scan.edits[0].ancestry.is_none() && scan.edits[1].ancestry.is_some());
}

// ---- for a manual pass: these need the real desktop ----

/// Finds a test app the tester started by hand.
fn manual_window() -> WindowId {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: plain lookup by class name.
    let hwnd = unsafe { FindWindowW(w!("AkariTestLogin"), None) }.expect("start akari-appfill-testapp.exe first");
    WindowId(hwnd.0 as isize)
}

#[test]
#[ignore = "needs the real foreground window and keyboard focus: start the test app by hand (no --background), click into the user-name field, then run this within 20 s"]
fn manual_fill_with_the_real_foreground_and_focus() {
    let ports = akari_appfill::win::ports();
    let engine = akari_appfill::Engine::new(ports.clone());
    let target = manual_window();
    let until = Instant::now() + Duration::from_secs(20);
    while ports.foreground.current() != Some(target) {
        assert!(Instant::now() < until, "the test app never came to the front");
        std::thread::sleep(Duration::from_millis(100));
    }
    let snapshot = engine.capture(Some(target), ports.clock.now(), &mut |_, _| {}).expect("capture");
    let outcome = engine.fill(&snapshot, login());
    assert!(matches!(outcome, FillOutcome::Done(report) if report.succeeded()), "{outcome:?}");
}

#[test]
#[ignore = "needs a second window to switch to: start the test app by hand, click into the user-name field, run this, then click another window within 5 s; checks that the focus comes back to the field after SetForegroundWindow (PROGRESS T-4)"]
fn manual_focus_returns_after_the_target_is_brought_back() {
    let ports = akari_appfill::win::ports();
    let engine = akari_appfill::Engine::new(ports.clone());
    let target = manual_window();
    let snapshot =
        engine.capture(Some(target), ports.clock.now(), &mut |_, _| {}).expect("capture while the field is focused");
    std::thread::sleep(Duration::from_secs(5));
    // From a process that is not in front this is expected to be refused by
    // Windows; inside Akari the picker is in front at this point.
    let outcome = engine.fill(&snapshot, login());
    println!("outcome after switching away: {outcome:?}");
}

#[test]
#[ignore = "needs elevation: start akari-appfill-testapp.exe with 'Run as administrator', then run this from a normal prompt"]
fn manual_an_elevated_app_is_not_filled() {
    let engine = akari_appfill::Engine::new(akari_appfill::win::ports());
    let refusal = engine.capture(Some(manual_window()), Duration::ZERO, &mut |_, _| {}).expect_err("must be refused");
    println!("refusal: {} / known process: {:?}", refusal.refusal, refusal.target.process.map(|p| p.token));
    assert!(matches!(refusal.refusal.reason, Reason::Elevated | Reason::Unverifiable));
}

#[test]
#[ignore = "needs a signed app of your choice in front: set AKARI_TEST_SIGNED_EXE to its path; prints the signer name and how long the check took (also try it with the network unplugged)"]
fn manual_signer_of_a_signed_app() {
    let path = std::env::var("AKARI_TEST_SIGNED_EXE").expect("AKARI_TEST_SIGNED_EXE");
    let started = Instant::now();
    let result = WinSigner::new().verify(&path);
    println!("{result:?} in {:?}", started.elapsed());
    assert!(matches!(result, SignatureResult::Ok(_)));
}

#[test]
fn workers_starting_and_ending_side_by_side_do_not_disturb_each_other() {
    // A worker that timed out is replaced while the old one is still winding
    // down, so two can overlap. Neither may make the other's calls fail.
    use akari_appfill::win::UiaWorker;
    let app = TestApp::start("login");
    let (top, user) = (app.top, app.field("user"));
    wait_until_the_app_answers(&UiaWorker::new(), top);
    let failures: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(move || {
                    let mut failures = Vec::new();
                    for _ in 0..25 {
                        let worker = UiaWorker::new();
                        worker.set_focus_override(Some(user));
                        if let Err(e) = worker.focused(top, UIA) {
                            failures.push(format!("{e:?}"));
                        }
                    }
                    failures
                })
            })
            .collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(failures.is_empty(), "{} of 200 reads failed: {:?}", failures.len(), &failures[..failures.len().min(5)]);
}
