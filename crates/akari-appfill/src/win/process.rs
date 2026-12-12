//! Process and token facts (docs/APP-FILL.md §4.1, §6.2). Only
//! `PROCESS_QUERY_LIMITED_INFORMATION` and `TOKEN_QUERY` are asked for, and
//! no privilege is enabled: a process of another account simply cannot be
//! opened, which stops the fill.

use super::{from_wide, wide, with_timeout};
use crate::ports::{ProcessError, ProcessInfo};
use crate::snapshot::{OwnFacts, ProcessFacts, ProcessIdentity, TokenFacts, VersionInfo};
use core::ffi::c_void;
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, FILETIME, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenElevation, TokenIntegrityLevel,
    TokenUIAccess, TokenUser, PSID, TOKEN_ELEVATION, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// Reading the version resource touches the disk (possibly a network share).
const FACTS_TIMEOUT: Duration = Duration::from_secs(2);

pub struct WinProcess;

/// Closes the handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess/OpenProcessToken and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32) -> Option<Owned> {
    // SAFETY: plain call; the handle is owned by the returned guard.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Owned)
}

/// Variable-size token information in a buffer aligned for the structures.
fn token_info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut needed = 0u32;
    // SAFETY: a size query; it fails with "buffer too small" and sets `needed`.
    unsafe {
        let _ = GetTokenInformation(token, class, None, 0, &mut needed);
    }
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer is at least `needed` bytes long.
    unsafe { GetTokenInformation(token, class, Some(buf.as_mut_ptr() as *mut c_void), needed, &mut needed) }.ok()?;
    Some(buf)
}

fn token_u32(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<u32> {
    let mut value = 0u32;
    let mut len = 0u32;
    // SAFETY: `value` is exactly the 4 bytes these classes return.
    unsafe { GetTokenInformation(token, class, Some(&mut value as *mut u32 as *mut c_void), 4, &mut len) }.ok()?;
    Some(value)
}

fn sid_string(sid: PSID) -> Option<String> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` points into a live token buffer; `text` is freed below.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let s = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0 as *mut c_void)));
        s
    }
}

fn token_facts(process: HANDLE) -> Option<TokenFacts> {
    let mut token = HANDLE::default();
    // SAFETY: `token` receives a handle that the guard closes.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Owned(token);

    let label = token_info(token.0, TokenIntegrityLevel)?;
    // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL whose SID has at least
    // one sub-authority (the integrity RID is the last one).
    let integrity_rid = unsafe {
        let sid = (*(label.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        *GetSidSubAuthority(sid, u32::from(count) - 1)
    };

    const _: () = assert!(std::mem::size_of::<TOKEN_ELEVATION>() == 4);
    let elevated = token_u32(token.0, TokenElevation)? != 0;
    let ui_access = token_u32(token.0, TokenUIAccess)? != 0;

    let user = token_info(token.0, TokenUser)?;
    // SAFETY: the buffer holds a TOKEN_USER with a valid SID pointer into itself.
    let user_sid = sid_string(unsafe { (*(user.as_ptr() as *const TOKEN_USER)).User.Sid })?;

    Some(TokenFacts { integrity_rid, elevated, ui_access, user_sid })
}

fn image_path(process: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: `len` is the buffer length in characters and is updated to the path length.
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    (!path.is_empty()).then_some(path)
}

fn created(process: HANDLE) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [creation, exit, kernel, user] = &mut times;
    // SAFETY: four valid FILETIME out-pointers.
    unsafe { GetProcessTimes(process, creation, exit, kernel, user) }.ok()?;
    Some((u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
}

/// OriginalFilename, FileDescription and ProductName from the version
/// resource. A file without one simply has none.
fn version_info(path: &str) -> VersionInfo {
    let wpath = wide(path);
    let file = PCWSTR(wpath.as_ptr());
    // SAFETY: `wpath` is NUL-terminated and outlives the calls.
    let size = unsafe { GetFileVersionInfoSizeW(file, None) };
    if size == 0 {
        return VersionInfo::default();
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: `data` is `size` bytes long.
    if unsafe { GetFileVersionInfoW(file, None, size, data.as_mut_ptr() as *mut c_void) }.is_err() {
        return VersionInfo::default();
    }

    let query = |sub_block: &str| -> Option<(*const u16, usize)> {
        let sub = wide(sub_block);
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: `data` is a complete version block; the result points into it.
        let ok = unsafe { VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(sub.as_ptr()), &mut ptr, &mut len) };
        (ok.as_bool() && !ptr.is_null() && len > 0).then_some((ptr as *const u16, len as usize))
    };

    // The language/code page the file declares, then the common ones.
    let mut tables: Vec<(u16, u16)> = Vec::new();
    if let Some((ptr, bytes)) = query("\\VarFileInfo\\Translation") {
        if bytes >= 4 {
            // SAFETY: at least two u16 values are there; the block is not necessarily aligned.
            unsafe { tables.push((ptr.read_unaligned(), ptr.add(1).read_unaligned())) };
        }
    }
    tables.extend([(0x0409, 1200), (0x0409, 1252), (0, 1200)]);

    let string = |name: &str| -> Option<String> {
        tables.iter().find_map(|(lang, codepage)| {
            let (ptr, chars) = query(&format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\{name}"))?;
            // SAFETY: `chars` UTF-16 units inside the version block.
            let units: Vec<u16> = (0..chars).map(|i| unsafe { ptr.add(i).read_unaligned() }).collect();
            let text = from_wide(&units).trim().to_string();
            (!text.is_empty()).then_some(text)
        })
    };

    VersionInfo {
        original_filename: string("OriginalFilename"),
        description: string("FileDescription"),
        product: string("ProductName"),
    }
}

fn facts_blocking(pid: u32) -> Result<ProcessFacts, ProcessError> {
    let process = open(pid).ok_or(ProcessError::Open)?;
    let token = token_facts(process.0).ok_or(ProcessError::Token)?;
    let (Some(exe_path), Some(created)) = (image_path(process.0), created(process.0)) else {
        return Err(ProcessError::Image { token });
    };
    let version = version_info(&exe_path);
    Ok(ProcessFacts { pid, created, token, exe_path, version })
}

impl ProcessInfo for WinProcess {
    fn own(&self) -> Result<OwnFacts, ProcessError> {
        // SAFETY: the pseudo-handle of the current process needs no closing.
        let (process, pid) = unsafe { (GetCurrentProcess(), GetCurrentProcessId()) };
        let token = token_facts(process).ok_or(ProcessError::Token)?;
        let session_id = self.session_of(pid).ok_or(ProcessError::Token)?;
        Ok(OwnFacts { pid, session_id, token })
    }

    fn session_of(&self, pid: u32) -> Option<u32> {
        let mut session = 0u32;
        // SAFETY: valid out-pointer.
        unsafe { ProcessIdToSessionId(pid, &mut session) }.ok()?;
        Some(session)
    }

    fn facts(&self, pid: u32) -> Result<ProcessFacts, ProcessError> {
        with_timeout(FACTS_TIMEOUT, move || facts_blocking(pid)).unwrap_or(Err(ProcessError::Timeout))
    }

    fn identity(&self, pid: u32) -> Option<ProcessIdentity> {
        let process = open(pid)?;
        Some(ProcessIdentity { created: created(process.0)?, exe_path: image_path(process.0)? })
    }
}
