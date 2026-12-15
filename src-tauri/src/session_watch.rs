//! Hears about Windows locking (Win+L), remote or console disconnects, sleep,
//! resume and sign-out (docs/ARCHITECTURE.md §8.8, §8.9).
//!
//! A hidden top-level window with its own thread and message loop receives
//! `WM_WTSSESSION_CHANGE`, `WM_POWERBROADCAST` and `WM_ENDSESSION`. What to
//! do about each is decided by [`react`], a pure function, so the rules can
//! be tested with made-up events.

/// What Windows told us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    /// The session was locked (Win+L, lock on idle, lid with "require sign-in").
    SessionLock,
    /// The remote desktop or the console was disconnected: nobody is at the screen.
    Disconnect,
    /// The PC is about to sleep or hibernate.
    Suspend,
    /// The PC woke up.
    Resume,
    /// The user is signing out or Windows is shutting down.
    EndSession,
}

// Values from the Windows SDK (winuser.h), spelled out so that `classify`
// can be tested on any platform.
const WM_ENDSESSION: u32 = 0x0016;
const WM_POWERBROADCAST: u32 = 0x0218;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_CONSOLE_DISCONNECT: usize = 0x2;
const WTS_REMOTE_DISCONNECT: usize = 0x4;
const WTS_SESSION_LOCK: usize = 0x7;
const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Turns a window message into an event, or `None` for everything else.
pub fn classify(message: u32, wparam: usize) -> Option<SystemEvent> {
    match (message, wparam) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some(SystemEvent::SessionLock),
        (WM_WTSSESSION_CHANGE, WTS_REMOTE_DISCONNECT | WTS_CONSOLE_DISCONNECT) => Some(SystemEvent::Disconnect),
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => Some(SystemEvent::Suspend),
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => Some(SystemEvent::Resume),
        // wParam is FALSE when the shutdown was cancelled after all.
        (WM_ENDSESSION, ending) if ending != 0 => Some(SystemEvent::EndSession),
        _ => None,
    }
}

/// The settings that decide whether a system event locks the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockPolicy {
    /// Akari's auto-lock is "never" (-1). The user chose to stay unlocked, so
    /// neither switch applies (§8.8).
    pub never_lock: bool,
    /// `desktop.json` `lockOnSessionLock`.
    pub on_session_lock: bool,
    /// `desktop.json` `lockOnSuspend`.
    pub on_suspend: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// Lock now, in Rust, without waiting for the page (the PC may be asleep
    /// two seconds from now).
    Lock,
    /// Check the wall-clock timers: one may have come due during sleep.
    RecheckTimers,
    /// Clear our own clipboard value and save the window state, quickly.
    SignOut,
    Nothing,
}

/// Does not ask whether the vault is unlocked right now: a page may be in the
/// middle of unlocking (key derivation, the wait after wrong passwords), and
/// its unlock must not land after the PC was locked or went to sleep. Locking
/// an already locked vault only replaces the lock screen.
pub fn react(event: SystemEvent, policy: LockPolicy) -> Reaction {
    let lock_if = |switch: bool| if switch && !policy.never_lock { Reaction::Lock } else { Reaction::Nothing };
    match event {
        SystemEvent::SessionLock | SystemEvent::Disconnect => lock_if(policy.on_session_lock),
        SystemEvent::Suspend => lock_if(policy.on_suspend),
        SystemEvent::Resume => Reaction::RecheckTimers,
        SystemEvent::EndSession => Reaction::SignOut,
    }
}

#[cfg(windows)]
mod win {
    use super::{classify, SystemEvent};
    use std::cell::{Cell, RefCell};
    use windows::core::w;
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::RegisterSuspendResumeNotification;
    use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, RegisterClassW, SetTimer,
        TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, MSG, WINDOW_EX_STYLE, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
    };

    const RETRY_TIMER: usize = 1;
    const RETRY_EVERY_MS: u32 = 1000;
    const MAX_RETRIES: u32 = 60;

    type Handler = Box<dyn Fn(SystemEvent)>;

    thread_local! {
        /// The handler of this thread's window. The window procedure runs on
        /// the thread that created the window, so no lock is needed.
        static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
        static RETRIES: Cell<u32> = const { Cell::new(0) };
    }

    /// Right after sign-in the service that sends session notifications may
    /// not be up yet (RPC_S_INVALID_BINDING); Microsoft says to try again.
    fn register_session_notification(hwnd: HWND) -> bool {
        // SAFETY: our own window, on its thread.
        unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }.is_ok()
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if message == WM_TIMER && wparam.0 == RETRY_TIMER {
            let tries = RETRIES.with(|r| {
                r.set(r.get() + 1);
                r.get()
            });
            if register_session_notification(hwnd) || tries >= MAX_RETRIES {
                // SAFETY: the timer was set on this window.
                let _ = unsafe { KillTimer(Some(hwnd), RETRY_TIMER) };
            }
            return LRESULT(0);
        }
        if let Some(event) = classify(message, wparam.0) {
            HANDLER.with(|h| {
                if let Some(handler) = h.borrow().as_ref() {
                    handler(event);
                }
            });
        }
        // WM_QUERYENDSESSION and WM_POWERBROADCAST: the default answer is "go ahead".
        // SAFETY: forwarding the message we were given.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    /// Creates the window and runs its message loop until the process ends.
    fn run(handler: Handler) -> windows::core::Result<()> {
        HANDLER.with(|h| *h.borrow_mut() = Some(handler));
        // SAFETY: a window class and a window that live as long as this thread,
        // which never ends before the process does.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: w!("AkariSessionWatch"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            // A real top-level window, never shown: whether a message-only
            // window gets session notifications is not documented (§8.8).
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("Akari"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            if !register_session_notification(hwnd) {
                SetTimer(Some(hwnd), RETRY_TIMER, RETRY_EVERY_MS, None);
            }
            // Sleep and resume. Top-level windows also get these without
            // registering; registering covers Modern Standby as far as Windows allows.
            let _ = RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    pub fn spawn(handler: impl Fn(SystemEvent) + Send + 'static) -> std::io::Result<()> {
        std::thread::Builder::new().name("akari-session-watch".into()).spawn(move || {
            if run(Box::new(handler)).is_err() && cfg!(debug_assertions) {
                eprintln!("[akari] session watch: could not create the window");
            }
        })?;
        Ok(())
    }
}

/// Starts the watcher thread. `handler` runs on that thread for every event
/// and must return quickly (Windows waits for it before sleeping or signing out).
#[cfg(windows)]
pub fn spawn(handler: impl Fn(SystemEvent) + Send + 'static) -> std::io::Result<()> {
    win::spawn(handler)
}

#[cfg(not(windows))]
pub fn spawn(_handler: impl Fn(SystemEvent) + Send + 'static) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULTS: LockPolicy = LockPolicy { never_lock: false, on_session_lock: true, on_suspend: true };

    #[test]
    fn window_messages_become_events() {
        assert_eq!(classify(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK), Some(SystemEvent::SessionLock));
        assert_eq!(classify(WM_WTSSESSION_CHANGE, WTS_REMOTE_DISCONNECT), Some(SystemEvent::Disconnect));
        assert_eq!(classify(WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT), Some(SystemEvent::Disconnect));
        assert_eq!(classify(WM_WTSSESSION_CHANGE, 0x8), None, "WTS_SESSION_UNLOCK does nothing");
        assert_eq!(classify(WM_WTSSESSION_CHANGE, 0x1), None, "WTS_CONSOLE_CONNECT");
        assert_eq!(classify(WM_POWERBROADCAST, PBT_APMSUSPEND), Some(SystemEvent::Suspend));
        assert_eq!(classify(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC), Some(SystemEvent::Resume));
        assert_eq!(classify(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND), Some(SystemEvent::Resume));
        assert_eq!(classify(WM_POWERBROADCAST, 0xA), None, "PBT_APMPOWERSTATUSCHANGE");
        assert_eq!(classify(WM_ENDSESSION, 1), Some(SystemEvent::EndSession));
        assert_eq!(classify(WM_ENDSESSION, 0), None, "the shutdown was cancelled");
        assert_eq!(classify(0x0011, 0), None, "WM_QUERYENDSESSION is only answered");
        assert_eq!(classify(0x0113, 1), None, "WM_TIMER");
    }

    #[cfg(windows)]
    #[test]
    fn the_constants_match_the_windows_headers() {
        use windows::Win32::UI::WindowsAndMessaging as wm;
        assert_eq!(WM_ENDSESSION, wm::WM_ENDSESSION);
        assert_eq!(WM_POWERBROADCAST, wm::WM_POWERBROADCAST);
        assert_eq!(WM_WTSSESSION_CHANGE, wm::WM_WTSSESSION_CHANGE);
        assert_eq!(WTS_CONSOLE_DISCONNECT, wm::WTS_CONSOLE_DISCONNECT as usize);
        assert_eq!(WTS_REMOTE_DISCONNECT, wm::WTS_REMOTE_DISCONNECT as usize);
        assert_eq!(WTS_SESSION_LOCK, wm::WTS_SESSION_LOCK as usize);
        assert_eq!(PBT_APMSUSPEND, wm::PBT_APMSUSPEND as usize);
        assert_eq!(PBT_APMRESUMESUSPEND, wm::PBT_APMRESUMESUSPEND as usize);
        assert_eq!(PBT_APMRESUMEAUTOMATIC, wm::PBT_APMRESUMEAUTOMATIC as usize);
    }

    #[test]
    fn windows_lock_and_disconnects_lock_when_their_switch_is_on() {
        for event in [SystemEvent::SessionLock, SystemEvent::Disconnect] {
            assert_eq!(react(event, DEFAULTS), Reaction::Lock, "{event:?}");
            assert_eq!(
                react(event, LockPolicy { on_session_lock: false, ..DEFAULTS }),
                Reaction::Nothing,
                "{event:?} switched off"
            );
            assert_eq!(
                react(event, LockPolicy { on_suspend: false, ..DEFAULTS }),
                Reaction::Lock,
                "{event:?}: the sleep switch is another one"
            );
        }
    }

    #[test]
    fn sleep_locks_when_its_switch_is_on() {
        assert_eq!(react(SystemEvent::Suspend, DEFAULTS), Reaction::Lock);
        assert_eq!(react(SystemEvent::Suspend, LockPolicy { on_suspend: false, ..DEFAULTS }), Reaction::Nothing);
        assert_eq!(react(SystemEvent::Suspend, LockPolicy { on_session_lock: false, ..DEFAULTS }), Reaction::Lock);
    }

    #[test]
    fn never_lock_overrides_both_switches() {
        let never = LockPolicy { never_lock: true, ..DEFAULTS };
        for event in [SystemEvent::SessionLock, SystemEvent::Disconnect, SystemEvent::Suspend] {
            assert_eq!(react(event, never), Reaction::Nothing, "{event:?}");
        }
    }

    #[test]
    fn resume_rechecks_the_timers_and_sign_out_tidies_up_whatever_the_settings() {
        let all_off = LockPolicy { never_lock: true, on_session_lock: false, on_suspend: false };
        for policy in [DEFAULTS, all_off] {
            assert_eq!(react(SystemEvent::Resume, policy), Reaction::RecheckTimers);
            assert_eq!(react(SystemEvent::EndSession, policy), Reaction::SignOut);
        }
    }
}
