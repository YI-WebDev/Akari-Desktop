//! The same checks against a WinForms and a WPF login window
//! (docs/APP-FILL.md §13.2, §14).
//!
//! These need the .NET test app, which Cargo does not build, so they are
//! `#[ignore]`d. They do not need the foreground or the keyboard:
//!
//! ```text
//! dotnet build crates/akari-appfill/tests/apps/dotnet_login
//! cargo test -p akari-appfill --test dotnet_app -- --ignored
//! ```

#![cfg(windows)]

mod support;

use akari_appfill::ports::{Foreground, ReadBack, SecretKind, Uia};
use akari_appfill::snapshot::{ControlKind, ElementProbe};
use akari_appfill::win::WinForeground;
use akari_appfill::{FillSummary, Secret};
use std::path::PathBuf;
use std::time::Duration;
use support::*;

const UIA: Duration = Duration::from_secs(4);

fn dotnet_app() -> PathBuf {
    let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(r"tests\apps\dotnet_login\bin\Debug\net9.0-windows\AkariTestDotnetLogin.exe");
    assert!(exe.exists(), "build the .NET test app first: dotnet build crates/akari-appfill/tests/apps/dotnet_login");
    exe
}

fn rig(ui: &str, scene: &str) -> Rig {
    Rig::with(TestApp::start_with(&dotnet_app(), &["--ui", ui, "--scene", scene]), vec![item("a", vec![])])
}

fn probe(rig: &Rig, id: &str) -> ElementProbe {
    rig.focus_id(id);
    rig.uia.focused(rig.app.top, UIA).unwrap_or_else(|e| panic!("no element {id}: {e:?}"))
}

/// What UI Automation says about a field, without anything that identifies
/// this machine. Printed for the compatibility table (§14).
fn describe(ui: &str, name: &str, p: &ElementProbe) {
    println!(
        "{ui}/{name}: framework={:?} class={:?} control={:?} password={} value_pattern={} read_only={:?} enabled={} offscreen={} own_window={} documents={}",
        p.framework_id,
        p.class_name,
        p.control,
        p.is_password,
        p.has_value_pattern,
        p.is_read_only,
        p.is_enabled,
        p.is_offscreen,
        p.root_hwnd.is_some(),
        p.ancestry.documents.len()
    );
}

fn fills_a_login(ui: &str, scene: &str) {
    let mut rig = rig(ui, scene);
    let user = probe(&rig, "user");
    let pass = probe(&rig, "pass");
    describe(ui, "user", &user);
    describe(ui, "pass", &pass);
    assert_eq!(user.control, ControlKind::Edit, "{ui}");
    assert!(user.has_value_pattern && !user.is_password, "{ui}");
    assert!(pass.is_password, "{ui}/{scene}: the password field must say it is one");
    assert_eq!(user.root_hwnd, Some(rig.app.top), "{ui}");
    assert_eq!(pass.root_hwnd, Some(rig.app.top), "{ui}");

    rig.focus_id("user");
    let view = rig.open();
    assert!(view.password_field_found, "{ui}/{scene}: the password field after the user name was not determined");
    // The name shown for the app comes from the file's version resource.
    assert_eq!(view.app.as_ref().map(|a| a.name.as_str()), Some("AkariTestDotnetLogin"), "{ui}");
    let chosen = rig.choose(&view, SecretKind::Login).unwrap();
    assert_eq!(chosen.view.result, Some(FillSummary::UsernameAndPassword), "{ui}/{scene}: {:?}", chosen.outcome);
    assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME), "{ui}");
    assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD), "{ui}");
    let events = rig.app.drain_events();
    println!("{ui}/{scene}: events after the fill: {events:?}");
    assert!(
        events.contains(&"change user".to_string()) && events.contains(&"change pass".to_string()),
        "{ui}: {events:?}"
    );
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn winforms_login_with_use_system_password_char() {
    fills_a_login("winforms", "login");
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn winforms_login_with_password_char() {
    fills_a_login("winforms", "password-char");
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn wpf_login_with_a_password_box() {
    fills_a_login("wpf", "login");
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn sign_up_forms_get_the_user_name_only() {
    for ui in ["winforms", "wpf"] {
        let mut rig = rig(ui, "signup");
        rig.focus_id("user");
        let view = rig.open();
        assert!(!view.password_field_found, "{ui}");
        let chosen = rig.choose(&view, SecretKind::Login).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::UsernameThenRepeat), "{ui}: {:?}", chosen.outcome);
        assert_eq!(rig.app.hash("user"), sha256_hex(USERNAME), "{ui}");
        assert_eq!(rig.app.hash("pass"), empty_hash(), "{ui}");
        assert_eq!(rig.app.hash("confirm"), empty_hash(), "{ui}");
    }
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn a_focused_password_field_gets_the_password_and_is_not_read_back() {
    for ui in ["winforms", "wpf"] {
        let mut rig = rig(ui, "login");
        // Asked to read back a password field, the layer refuses.
        let pass = probe(&rig, "pass");
        let set = rig.uia.set_value(rig.app.top, &pass.runtime_id, &Secret::new(PASSWORD.into()), true, UIA);
        assert_eq!(set, Ok(ReadBack::Unreadable), "{ui}");
        assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD), "{ui}");

        let mut rig = self::rig(ui, "login");
        rig.focus_id("pass");
        let view = rig.open();
        let chosen = rig.choose(&view, SecretKind::Login).unwrap();
        assert_eq!(chosen.view.result, Some(FillSummary::PasswordOnly), "{ui}: {:?}", chosen.outcome);
        assert_eq!(rig.app.hash("pass"), sha256_hex(PASSWORD), "{ui}");
        assert_eq!(rig.app.hash("user"), empty_hash(), "{ui}");
    }
}

#[test]
#[ignore = "needs `dotnet build crates/akari-appfill/tests/apps/dotnet_login`; no foreground needed"]
fn a_button_is_not_a_field() {
    for ui in ["winforms", "wpf"] {
        let rig = rig(ui, "login");
        let button = probe(&rig, "button");
        describe(ui, "button", &button);
        let window = WinForeground.window(rig.app.top).unwrap();
        let refusal = akari_appfill::judge::element(&button, &window).unwrap_err();
        assert_eq!(refusal.reason, akari_appfill::Reason::NotField, "{ui}");
    }
}
