//! Tray mode: an icon in the notification area while the app runs. Closing the window hides it
//! there instead of quitting; a click on the icon brings the window back, and its right-click
//! menu has Open and Quit. Started by Windows at sign-in (`--tray`), the app starts there too.
//!
//! The same hidden window also receives the overlay's two-key shortcut (`set_hotkey`).
//!
//! Plain Win32 (`Shell_NotifyIconW`) with a hidden window of our own to receive the icon's
//! clicks. That window lives on the UI thread, so winit's message loop delivers its messages;
//! the actions themselves are queued with `slint::invoke_from_event_loop`, not run mid-message.

/// What a click on the tray icon asks for.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Open,
    Quit,
    /// The overlay's two-key shortcut was pressed (in any app).
    Overlay,
}

#[cfg(windows)]
mod imp {
    use super::Action;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Arc, OnceLock};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
    use windows::Win32::UI::Shell::{
        ExtractIconExW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos, LoadIconW,
        PostMessageW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenu, HICON,
        IDI_APPLICATION, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE,
        WM_APP, WM_HOTKEY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };

    const CALLBACK_MSG: u32 = WM_APP + 1;
    const ICON_ID: u32 = 1;
    const CMD_OPEN: usize = 1;
    const CMD_QUIT: usize = 2;
    const TIP: &str = "AI Desktop Manager";
    const HOTKEY_ID: i32 = 1;

    static HANDLER: OnceLock<Arc<dyn Fn(Action) + Send + Sync>> = OnceLock::new();
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static ICON: AtomicIsize = AtomicIsize::new(0);
    /// Explorer's "the taskbar was (re)created" broadcast: the icon has to be added again.
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static HINT_SHOWN: AtomicBool = AtomicBool::new(false);

    fn tray_hwnd() -> Option<HWND> {
        let h = TRAY_HWND.load(Ordering::SeqCst);
        (h != 0).then_some(HWND(h as *mut _))
    }

    /// Copies `s` into a fixed UTF-16 buffer, cut to fit and NUL-terminated.
    fn fill(buf: &mut [u16], s: &str) {
        let wide: Vec<u16> = s.encode_utf16().take(buf.len() - 1).collect();
        buf[..wide.len()].copy_from_slice(&wide);
        buf[wide.len()] = 0;
    }

    fn base_data(h: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn add_icon(h: HWND) -> bool {
        let mut data = base_data(h);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = CALLBACK_MSG;
        data.hIcon = HICON(ICON.load(Ordering::SeqCst) as *mut _);
        fill(&mut data.szTip, TIP);
        unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
    }

    fn run(action: Action) {
        if let Some(handler) = HANDLER.get() {
            let handler = handler.clone();
            let _ = slint::invoke_from_event_loop(move || handler(action));
        }
    }

    fn show_menu(h: HWND) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, w!("Open AI Desktop Manager"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Needed so the menu closes when the user clicks elsewhere.
            let _ = SetForegroundWindow(h);
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, h, None);
            let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            match cmd.0 as usize {
                CMD_OPEN => run(Action::Open),
                CMD_QUIT => run(Action::Quit),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == CALLBACK_MSG {
            match lparam.0 as u32 {
                WM_LBUTTONUP => run(Action::Open),
                WM_RBUTTONUP => show_menu(h),
                _ => {}
            }
            return LRESULT(0);
        }
        if msg == WM_HOTKEY && wparam.0 as i32 == HOTKEY_ID {
            run(Action::Overlay);
            return LRESULT(0);
        }
        let taskbar_created = TASKBAR_CREATED.load(Ordering::SeqCst);
        if taskbar_created != 0 && msg == taskbar_created {
            add_icon(h);
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(h, msg, wparam, lparam) }
    }

    pub fn install(handler: impl Fn(Action) + Send + Sync + 'static) -> bool {
        if tray_hwnd().is_some() {
            return ACTIVE.load(Ordering::SeqCst);
        }
        let _ = HANDLER.set(Arc::new(handler));
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return false };
            let instance = module.into();
            let class = w!("AIDesktopManagerTray");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: instance, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            // A normal (never shown) window, not a message-only one: those miss Explorer's
            // TaskbarCreated broadcast.
            let Ok(h) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("AI Desktop Manager tray"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return false;
            };
            TRAY_HWND.store(h.0 as isize, Ordering::SeqCst);
            TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::SeqCst);

            // The app's own icon (embedded in the exe by build.rs), small size.
            let mut icon = HICON::default();
            if let Ok(exe) = std::env::current_exe() {
                let exe = windows::core::HSTRING::from(exe.as_os_str());
                ExtractIconExW(&exe, 0, None, Some(&mut icon), 1);
            }
            if icon.is_invalid() {
                icon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
            }
            ICON.store(icon.0 as isize, Ordering::SeqCst);

            let ok = add_icon(h);
            ACTIVE.store(ok, Ordering::SeqCst);
            ok
        }
    }

    pub fn is_active() -> bool {
        ACTIVE.load(Ordering::SeqCst)
    }

    /// The first time the window is closed to the tray, say that the app is still running.
    pub fn hint_once() {
        let Some(h) = tray_hwnd() else { return };
        if !is_active() || HINT_SHOWN.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut data = base_data(h);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO;
        fill(&mut data.szInfoTitle, "AI Desktop Manager is still running");
        fill(&mut data.szInfo, "It's here in the tray. Click the icon to open it, or right-click it to quit.");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    /// Registers the overlay's shortcut with Windows (replacing the last one). False when there's
    /// no tray window, or another app already uses those keys.
    pub fn set_hotkey(modifier: u32, vk: u32) -> bool {
        let Some(h) = tray_hwnd() else { return false };
        unsafe {
            let _ = UnregisterHotKey(Some(h), HOTKEY_ID);
            RegisterHotKey(Some(h), HOTKEY_ID, HOT_KEY_MODIFIERS(modifier) | MOD_NOREPEAT, vk).is_ok()
        }
    }

    pub fn clear_hotkey() {
        if let Some(h) = tray_hwnd() {
            unsafe {
                let _ = UnregisterHotKey(Some(h), HOTKEY_ID);
            }
        }
    }

    pub fn remove() {
        let Some(h) = tray_hwnd() else { return };
        if ACTIVE.swap(false, Ordering::SeqCst) {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &base_data(h));
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{clear_hotkey, hint_once, install, is_active, remove, set_hotkey};

#[cfg(not(windows))]
pub fn install(_handler: impl Fn(Action) + Send + Sync + 'static) -> bool {
    false
}
#[cfg(not(windows))]
pub fn is_active() -> bool {
    false
}
#[cfg(not(windows))]
pub fn hint_once() {}
#[cfg(not(windows))]
pub fn remove() {}
#[cfg(not(windows))]
pub fn set_hotkey(_modifier: u32, _vk: u32) -> bool {
    false
}
#[cfg(not(windows))]
pub fn clear_hotkey() {}
