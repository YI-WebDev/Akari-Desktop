//! Who signed the target's executable (docs/APP-FILL.md §7).
//!
//! `WinVerifyTrust` on the file on disk: the embedded signature first, then
//! the system catalogs (most of Windows' own programs are catalog-signed).
//! Revocation is not checked and URL retrieval is limited to the local
//! cache, so the check does not go to the network (§7.2). The price: a
//! revoked certificate still counts as valid.

use super::{from_wide, wide, with_timeout};
use crate::ports::SignerCheck;
use crate::signer::SignatureResult;
use core::ffi::c_void;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, HANDLE, HWND, INVALID_HANDLE_VALUE, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
    TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows::Win32::Security::Cryptography::Catalog::{
    CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2, CryptCATAdminEnumCatalogFromHash,
    CryptCATAdminReleaseCatalogContext, CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, CATALOG_INFO,
};
use windows::Win32::Security::Cryptography::{
    CertGetNameStringW, BCRYPT_SHA1_ALGORITHM, BCRYPT_SHA256_ALGORITHM, CERT_NAME_SIMPLE_DISPLAY_TYPE,
};
use windows::Win32::Security::WinTrust::{
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
    WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_DATA_PROVIDER_FLAGS, WINTRUST_DATA_UNION_CHOICE,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, SetFilePointerEx, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_NORMAL,
    FILE_BEGIN, FILE_SHARE_DELETE, FILE_SHARE_READ, OPEN_EXISTING,
};

/// §7.3: after three seconds the answer is `Unknown`.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(3);

/// Identifies the file content that was verified: volume, file id, size and
/// last write time (§7.1 step 2).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FileKey {
    volume: u32,
    index: u64,
    size: u64,
    written: u64,
}

type Cache = Arc<Mutex<HashMap<FileKey, SignatureResult>>>;

pub struct WinSigner {
    cache: Cache,
}

impl WinSigner {
    pub fn new() -> Self {
        WinSigner { cache: Arc::default() }
    }
}

impl Default for WinSigner {
    fn default() -> Self {
        Self::new()
    }
}

impl SignerCheck for WinSigner {
    fn verify(&self, exe_path: &str) -> SignatureResult {
        let cache = self.cache.clone();
        let path = exe_path.to_string();
        with_timeout(VERIFY_TIMEOUT, move || verify_blocking(&cache, &path)).unwrap_or(SignatureResult::Unknown)
    }
}

struct File(HANDLE);

impl Drop for File {
    fn drop(&mut self) {
        // SAFETY: opened by CreateFileW, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn file_key(file: HANDLE) -> Option<FileKey> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: valid out-pointer.
    unsafe { GetFileInformationByHandle(file, &mut info) }.ok()?;
    let join = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
    Some(FileKey {
        volume: info.dwVolumeSerialNumber,
        index: join(info.nFileIndexHigh, info.nFileIndexLow),
        size: join(info.nFileSizeHigh, info.nFileSizeLow),
        written: join(info.ftLastWriteTime.dwHighDateTime, info.ftLastWriteTime.dwLowDateTime),
    })
}

fn verify_blocking(cache: &Cache, path: &str) -> SignatureResult {
    let wpath = wide(path);
    // The file is opened once and every step uses this handle, so it cannot
    // be swapped for another file between the steps (§7.1 step 1).
    // SAFETY: `wpath` is NUL-terminated; the handle is owned by the guard.
    let opened = unsafe {
        CreateFileW(
            PCWSTR(wpath.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(handle) = opened else { return SignatureResult::Unknown };
    let file = File(handle);

    let key = file_key(file.0);
    if let Some(hit) = key.and_then(|k| cache.lock().ok()?.get(&k).cloned()) {
        return hit;
    }

    let result = match verify_embedded(file.0, &wpath) {
        Embedded::Signed(result) => result,
        Embedded::NoSignature => verify_catalog(file.0, &wpath),
    };
    // `Unknown` is not remembered: the next shortcut tries again.
    if let (Some(key), false) = (key, result == SignatureResult::Unknown) {
        if let Ok(mut cache) = cache.lock() {
            cache.insert(key, result.clone());
        }
    }
    result
}

fn trust_data(choice: WINTRUST_DATA_UNION_CHOICE, subject: WINTRUST_DATA_0) -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: choice,
        Anonymous: subject,
        // The two flags that keep the check off the network (§7.2).
        dwProvFlags: WINTRUST_DATA_PROVIDER_FLAGS(WTD_CACHE_ONLY_URL_RETRIEVAL.0 | WTD_REVOCATION_CHECK_NONE.0),
        ..Default::default()
    }
}

/// Verifies, takes the signer's name on success, and always closes the state.
fn run(data: &mut WINTRUST_DATA) -> (i32, Option<String>) {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // "No interactive user": no UI can ever be shown.
    let no_window = HWND(INVALID_HANDLE_VALUE.0);
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    // SAFETY: `data` and what it points to outlive both calls; the state
    // opened by VERIFY is released by CLOSE whatever the result.
    unsafe {
        let status = WinVerifyTrust(no_window, &mut action, data as *mut WINTRUST_DATA as *mut c_void);
        let name = if status == 0 { signer_name(data.hWVTStateData) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(no_window, &mut action, data as *mut WINTRUST_DATA as *mut c_void);
        (status, name)
    }
}

/// The simple display name of the signing certificate (§7.4).
///
/// # Safety
/// `state` must be the live state handle of a successful verification.
unsafe fn signer_name(state: HANDLE) -> Option<String> {
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() || (*signer).csCertChain == 0 || (*signer).pasCertChain.is_null() {
            return None;
        }
        // The first certificate of the chain is the signer's own.
        let cert = (*(*signer).pasCertChain).pCert;
        if cert.is_null() {
            return None;
        }
        let len = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None);
        if len <= 1 {
            return None;
        }
        let mut name = vec![0u16; len as usize];
        CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut name));
        let name = from_wide(&name);
        (!name.trim().is_empty()).then_some(name)
    }
}

enum Embedded {
    Signed(SignatureResult),
    NoSignature,
}

fn verdict(status: i32, name: Option<String>) -> SignatureResult {
    match (status, name) {
        (0, Some(name)) => SignatureResult::ok(&name),
        // Verified, but the name could not be read: not usable as a signer.
        (0, None) => SignatureResult::Unknown,
        _ => SignatureResult::Invalid,
    }
}

fn verify_embedded(file: HANDLE, wpath: &[u16]) -> Embedded {
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wpath.as_ptr()),
        hFile: file,
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = trust_data(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut info });
    let (status, name) = run(&mut data);
    let unsigned = [TRUST_E_NOSIGNATURE.0, TRUST_E_SUBJECT_FORM_UNKNOWN.0, TRUST_E_PROVIDER_UNKNOWN.0];
    if unsigned.contains(&status) {
        Embedded::NoSignature
    } else {
        Embedded::Signed(verdict(status, name))
    }
}

/// Looks the file's hash up in the system catalogs: SHA-256 first, then
/// SHA-1 for catalogs that only carry the older hash.
fn verify_catalog(file: HANDLE, wpath: &[u16]) -> SignatureResult {
    for algorithm in [BCRYPT_SHA256_ALGORITHM, BCRYPT_SHA1_ALGORITHM] {
        let mut admin = 0isize;
        // SAFETY: `admin` receives a context that is released below.
        if unsafe { CryptCATAdminAcquireContext2(&mut admin, None, algorithm, None, None) }.is_err() {
            continue;
        }
        let found = catalog_member(admin, file, wpath);
        // SAFETY: releases the context acquired above.
        unsafe {
            let _ = CryptCATAdminReleaseContext(admin, 0);
        }
        if let Some(result) = found {
            return result;
        }
    }
    SignatureResult::None
}

/// `None`: no catalog lists this file for this hash algorithm.
fn catalog_member(admin: isize, file: HANDLE, wpath: &[u16]) -> Option<SignatureResult> {
    // SAFETY: buffers are sized from the lengths the functions report; the
    // catalog context is released before returning.
    unsafe {
        // The embedded check read from the same handle.
        SetFilePointerEx(file, 0, None, FILE_BEGIN).ok()?;
        let mut len = 0u32;
        let _ = CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut len, None, None);
        if len == 0 {
            return None;
        }
        let mut hash = vec![0u8; len as usize];
        CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut len, Some(hash.as_mut_ptr()), None).ok()?;
        hash.truncate(len as usize);

        let catalog = CryptCATAdminEnumCatalogFromHash(admin, &hash, None, None);
        if catalog == 0 {
            return None;
        }
        let mut catalog_info =
            CATALOG_INFO { cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32, ..Default::default() };
        let result = if CryptCATCatalogInfoFromContext(catalog, &mut catalog_info, 0).is_ok() {
            // The member tag is the hash in upper-case hex.
            let tag = wide(&hash.iter().map(|b| format!("{b:02X}")).collect::<String>());
            let mut info = WINTRUST_CATALOG_INFO {
                cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
                pcwszCatalogFilePath: PCWSTR(catalog_info.wszCatalogFile.as_ptr()),
                pcwszMemberTag: PCWSTR(tag.as_ptr()),
                pcwszMemberFilePath: PCWSTR(wpath.as_ptr()),
                hMemberFile: file,
                pbCalculatedFileHash: hash.as_mut_ptr(),
                cbCalculatedFileHash: hash.len() as u32,
                hCatAdmin: admin,
                ..Default::default()
            };
            let mut data = trust_data(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut info });
            let (status, name) = run(&mut data);
            verdict(status, name)
        } else {
            SignatureResult::Unknown
        };
        let _ = CryptCATAdminReleaseCatalogContext(admin, catalog, 0);
        Some(result)
    }
}
