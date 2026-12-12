//! Test doubles for the ports (docs/APP-FILL.md §13.1): a window with a small
//! table of elements, a process, a signer and a vault, all scripted from one
//! shared state, plus a log of the calls so tests can check the order.

use crate::clock::{Clock, ManualClock};
use crate::coordinator::{Coordinator, HotkeyOutcome};
use crate::engine::{CaptureRefusal, Engine, FillOutcome, Ports};
use crate::field::{EditFacts, EditScan};
use crate::matching::{AppLink, IndexItem};
use crate::ports::{
    Foreground, Index, ProcessError, ProcessInfo, ReadBack, RelayError, RestoreError, SecretKind, SignerCheck, UiPrefs,
    Uia, UiaError, VaultRelay,
};
use crate::secret::{Secret, SecretPayload};
use crate::signer::SignatureResult;
use crate::snapshot::{
    ControlKind, ElementProbe, FocusRecord, OwnFacts, ProcessFacts, ProcessIdentity, Rect, RuntimeId, Snapshot,
    TokenFacts, VersionInfo, WindowFacts, WindowId,
};
use crate::ticket::{OsEntropy, VISIBLE_FOR};
use crate::web::{AncestryProbe, DocScheme, DocumentProbe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TARGET: WindowId = WindowId(0x1000);
const TARGET_PID: u32 = 500;
/// The picker window in the coordinator tests.
pub(crate) const PICKER: WindowId = WindowId(0x2000);
const SOMEONE_ELSE: WindowId = WindowId(0x9999);

pub(crate) struct FakeElement {
    pub name: &'static str,
    /// Listed by `edits` (part of the window's tree).
    pub in_tree: bool,
    pub probe: ElementProbe,
    pub value: String,
    /// The app cuts longer values, like a field with a maximum length.
    pub max_len: Option<usize>,
    pub set_error: Option<UiaError>,
}

/// One scripted change to the fake PC, for tables of cases.
pub(crate) type Change = fn(&mut State);

pub(crate) struct State {
    pub own: OwnFacts,
    pub own_fails: bool,
    pub window: Option<WindowFacts>,
    pub desktop_default: Option<bool>,
    pub session: Option<u32>,
    pub process: Result<ProcessFacts, ProcessError>,
    pub identity: Option<ProcessIdentity>,
    pub hung: bool,
    pub signature: SignatureResult,
    pub foreground: Option<WindowId>,
    pub restore: Result<(), RestoreError>,
    /// A successful restore makes the target the foreground window.
    pub restore_moves_foreground: bool,
    /// After this many `current()` calls another window is in front.
    pub foreground_changes_after: Option<usize>,
    pub elements: Vec<FakeElement>,
    /// Which element each `focused` call returns; the last one repeats.
    /// Empty: always `user`.
    pub focus_sequence: Vec<String>,
    pub focus_error: Option<UiaError>,
    /// The first calls fail with `NotAvailable`.
    pub focus_errors_then_ok: usize,
    /// How long each `focused` call takes on the fake clock.
    pub focus_takes: Duration,
    pub edits_error: Option<UiaError>,
    focus_index: usize,
    current_calls: usize,
    calls: Vec<String>,
    all_calls: Vec<String>,
    readbacks: Vec<String>,
}

impl State {
    fn log(&mut self, call: impl Into<String>) {
        let call = call.into();
        self.calls.push(call.clone());
        self.all_calls.push(call);
    }

    pub fn el(&mut self, name: &str) -> &mut FakeElement {
        self.elements.iter_mut().find(|e| e.name == name).unwrap_or_else(|| panic!("no element {name}"))
    }

    pub fn add_password(&mut self, name: &'static str, top: i32) {
        let n = 100 + self.elements.len() as i32;
        self.elements.push(element(name, n, true, top));
    }

    pub fn remove(&mut self, name: &str) {
        self.elements.retain(|e| e.name != name);
    }

    /// Another window is in front, and stays there even after a restore.
    pub fn steal_foreground(&mut self) {
        self.foreground = Some(SOMEONE_ELSE);
        self.restore_moves_foreground = false;
    }
}

fn element(name: &'static str, n: i32, is_password: bool, top: i32) -> FakeElement {
    FakeElement {
        name,
        in_tree: true,
        probe: ElementProbe {
            runtime_id: RuntimeId(vec![42, n]),
            pid: TARGET_PID,
            control: ControlKind::Edit,
            is_password,
            is_enabled: true,
            is_offscreen: false,
            has_value_pattern: true,
            is_read_only: Some(false),
            automation_id: name.to_string(),
            class_name: "Edit".into(),
            framework_id: "Win32".into(),
            rect: Rect { left: 10, top, right: 210, bottom: top + 24 },
            root_hwnd: Some(TARGET),
            ancestry: AncestryProbe { documents: vec![], reached_window: true },
        },
        value: String::new(),
        max_len: None,
        set_error: None,
    }
}

struct FakeForeground(Arc<Mutex<State>>);

impl Foreground for FakeForeground {
    fn current(&self) -> Option<WindowId> {
        let mut s = self.0.lock().unwrap();
        s.log("current");
        s.current_calls += 1;
        match s.foreground_changes_after {
            Some(n) if s.current_calls > n => Some(SOMEONE_ELSE),
            _ => s.foreground,
        }
    }

    fn window(&self, hwnd: WindowId) -> Option<WindowFacts> {
        let mut s = self.0.lock().unwrap();
        s.log("window");
        s.window.clone().filter(|w| w.hwnd == hwnd)
    }

    fn input_desktop_is_default(&self) -> Option<bool> {
        let mut s = self.0.lock().unwrap();
        s.log("desktop");
        s.desktop_default
    }

    fn is_hung(&self, _hwnd: WindowId) -> bool {
        let mut s = self.0.lock().unwrap();
        s.log("hung");
        s.hung
    }

    fn restore(&self, hwnd: WindowId) -> Result<(), RestoreError> {
        let mut s = self.0.lock().unwrap();
        s.log("restore");
        s.restore?;
        if s.restore_moves_foreground {
            s.foreground = Some(hwnd);
        }
        Ok(())
    }
}

struct FakeProcess(Arc<Mutex<State>>);

impl ProcessInfo for FakeProcess {
    fn own(&self) -> Result<OwnFacts, ProcessError> {
        let mut s = self.0.lock().unwrap();
        s.log("own");
        if s.own_fails {
            Err(ProcessError::Open)
        } else {
            Ok(s.own.clone())
        }
    }

    fn session_of(&self, _pid: u32) -> Option<u32> {
        let mut s = self.0.lock().unwrap();
        s.log("session");
        s.session
    }

    fn facts(&self, _pid: u32) -> Result<ProcessFacts, ProcessError> {
        let mut s = self.0.lock().unwrap();
        s.log("facts");
        s.process.clone()
    }

    fn identity(&self, _pid: u32) -> Option<ProcessIdentity> {
        let mut s = self.0.lock().unwrap();
        s.log("identity");
        s.identity.clone()
    }
}

struct FakeSigner {
    state: Arc<Mutex<State>>,
    // Counted apart from the call log: the signer runs on its own thread, so
    // its place in the log would not be stable.
    calls: Arc<AtomicUsize>,
}

impl SignerCheck for FakeSigner {
    fn verify(&self, _exe_path: &str) -> SignatureResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.state.lock().unwrap().signature.clone()
    }
}

struct FakeUia {
    state: Arc<Mutex<State>>,
    clock: Arc<ManualClock>,
}

impl Uia for FakeUia {
    fn focused(&self, _window: WindowId, _budget: Duration) -> Result<ElementProbe, UiaError> {
        let mut s = self.state.lock().unwrap();
        s.log("uia.focused");
        self.clock.advance(s.focus_takes);
        if let Some(e) = s.focus_error {
            return Err(e);
        }
        if s.focus_errors_then_ok > 0 {
            s.focus_errors_then_ok -= 1;
            return Err(UiaError::NotAvailable);
        }
        let name = match s.focus_sequence.len() {
            0 => "user".to_string(),
            len => s.focus_sequence[s.focus_index.min(len - 1)].clone(),
        };
        s.focus_index += 1;
        Ok(s.el(&name).probe.clone())
    }

    fn edits(&self, _window: WindowId, focused: &FocusRecord, _budget: Duration) -> Result<EditScan, UiaError> {
        let mut s = self.state.lock().unwrap();
        s.log("uia.edits");
        if let Some(e) = s.edits_error {
            return Err(e);
        }
        let edits: Vec<EditFacts> = s
            .elements
            .iter()
            .filter(|e| e.in_tree && e.probe.control == ControlKind::Edit)
            .map(|e| EditFacts {
                runtime_id: e.probe.runtime_id.clone(),
                pid: e.probe.pid,
                is_password: e.probe.is_password,
                is_enabled: e.probe.is_enabled,
                is_offscreen: e.probe.is_offscreen,
                has_value_pattern: e.probe.has_value_pattern,
                rect: e.probe.rect,
                ancestry: Some(e.probe.ancestry.clone()),
            })
            .collect();
        let focused_index = edits.iter().position(|e| e.runtime_id == focused.runtime_id);
        Ok(EditScan { edits, focused_index, truncated: false })
    }

    fn set_value(
        &self,
        _window: WindowId,
        target: &RuntimeId,
        value: &Secret,
        read_back: bool,
        _budget: Duration,
    ) -> Result<ReadBack, UiaError> {
        let mut s = self.state.lock().unwrap();
        let Some(index) = s.elements.iter().position(|e| &e.probe.runtime_id == target) else {
            return Err(UiaError::UnknownElement);
        };
        let name = s.elements[index].name;
        s.log(format!("uia.set {name}{}", if read_back { " readback" } else { "" }));
        if let Some(e) = s.elements[index].set_error {
            return Err(e);
        }
        let stored: String = match s.elements[index].max_len {
            Some(max) => value.expose().chars().take(max).collect(),
            None => value.expose().to_string(),
        };
        s.elements[index].value = stored;
        if !read_back {
            return Ok(ReadBack::NotRequested);
        }
        s.readbacks.push(name.to_string());
        if s.elements[index].value == value.expose() {
            Ok(ReadBack::Match)
        } else {
            Ok(ReadBack::Mismatch)
        }
    }
}

type Hook = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct RelayState {
    items: Vec<IndexItem>,
    locked: bool,
    calls: Vec<String>,
    links: Vec<(String, AppLink)>,
    on_secret: Option<Hook>,
    on_link: Option<Hook>,
    fail_index: Option<RelayError>,
    fail_secret: Option<RelayError>,
    wrong_kind: bool,
}

struct FakeRelay(Arc<Mutex<RelayState>>);

impl VaultRelay for FakeRelay {
    fn index(&self) -> Result<Index, RelayError> {
        let mut r = self.0.lock().unwrap();
        r.calls.push("index".into());
        if let Some(e) = r.fail_index {
            return Err(e);
        }
        let ui = UiPrefs { language: "ja".into(), theme: "dark".into() };
        if r.locked {
            return Ok(Index { locked: true, ui, items: vec![] });
        }
        Ok(Index { locked: false, ui, items: r.items.clone() })
    }

    fn secret(&self, item_id: &str, kind: SecretKind) -> Result<SecretPayload, RelayError> {
        let (hook, fail, wrong_kind) = {
            let mut r = self.0.lock().unwrap();
            r.calls.push(format!("secret {item_id} {}", if kind == SecretKind::Totp { "totp" } else { "login" }));
            (r.on_secret.clone(), r.fail_secret, r.wrong_kind)
        };
        if let Some(hook) = hook {
            hook();
        }
        if let Some(e) = fail {
            return Err(e);
        }
        let as_totp = (kind == SecretKind::Totp) != wrong_kind;
        Ok(if as_totp {
            SecretPayload::Totp { code: Secret::new(format!("code-of-{item_id}")) }
        } else {
            SecretPayload::Login {
                username: Secret::new(format!("user-secret-of-{item_id}")),
                password: Secret::new(format!("pw-of-{item_id}")),
            }
        })
    }

    fn used(&self, item_id: &str) -> Result<(), RelayError> {
        self.0.lock().unwrap().calls.push(format!("used {item_id}"));
        Ok(())
    }

    fn link(&self, item_id: &str, app: &AppLink) -> Result<bool, RelayError> {
        let hook = {
            let mut r = self.0.lock().unwrap();
            r.calls.push(format!("link {item_id}"));
            r.links.push((item_id.to_string(), app.clone()));
            r.on_link.clone()
        };
        if let Some(hook) = hook {
            hook();
        }
        Ok(true)
    }
}

pub(crate) fn login(username: &str, password: &str) -> SecretPayload {
    SecretPayload::Login { username: Secret::new(username.into()), password: Secret::new(password.into()) }
}

pub(crate) fn totp(code: &str) -> SecretPayload {
    SecretPayload::Totp { code: Secret::new(code.into()) }
}

/// A login that is not linked to any app. The user name shown in the list is
/// not the one the vault hands out, so a leak of either can be told apart.
pub(crate) fn item(id: &str, title: &str) -> IndexItem {
    IndexItem {
        id: id.into(),
        title: title.into(),
        username: format!("user-{id}"),
        host: String::new(),
        hue: 0.0,
        has_password: true,
        has_totp: true,
        vault: None,
        apps: vec![],
        last_used_at: None,
        updated_at: None,
    }
}

/// A login linked to `example.exe` with the given signer.
pub(crate) fn linked_item(id: &str, title: &str, signer: Option<&str>) -> IndexItem {
    IndexItem {
        apps: vec![AppLink { exe: "example.exe".into(), signer: signer.map(Into::into), title: None }],
        ..item(id, title)
    }
}

/// One fake PC: the target window, Akari's engine and coordinator on top of
/// the fakes, and the fake vault.
pub(crate) struct World {
    state: Arc<Mutex<State>>,
    relay: Arc<Mutex<RelayState>>,
    clock: Arc<ManualClock>,
    signer_calls: Arc<AtomicUsize>,
    engine: Engine,
    coordinator: Arc<Coordinator>,
}

impl World {
    pub fn token() -> TokenFacts {
        TokenFacts { integrity_rid: 0x2000, elevated: false, ui_access: false, user_sid: "S-1-5-21-1-2-3-1001".into() }
    }

    pub fn process_with(token: TokenFacts, exe_path: &str) -> ProcessFacts {
        ProcessFacts {
            pid: TARGET_PID,
            created: 133_000_000_000_000_000,
            token,
            exe_path: exe_path.into(),
            version: VersionInfo::default(),
        }
    }

    /// User name above one password field, the user name focused.
    pub fn login_form() -> Self {
        let mut button = element("button", 90, false, 130);
        button.probe.control = ControlKind::Other;
        button.in_tree = false;
        // An input inside an https page: focusable, but never part of the
        // window's own Edit list.
        let mut webuser = element("webuser", 91, false, 10);
        webuser.in_tree = false;
        webuser.probe.ancestry = AncestryProbe {
            documents: vec![DocumentProbe {
                runtime_id: RuntimeId(vec![42, 900]),
                scheme: DocScheme::from_value("https://example.com/login"),
            }],
            reached_window: true,
        };
        Self::with_elements(vec![element("user", 1, false, 10), element("pass", 2, true, 50), button, webuser])
    }

    /// A sign-up form: password and its confirmation.
    pub fn signup_form() -> Self {
        let w = Self::login_form();
        w.edit(|s| s.elements.insert(2, element("confirm", 3, true, 90)));
        w
    }

    fn with_elements(elements: Vec<FakeElement>) -> Self {
        let mut process = Self::process_with(Self::token(), r"C:\Program Files\Example\example.exe");
        process.version.description = Some("Example App".into());
        let identity = ProcessIdentity { created: process.created, exe_path: process.exe_path.clone() };
        let state = Arc::new(Mutex::new(State {
            own: OwnFacts { pid: 1, session_id: 1, token: Self::token() },
            own_fails: false,
            window: Some(WindowFacts {
                hwnd: TARGET,
                visible: true,
                minimized: false,
                pid: TARGET_PID,
                title: "Example - Sign in".into(),
                class: "ExampleWindow".into(),
            }),
            desktop_default: Some(true),
            session: Some(1),
            process: Ok(process),
            identity: Some(identity),
            hung: false,
            signature: SignatureResult::ok("Example Corp"),
            foreground: Some(TARGET),
            restore: Ok(()),
            restore_moves_foreground: true,
            foreground_changes_after: None,
            elements,
            focus_sequence: vec![],
            focus_error: None,
            focus_errors_then_ok: 0,
            focus_takes: Duration::ZERO,
            edits_error: None,
            focus_index: 0,
            current_calls: 0,
            calls: vec![],
            all_calls: vec![],
            readbacks: vec![],
        }));
        let clock = Arc::new(ManualClock::new());
        let signer_calls = Arc::new(AtomicUsize::new(0));
        let ports = Ports {
            clock: clock.clone(),
            foreground: Arc::new(FakeForeground(state.clone())),
            process: Arc::new(FakeProcess(state.clone())),
            uia: Arc::new(FakeUia { state: state.clone(), clock: clock.clone() }),
            signer: Arc::new(FakeSigner { state: state.clone(), calls: signer_calls.clone() }),
        };
        let relay = Arc::new(Mutex::new(RelayState::default()));
        let coordinator = Arc::new(Coordinator::new(
            Engine::new(ports.clone()),
            Arc::new(FakeRelay(relay.clone())),
            Arc::new(OsEntropy),
        ));
        World { state, relay, clock, signer_calls, engine: Engine::new(ports), coordinator }
    }

    /// Changes the scripted state. The focus script starts over.
    pub fn edit(&self, change: impl FnOnce(&mut State)) {
        let mut s = self.state.lock().unwrap();
        change(&mut s);
        s.focus_index = 0;
        s.current_calls = 0;
    }

    fn begin(&self) {
        let mut s = self.state.lock().unwrap();
        s.calls.clear();
        s.current_calls = 0;
    }

    pub fn hwnd(&self) -> WindowId {
        TARGET
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    pub fn coordinator(&self) -> Arc<Coordinator> {
        self.coordinator.clone()
    }

    pub fn capture(&self) -> Result<Snapshot, Box<CaptureRefusal>> {
        self.capture_with(Some(TARGET))
    }

    pub fn capture_with(&self, hwnd: Option<WindowId>) -> Result<Snapshot, Box<CaptureRefusal>> {
        self.begin();
        let state = self.state.clone();
        self.engine.capture(hwnd, self.clock.now(), &mut |_, _| state.lock().unwrap().log("early"))
    }

    pub fn fill(&self, snap: &Snapshot, payload: SecretPayload) -> FillOutcome {
        self.begin();
        self.engine.fill(snap, payload)
    }

    /// The shortcut, pressed while the target window is in front.
    pub fn hotkey(&self) -> HotkeyOutcome {
        self.coordinator.hotkey(Some(TARGET), &mut |_, _| {})
    }

    /// The picker window is shown, in front, and has been for 500 ms.
    pub fn picker_up(&self) {
        self.edit(|s| s.foreground = Some(PICKER));
        self.coordinator.picker_shown(PICKER);
        self.clock.advance(VISIBLE_FOR);
    }

    /// Calls since the last capture or fill started.
    pub fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn all_calls(&self) -> Vec<String> {
        self.state.lock().unwrap().all_calls.clone()
    }

    pub fn clear_calls(&self) {
        self.state.lock().unwrap().calls.clear();
    }

    pub fn signer_calls(&self) -> usize {
        self.signer_calls.load(Ordering::SeqCst)
    }

    /// Elements whose value was read back after a set.
    pub fn readbacks(&self) -> Vec<String> {
        self.state.lock().unwrap().readbacks.clone()
    }

    pub fn rid(&self, name: &str) -> RuntimeId {
        self.state.lock().unwrap().el(name).probe.runtime_id.clone()
    }

    pub fn value(&self, name: &str) -> String {
        self.state.lock().unwrap().el(name).value.clone()
    }

    pub fn now(&self) -> Duration {
        self.clock.now()
    }

    pub fn advance(&self, d: Duration) {
        self.clock.advance(d);
    }

    pub fn relay_items(&self, items: Vec<IndexItem>) {
        self.relay.lock().unwrap().items = items;
    }

    pub fn relay_locked(&self, locked: bool) {
        self.relay.lock().unwrap().locked = locked;
    }

    pub fn relay_calls(&self) -> Vec<String> {
        self.relay.lock().unwrap().calls.clone()
    }

    pub fn relay_links(&self) -> Vec<(String, AppLink)> {
        self.relay.lock().unwrap().links.clone()
    }

    /// Runs while the vault is saving a link.
    pub fn relay_on_link(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.relay.lock().unwrap().on_link = Some(Arc::new(hook));
    }

    /// Runs while the vault is "answering" a secret request.
    pub fn relay_on_secret(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.relay.lock().unwrap().on_secret = Some(Arc::new(hook));
    }

    pub fn relay_fail_index(&self, error: Option<RelayError>) {
        self.relay.lock().unwrap().fail_index = error;
    }

    pub fn relay_fail_secret(&self, error: Option<RelayError>) {
        self.relay.lock().unwrap().fail_secret = error;
    }

    pub fn relay_answer_wrong_kind(&self, wrong: bool) {
        self.relay.lock().unwrap().wrong_kind = wrong;
    }
}
