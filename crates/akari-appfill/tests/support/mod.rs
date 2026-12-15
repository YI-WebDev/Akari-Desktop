//! Shared pieces of the integration tests (docs/APP-FILL.md §13.3).
//!
//! The tests use the real process, signer and UI Automation code against the
//! Win32 test app, but they must not disturb the person using the PC. So:
//!
//! - the test app's window is shown without activation and off screen;
//! - "which window is in front" is staged ([`StagedForeground`]): nothing is
//!   ever brought to the foreground for real;
//! - "which element has the focus" is a control picked by window handle (the
//!   crate's `test-seams` feature) instead of the system's focused element;
//! - no key or mouse input is synthesised, as in the product.

#![allow(dead_code)]

use akari_appfill::coordinator::{Chosen, Coordinator, HotkeyOutcome, PickerView};
use akari_appfill::engine::{Engine, Ports};
use akari_appfill::matching::{AppLink, IndexItem};
use akari_appfill::ports::{Foreground, Index, ProcessInfo, RelayError, RestoreError, SecretKind, UiPrefs, VaultRelay};
use akari_appfill::secret::{Secret, SecretPayload};
use akari_appfill::snapshot::{WindowFacts, WindowId};
use akari_appfill::ticket::{OsEntropy, PICKER_LABEL, VISIBLE_FOR};
use akari_appfill::win::{UiaWorker, WinForeground, WinProcess, WinSigner};
use akari_appfill::{Clock, ManualClock, Refusal};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Test values only. They are never printed; the app reports hashes.
pub const USERNAME: &str = "alice-test@example.invalid";
pub const PASSWORD: &str = "correct-horse-test-0001";
pub const CODE: &str = "246810";

/// Stands for the picker window. It is only ever compared with the staged
/// foreground; no window with this handle is touched.
pub const PICKER: WindowId = WindowId(0x7fff_0001);
/// Stands for some other app's window coming to the front.
pub const OTHER_WINDOW: WindowId = WindowId(0x7fff_0002);

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn empty_hash() -> String {
    sha256_hex("")
}

pub fn testapp_path() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_akari-appfill-testapp"))
}

/// One running test app. Closed when dropped; it also closes by itself when
/// this process goes away (its input ends).
pub struct TestApp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    pub top: WindowId,
    fields: HashMap<String, WindowId>,
    /// `change` and `focus` lines seen so far.
    pub events: Vec<String>,
}

impl TestApp {
    pub fn start(scene: &str) -> Self {
        Self::start_exe(testapp_path(), scene)
    }

    pub fn start_exe(exe: &Path, scene: &str) -> Self {
        Self::start_with(exe, &["--scene", scene])
    }

    /// Any test app that speaks the same line protocol. `--background` is
    /// always passed.
    pub fn start_with(exe: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(exe)
            .arg("--background")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // No console window flashing up for the child.
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("start the test app");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut app = TestApp { child, stdin, lines, top: WindowId(0), fields: HashMap::new(), events: Vec::new() };
        let ready = app.wait_for("ready ", Duration::from_secs(15));
        for pair in ready.split_whitespace().skip(1) {
            let (name, handle) = pair.split_once('=').expect("name=handle");
            let id = WindowId(handle.parse().expect("handle"));
            if name == "top" {
                app.top = id;
            } else {
                app.fields.insert(name.to_string(), id);
            }
        }
        assert_ne!(app.top.0, 0, "the test app did not report its window");
        app
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn field(&self, name: &str) -> WindowId {
        *self.fields.get(name).unwrap_or_else(|| panic!("the scene has no field {name}"))
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("the app is running");
        writeln!(stdin, "{line}").and_then(|_| stdin.flush()).expect("write to the test app");
    }

    /// Waits for a line with this prefix; other lines are kept as events.
    fn wait_for(&mut self, prefix: &str, limit: Duration) -> String {
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.starts_with(prefix) => return line,
                Ok(line) => self.events.push(line),
                Err(_) => panic!("the test app did not answer with {prefix:?} in time (events: {:?})", self.events),
            }
        }
    }

    /// SHA-256 of what is in a field now, as the app itself sees it.
    pub fn hash(&mut self, field: &str) -> String {
        self.send(&format!("hash {field}"));
        let line = self.wait_for(&format!("hash {field} "), Duration::from_secs(10));
        line.rsplit(' ').next().unwrap().to_string()
    }

    /// Blocks the app's UI thread for this long.
    pub fn hang(&mut self, time: Duration) {
        self.send(&format!("hang {}", time.as_millis()));
    }

    pub fn wait_awake(&mut self, limit: Duration) {
        self.wait_for("awake", limit);
    }

    /// Events seen so far (after draining what has arrived).
    pub fn drain_events(&mut self) -> Vec<String> {
        while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(200)) {
            self.events.push(line);
        }
        self.events.clone()
    }

    /// Ends the app now (the window and the process go away).
    pub fn close(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "quit");
        }
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.close();
    }
}

/// The real window facts, with a staged answer to "which window is in front".
pub struct StagedForeground {
    real: WinForeground,
    state: Mutex<Staged>,
}

struct Staged {
    foreground: Option<WindowId>,
    restore: Result<(), RestoreError>,
    /// After a restore, this window is in front instead of the target.
    in_front_after_restore: Option<WindowId>,
    restores: usize,
}

impl StagedForeground {
    pub fn new(foreground: WindowId) -> Self {
        StagedForeground {
            real: WinForeground,
            state: Mutex::new(Staged {
                foreground: Some(foreground),
                restore: Ok(()),
                in_front_after_restore: None,
                restores: 0,
            }),
        }
    }

    pub fn set(&self, foreground: Option<WindowId>) {
        self.state.lock().unwrap().foreground = foreground;
    }

    pub fn fail_restore(&self, error: RestoreError) {
        self.state.lock().unwrap().restore = Err(error);
    }

    pub fn steal_after_restore(&self, window: WindowId) {
        self.state.lock().unwrap().in_front_after_restore = Some(window);
    }

    pub fn restores(&self) -> usize {
        self.state.lock().unwrap().restores
    }
}

impl Foreground for StagedForeground {
    fn current(&self) -> Option<WindowId> {
        self.state.lock().unwrap().foreground
    }

    fn window(&self, hwnd: WindowId) -> Option<WindowFacts> {
        self.real.window(hwnd)
    }

    fn input_desktop_is_default(&self) -> Option<bool> {
        self.real.input_desktop_is_default()
    }

    fn is_hung(&self, hwnd: WindowId) -> bool {
        self.real.is_hung(hwnd)
    }

    fn restore(&self, hwnd: WindowId) -> Result<(), RestoreError> {
        let mut s = self.state.lock().unwrap();
        s.restores += 1;
        s.restore?;
        s.foreground = Some(s.in_front_after_restore.unwrap_or(hwnd));
        Ok(())
    }
}

/// A vault with a fixed list and fixed test values.
pub struct FixedRelay {
    state: Mutex<RelayState>,
}

#[derive(Default)]
struct RelayState {
    items: Vec<IndexItem>,
    calls: Vec<String>,
    links: Vec<(String, AppLink)>,
    username: String,
}

impl FixedRelay {
    pub fn new(items: Vec<IndexItem>) -> Self {
        FixedRelay { state: Mutex::new(RelayState { items, username: USERNAME.into(), ..Default::default() }) }
    }

    pub fn set_username(&self, username: &str) {
        self.state.lock().unwrap().username = username.into();
    }

    pub fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn links(&self) -> Vec<(String, AppLink)> {
        self.state.lock().unwrap().links.clone()
    }
}

impl VaultRelay for FixedRelay {
    fn index(&self) -> Result<Index, RelayError> {
        let mut s = self.state.lock().unwrap();
        s.calls.push("index".into());
        Ok(Index { locked: false, ui: UiPrefs::default(), items: s.items.clone() })
    }

    fn secret(&self, item_id: &str, kind: SecretKind) -> Result<SecretPayload, RelayError> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("secret {item_id}"));
        Ok(match kind {
            SecretKind::Login => SecretPayload::Login {
                username: Secret::new(s.username.clone()),
                password: Secret::new(PASSWORD.into()),
            },
            SecretKind::Totp => SecretPayload::Totp { code: Secret::new(CODE.into()) },
        })
    }

    fn used(&self, item_id: &str) -> Result<(), RelayError> {
        self.state.lock().unwrap().calls.push(format!("used {item_id}"));
        Ok(())
    }

    fn link(&self, item_id: &str, app: &AppLink) -> Result<bool, RelayError> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(format!("link {item_id}"));
        s.links.push((item_id.to_string(), app.clone()));
        Ok(true)
    }
}

pub fn item(id: &str, apps: Vec<AppLink>) -> IndexItem {
    serde_json::from_value(serde_json::json!({
        "id": id, "title": format!("Login {id}"), "username": "shown-name", "host": "",
        "hue": 0, "hasPassword": true, "hasTotp": true, "apps": apps,
    }))
    .expect("index item")
}

/// A freshly started app answers its first UI Automation request slowly (it
/// loads the provider side then). With many test apps starting at once that
/// can take longer than the one-second connection timeout, which the product
/// rightly reports as "not responding". The tests are about what happens
/// after that, so they wait for the first answer.
///
/// Afterwards the "focused element" is the window itself (not a field), so a
/// test that forgets to pick a field never falls through to the real
/// keyboard focus of whatever the person is using.
pub fn wait_until_the_app_answers(uia: &UiaWorker, top: WindowId) {
    use akari_appfill::ports::Uia;
    uia.set_focus_override(Some(top));
    let until = Instant::now() + Duration::from_secs(20);
    while let Err(e) = uia.focused(top, Duration::from_secs(4)) {
        assert!(Instant::now() < until, "the test app never answered UI Automation: {e:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The test app plus Akari's real Windows layer around it.
pub struct Rig {
    pub app: TestApp,
    pub clock: Arc<ManualClock>,
    pub foreground: Arc<StagedForeground>,
    pub uia: Arc<UiaWorker>,
    pub relay: Arc<FixedRelay>,
    pub ports: Ports,
    pub coordinator: Coordinator,
}

impl Rig {
    /// Starts a scene with one unlinked login `a` in the vault. No control is
    /// "focused" yet: call [`Rig::focus`].
    pub fn new(scene: &str) -> Self {
        Self::with(TestApp::start(scene), vec![item("a", vec![])])
    }

    pub fn with(app: TestApp, items: Vec<IndexItem>) -> Self {
        // The fake clock keeps the tests fast: the 500 ms and 30 s limits are
        // crossed by moving it. The UI Automation timeouts stay real.
        let clock = Arc::new(ManualClock::new());
        let foreground = Arc::new(StagedForeground::new(app.top));
        let uia = Arc::new(UiaWorker::new());
        let relay = Arc::new(FixedRelay::new(items));
        let ports = Ports {
            clock: clock.clone(),
            foreground: foreground.clone(),
            process: Arc::new(WinProcess),
            uia: uia.clone(),
            signer: Arc::new(WinSigner::new()),
        };
        let coordinator = Coordinator::new(Engine::new(ports.clone()), relay.clone(), Arc::new(OsEntropy));
        wait_until_the_app_answers(&uia, app.top);
        Rig { app, clock, foreground, uia, relay, ports, coordinator }
    }

    /// Stages "this control has the keyboard focus".
    pub fn focus(&self, field: &str) {
        self.uia.set_focus_override(Some(self.app.field(field)));
    }

    /// The same for a control without a window handle, by its AutomationId.
    pub fn focus_id(&self, automation_id: &str) {
        self.uia.set_focus_override_by_automation_id(automation_id);
    }

    pub fn engine(&self) -> Engine {
        Engine::new(self.ports.clone())
    }

    /// The shortcut, pressed while the test app is "in front".
    pub fn hotkey(&self) -> HotkeyOutcome {
        self.coordinator.hotkey(Some(self.app.top), &mut |_, _| {})
    }

    /// The shortcut, then the picker shown and in front for 500 ms.
    pub fn open(&self) -> PickerView {
        let HotkeyOutcome::Show(view) = self.hotkey() else { panic!("expected a view") };
        assert!(view.ticket.is_some(), "the shortcut was refused: {:?} / {:?}", view.reason, view.detail);
        self.picker_up();
        *view
    }

    pub fn picker_up(&self) {
        self.foreground.set(Some(PICKER));
        self.coordinator.picker_shown(PICKER);
        self.clock.advance(VISIBLE_FOR);
    }

    pub fn choose(&self, view: &PickerView, kind: SecretKind) -> Result<Chosen, Refusal> {
        self.coordinator.choose(view.ticket.as_deref().expect("a ticket"), "a", kind, false, PICKER_LABEL)
    }

    pub fn own_process(&self) -> akari_appfill::snapshot::OwnFacts {
        WinProcess.own().expect("own process facts")
    }

    pub fn now(&self) -> Duration {
        self.clock.now()
    }
}
