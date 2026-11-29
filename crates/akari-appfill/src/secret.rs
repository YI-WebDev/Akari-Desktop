//! A value that is going into another app's field (docs/APP-FILL.md §10.1).
//!
//! Wiped when dropped, hidden in `Debug`, and with no `Display`, `Clone` or
//! `Serialize`, so it cannot end up in a log line, an error or an IPC reply by
//! accident.

use zeroize::{Zeroize, Zeroizing};

pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Takes over the buffer of `value` (no copy is left behind).
    pub fn new(value: String) -> Self {
        Secret(Zeroizing::new(value))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The value itself. Only for the code that hands it to the target field
    /// or to the clipboard.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// UTF-16 copy for Windows APIs. Wiped when dropped.
    pub fn to_wide(&self) -> Zeroizing<Vec<u16>> {
        // One allocation, big enough from the start (UTF-16 never has more
        // units than UTF-8 has bytes). Collecting would grow the buffer and
        // free the smaller ones unwiped, each holding the start of the value.
        let mut wide = Zeroizing::new(Vec::with_capacity(self.0.len()));
        wide.extend(self.0.encode_utf16());
        wide
    }

    /// Compares with a UTF-16 string without stopping at the first
    /// difference, and without making a copy of the value.
    pub fn eq_wide(&self, other: &[u16]) -> bool {
        let mut mine = self.0.encode_utf16();
        let mut theirs = other.iter().copied();
        let mut diff = 0u16;
        let mut same_length = true;
        loop {
            match (mine.next(), theirs.next()) {
                (None, None) => break,
                (Some(a), Some(b)) => diff |= a ^ b,
                _ => same_length = false,
            }
        }
        same_length && diff == 0
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Secret::new(value)
    }
}

impl From<Zeroizing<String>> for Secret {
    fn from(value: Zeroizing<String>) -> Self {
        Secret(value)
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// What the vault hands over for one choice (`appfill/secret`, §9.7).
#[derive(Debug)]
pub enum SecretPayload {
    Login { username: Secret, password: Secret },
    Totp { code: Secret },
}

/// Wipes a UTF-16 buffer that held a value read back from a field.
pub(crate) fn wipe_wide(buf: &mut [u16]) {
    buf.zeroize();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_value() {
        let s = Secret::new("hunter2-test".into());
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        let p = SecretPayload::Login { username: Secret::new("alice-test".into()), password: s };
        let text = format!("{p:?}");
        assert!(!text.contains("hunter2-test") && !text.contains("alice-test"), "{text}");
    }

    #[test]
    fn eq_wide_compares_the_whole_value() {
        let s = Secret::new("abc".into());
        let w: Vec<u16> = "abc".encode_utf16().collect();
        assert!(s.eq_wide(&w));
        assert!(!s.eq_wide(&w[..2]));
        let longer: Vec<u16> = "abcd".encode_utf16().collect();
        assert!(!s.eq_wide(&longer));
        let other: Vec<u16> = "abd".encode_utf16().collect();
        assert!(!s.eq_wide(&other));
        assert!(Secret::new(String::new()).eq_wide(&[]));
    }

    #[test]
    fn the_wide_copy_is_built_in_one_buffer() {
        // A buffer that had to grow leaves its smaller, freed versions behind
        // with a prefix of the value in them; only the last one gets wiped.
        for text in ["correct-horse-test-0001", "p", "パスワード-test", "😀😀-test"] {
            let s = Secret::new(text.into());
            let wide = s.to_wide();
            assert_eq!(wide.capacity(), text.len(), "{text}: allocated once, at its largest possible size");
            assert_eq!(wide.as_slice(), text.encode_utf16().collect::<Vec<u16>>().as_slice());
        }
    }

    #[test]
    fn dropping_wipes_the_buffer() {
        // Zeroizing wipes on drop; check the wipe itself, on a buffer we own.
        let mut text = String::from("test-value-1234");
        let ptr = text.as_ptr();
        let len = text.len();
        text.zeroize();
        // SAFETY: the allocation is still owned by `text` (capacity is kept).
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        assert!(bytes.iter().all(|&b| b == 0));

        let mut wide: Vec<u16> = "xyz".encode_utf16().collect();
        wipe_wide(&mut wide);
        assert_eq!(wide, [0, 0, 0]);
    }
}
