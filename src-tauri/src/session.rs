//! What the extension keeps in `chrome.storage.session` (`akari.session`,
//! `akari.swept`) and the "never lock" key (`akari.keep`). Memory only.
//!
//! The data key is held as 32 bytes in a zeroizing buffer and wiped on
//! removal, lock and exit. Phase 2 moves `akari.keep` to a DPAPI-protected
//! file (docs/ARCHITECTURE.md §6.7, §7.1).

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use zeroize::Zeroizing;

pub const SESSION_KEY: &str = "akari.session";
pub const SWEPT_KEY: &str = "akari.swept";

type Dek = Zeroizing<[u8; 32]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    InvalidKey,
    InvalidValue,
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

fn dek_value(dek: &Dek) -> Value {
    json!({ "dek": STANDARD.encode(dek.as_slice()) })
}

/// `{ dek: <base64 of 32 bytes> }` and nothing else.
fn dek_from_value(value: &Value) -> Result<Dek, SessionError> {
    let obj = value.as_object().ok_or(SessionError::InvalidValue)?;
    if obj.len() != 1 {
        return Err(SessionError::InvalidValue);
    }
    decode_dek(obj.get("dek").and_then(Value::as_str).ok_or(SessionError::InvalidValue)?)
}

#[derive(Default)]
pub struct Session {
    dek: Option<Dek>,
    swept: bool,
    /// Bumped whenever the data key is set or removed, so Rust can tell
    /// whether the page reacted to an auto-lock (docs/ARCHITECTURE.md §4.4).
    generation: u64,
}

impl Session {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn has_dek(&self) -> bool {
        self.dek.is_some()
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>, SessionError> {
        match key {
            SESSION_KEY => Ok(self.dek.as_ref().map(dek_value)),
            SWEPT_KEY => Ok(self.swept.then_some(Value::Bool(true))),
            _ => Err(SessionError::InvalidKey),
        }
    }

    pub fn set(&mut self, key: &str, value: &Value) -> Result<(), SessionError> {
        match key {
            SESSION_KEY => {
                self.dek = Some(dek_from_value(value)?);
                self.generation += 1;
                Ok(())
            }
            SWEPT_KEY if *value == Value::Bool(true) => {
                self.swept = true;
                Ok(())
            }
            SWEPT_KEY => Err(SessionError::InvalidValue),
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

/// The "never lock" key. Phase 1 keeps it in memory only, so it does not
/// survive a restart yet (phase 2 stores it with DPAPI).
#[derive(Default)]
pub struct Keep {
    dek: Option<Dek>,
}

impl Keep {
    pub fn get(&self) -> Option<Value> {
        self.dek.as_ref().map(dek_value)
    }

    pub fn set(&mut self, dek_b64: &str) -> Result<(), SessionError> {
        self.dek = Some(decode_dek(dek_b64)?);
        Ok(())
    }

    pub fn clear(&mut self) {
        self.dek = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEK: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    #[test]
    fn session_round_trip() {
        let mut s = Session::default();
        assert_eq!(s.get(SESSION_KEY), Ok(None));
        s.set(SESSION_KEY, &json!({ "dek": DEK })).unwrap();
        assert_eq!(s.get(SESSION_KEY), Ok(Some(json!({ "dek": DEK }))));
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
            json!("x"),
            json!({ "dek": "not base64!" }),
        ] {
            assert_eq!(s.set(SESSION_KEY, &bad), Err(SessionError::InvalidValue), "{bad}");
        }
        assert_eq!(s.set(SWEPT_KEY, &json!(false)), Err(SessionError::InvalidValue));
        assert_eq!(s.set("akari.vault", &json!({})), Err(SessionError::InvalidKey));
        assert_eq!(s.get("akari.keep"), Err(SessionError::InvalidKey));
        assert_eq!(s.remove("other"), Err(SessionError::InvalidKey));
    }

    #[test]
    fn generation_moves_with_the_data_key() {
        let mut s = Session::default();
        let g0 = s.generation();
        s.set(SWEPT_KEY, &json!(true)).unwrap();
        assert_eq!(s.generation(), g0, "the swept flag is not the data key");
        s.set(SESSION_KEY, &json!({ "dek": DEK })).unwrap();
        assert!(s.has_dek());
        let g1 = s.generation();
        assert!(g1 > g0);
        s.remove(SESSION_KEY).unwrap();
        assert!(!s.has_dek());
        assert!(s.generation() > g1);
    }

    #[test]
    fn swept_flag() {
        let mut s = Session::default();
        assert_eq!(s.get(SWEPT_KEY), Ok(None));
        s.set(SWEPT_KEY, &json!(true)).unwrap();
        assert_eq!(s.get(SWEPT_KEY), Ok(Some(json!(true))));
        s.clear();
        assert_eq!(s.get(SWEPT_KEY), Ok(None));
    }

    #[test]
    fn keep_round_trip() {
        let mut k = Keep::default();
        assert_eq!(k.get(), None);
        assert_eq!(k.set("short"), Err(SessionError::InvalidValue));
        k.set(DEK).unwrap();
        assert_eq!(k.get(), Some(json!({ "dek": DEK })));
        k.clear();
        assert_eq!(k.get(), None);
    }
}
