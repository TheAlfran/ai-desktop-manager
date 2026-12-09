//! One copy of the app at a time. Opening it again (desktop icon, Start Menu, sign-in) while it's
//! already running brings the open window to the front instead of starting a second copy.
//!
//! The first copy creates a named event and waits on it; a later copy finds the event already
//! there, signals it and exits. Dev builds (`cargo run`) use their own name, so a dev copy and the
//! installed app don't block each other.

/// What to do at startup.
pub enum Start {
    /// No other copy: carry on, and call `listen` once the window exists.
    First(Listener),
    /// Another copy was asked to show its window: exit.
    AlreadyRunning,
}

const NAME: &str = if cfg!(debug_assertions) { r"Local\AIDesktopManager-show-dev" } else { r"Local\AIDesktopManager-show" };

#[cfg(windows)]
pub struct Listener(windows::Win32::Foundation::HANDLE);
#[cfg(not(windows))]
pub struct Listener;

// The handle is only waited on from the listening thread.
#[cfg(windows)]
unsafe impl Send for Listener {}

#[cfg(windows)]
pub fn claim() -> Start {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe {
        // Auto-reset: each signal wakes the first copy once.
        let Ok(event) = CreateEventW(None, false, false, &HSTRING::from(NAME)) else {
            return Start::First(Listener(Default::default())); // can't tell: just run
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // We were just started by a click, so we may hand the foreground to the other copy.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(event);
            return Start::AlreadyRunning;
        }
        Start::First(Listener(event))
    }
}

#[cfg(not(windows))]
pub fn claim() -> Start {
    Start::First(Listener)
}

impl Listener {
    /// Runs `show` (on a plain thread) each time another copy asks for the window.
    pub fn listen(self, show: impl Fn() + Send + 'static) {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::WAIT_OBJECT_0;
            use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
            if self.0.is_invalid() {
                return;
            }
            std::thread::spawn(move || {
                let me = self;
                while unsafe { WaitForSingleObject(me.0, INFINITE) } == WAIT_OBJECT_0 {
                    show();
                }
            });
        }
        #[cfg(not(windows))]
        let _ = show;
    }
}

/// Restores this app's window if it's minimised and puts it in front.
pub fn bring_to_front() {
    #[cfg(windows)]
    unsafe {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
            GW_OWNER, SW_RESTORE, SW_SHOW,
        };
        unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let found = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
            found.push(hwnd);
            BOOL(1)
        }
        let mut all: Vec<HWND> = Vec::new();
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut Vec<HWND> as isize));
        let me = std::process::id();
        for h in all {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != me || !IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                continue;
            }
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
    }
}
