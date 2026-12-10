//! No title bar: the app's own sidebar and pages reach the top of the window, with its own
//! minimise / maximise / close buttons drawn in the top-right corner (ui/app.slint).
//!
//! The window keeps its normal Windows frame styles, so resizing from every edge, snapping
//! (dragging to a screen edge, Win+arrows, Win+Z), the shadow, rounded corners and the open /
//! minimise animations all still work. Only the title bar is taken away: the window procedure is
//! wrapped to (1) let the app draw over the title bar's area (WM_NCCALCSIZE) and (2) keep a thin
//! strip along the top edge for resizing (WM_NCHITTEST). Dragging is started from the app's own
//! drag areas (`start_drag`), the way a click on a real title bar would.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, ReleaseCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GetCursorPos, GetSystemMetrics, GetWindowRect, IsZoomed, PostMessageW, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, GWLP_WNDPROC, HTCAPTION, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, NCCALCSIZE_PARAMS,
        SM_CXDOUBLECLK, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYDOUBLECLK, SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_CLOSE, WM_NCCALCSIZE,
        WM_NCHITTEST, WM_NCLBUTTONDOWN, WNDPROC,
    };

    /// The window procedure we wrap (winit's), and the window itself.
    static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
    static HWND_VAL: AtomicIsize = AtomicIsize::new(0);

    fn hwnd() -> Option<HWND> {
        let h = HWND_VAL.load(Ordering::SeqCst);
        (h != 0).then_some(HWND(h as *mut _))
    }

    /// Thickness of the (invisible) resize border, at the window's DPI.
    fn frame(h: HWND, axis_x: bool) -> i32 {
        unsafe {
            let dpi = GetDpiForWindow(h);
            let f = GetSystemMetricsForDpi(if axis_x { SM_CXFRAME } else { SM_CYFRAME }, dpi);
            f + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        }
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let old: WNDPROC = unsafe { std::mem::transmute(OLD_PROC.load(Ordering::SeqCst)) };
        match msg {
            // Let the default work out the left, right and bottom borders, then give the title
            // bar's height back to the app. Maximised windows hang over the screen edge by the
            // border's thickness, so keep that much off the top.
            WM_NCCALCSIZE if wparam.0 != 0 => unsafe {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let top = params.rgrc[0].top;
                let result = CallWindowProcW(old, h, msg, wparam, lparam);
                params.rgrc[0].top = top + if IsZoomed(h).as_bool() { frame(h, false) } else { 0 };
                result
            },
            // The title bar was also the top resize border: keep a strip of it.
            WM_NCHITTEST => unsafe {
                let result = CallWindowProcW(old, h, msg, wparam, lparam);
                if result.0 != HTCLIENT as isize || IsZoomed(h).as_bool() {
                    return result;
                }
                let (x, y) = ((lparam.0 & 0xffff) as i16 as i32, ((lparam.0 >> 16) & 0xffff) as i16 as i32);
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                if y < r.top + frame(h, false) {
                    let corner = frame(h, true) * 2;
                    let hit = if x < r.left + corner {
                        HTTOPLEFT
                    } else if x >= r.right - corner {
                        HTTOPRIGHT
                    } else {
                        HTTOP
                    };
                    return LRESULT(hit as isize);
                }
                result
            },
            _ => unsafe { CallWindowProcW(old, h, msg, wparam, lparam) },
        }
    }

    pub fn install(h: HWND) {
        // Already done for this window. (A new window, e.g. made again after being hidden in the
        // tray, gets the same treatment; wrapping the same window twice would loop forever.)
        if HWND_VAL.swap(h.0 as isize, Ordering::SeqCst) == h.0 as isize {
            return;
        }
        unsafe {
            let new_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = proc;
            let old = SetWindowLongPtrW(h, GWLP_WNDPROC, new_proc as usize as isize);
            OLD_PROC.store(old, Ordering::SeqCst);
            // Re-run WM_NCCALCSIZE now, so the title bar goes away straight away.
            let _ = SetWindowPos(
                h,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// The last press on a drag area, to spot a double-click (the drag eats the release, so the
    /// UI never sees one).
    static LAST_PRESS: Mutex<Option<(Instant, POINT)>> = Mutex::new(None);

    pub fn start_drag() {
        let Some(h) = hwnd() else { return };
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let now = Instant::now();
            let double = {
                let mut last = LAST_PRESS.lock().unwrap_or_else(|e| e.into_inner());
                let is_double = last.is_some_and(|(t, p)| {
                    now.duration_since(t) <= Duration::from_millis(GetDoubleClickTime() as u64)
                        && (p.x - pt.x).abs() <= GetSystemMetrics(SM_CXDOUBLECLK) / 2
                        && (p.y - pt.y).abs() <= GetSystemMetrics(SM_CYDOUBLECLK) / 2
                });
                *last = if is_double { None } else { Some((now, pt)) };
                is_double
            };
            if double {
                toggle_maximize();
                return;
            }
            // What a press on a real title bar does: Windows moves the window (and snaps it).
            let _ = ReleaseCapture();
            let pos = ((pt.y as u32 & 0xffff) << 16) | (pt.x as u32 & 0xffff);
            let _ = PostMessageW(Some(h), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(pos as isize));
        }
    }

    pub fn minimize() {
        if let Some(h) = hwnd() {
            unsafe {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
        }
    }

    pub fn toggle_maximize() {
        if let Some(h) = hwnd() {
            unsafe {
                let _ = ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            }
        }
    }

    pub fn is_maximized() -> bool {
        hwnd().is_some_and(|h| unsafe { IsZoomed(h) }.as_bool())
    }

    /// Like the real close button: the app gets its normal close request.
    pub fn close() {
        if let Some(h) = hwnd() {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Takes the title bar off the app's main window (once it exists).
pub fn install() {
    #[cfg(windows)]
    if let Some(&h) = crate::single_instance::own_windows().first() {
        imp::install(h);
    }
}

#[cfg(windows)]
pub use imp::{close, is_maximized, minimize, start_drag, toggle_maximize};

#[cfg(not(windows))]
pub fn start_drag() {}
#[cfg(not(windows))]
pub fn minimize() {}
#[cfg(not(windows))]
pub fn toggle_maximize() {}
#[cfg(not(windows))]
pub fn is_maximized() -> bool {
    false
}
#[cfg(not(windows))]
pub fn close() {}
