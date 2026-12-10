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
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW};
        for h in own_windows() {
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
    }
}

/// This app's own visible top-level windows (the main window; not hidden helper windows).
#[cfg(windows)]
pub fn own_windows() -> Vec<windows::Win32::Foundation::HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        found.push(hwnd);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    let me = std::process::id();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut Vec<HWND> as isize));
        all.into_iter()
            .filter(|&h| {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid != me || !IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
                    return false;
                }
                // winit's 16×16 helper window reports itself as visible; it's not the app window.
                let mut class = [0u16; 64];
                let n = GetClassNameW(h, &mut class) as usize;
                if String::from_utf16_lossy(&class[..n]).starts_with("Winit Thread Event Target") {
                    return false;
                }
                // The shortcut overlay is its own window, not the main one.
                let mut title = [0u16; 64];
                let n = GetWindowTextW(h, &mut title) as usize;
                String::from_utf16_lossy(&title[..n]) != crate::overlay::TITLE
            })
            .collect()
    }
}

/// Colours the Windows title bar to match the app (Windows 11; older Windows keeps its own).
/// Charcoal like the sidebar, warm off-white title text and a soft border.
pub fn style_title_bar() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        };
        // COLORREF is 0x00BBGGRR.
        const fn rgb(r: u32, g: u32, b: u32) -> u32 {
            r | (g << 8) | (b << 16)
        }
        let dark: u32 = 1; // white min/max/close buttons
        let caption = rgb(0x1f, 0x1e, 0x1d); // Theme.sidebar
        let text = rgb(0xe5, 0xe4, 0xdf); // Theme.text2
        let border = rgb(0x30, 0x30, 0x2e);
        for h in own_windows() {
            let set = |attr, value: &u32| {
                let _ = DwmSetWindowAttribute(h, attr, (value as *const u32).cast(), 4);
            };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, &dark);
            set(DWMWA_CAPTION_COLOR, &caption);
            set(DWMWA_TEXT_COLOR, &text);
            set(DWMWA_BORDER_COLOR, &border);
        }
    }
}
