//! The foreground window, window facts and the input desktop
//! (docs/APP-FILL.md §4.1, §6.6, §10.2). Win32 only.

use super::{from_wide, to_hwnd, to_window_id};
use crate::ports::{Foreground, RestoreError};
use crate::snapshot::{WindowFacts, WindowId};
use core::ffi::c_void;
use std::time::Duration;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible,
    SetForegroundWindow,
};

/// §10.2 step 3: look every 50 ms, give up after 500 ms.
const RESTORE_POLL: Duration = Duration::from_millis(50);
const RESTORE_POLLS: u32 = 10;

/// Window titles are cut at this length (§4.1).
const MAX_TITLE: usize = 512;

pub struct WinForeground;

impl Foreground for WinForeground {
    fn current(&self) -> Option<WindowId> {
        // SAFETY: no arguments. Null while activation is moving.
        let hwnd = unsafe { GetForegroundWindow() };
        (!hwnd.0.is_null()).then(|| to_window_id(hwnd))
    }

    fn window(&self, id: WindowId) -> Option<WindowFacts> {
        let hwnd = to_hwnd(id);
        // SAFETY: every call takes the handle by value and tolerates a stale one.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return None;
            }
            let mut pid = 0u32;
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == 0 {
                return None;
            }
            let mut class = [0u16; 256];
            let class_len = GetClassNameW(hwnd, &mut class).max(0) as usize;
            // InternalGetWindowText reads the title from the window structure
            // and never sends a message, so a hung target cannot block it.
            let mut title = [0u16; MAX_TITLE];
            let title_len = InternalGetWindowText(hwnd, &mut title).max(0) as usize;
            Some(WindowFacts {
                hwnd: id,
                visible: IsWindowVisible(hwnd).as_bool(),
                minimized: IsIconic(hwnd).as_bool(),
                pid,
                title: from_wide(&title[..title_len.min(MAX_TITLE)]),
                class: from_wide(&class[..class_len.min(class.len())]),
            })
        }
    }

    fn input_desktop_is_default(&self) -> Option<bool> {
        // While UAC or the lock screen has the input, the open fails or the
        // name is not "Default". Either way nothing is filled.
        // SAFETY: the desktop handle is closed before returning.
        unsafe {
            let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).ok()?;
            let mut name = [0u16; 64];
            let mut needed = 0u32;
            let got = GetUserObjectInformationW(
                HANDLE(desktop.0),
                UOI_NAME,
                Some(name.as_mut_ptr() as *mut c_void),
                std::mem::size_of_val(&name) as u32,
                Some(&mut needed),
            );
            let _ = CloseDesktop(desktop);
            got.ok()?;
            Some(from_wide(&name).eq_ignore_ascii_case("Default"))
        }
    }

    fn is_hung(&self, id: WindowId) -> bool {
        // SAFETY: handle by value.
        unsafe { IsHungAppWindow(to_hwnd(id)).as_bool() }
    }

    fn restore(&self, id: WindowId) -> Result<(), RestoreError> {
        let hwnd = to_hwnd(id);
        // SAFETY: handles by value. SetForegroundWindow may be refused by the
        // system; that is checked by looking, not by its return value.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return Err(RestoreError::Minimized);
            }
            let _ = SetForegroundWindow(hwnd);
            for attempt in 0..=RESTORE_POLLS {
                if GetForegroundWindow() == hwnd {
                    return Ok(());
                }
                if attempt < RESTORE_POLLS {
                    std::thread::sleep(RESTORE_POLL);
                }
            }
        }
        Err(RestoreError::NotForeground)
    }
}
