//! What the extension keeps in `chrome.storage.session` (`akari.session`,
//! `akari.swept`). Memory only; never written to disk (docs/ARCHITECTURE.md §7.1).
//!
//! The data key is held as 32 bytes in a zeroizing buffer and wiped on
//! removal, lock and exit. The base64 copies that cross IPC are received and
//! returned in zeroizing strings as well (phase 1 finding P-3). Copies made
//! inside Tauri's own JSON handling cannot be reached from here.
//!
//! `akari.keep` (the "never lock" key) is stored by `akari_store::KeepFile`.

use std::fmt;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const SESSION_KEY: &str = "akari.session";
pub const SWEPT_KEY: &str = "akari.swept";

pub type Dek = Zeroizing<[u8; 32]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    InvalidKey,
    InvalidValue,
    /// Rust locked the vault and is about to replace the page (see [`Session::block`]).
    Blocked,
}

/// Decodes a base64 data key (Akari writes `btoa` output: standard alphabet, padded).
pub fn decode_dek(b64: &str) -> Result<Dek, SessionError> {
    let bytes = Zeroizing::new(STANDARD.decode(b64).map_err(|_| SessionError::InvalidValue)?);
    if bytes.len() != 32 {
        return Err(SessionError::InvalidValue);
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&bytes);
    Ok(dek)
}

/// `{ dek: <base64> }` as returned to the page; the string is wiped on drop.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct DekValue {
    dek: Zeroizing<String>,
}

impl DekValue {
    pub fn new(dek: &Dek) -> Self {
        Self { dek: Zeroizing::new(STANDARD.encode(dek.as_slice())) }
    }
}

/// A value returned by `session_get`.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum SessionValue {
    Dek(DekValue),
    Flag(bool),
}

/// A value received by `session_set`: `{ dek: <base64> }` (exactly that key)
/// or a boolean. The base64 string is wiped on drop. Errors never quote input.
#[derive(Debug)]
pub enum SessionInput {
    Dek(Zeroizing<String>),
    Flag(bool),
    Other,
}

/// Visits any JSON value without failing, so no input ever ends up in an
/// error message (phase 1 finding P-10). `inner` is true for the value of the
/// `dek` member: only there is a string accepted.
struct InputVisitor {
    inner: bool,
}

impl<'de> de::DeserializeSeed<'de> for InputVisitor {
    type Value = SessionInput;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<SessionInput, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for InputVisitor {
    type Value = SessionInput;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("{ dek } or a boolean")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<SessionInput, E> {
        Ok(if self.inner { SessionInput::Other } else { SessionInput::Flag(v) })
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<SessionInput, E> {
        Ok(if self.inner { SessionInput::Dek(Zeroizing::new(v.to_owned())) } else { SessionInput::Other })
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<SessionInput, E> {
        let v = Zeroizing::new(v);
        Ok(if self.inner { SessionInput::Dek(v) } else { SessionInput::Other })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SessionInput, A::Error> {
        let mut dek = None;
        let mut other = self.inner;
        while let Some(key) = map.next_key::<Zeroizing<String>>()? {
            if !self.inner && key.as_str() == "dek" && dek.is_none() {
                match map.next_value_seed(InputVisitor { inner: true })? {
                    SessionInput::Dek(s) => dek = Some(s),
                    _ => other = true,
                }
            } else {
                map.next_value::<de::IgnoredAny>()?;
                other = true;
            }
        }
        Ok(match dek {
            Some(s) if !other => SessionInput::Dek(s),
            _ => SessionInput::Other,
        })
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<SessionInput, A::Error> {
        while seq.next_element::<de::IgnoredAny>()?.is_some() {}
        Ok(SessionInput::Other)
    }

    fn visit_unit<E: de::Error>(self) -> Result<SessionInput, E> {
        Ok(SessionInput::Other)
    }

    fn visit_none<E: de::Error>(self) -> Result<SessionInput, E> {
        Ok(SessionInput::Other)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<SessionInput, E> {
        Ok(SessionInput::Other)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<SessionInput, E> {
        Ok(SessionInput::Other)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<SessionInput, E> {
        Ok(SessionInput::Other)
    }
}

impl<'de> Deserialize<'de> for SessionInput {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(InputVisitor { inner: false })
    }
}

#[derive(Default)]
pub struct Session {
    dek: Option<Dek>,
    swept: bool,
    /// Bumped whenever the data key is set or removed, so Rust can tell
    /// whether the page reacted to an auto-lock (docs/ARCHITECTURE.md §4.4).
    generation: u64,
    /// Set while Rust has locked the vault itself and the page that may still
    /// hold the old key has not been destroyed yet. Nothing can be stored
    /// until then, so a slow or stuck page cannot undo the lock.
    blocked: bool,
}

impl Session {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn has_dek(&self) -> bool {
        self.dek.is_some()
    }

    pub fn is_blocked(&self) -> bool {
        self.blocked
    }

    /// Refuses every `set` until [`Self::unblock`].
    pub fn block(&mut self) {
        self.blocked = true;
    }

    pub fn unblock(&mut self) {
        self.blocked = false;
    }

    pub fn get(&self, key: &str) -> Result<Option<SessionValue>, SessionError> {
        match key {
            SESSION_KEY => Ok(self.dek.as_ref().map(|d| SessionValue::Dek(DekValue::new(d)))),
            SWEPT_KEY => Ok(self.swept.then_some(SessionValue::Flag(true))),
            _ => Err(SessionError::InvalidKey),
        }
    }

    pub fn set(&mut self, key: &str, value: &SessionInput) -> Result<(), SessionError> {
        if self.blocked {
            return Err(SessionError::Blocked);
        }
        match (key, value) {
            (SESSION_KEY, SessionInput::Dek(b64)) => {
                self.dek = Some(decode_dek(b64)?);
                self.generation += 1;
                Ok(())
            }
            (SWEPT_KEY, SessionInput::Flag(true)) => {
                self.swept = true;
                Ok(())
            }
            (SESSION_KEY | SWEPT_KEY, _) => Err(SessionError::InvalidValue),
            _ => Err(SessionError::InvalidKey),
        }
    }

    pub fn remove(&mut self, key: &str) -> Result<(), SessionError> {
        match key {
            SESSION_KEY => {
                self.dek = None;
                self.generation += 1;
                Ok(())
            }
            SWEPT_KEY => {
                self.swept = false;
                Ok(())
            }
            _ => Err(SessionError::InvalidKey),
        }
    }

    pub fn clear(&mut self) {
        self.dek = None;
        self.swept = false;
        self.generation += 1;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const DEK: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    pub(crate) fn input(v: serde_json::Value) -> SessionInput {
        serde_json::from_value(v).unwrap()
    }

    fn out(s: &Session, key: &str) -> serde_json::Value {
        serde_json::to_value(s.get(key).unwrap()).unwrap()
    }

    #[test]
    fn session_round_trip() {
        let mut s = Session::default();
        assert_eq!(s.get(SESSION_KEY), Ok(None));
        s.set(SESSION_KEY, &input(json!({ "dek": DEK }))).unwrap();
        assert_eq!(out(&s, SESSION_KEY), json!({ "dek": DEK }));
        s.remove(SESSION_KEY).unwrap();
        assert_eq!(s.get(SESSION_KEY), Ok(None));
    }

    #[test]
    fn session_rejects_bad_values_and_keys() {
        let mut s = Session::default();
        for bad in [
            json!({ "dek": "AAEC" }),
            json!({ "dek": 5 }),
            json!({ "dek": DEK, "extra": 1 }),
            json!({ "extra": 1, "dek": DEK }),
            json!({}),
            json!("x"),
            json!([DEK]),
            json!(null),
            json!({ "dek": "not base64!" }),
            json!({ "dek": { "dek": DEK } }),
            json!(DEK),
            json!(true),
        ] {
            assert_eq!(s.set(SESSION_KEY, &input(bad.clone())), Err(SessionError::InvalidValue), "{bad}");
        }
        assert_eq!(s.set(SWEPT_KEY, &input(json!(false))), Err(SessionError::InvalidValue));
        assert_eq!(s.set(SWEPT_KEY, &input(json!({ "dek": DEK }))), Err(SessionError::InvalidValue));
        assert_eq!(s.set("akari.vault", &input(json!({}))), Err(SessionError::InvalidKey));
        assert!(matches!(s.get("akari.keep"), Err(SessionError::InvalidKey)));
        assert_eq!(s.remove("other"), Err(SessionError::InvalidKey));
    }

    #[test]
    fn generation_moves_with_the_data_key() {
        let mut s = Session::default();
        let g0 = s.generation();
        s.set(SWEPT_KEY, &input(json!(true))).unwrap();
        assert_eq!(s.generation(), g0, "the swept flag is not the data key");
        s.set(SESSION_KEY, &input(json!({ "dek": DEK }))).unwrap();
        assert!(s.has_dek());
        let g1 = s.generation();
        assert!(g1 > g0);
        s.remove(SESSION_KEY).unwrap();
        assert!(!s.has_dek());
        assert!(s.generation() > g1);
    }

    #[test]
    fn nothing_is_stored_while_blocked() {
        let mut s = Session::default();
        s.set(SESSION_KEY, &input(json!({ "dek": DEK }))).unwrap();
        s.block();
        s.clear();
        assert_eq!(s.set(SESSION_KEY, &input(json!({ "dek": DEK }))), Err(SessionError::Blocked));
        assert_eq!(s.set(SWEPT_KEY, &input(json!(true))), Err(SessionError::Blocked));
        assert!(!s.has_dek());
        assert_eq!(s.remove(SESSION_KEY), Ok(()), "removing is always allowed");
        s.unblock();
        s.set(SESSION_KEY, &input(json!({ "dek": DEK }))).unwrap();
        assert!(s.has_dek());
    }

    #[test]
    fn swept_flag() {
        let mut s = Session::default();
        assert_eq!(s.get(SWEPT_KEY), Ok(None));
        s.set(SWEPT_KEY, &input(json!(true))).unwrap();
        assert_eq!(out(&s, SWEPT_KEY), json!(true));
        s.clear();
        assert_eq!(s.get(SWEPT_KEY), Ok(None));
    }
}
