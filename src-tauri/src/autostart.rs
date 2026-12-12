//! Start at sign-in (docs/ARCHITECTURE.md §8.6). No plugin: one value under
//! `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! - Value name `Akari`, data `"<full path of the exe>" --minimized`.
//! - The registry is the only place the state lives (nothing in desktop.json):
//!   "on" means the value exists and points at this exe.
//! - `StartupApproved\Run` is where Windows records that the user switched an
//!   entry off in Settings or Task Manager. It is never written here. If it
//!   can be read and says "off", that is reported so the page can say so; the
//!   user's choice in Windows is not overridden.

use serde::Serialize;

use crate::testenv;

pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const APPROVED_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
pub const VALUE_NAME: &str = "Akari";
pub const MINIMIZED_ARG: &str = "--minimized";
/// The longest command line Windows accepts in a `Run` value.
const MAX_COMMAND_CHARS: usize = 260;

/// The data of the `Run` value for `exe`. `None` if the path cannot be
/// written safely (a quote in it) or the line would be too long.
pub fn command_line(exe: &str) -> Option<String> {
    if exe.is_empty() || exe.contains('"') || exe.chars().any(char::is_control) {
        return None;
    }
    let line = format!("\"{exe}\" {MINIMIZED_ARG}");
    (line.encode_utf16().count() <= MAX_COMMAND_CHARS).then_some(line)
}

/// The program a `Run` command line starts: the quoted first part, or the
/// text up to the first space when it is not quoted.
pub fn program_of(command: &str) -> Option<&str> {
    let command = command.trim_start();
    let program = match command.strip_prefix('"') {
        Some(rest) => &rest[..rest.find('"')?],
        None => command.split(' ').next()?,
    };
    (!program.is_empty()).then_some(program)
}

/// True if `command` starts `exe`. Windows paths compare without case.
pub fn points_at(command: &str, exe: &str) -> bool {
    program_of(command).is_some_and(|p| p.to_lowercase() == exe.to_lowercase())
}

/// How Windows marks an entry in `StartupApproved\Run`: binary data whose
/// first byte is even (2, 6) for "on" and odd (3, 7) for "off". The format is
/// not documented by Microsoft; anything that does not look like it counts
/// as "on".
pub fn approved_says_off(data: &[u8]) -> bool {
    data.len() >= 4 && data[0] & 1 == 1
}

/// What `autostart_get` and `autostart_set` return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The `Run` value exists and points at this exe.
    pub enabled: bool,
    /// On here, but switched off in Windows' own settings.
    pub disabled_by_windows: bool,
}

pub fn status_of(run_value: Option<&str>, approved: Option<&[u8]>, exe: &str) -> Status {
    let enabled = run_value.is_some_and(|v| points_at(v, exe));
    Status { enabled, disabled_by_windows: enabled && approved.is_some_and(approved_says_off) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartError {
    /// The path of the exe cannot be written as a `Run` command line.
    Path,
    Registry,
}

/// The two keys to use: the real ones, or a test's replacement (debug builds only).
pub fn keys() -> (String, String) {
    match testenv::run_key() {
        Some(key) => (key.clone(), format!("{key}-Approved")),
        None => (RUN_KEY.to_owned(), APPROVED_KEY.to_owned()),
    }
}

fn current_exe() -> Result<String, AutostartError> {
    let path = std::env::current_exe().map_err(|_| AutostartError::Path)?;
    path.to_str().map(str::to_owned).ok_or(AutostartError::Path)
}

pub fn status() -> Result<Status, AutostartError> {
    let (run, approved) = keys();
    status_in(&run, &approved, &current_exe()?)
}

pub fn set(enabled: bool) -> Result<Status, AutostartError> {
    let (run, approved) = keys();
    set_in(&run, &approved, &current_exe()?, enabled)
}

fn status_in(run_key: &str, approved_key: &str, exe: &str) -> Result<Status, AutostartError> {
    let run_value = registry::read_string(run_key, VALUE_NAME)?;
    // Not being able to read Windows' own record is not an error.
    let approved = registry::read_bytes(approved_key, VALUE_NAME).unwrap_or(None);
    Ok(status_of(run_value.as_deref(), approved.as_deref(), exe))
}

fn set_in(run_key: &str, approved_key: &str, exe: &str, enabled: bool) -> Result<Status, AutostartError> {
    if enabled {
        let line = command_line(exe).ok_or(AutostartError::Path)?;
        registry::write_string(run_key, VALUE_NAME, &line)?;
    } else {
        registry::delete_value(run_key, VALUE_NAME)?;
    }
    status_in(run_key, approved_key, exe)
}

#[cfg(windows)]
mod registry {
    use super::AutostartError;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS,
        REG_SZ, REG_VALUE_TYPE,
    };

    /// Largest value read (a `Run` line is at most 260 characters).
    const MAX_VALUE_BYTES: u32 = 4096;

    /// An open key under HKEY_CURRENT_USER, closed on drop.
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the key was opened by us.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    /// Opens `path`; `None` if the key does not exist.
    fn open(path: &str, access: REG_SAM_FLAGS) -> Result<Option<Key>, AutostartError> {
        let mut key = HKEY::default();
        // SAFETY: a NUL-terminated path and an out pointer that lives across the call.
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, access, &mut key) };
        match rc {
            ERROR_SUCCESS => Ok(Some(Key(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            _ => Err(AutostartError::Registry),
        }
    }

    fn read(path: &str, name: &str) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, AutostartError> {
        let Some(key) = open(path, KEY_QUERY_VALUE)? else { return Ok(None) };
        let name = HSTRING::from(name);
        let mut kind = REG_VALUE_TYPE::default();
        let mut buf = vec![0u8; MAX_VALUE_BYTES as usize];
        let mut len = MAX_VALUE_BYTES;
        // SAFETY: `buf` is `len` bytes long; the other pointers live across the call.
        let rc =
            unsafe { RegQueryValueExW(key.0, &name, None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut len)) };
        match rc {
            ERROR_SUCCESS => {
                buf.truncate(len as usize);
                Ok(Some((kind, buf)))
            }
            ERROR_FILE_NOT_FOUND => Ok(None),
            _ => Err(AutostartError::Registry),
        }
    }

    /// A string value. A value of another type reads as "not there".
    pub fn read_string(path: &str, name: &str) -> Result<Option<String>, AutostartError> {
        Ok(read(path, name)?.and_then(|(kind, bytes)| {
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                return None;
            }
            let wide: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
            let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
            Some(String::from_utf16_lossy(&wide[..end]))
        }))
    }

    pub fn read_bytes(path: &str, name: &str) -> Result<Option<Vec<u8>>, AutostartError> {
        Ok(read(path, name)?.map(|(_, bytes)| bytes))
    }

    pub fn write_string(path: &str, name: &str, value: &str) -> Result<(), AutostartError> {
        let mut key = HKEY::default();
        // SAFETY: NUL-terminated strings and an out pointer that lives across the call.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(AutostartError::Registry);
        }
        let key = Key(key);
        let data: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
        // SAFETY: `data` is a NUL-terminated UTF-16 string of the length passed.
        let rc = unsafe { RegSetValueExW(key.0, &HSTRING::from(name), None, REG_SZ, Some(&data)) };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(AutostartError::Registry)
        }
    }

    /// Removes the value. A value or key that is not there is not an error.
    pub fn delete_value(path: &str, name: &str) -> Result<(), AutostartError> {
        let Some(key) = open(path, KEY_SET_VALUE)? else { return Ok(()) };
        // SAFETY: an open key and a NUL-terminated name.
        match unsafe { RegDeleteValueW(key.0, &HSTRING::from(name)) } {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            _ => Err(AutostartError::Registry),
        }
    }

    /// Tests only: writes binary data, and removes a whole test key.
    #[cfg(test)]
    pub fn write_bytes(path: &str, name: &str, data: &[u8]) {
        use windows::Win32::System::Registry::REG_BINARY;
        let mut key = HKEY::default();
        // SAFETY: as in write_string.
        unsafe {
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(path),
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            );
            assert_eq!(rc, ERROR_SUCCESS);
            let key = Key(key);
            assert_eq!(RegSetValueExW(key.0, &HSTRING::from(name), None, REG_BINARY, Some(data)), ERROR_SUCCESS);
        }
    }

    /// Removes a test key with everything in it, then its parent if that is
    /// empty now (`RegDeleteKeyW` refuses a key that still has subkeys).
    #[cfg(test)]
    pub fn delete_tree(path: &str) {
        use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};
        // SAFETY: NUL-terminated paths under HKEY_CURRENT_USER.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(path));
            if let Some((parent, _)) = path.rsplit_once('\\') {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(parent));
            }
        }
    }
}

#[cfg(not(windows))]
mod registry {
    use super::AutostartError;

    pub fn read_string(_path: &str, _name: &str) -> Result<Option<String>, AutostartError> {
        Ok(None)
    }

    pub fn read_bytes(_path: &str, _name: &str) -> Result<Option<Vec<u8>>, AutostartError> {
        Ok(None)
    }

    pub fn write_string(_path: &str, _name: &str, _value: &str) -> Result<(), AutostartError> {
        Err(AutostartError::Registry)
    }

    pub fn delete_value(_path: &str, _name: &str) -> Result<(), AutostartError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "C:\\Users\\me\\AppData\\Local\\Akari\\Akari.exe";

    #[test]
    fn the_command_line_is_the_quoted_path_and_minimized() {
        assert_eq!(
            command_line(EXE).as_deref(),
            Some("\"C:\\Users\\me\\AppData\\Local\\Akari\\Akari.exe\" --minimized")
        );
        assert_eq!(
            command_line("C:\\Program Files\\A B\\Akari.exe").as_deref(),
            Some("\"C:\\Program Files\\A B\\Akari.exe\" --minimized")
        );
        assert_eq!(command_line(""), None);
        assert_eq!(command_line("C:\\a\"b\\Akari.exe"), None, "a quote would end the path early");
        assert_eq!(command_line("C:\\a\nb\\Akari.exe"), None);
        let long = format!("C:\\{}\\Akari.exe", "a".repeat(260));
        assert_eq!(command_line(&long), None, "Windows ignores Run lines over 260 characters");
        let fits = format!("C:\\{}.exe", "a".repeat(260 - "\"C:\\.exe\" --minimized".len()));
        assert_eq!(command_line(&fits).map(|l| l.chars().count()), Some(260));
    }

    #[test]
    fn the_program_is_read_back_from_a_command_line() {
        assert_eq!(
            program_of("\"C:\\Program Files\\A B\\Akari.exe\" --minimized"),
            Some("C:\\Program Files\\A B\\Akari.exe")
        );
        assert_eq!(program_of("C:\\Akari\\Akari.exe --minimized"), Some("C:\\Akari\\Akari.exe"));
        assert_eq!(program_of("  \"C:\\a.exe\""), Some("C:\\a.exe"));
        assert_eq!(program_of("\"C:\\unterminated.exe --minimized"), None);
        assert_eq!(program_of("\"\" --minimized"), None);
        assert_eq!(program_of(""), None);
    }

    #[test]
    fn on_means_the_value_points_at_this_exe() {
        let line = command_line(EXE).unwrap();
        assert!(points_at(&line, EXE));
        assert!(points_at(&line, &EXE.to_uppercase()), "paths compare without case");
        assert!(!points_at(&line, "C:\\Other\\Akari.exe"), "an old install elsewhere is not this app");
        assert!(!points_at("\"C:\\Users\\me\\AppData\\Local\\Akari\\Akari.exe.bak\"", EXE));

        assert_eq!(status_of(None, None, EXE), Status { enabled: false, disabled_by_windows: false });
        assert_eq!(status_of(Some(&line), None, EXE), Status { enabled: true, disabled_by_windows: false });
        assert_eq!(
            status_of(Some("\"C:\\Other\\Akari.exe\" --minimized"), None, EXE),
            Status { enabled: false, disabled_by_windows: false }
        );
    }

    #[test]
    fn windows_own_off_switch_is_reported_only_for_an_entry_that_is_on() {
        let on = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let off = [3u8, 0, 0, 0, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0];
        assert!(!approved_says_off(&on));
        assert!(approved_says_off(&off));
        assert!(!approved_says_off(&[6, 0, 0, 0]));
        assert!(approved_says_off(&[7, 0, 0, 0]));
        assert!(!approved_says_off(&[]), "not the known format: counts as on");
        assert!(!approved_says_off(&[3]));

        let line = command_line(EXE).unwrap();
        assert_eq!(status_of(Some(&line), Some(&off), EXE), Status { enabled: true, disabled_by_windows: true });
        assert_eq!(status_of(Some(&line), Some(&on), EXE), Status { enabled: true, disabled_by_windows: false });
        assert_eq!(status_of(None, Some(&off), EXE), Status { enabled: false, disabled_by_windows: false });
    }

    #[test]
    fn the_status_is_camel_case_for_the_page() {
        let v = serde_json::to_value(Status { enabled: true, disabled_by_windows: false }).unwrap();
        assert_eq!(v, serde_json::json!({ "enabled": true, "disabledByWindows": false }));
    }

    /// Writes only under `HKCU\Software\Akari-Desktop-Test\`, never the real Run key.
    #[cfg(windows)]
    #[test]
    fn on_and_off_in_a_test_key() {
        let run = format!("Software\\Akari-Desktop-Test\\unit-{}\\Run", std::process::id());
        let approved = format!("{run}-Approved");
        assert!(testenv::is_test_run_key(&run));
        let root = format!("Software\\Akari-Desktop-Test\\unit-{}", std::process::id());
        registry::delete_tree(&root);

        let off = Status { enabled: false, disabled_by_windows: false };
        assert_eq!(status_in(&run, &approved, EXE), Ok(off), "no key yet");
        assert_eq!(set_in(&run, &approved, EXE, false), Ok(off), "switching off what is not there is fine");

        assert_eq!(set_in(&run, &approved, EXE, true), Ok(Status { enabled: true, disabled_by_windows: false }));
        assert_eq!(registry::read_string(&run, VALUE_NAME), Ok(command_line(EXE)));
        assert_eq!(status_in(&run, &approved, "C:\\Other\\Akari.exe"), Ok(off), "points at another exe");

        registry::write_bytes(&approved, VALUE_NAME, &[3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(status_in(&run, &approved, EXE), Ok(Status { enabled: true, disabled_by_windows: true }));
        assert_eq!(
            registry::read_bytes(&approved, VALUE_NAME).unwrap().unwrap()[0],
            3,
            "Windows' record is left alone"
        );

        assert_eq!(set_in(&run, &approved, EXE, false), Ok(off));
        assert_eq!(registry::read_string(&run, VALUE_NAME), Ok(None));
        assert_eq!(set_in(&run, &approved, "C:\\a\"b.exe", true), Err(AutostartError::Path));

        registry::delete_tree(&root);
    }
}
