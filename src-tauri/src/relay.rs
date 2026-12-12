//! Asking the vault in `main` on behalf of the coordinator (docs/APP-FILL.md
//! §9.7, §10.1): the app's [`VaultRelay`].
//!
//! Rust sends a request to the page over the events channel with a random
//! one-time id; the page answers with the `appfill_reply` command. Rules:
//!
//! - Only the four requests of [`Request`] exist. What a reply may contain is
//!   decided by the request it answers, never by the reply itself.
//! - One request is open at a time. A reply is taken only if it comes from
//!   `main` and carries the open request's id, and it closes the request:
//!   unknown, repeated, late and wrong-window replies change nothing.
//! - Values of `appfill/secret` are moved out of the reply into
//!   [`Secret`]s without being copied. Everything that is not used is wiped.
//!   Nothing from a reply is ever logged or put into an error.
//! - Every wait has a limit (§3.3): [`REQUEST_WAIT`] per request and
//!   [`PAGE_WAIT`] for a `main` that has to be created first.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use akari_appfill::matching::AppLink;
use akari_appfill::ports::UiPrefs;
use akari_appfill::ticket::Entropy;
use akari_appfill::{Index, RelayError, Secret, SecretKind, SecretPayload, VaultRelay};
use serde_json::{json, Map, Value};
use zeroize::Zeroize;

use crate::commands::MAIN_LABEL;

/// How long the page gets to answer one request.
pub const REQUEST_WAIT: Duration = Duration::from_secs(5);
/// How long a `main` that does not exist (or is still loading) gets to come
/// up and listen.
pub const PAGE_WAIT: Duration = Duration::from_secs(10);
/// How often a wait looks whether the page is still there.
const POLL: Duration = Duration::from_millis(50);

/// The `type` of the event the page receives.
pub const EVENT_TYPE: &str = "appfill";
/// The error code the page sends when the vault is locked.
const LOCKED_CODE: &str = "LOCKED";

/// The allow list (§9.7). The page keeps the same list.
pub const ALLOWED: [&str; 4] = ["appfill/index", "appfill/secret", "appfill/used", "appfill/link"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Index,
    Secret { item_id: String, kind: SecretKind },
    Used { item_id: String },
    Link { item_id: String, app: AppLink },
}

fn kind_name(kind: SecretKind) -> &'static str {
    match kind {
        SecretKind::Login => "login",
        SecretKind::Totp => "totp",
    }
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Request::Index => ALLOWED[0],
            Request::Secret { .. } => ALLOWED[1],
            Request::Used { .. } => ALLOWED[2],
            Request::Link { .. } => ALLOWED[3],
        }
    }

    /// The event for the page. Carries ids and the app link only.
    fn event(&self, req_id: &str) -> Value {
        let mut event = json!({ "type": EVENT_TYPE, "reqId": req_id, "request": self.name() });
        let extra = match self {
            Request::Index => json!({}),
            Request::Secret { item_id, kind } => json!({ "itemId": item_id, "kind": kind_name(*kind) }),
            Request::Used { item_id } => json!({ "itemId": item_id }),
            // The title is never taken from the window (§8.6).
            Request::Link { item_id, app } => {
                json!({ "itemId": item_id, "app": { "exe": app.exe, "signer": app.signer, "title": null } })
            }
        };
        if let (Some(event), Value::Object(extra)) = (event.as_object_mut(), extra) {
            event.extend(extra);
        }
        event
    }
}

/// What kind of answer the open request expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    Index,
    Secret(SecretKind),
    Used,
    Link,
}

#[derive(Debug)]
enum Answer {
    Index(Index),
    Secret(SecretPayload),
    Used,
    Link(bool),
}

/// What the relay needs from the app. Faked in the tests.
pub trait Page: Send + Sync {
    /// Rust itself knows the vault is locked (no key in the session and no
    /// `keep.bin`). Then the page is not asked, and not created for it.
    fn locked(&self) -> bool;
    /// Makes sure `main` exists (created hidden if not, and left hidden) and
    /// listens for events. False if that did not happen within `wait`.
    fn ready(&self, wait: Duration) -> bool;
    /// The page still listens.
    fn listening(&self) -> bool;
    /// Sends an event to the page. False if nobody listens.
    fn post(&self, event: Value) -> bool;
}

struct Pending {
    id: String,
    expect: Expect,
    tx: SyncSender<Result<Answer, RelayError>>,
}

pub struct Relay {
    page: Arc<dyn Page>,
    entropy: Arc<dyn Entropy>,
    pending: Mutex<Option<Pending>>,
    request_wait: Duration,
    page_wait: Duration,
}

/// Wipes every string in a value that will not be used (it may hold a secret).
fn wipe(value: Value) {
    match value {
        Value::String(mut s) => s.zeroize(),
        Value::Array(items) => items.into_iter().for_each(wipe),
        Value::Object(map) => map.into_iter().for_each(|(mut key, value)| {
            key.zeroize();
            wipe(value);
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Moves a string out of the reply into a `Secret`: no copy is made.
fn take_secret(map: &mut Map<String, Value>, key: &str) -> Option<Secret> {
    match map.remove(key) {
        Some(Value::String(text)) => Some(Secret::new(text)),
        Some(other) => {
            wipe(other);
            None
        }
        None => None,
    }
}

/// `{ username, password }` or `{ code }`, exactly: the vault hands over what
/// was asked and nothing else.
fn secret_from(kind: SecretKind, data: Value) -> Result<SecretPayload, RelayError> {
    let Value::Object(mut map) = data else {
        wipe(data);
        return Err(RelayError::Failed);
    };
    let payload = match kind {
        SecretKind::Login => match (take_secret(&mut map, "username"), take_secret(&mut map, "password")) {
            (Some(username), Some(password)) => Some(SecretPayload::Login { username, password }),
            _ => None,
        },
        SecretKind::Totp => take_secret(&mut map, "code").map(|code| SecretPayload::Totp { code }),
    };
    let extra = !map.is_empty();
    wipe(Value::Object(map));
    match payload {
        // Dropping the payload wipes it.
        Some(payload) if !extra => Ok(payload),
        _ => Err(RelayError::Failed),
    }
}

fn parse(expect: Expect, data: Option<Value>) -> Result<Answer, RelayError> {
    let data = data.unwrap_or(Value::Null);
    match expect {
        // A parse error may quote the data; it is dropped here.
        Expect::Index => serde_json::from_value::<Index>(data).map(Answer::Index).map_err(|_| RelayError::Failed),
        Expect::Secret(kind) => secret_from(kind, data).map(Answer::Secret),
        Expect::Used => {
            wipe(data);
            Ok(Answer::Used)
        }
        Expect::Link => {
            let added = data.get("added").and_then(Value::as_bool);
            wipe(data);
            added.map(Answer::Link).ok_or(RelayError::Failed)
        }
    }
}

/// Compares two ids without stopping at the first difference.
fn same_id(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for (i, byte) in a.iter().enumerate() {
        diff |= usize::from(byte ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

impl Relay {
    pub fn new(page: Arc<dyn Page>, entropy: Arc<dyn Entropy>) -> Self {
        Self::with_waits(page, entropy, REQUEST_WAIT, PAGE_WAIT)
    }

    pub fn with_waits(
        page: Arc<dyn Page>,
        entropy: Arc<dyn Entropy>,
        request_wait: Duration,
        page_wait: Duration,
    ) -> Self {
        Relay { page, entropy, pending: Mutex::new(None), request_wait, page_wait }
    }

    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends one request and waits for its answer. Blocks: call it from the
    /// coordinator thread only, never from the UI thread (the page needs
    /// that one to answer).
    fn ask(&self, request: Request) -> Result<Answer, RelayError> {
        if self.page.locked() {
            return Err(RelayError::Locked);
        }
        if !self.page.ready(self.page_wait) {
            return Err(if self.page.locked() { RelayError::Locked } else { RelayError::Timeout });
        }
        let id: String = self.entropy.ticket_id().iter().map(|b| format!("{b:02x}")).collect();
        let expect = match &request {
            Request::Index => Expect::Index,
            Request::Secret { kind, .. } => Expect::Secret(*kind),
            Request::Used { .. } => Expect::Used,
            Request::Link { .. } => Expect::Link,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        *self.pending() = Some(Pending { id: id.clone(), expect, tx });
        if !self.page.post(request.event(&id)) {
            *self.pending() = None;
            return Err(RelayError::Failed);
        }
        let deadline = Instant::now() + self.request_wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left.min(POLL)) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => {
                    if !self.page.listening() {
                        // The page went away (locked and destroyed): no
                        // answer will come, so do not sit out the limit.
                        *self.pending() = None;
                        return Err(if self.page.locked() { RelayError::Locked } else { RelayError::Failed });
                    }
                }
                Err(_) => {
                    // From here on a reply with this id is a late one.
                    *self.pending() = None;
                    return Err(RelayError::Timeout);
                }
            }
        }
    }

    /// `appfill_reply`. Returns whether the reply was taken. A reply that is
    /// not taken is wiped and changes nothing.
    pub fn reply(&self, caller_label: &str, req_id: &str, ok: bool, data: Option<Value>, error: Option<&str>) -> bool {
        let open = {
            let mut pending = self.pending();
            let matches = caller_label == MAIN_LABEL && pending.as_ref().is_some_and(|p| same_id(&p.id, req_id));
            // Taken out here: the id works once.
            if matches {
                pending.take()
            } else {
                None
            }
        };
        let Some(open) = open else {
            if let Some(data) = data {
                wipe(data);
            }
            return false;
        };
        let answer = if ok {
            parse(open.expect, data)
        } else {
            if let Some(data) = data {
                wipe(data);
            }
            Err(if error == Some(LOCKED_CODE) { RelayError::Locked } else { RelayError::Failed })
        };
        // If the waiting side has given up, the answer is dropped (and wiped).
        let _ = open.tx.try_send(answer);
        true
    }
}

impl VaultRelay for Relay {
    fn index(&self) -> Result<Index, RelayError> {
        match self.ask(Request::Index) {
            Ok(Answer::Index(index)) => Ok(index),
            // What Rust knows without asking: locked means no rows.
            Err(RelayError::Locked) => Ok(Index { locked: true, ui: UiPrefs::default(), items: Vec::new() }),
            Ok(_) => Err(RelayError::Failed),
            Err(e) => Err(e),
        }
    }

    fn secret(&self, item_id: &str, kind: SecretKind) -> Result<SecretPayload, RelayError> {
        match self.ask(Request::Secret { item_id: item_id.to_owned(), kind })? {
            Answer::Secret(payload) => Ok(payload),
            _ => Err(RelayError::Failed),
        }
    }

    fn used(&self, item_id: &str) -> Result<(), RelayError> {
        match self.ask(Request::Used { item_id: item_id.to_owned() })? {
            Answer::Used => Ok(()),
            _ => Err(RelayError::Failed),
        }
    }

    fn link(&self, item_id: &str, app: &AppLink) -> Result<bool, RelayError> {
        match self.ask(Request::Link { item_id: item_id.to_owned(), app: app.clone() })? {
            Answer::Link(added) => Ok(added),
            _ => Err(RelayError::Failed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

    /// Ids 01…, 02…, so a test knows the id of each request.
    struct Counter(AtomicU8);

    impl Entropy for Counter {
        fn ticket_id(&self) -> [u8; 16] {
            [self.0.fetch_add(1, Ordering::SeqCst) + 1; 16]
        }
    }

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(16)
    }

    /// A page that records what it was sent and answers through a closure.
    #[derive(Default)]
    struct FakePage {
        locked: AtomicBool,
        absent: AtomicBool,
        deaf: AtomicBool,
        sent: Mutex<Vec<Value>>,
        #[allow(clippy::type_complexity)]
        on_post: Mutex<Option<Box<dyn Fn(&Value) + Send>>>,
    }

    impl Page for FakePage {
        fn locked(&self) -> bool {
            self.locked.load(Ordering::SeqCst)
        }
        fn ready(&self, _wait: Duration) -> bool {
            !self.absent.load(Ordering::SeqCst)
        }
        fn listening(&self) -> bool {
            !self.deaf.load(Ordering::SeqCst)
        }
        fn post(&self, event: Value) -> bool {
            self.sent.lock().unwrap().push(event.clone());
            if let Some(f) = self.on_post.lock().unwrap().as_ref() {
                f(&event);
            }
            true
        }
    }

    const SHORT: Duration = Duration::from_millis(150);

    fn relay() -> (Arc<FakePage>, Arc<Relay>) {
        let page = Arc::new(FakePage::default());
        let relay = Arc::new(Relay::with_waits(page.clone(), Arc::new(Counter(AtomicU8::new(0))), SHORT, SHORT));
        (page, relay)
    }

    /// The page answers every request from another thread, like the WebView does.
    fn answer_with(page: &FakePage, relay: &Arc<Relay>, reply: impl Fn(&Relay, &str, &Value) + Send + Sync + 'static) {
        let relay = Arc::clone(relay);
        let reply = Arc::new(reply);
        *page.on_post.lock().unwrap() = Some(Box::new(move |event| {
            let (relay, reply, event) = (Arc::clone(&relay), Arc::clone(&reply), event.clone());
            std::thread::spawn(move || {
                let req_id = event["reqId"].as_str().unwrap().to_owned();
                reply(&relay, &req_id, &event);
            });
        }));
    }

    #[test]
    fn only_the_four_requests_exist_and_they_carry_no_secret() {
        let app = AppLink {
            exe: "example.exe".into(),
            signer: Some("Example Corp".into()),
            title: Some("from the window".into()),
        };
        let all = [
            Request::Index,
            Request::Secret { item_id: "a".into(), kind: SecretKind::Login },
            Request::Used { item_id: "a".into() },
            Request::Link { item_id: "a".into(), app },
        ];
        assert_eq!(all.iter().map(Request::name).collect::<Vec<_>>(), ALLOWED);
        assert_eq!(all[0].event("r"), json!({ "type": "appfill", "reqId": "r", "request": "appfill/index" }));
        assert_eq!(
            all[1].event("r"),
            json!({ "type": "appfill", "reqId": "r", "request": "appfill/secret", "itemId": "a", "kind": "login" })
        );
        assert_eq!(Request::Secret { item_id: "a".into(), kind: SecretKind::Totp }.event("r")["kind"], "totp");
        assert_eq!(
            all[2].event("r"),
            json!({ "type": "appfill", "reqId": "r", "request": "appfill/used", "itemId": "a" })
        );
        assert_eq!(
            all[3].event("r"),
            json!({ "type": "appfill", "reqId": "r", "request": "appfill/link", "itemId": "a", "app": { "exe": "example.exe", "signer": "Example Corp", "title": null } }),
            "the title is never sent"
        );
    }

    #[test]
    fn a_request_gets_the_reply_with_its_id() {
        let (page, relay) = relay();
        answer_with(&page, &relay, |relay, req_id, _| {
            let data = json!({ "locked": false, "ui": { "language": "ja", "theme": "dark" }, "items": [{ "id": "a", "title": "A", "hasPassword": true }] });
            assert!(relay.reply("main", req_id, true, Some(data), None));
        });
        let index = relay.index().unwrap();
        assert!(!index.locked);
        assert_eq!(index.ui.language, "ja");
        assert_eq!(index.items.len(), 1);
        assert!(index.items[0].has_password);
        assert_eq!(page.sent.lock().unwrap()[0]["reqId"], id(1), "128 random bits as 32 hex digits");
    }

    #[test]
    fn unknown_repeated_wrong_window_and_late_replies_are_ignored() {
        let (page, relay) = relay();
        // Nothing is open: any reply is unknown.
        assert!(!relay.reply("main", &id(1), true, Some(json!({})), None));

        answer_with(&page, &relay, |relay, req_id, _| {
            let secret = || Some(json!({ "username": "wrong-user", "password": "wrong-pass" }));
            assert!(!relay.reply("main", &"f".repeat(32), true, secret(), None), "an id Rust did not issue");
            assert!(!relay.reply("main", "", true, secret(), None));
            assert!(!relay.reply("picker", req_id, true, secret(), None), "the right id from the wrong window");
            assert!(!relay.reply("", req_id, true, secret(), None));
            assert!(relay.reply("main", req_id, true, Some(json!({ "username": "alice", "password": "first" })), None));
            assert!(
                !relay.reply("main", req_id, true, Some(json!({ "username": "mallory", "password": "second" })), None),
                "the id works once"
            );
        });
        let SecretPayload::Login { username, password } = relay.secret("a", SecretKind::Login).unwrap() else {
            panic!("a login")
        };
        assert_eq!((username.expose(), password.expose()), ("alice", "first"));

        // The page answers after Rust has given up: nothing is open any more.
        *page.on_post.lock().unwrap() = None;
        assert_eq!(relay.used("a"), Err(RelayError::Timeout));
        let late = page.sent.lock().unwrap().last().unwrap()["reqId"].as_str().unwrap().to_owned();
        assert!(!relay.reply("main", &late, true, Some(json!({})), None), "late");
        assert!(relay.pending().is_none());
    }

    #[test]
    fn a_secret_reply_must_be_exactly_what_was_asked() {
        let cases: [(SecretKind, Value, bool); 9] = [
            (SecretKind::Login, json!({ "username": "", "password": "p" }), true),
            (SecretKind::Totp, json!({ "code": "123456" }), true),
            (SecretKind::Login, json!({ "username": "u" }), false),
            (SecretKind::Login, json!({ "username": "u", "password": "p", "totpSecret": "JBSWY3DP" }), false),
            (SecretKind::Login, json!({ "username": "u", "password": 5 }), false),
            (SecretKind::Login, json!({ "code": "123456" }), false),
            (SecretKind::Totp, json!({ "username": "u", "password": "p" }), false),
            (SecretKind::Totp, json!({ "code": "123456", "password": "p" }), false),
            (SecretKind::Totp, json!("123456"), false),
        ];
        for (kind, data, accepted) in cases {
            let (page, relay) = relay();
            let sent = data.clone();
            answer_with(&page, &relay, move |relay, req_id, _| {
                assert!(relay.reply("main", req_id, true, Some(sent.clone()), None));
            });
            let got = relay.secret("a", kind);
            assert_eq!(got.is_ok(), accepted, "{kind:?} {data}");
            if let Err(e) = got {
                assert_eq!(e, RelayError::Failed);
            }
        }
    }

    #[test]
    fn nothing_of_a_reply_shows_in_debug_output() {
        let (page, relay) = relay();
        answer_with(&page, &relay, |relay, req_id, _| {
            relay.reply(
                "main",
                req_id,
                true,
                Some(json!({ "username": "alice-test", "password": "hunter2-test" })),
                None,
            );
        });
        let text = format!("{:?}", relay.secret("a", SecretKind::Login));
        assert!(!text.contains("hunter2-test") && !text.contains("alice-test"), "{text}");
    }

    #[test]
    fn wiping_clears_every_string() {
        // The wipe itself, on buffers the test still owns.
        let mut text = String::from("value-1234");
        let (ptr, len) = (text.as_ptr(), text.len());
        text.zeroize();
        // SAFETY: the allocation is still owned by `text` (its capacity is kept).
        assert!(unsafe { std::slice::from_raw_parts(ptr, len) }.iter().all(|&b| b == 0));
        // And it walks the whole value without choking on any shape.
        wipe(json!({ "a": ["x", { "b": "y" }, 1, null, true], "c": "z" }));
    }

    #[test]
    fn link_and_used_replies() {
        let (page, relay) = relay();
        answer_with(&page, &relay, |relay, req_id, event| {
            let data = match event["request"].as_str().unwrap() {
                "appfill/link" => json!({ "added": event["itemId"] == "new" }),
                "appfill/used" => json!({}),
                other => panic!("{other}"),
            };
            relay.reply("main", req_id, true, Some(data), None);
        });
        let app = AppLink { exe: "example.exe".into(), signer: None, title: None };
        assert_eq!(relay.link("new", &app), Ok(true));
        assert_eq!(relay.link("old", &app), Ok(false));
        assert_eq!(relay.used("a"), Ok(()));

        answer_with(&page, &relay, |relay, req_id, _| {
            relay.reply("main", req_id, true, Some(json!({ "added": "yes" })), None);
        });
        assert_eq!(relay.link("new", &app), Err(RelayError::Failed));
    }

    #[test]
    fn errors_from_the_page_are_locked_or_failed_and_never_quoted() {
        let (page, relay) = relay();
        answer_with(&page, &relay, |relay, req_id, _| {
            relay.reply("main", req_id, false, None, Some("LOCKED"));
        });
        assert!(matches!(relay.secret("a", SecretKind::Login), Err(RelayError::Locked)));
        assert_eq!(
            relay.index().map(|i| (i.locked, i.items.len())),
            Ok((true, 0)),
            "locked is an answer for the index"
        );

        answer_with(&page, &relay, |relay, req_id, _| {
            relay.reply(
                "main",
                req_id,
                false,
                Some(json!({ "password": "leaked-test" })),
                Some("NOT_FOUND: leaked-test"),
            );
        });
        let text = format!("{:?}", relay.secret("a", SecretKind::Login));
        assert_eq!(text, "Err(Failed)");
    }

    #[test]
    fn a_page_that_never_answers_times_out() {
        let (_page, relay) = relay();
        let started = Instant::now();
        assert_eq!(relay.index(), Err(RelayError::Timeout));
        assert!(started.elapsed() >= SHORT && started.elapsed() < SHORT * 20, "{:?}", started.elapsed());
        assert!(relay.pending().is_none(), "the request is closed");
        // The next request works again.
        assert_eq!(relay.used("a"), Err(RelayError::Timeout));
    }

    #[test]
    fn a_main_window_that_does_not_come_up_times_out() {
        let (page, relay) = relay();
        page.absent.store(true, Ordering::SeqCst);
        assert_eq!(relay.index(), Err(RelayError::Timeout));
        assert!(page.sent.lock().unwrap().is_empty(), "nothing was sent");
    }

    #[test]
    fn a_page_that_goes_away_ends_the_wait_early() {
        let page = Arc::new(FakePage::default());
        let relay =
            Relay::with_waits(page.clone(), Arc::new(Counter(AtomicU8::new(0))), Duration::from_secs(30), SHORT);
        page.deaf.store(true, Ordering::SeqCst);
        let started = Instant::now();
        assert_eq!(relay.used("a"), Err(RelayError::Failed));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(relay.pending().is_none());
    }

    #[test]
    fn a_vault_rust_knows_is_locked_is_not_asked() {
        let (page, relay) = relay();
        page.locked.store(true, Ordering::SeqCst);
        let index = relay.index().unwrap();
        assert!(index.locked && index.items.is_empty());
        assert!(matches!(relay.secret("a", SecretKind::Login), Err(RelayError::Locked)));
        assert_eq!(relay.used("a"), Err(RelayError::Locked));
        assert!(page.sent.lock().unwrap().is_empty(), "the page was not asked (and not created)");
    }

    #[test]
    fn the_limits_are_the_ones_in_the_design() {
        assert_eq!(REQUEST_WAIT, Duration::from_secs(5));
        assert_eq!(PAGE_WAIT, Duration::from_secs(10));
    }
}
