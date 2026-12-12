//! `keep.bin`: the "never lock" data key, wrapped with DPAPI for the current
//! Windows user (docs/ARCHITECTURE.md §6.7).
//!
//! Plain layout before wrapping (68 bytes): `AKK1` + the 32-byte key + the
//! SHA-256 of those 36 bytes. DPAPI does not always fail on tampered input
//! (it may "succeed" with garbage), so the length, mark and hash are checked
//! here too. Anything that does not open is treated as a lost key: the file is
//! removed and the vault stays locked until the master password is entered.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::file::write_atomic;
use crate::StoreError;

pub const KEEP_FILE_NAME: &str = "keep.bin";
const MAX_FILE_BYTES: u64 = 4 * 1024;
const MARK: &[u8; 4] = b"AKK1";
const PLAIN_LEN: usize = 4 + 32 + 32;
/// Fixed extra entropy. It only makes a casual `CryptUnprotectData` by another
/// program of the same user slightly harder; it is not a secret.
const ENTROPY: &[u8] = b"akari-desktop/keep/v1";

pub type Dek = Zeroizing<[u8; 32]>;

fn seal_plain(dek: &[u8; 32]) -> Zeroizing<Vec<u8>> {
    let mut plain = Zeroizing::new(Vec::with_capacity(PLAIN_LEN));
    plain.extend_from_slice(MARK);
    plain.extend_from_slice(dek);
    let hash = Sha256::digest(&plain[..]);
    plain.extend_from_slice(&hash);
    plain
}

fn open_plain(plain: &[u8]) -> Option<Dek> {
    if plain.len() != PLAIN_LEN || &plain[..4] != MARK {
        return None;
    }
    let hash = Sha256::digest(&plain[..36]);
    // Not secret-dependent timing: the hash covers data we just decrypted ourselves.
    if hash.as_slice() != &plain[36..] {
        return None;
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&plain[4..36]);
    Some(dek)
}

#[cfg(windows)]
mod dpapi {
    use std::io;
    use windows::core::w;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use zeroize::{Zeroize, Zeroizing};

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    /// `CryptProtectData` for the current user (no `CRYPTPROTECT_LOCAL_MACHINE`),
    /// no UI and no prompt struct.
    pub fn protect(plain: &[u8], entropy: &[u8]) -> io::Result<Vec<u8>> {
        let input = blob(plain);
        let extra = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: the input blobs point at live slices for the duration of the
        // call; the output is copied and then released with LocalFree.
        unsafe {
            CryptProtectData(&input, w!("Akari"), Some(&extra), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| io::Error::other(e.message()))?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            Ok(bytes)
        }
    }

    /// `CryptUnprotectData` with the same entropy. The plain output is wiped
    /// before it is released.
    pub fn unprotect(sealed: &[u8], entropy: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        let input = blob(sealed);
        let extra = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as above; the output buffer is zeroed before LocalFree.
        unsafe {
            CryptUnprotectData(&input, None, Some(&extra), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
            let raw = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let plain = Zeroizing::new(raw.to_vec());
            raw.zeroize();
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            Some(plain)
        }
    }
}

#[cfg(not(windows))]
mod dpapi {
    use std::io;
    use zeroize::Zeroizing;

    pub fn protect(_plain: &[u8], _entropy: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "DPAPI is Windows only"))
    }

    pub fn unprotect(_sealed: &[u8], _entropy: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        None
    }
}

/// The keep file in the data folder.
/// How often a lock tries to delete `keep.bin` before giving up, and the wait before each retry (times the
/// attempt). Windows can refuse a delete for a moment while another process (an antivirus scan, an indexer)
/// has the file open.
const REMOVE_ATTEMPTS: u32 = 3;
const REMOVE_RETRY_DELAY: Duration = Duration::from_millis(50);

pub struct KeepFile {
    path: PathBuf,
    entropy: &'static [u8],
    /// Set when `keep.bin` could not be deleted: the file is still on disk but must not open the vault
    /// any more in this run (SECURITY-INVARIANTS.md S-5). Cleared once the file is gone or written anew.
    revoked: AtomicBool,
    /// `fs::remove_file`; a test puts a failing one here.
    remove_file: fn(&Path) -> io::Result<()>,
}

impl KeepFile {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            path: dir.as_ref().join(KEEP_FILE_NAME),
            entropy: ENTROPY,
            revoked: AtomicBool::new(false),
            remove_file: |p| fs::remove_file(p),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The kept key, or `None` if there is none or it cannot be opened (other
    /// PC, other user, damaged file). A file that cannot be opened is removed.
    /// A `keep.bin` that opens the vault: on disk and not revoked by a lock that could not delete it.
    pub fn is_present(&self) -> bool {
        !self.revoked.load(Ordering::SeqCst) && self.path.is_file()
    }

    /// A lock could not delete `keep.bin`, and it is revoked for this run.
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }

    pub fn get(&self) -> Result<Option<Dek>, StoreError> {
        if self.is_revoked() {
            // Try again to delete it; either way it does not open the vault.
            let _ = self.remove();
            return Ok(None);
        }
        let meta = match fs::metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StoreError::Io),
        };
        let opened = if meta.is_file() && meta.len() <= MAX_FILE_BYTES {
            let sealed = fs::read(&self.path).map_err(|_| StoreError::Io)?;
            dpapi::unprotect(&sealed, self.entropy).and_then(|plain| open_plain(&plain))
        } else {
            None
        };
        if opened.is_none() {
            self.remove()?;
        }
        Ok(opened)
    }

    pub fn set(&self, dek: &[u8; 32]) -> Result<(), StoreError> {
        let sealed = dpapi::protect(&seal_plain(dek), self.entropy).map_err(|_| StoreError::Io)?;
        write_atomic(&self.path, &sealed).map_err(|_| StoreError::Io)?;
        self.revoked.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Deletes `keep.bin`, retrying a refused delete a few times. If it still cannot be deleted the file is
    /// revoked (see [`Self::is_present`]) and the error is returned, so the caller can say so.
    pub fn remove(&self) -> Result<(), StoreError> {
        for attempt in 1..=REMOVE_ATTEMPTS {
            match (self.remove_file)(&self.path) {
                Ok(()) => return self.gone(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return self.gone(),
                // A folder in the way is not a key; leave it to the user.
                Err(_) if self.path.is_dir() => return self.gone(),
                Err(_) if attempt < REMOVE_ATTEMPTS => thread::sleep(REMOVE_RETRY_DELAY * attempt),
                Err(_) => {}
            }
        }
        self.revoked.store(true, Ordering::SeqCst);
        Err(StoreError::Io)
    }

    fn gone(&self) -> Result<(), StoreError> {
        self.revoked.store(false, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::tests::TempDir;

    const DEK: [u8; 32] = [7u8; 32];

    #[test]
    fn plain_layout_checks_length_mark_and_hash() {
        let plain = seal_plain(&DEK);
        assert_eq!(plain.len(), 68);
        assert_eq!(open_plain(&plain).as_deref(), Some(&DEK));
        let mut bad = plain.to_vec();
        bad[10] ^= 1;
        assert!(open_plain(&bad).is_none(), "hash mismatch");
        let mut bad = plain.to_vec();
        bad[0] = b'X';
        assert!(open_plain(&bad).is_none(), "wrong mark");
        assert!(open_plain(&plain[..67]).is_none(), "short");
    }

    use std::sync::atomic::AtomicU32;

    fn with_remover(dir: &Path, remove_file: fn(&Path) -> io::Result<()>) -> KeepFile {
        KeepFile { remove_file, ..KeepFile::new(dir) }
    }

    fn denied() -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, "injected: the file is in use")
    }

    #[test]
    fn a_keep_file_that_cannot_be_deleted_is_revoked_and_never_opens() {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        let dir = TempDir::new("keepstuck");
        let keep = with_remover(&dir.0, |_| {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Err(denied())
        });
        fs::write(keep.path(), b"sealed key stand-in").unwrap();
        assert!(keep.is_present());

        assert_eq!(keep.remove(), Err(StoreError::Io), "the failure is reported, not swallowed");
        assert_eq!(CALLS.load(Ordering::SeqCst), REMOVE_ATTEMPTS, "retried before giving up");
        assert!(keep.path().is_file(), "still on disk");
        assert!(keep.is_revoked());
        assert!(!keep.is_present(), "but no longer counts as a kept key");
        assert_eq!(keep.get(), Ok(None), "and does not open the vault");
        assert!(CALLS.load(Ordering::SeqCst) > REMOVE_ATTEMPTS, "get() tried to delete it again");
    }

    #[test]
    fn a_delete_refused_once_is_retried_and_succeeds() {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        let dir = TempDir::new("keepbusy");
        let keep = with_remover(&dir.0, |p| {
            if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(denied())
            } else {
                fs::remove_file(p)
            }
        });
        fs::write(keep.path(), b"sealed key stand-in").unwrap();
        assert_eq!(keep.remove(), Ok(()));
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        assert!(!keep.path().exists());
        assert!(!keep.is_revoked());
    }

    #[test]
    fn a_revoked_keep_file_deleted_later_clears_the_revocation() {
        static FAIL: AtomicBool = AtomicBool::new(true);
        let dir = TempDir::new("keeplater");
        let keep =
            with_remover(&dir.0, |p| if FAIL.load(Ordering::SeqCst) { Err(denied()) } else { fs::remove_file(p) });
        fs::write(keep.path(), b"sealed key stand-in").unwrap();
        assert!(keep.remove().is_err());
        FAIL.store(false, Ordering::SeqCst);
        assert_eq!(keep.get(), Ok(None));
        assert!(!keep.path().exists());
        assert!(!keep.is_revoked());
    }

    #[test]
    fn removing_a_missing_keep_file_is_fine() {
        let dir = TempDir::new("keepnone");
        let keep = KeepFile::new(&dir.0);
        assert_eq!(keep.remove(), Ok(()));
        assert!(!keep.is_present());
    }

    #[cfg(windows)]
    #[test]
    fn writing_a_new_key_after_a_failed_delete_lifts_the_revocation() {
        let dir = TempDir::new("keepreset");
        let keep = with_remover(&dir.0, |_| Err(denied()));
        keep.set(&DEK).unwrap();
        assert!(keep.remove().is_err());
        assert!(!keep.is_present());
        keep.set(&DEK).unwrap();
        assert!(keep.is_present(), "the user chose never-lock again");
        assert_eq!(keep.get().unwrap().as_deref(), Some(&DEK));
    }

    #[cfg(windows)]
    #[test]
    fn round_trip_through_dpapi() {
        let dir = TempDir::new("keep");
        let keep = KeepFile::new(&dir.0);
        assert_eq!(keep.get(), Ok(None));
        keep.set(&DEK).unwrap();
        let sealed = fs::read(keep.path()).unwrap();
        assert!(!sealed.windows(32).any(|w| w == DEK), "the key is not stored in the clear");
        assert_eq!(keep.get().unwrap().as_deref(), Some(&DEK));
        keep.remove().unwrap();
        assert_eq!(keep.get(), Ok(None));
    }

    #[cfg(windows)]
    #[test]
    fn anything_that_does_not_open_is_lost_and_removed() {
        let dir = TempDir::new("keepbad");
        let keep = KeepFile::new(&dir.0);
        let other = KeepFile { path: keep.path.clone(), entropy: b"another app", ..KeepFile::new(&dir.0) };

        // Other entropy.
        other.set(&DEK).unwrap();
        assert_eq!(keep.get(), Ok(None));
        assert!(!keep.path().exists(), "removed");

        // Damaged blob.
        keep.set(&DEK).unwrap();
        let mut sealed = fs::read(keep.path()).unwrap();
        let mid = sealed.len() / 2;
        sealed[mid] ^= 0x55;
        fs::write(keep.path(), &sealed).unwrap();
        assert_eq!(keep.get(), Ok(None));
        assert!(!keep.path().exists());

        // Short and empty blobs, and a wrapped value with the wrong layout.
        for bytes in [&b""[..], &b"\x01\x00\x00\x00"[..]] {
            fs::write(keep.path(), bytes).unwrap();
            assert_eq!(keep.get(), Ok(None));
            assert!(!keep.path().exists());
        }
        let wrong = dpapi::protect(b"AKK1 but not the right layout", ENTROPY).unwrap();
        fs::write(keep.path(), wrong).unwrap();
        assert_eq!(keep.get(), Ok(None));

        // Too large.
        fs::write(keep.path(), vec![0u8; 5000]).unwrap();
        assert_eq!(keep.get(), Ok(None));
        assert!(!keep.path().exists());
    }
}
