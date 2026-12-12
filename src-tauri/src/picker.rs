//! The candidate window, label `picker` (docs/APP-FILL.md §9.1,
//! docs/UI-SHARING.md §9.2): how it is built, placed and shown.
//!
//! Only the coordinator thread (`appfill.rs`) decides when the window is
//! built, moved, shown, clipped or destroyed: one owner, like `main` has the
//! lifecycle worker, and never a sync command or an event handler (§2.4).
//!
//! - No frame, fixed size, always on top, no taskbar button. Created when
//!   needed and destroyed afterwards; not part of the window-state file.
//!   The user can move it by its top or bottom band (`appfill_drag`).
//! - The page gives Akari's menu the window's width (the extension's
//!   `placeMenu` gives it the field's width, 260 to 360). Without a width the
//!   menu grows with its longest line (a long path) past the window.
//! - The window is transparent and Akari's menu is drawn at its top left, at
//!   most 60% of the window's height (`.menu { max-height: 60vh }`). The page
//!   reports the menu's size and the window is clipped to it, so the unused
//!   part of the window neither shows nor takes clicks.
//! - It is shown and brought to the front with plain `ShowWindow` and
//!   `SetForegroundWindow`. Tao's own "focus" falls back to a made-up Alt
//!   key press when Windows refuses, and that key would go to the app that
//!   is about to be filled. If Windows refuses, the window stays on top,
//!   unfocused, and the user can click it.

use akari_appfill::snapshot::Rect;
use akari_appfill::{WindowId, PICKER_LABEL};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::testenv;
use crate::window;

/// The page, inside the app's own files.
const PAGE: &str = "desktop/picker/picker.html";
/// Logical pixels. Wide enough for Akari's menu (260 to 360 in the extension).
pub const WIDTH: f64 = 360.0;
pub const HEIGHT: f64 = 720.0;
/// `.menu { max-height: 60vh }` in Akari's shadow-ui.js.
const MENU_MAX_RATIO: f64 = 0.6;
/// Space between the field and the menu, like the extension's `placeMenu`.
const GAP: i32 = 6;
/// Far outside any monitor (the same place `main` goes in quiet tests).
const QUIET_POSITION: (i32, i32) = (-20000, -20000);

/// Creates the window, hidden and without the focus (the target app keeps
/// it). Call from the coordinator thread, or from the helper thread it
/// starts and waits for; never from a sync command or an event handler.
pub fn build(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let mut builder = WebviewWindowBuilder::new(app, PICKER_LABEL, WebviewUrl::App(PAGE.into()))
        .title("Akari")
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        // Shown by `show` below, without Tao's focus fallback.
        .visible(false)
        .focused(false)
        // The same origin as `main` (https://tauri.localhost).
        .use_https_scheme(true)
        .drag_and_drop(false)
        .general_autofill_enabled(false)
        .zoom_hotkeys_enabled(false)
        .on_navigation(window::is_app_url)
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .on_download(|_webview, _event| false);
    if let Some(dir) = testenv::data_dir() {
        // The same WebView2 profile as `main`: tests never touch the real one.
        builder = builder.data_directory(dir.join("webview2"));
    }
    let picker = builder.build()?;
    window::harden(&picker)?;
    Ok(picker)
}

/// Where the window goes. All numbers are physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    /// The menu sits above the field: when its real height is known, the
    /// window moves so that the menu ends right above the field.
    pub above: bool,
}

/// The tallest the menu can be in a window `window_height` tall.
pub fn menu_max_height(window_height: i32) -> i32 {
    (f64::from(window_height) * MENU_MAX_RATIO).round() as i32
}

/// Under the field; above it if there is no room below; inside the work area
/// (§9.1). Without a field: in the middle of `fallback` (the target window),
/// or of the work area. `menu_height` is the menu's height, or the most it
/// can be while that is not known yet.
pub fn place(anchor: Option<Rect>, fallback: Option<Rect>, work: Rect, width: i32, menu_height: i32) -> Placement {
    let clamp_x = |x: i32| x.min(work.right - width).max(work.left);
    let clamp_y = |y: i32| y.min(work.bottom - menu_height).max(work.top);
    match anchor {
        Some(field) => {
            let x = clamp_x(field.left);
            let below = field.bottom + GAP;
            let above = field.top - GAP - menu_height;
            if below + menu_height <= work.bottom {
                Placement { x, y: below, above: false }
            } else if above >= work.top {
                Placement { x, y: above, above: true }
            } else if field.top - work.top > work.bottom - field.bottom {
                // No room on either side: the side with more of it.
                Placement { x, y: clamp_y(above), above: true }
            } else {
                Placement { x, y: clamp_y(below), above: false }
            }
        }
        None => {
            let around = fallback.unwrap_or(work);
            let x = around.left + (around.right - around.left - width) / 2;
            let y = around.top + (around.bottom - around.top - menu_height) / 2;
            Placement { x: clamp_x(x), y: clamp_y(y), above: false }
        }
    }
}

/// The quick search: centred across the work area, a fifth of the way down,
/// like a launcher. Its top stays put while the list grows and shrinks (the
/// menu is drawn from the window's top), and the whole menu stays inside.
pub fn place_search(work: Rect, width: i32, menu_height: i32) -> Placement {
    let x = work.left + (work.right - work.left - width) / 2;
    let y = work.top + (work.bottom - work.top) / 5;
    let x = x.min(work.right - width).max(work.left);
    let y = y.min(work.bottom - menu_height).max(work.top);
    Placement { x, y, above: false }
}

/// The clip region, in physical pixels, for a menu of `css` CSS pixels at
/// `scale`. Never larger than the window (`WIDTH` x `HEIGHT` at that scale).
/// Worked out from the window's fixed logical size, not its size right now:
/// after a move to a monitor with another scale, the clip may be redone
/// before or after Windows has resized the window.
pub fn clip_size(css: (f64, f64), scale: f64) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let fit = |n: f64, max: f64| ((n * scale).ceil() as i32).clamp(1, (max * scale).ceil() as i32);
    (fit(css.0, WIDTH), fit(css.1, HEIGHT))
}

/// Where a window placed above the field goes once the menu's height is known.
pub fn above_y(anchor: Rect, work: Rect, menu_height: i32) -> i32 {
    (anchor.top - GAP - menu_height).max(work.top)
}

#[cfg(windows)]
mod win {
    use super::{Rect, WindowId, QUIET_POSITION};
    use crate::testenv;
    use tauri::WebviewWindow;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateRectRgn, GetMonitorInfoW, MonitorFromPoint, SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowRect, IsHungAppWindow, IsWindowVisible,
        SetForegroundWindow, SetWindowPos, ShowWindow, SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        SW_SHOWNOACTIVATE,
    };

    fn hwnd_of(id: WindowId) -> HWND {
        HWND(id.0 as *mut core::ffi::c_void)
    }

    fn rect(r: RECT) -> Rect {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }

    pub fn id(window: &WebviewWindow) -> Option<WindowId> {
        window.hwnd().ok().map(|h| WindowId(h.0 as isize))
    }

    /// `GetForegroundWindow`. `None` while activation is moving.
    pub fn foreground() -> Option<WindowId> {
        // SAFETY: no arguments, no side effects.
        let hwnd = unsafe { GetForegroundWindow() };
        (!hwnd.0.is_null()).then_some(WindowId(hwnd.0 as isize))
    }

    /// Windows counts the window as not responding (`IsHungAppWindow`).
    pub fn is_hung(id: WindowId) -> bool {
        // SAFETY: a plain query on a handle by value.
        unsafe { IsHungAppWindow(hwnd_of(id)) }.as_bool()
    }

    pub fn window_rect(id: WindowId) -> Option<Rect> {
        let mut r = RECT::default();
        // SAFETY: a plain query; a handle that is no longer a window fails.
        unsafe { GetWindowRect(hwnd_of(id), &mut r) }.ok().map(|()| rect(r))
    }

    /// Where the mouse pointer is. Never read in quiet tests.
    pub fn cursor() -> Option<(i32, i32)> {
        if testenv::quiet() {
            return None;
        }
        let mut p = POINT::default();
        // SAFETY: a plain query into a local.
        unsafe { GetCursorPos(&mut p) }.ok().map(|()| (p.x, p.y))
    }

    /// The work area (the monitor without the taskbar) nearest to a point.
    pub fn work_area(x: i32, y: i32) -> Option<Rect> {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain queries; MONITOR_DEFAULTTONEAREST always gives a monitor.
        unsafe {
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(monitor, &mut info).as_bool().then(|| rect(info.rcWork))
        }
    }

    pub fn move_to(window: &WebviewWindow, x: i32, y: i32) {
        let Some(id) = id(window) else { return };
        let (x, y) = if testenv::quiet() { QUIET_POSITION } else { (x, y) };
        // SAFETY: our own window; moving it from another thread is allowed.
        unsafe {
            let _ = SetWindowPos(hwnd_of(id), None, x, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER);
        }
    }

    /// Puts the window on screen and, unless the tests run quietly, asks
    /// Windows for the foreground. Returns whether the window is visible.
    pub fn show(window: &WebviewWindow) -> bool {
        let Some(id) = id(window) else { return false };
        let hwnd = hwnd_of(id);
        // SAFETY: our own window. No input is made up and no other thread's
        // input queue is attached: if Windows refuses the foreground, it stays refused.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if !testenv::quiet() {
                let _ = SetForegroundWindow(hwnd);
            }
            IsWindowVisible(hwnd).as_bool()
        }
    }

    /// Clips the window to its top-left `width` x `height` pixels.
    pub fn clip(window: &WebviewWindow, width: i32, height: i32) {
        let Some(id) = id(window) else { return };
        // SAFETY: our own window. The system owns the region once it is set.
        unsafe {
            let region = CreateRectRgn(0, 0, width, height);
            let _ = SetWindowRgn(hwnd_of(id), Some(region), true);
        }
    }

    /// The primary mouse button (the left one, unless the buttons are
    /// swapped) is held down right now. Never true in quiet tests.
    pub fn primary_button_down() -> bool {
        if testenv::quiet() {
            return false;
        }
        // SAFETY: plain queries of the system and the mouse state.
        unsafe {
            let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
            GetAsyncKeyState(i32::from(key.0)) < 0
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::{Rect, WindowId};
    use tauri::WebviewWindow;

    pub fn id(_window: &WebviewWindow) -> Option<WindowId> {
        None
    }
    pub fn foreground() -> Option<WindowId> {
        None
    }
    pub fn is_hung(_id: WindowId) -> bool {
        false
    }
    pub fn window_rect(_id: WindowId) -> Option<Rect> {
        None
    }
    pub fn cursor() -> Option<(i32, i32)> {
        None
    }
    pub fn work_area(_x: i32, _y: i32) -> Option<Rect> {
        None
    }
    pub fn move_to(_window: &WebviewWindow, _x: i32, _y: i32) {}
    pub fn show(_window: &WebviewWindow) -> bool {
        false
    }
    pub fn clip(_window: &WebviewWindow, _width: i32, _height: i32) {}
    pub fn primary_button_down() -> bool {
        false
    }
}

pub use win::{clip, cursor, foreground, id, is_hung, move_to, primary_button_down, show, window_rect, work_area};

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1040 };
    const W: i32 = 360;
    const MENU: i32 = 432;

    fn field(left: i32, top: i32) -> Rect {
        Rect { left, top, right: left + 200, bottom: top + 24 }
    }

    #[test]
    fn under_the_field_when_there_is_room() {
        assert_eq!(place(Some(field(500, 300)), None, WORK, W, MENU), Placement { x: 500, y: 330, above: false });
        // Exactly fitting still goes below.
        let lowest = 1040 - MENU - GAP - 24;
        assert_eq!(
            place(Some(field(500, lowest)), None, WORK, W, MENU),
            Placement { x: 500, y: 1040 - MENU, above: false }
        );
    }

    #[test]
    fn above_the_field_when_there_is_no_room_below() {
        assert_eq!(
            place(Some(field(500, 800)), None, WORK, W, MENU),
            Placement { x: 500, y: 800 - GAP - MENU, above: true }
        );
        // When the menu turns out shorter, it moves down to end right above the field.
        assert_eq!(above_y(field(500, 800), WORK, 200), 800 - GAP - 200);
        assert_eq!(above_y(field(500, 100), WORK, 200), 0, "never above the work area");
    }

    #[test]
    fn inside_the_work_area_when_neither_side_has_room() {
        let small = Rect { left: 0, top: 0, right: 800, bottom: 500 };
        let low = place(Some(field(100, 300)), None, small, W, MENU);
        assert_eq!(low, Placement { x: 100, y: 0, above: true }, "more room above: as high as the work area allows");
        let high = place(Some(field(100, 100)), None, small, W, MENU);
        assert_eq!(high, Placement { x: 100, y: 500 - MENU, above: false }, "more room below: clamped to the bottom");
    }

    #[test]
    fn never_past_the_left_or_right_edge() {
        assert_eq!(place(Some(field(1800, 300)), None, WORK, W, MENU).x, 1920 - W);
        assert_eq!(place(Some(field(-50, 300)), None, WORK, W, MENU).x, 0);
        // A second monitor to the left of the primary one.
        let left = Rect { left: -1920, top: 0, right: 0, bottom: 1040 };
        assert_eq!(place(Some(field(-100, 300)), None, left, W, MENU).x, -W);
    }

    #[test]
    fn without_a_field_it_goes_to_the_middle_of_the_target_window() {
        let target = Rect { left: 400, top: 200, right: 1200, bottom: 800 };
        assert_eq!(
            place(None, Some(target), WORK, W, MENU),
            Placement { x: 400 + (800 - W) / 2, y: 200 + (600 - MENU) / 2, above: false }
        );
        assert_eq!(
            place(None, None, WORK, W, MENU),
            Placement { x: (1920 - W) / 2, y: (1040 - MENU) / 2, above: false }
        );
        // A target window that is mostly off screen: still inside the work area.
        let off = Rect { left: 1800, top: 900, right: 2600, bottom: 1500 };
        assert_eq!(place(None, Some(off), WORK, W, MENU), Placement { x: 1920 - W, y: 1040 - MENU, above: false });
    }

    #[test]
    fn the_quick_search_goes_high_in_the_middle_of_the_monitor() {
        assert_eq!(place_search(WORK, W, MENU), Placement { x: (1920 - W) / 2, y: 1040 / 5, above: false });
        // A second monitor to the left.
        let left = Rect { left: -1920, top: 0, right: 0, bottom: 1040 };
        assert_eq!(place_search(left, W, MENU).x, -1920 + (1920 - W) / 2);
        // A small work area: the whole menu stays inside.
        let small = Rect { left: 0, top: 0, right: 300, bottom: 500 };
        assert_eq!(place_search(small, W, MENU), Placement { x: 0, y: 500 - MENU, above: false });
    }

    #[test]
    fn the_menu_is_at_most_sixty_percent_of_the_window() {
        assert_eq!(menu_max_height(720), 432);
        assert_eq!(menu_max_height(1080), 648);
    }

    #[test]
    fn the_clip_follows_the_scale_of_the_monitor() {
        // The same menu on a 100% and a 150% monitor: the region grows with it.
        assert_eq!(clip_size((360.0, 300.0), 1.0), (360, 300));
        assert_eq!(clip_size((360.0, 300.0), 1.5), (540, 450));
        assert_eq!(clip_size((360.0, 300.0), 1.25), (450, 375));
        // Never past the window at that scale, never empty.
        assert_eq!(clip_size((4000.0, 4000.0), 1.5), (540, 1080));
        assert_eq!(clip_size((0.2, 0.2), 1.0), (1, 1));
        // A scale that cannot be right counts as 100%.
        assert_eq!(clip_size((360.0, 300.0), f64::NAN), (360, 300));
        assert_eq!(clip_size((360.0, 300.0), 0.0), (360, 300));
    }
}
