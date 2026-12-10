//! The shortcut overlay: a glass panel (ui/app.slint `OverlayWindow`) over whatever app is in
//! front, on the screen the mouse is on, in the corner or edge chosen on the Settings page.
//! The user's two-key shortcut (tray.rs registers it) opens it, and only that closes it again:
//! it stays up while you click its shortcuts or work in other apps. Arrows on its sides flip
//! between three pages: the shortcuts, live CPU / memory / GPU meters, and "clean temp files"
//! (cleaner.rs).

use crate::{AppWindow, CleanSpot, OverlayItem, OverlayStat, OverlayWindow};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// Must match `title` of `OverlayWindow` in ui/app.slint.
pub const TITLE: &str = "AI Desktop Manager overlay";
/// Where the overlay can sit on the screen (Settings › Shortcut overlay › Position).
pub const POSITIONS: [&str; 6] = ["top-left", "top-center", "top-right", "bottom-left", "bottom-center", "bottom-right"];
pub const DEFAULT_POSITION: &str = "bottom-center";
/// Gap between the panel and the screen's edges (taskbar included), at 100% scaling.
const EDGE_GAP: i32 = 20;

thread_local! {
    static POSITION: RefCell<String> = RefCell::new(DEFAULT_POSITION.to_string());
}


/// Columns for `n` shortcuts: all of them, in one row.
fn columns(n: usize) -> usize {
    n.max(1)
}

/// Every shortcut, in the order the Shortcuts page shows them (row by row): the first 10 in the
/// top row, the next 10 in the second, and so on.
fn items(ui: &AppWindow) -> Vec<OverlayItem> {
    let all = sorted(ui);
    let cols = columns(all.len());
    all.into_iter()
        .enumerate()
        .map(|(i, s)| OverlayItem {
            name: s.name,
            kind: s.kind,
            icon: s.icon,
            has_icon: s.has_icon,
            running: s.running,
            col: (i % cols) as i32,
            row: (i / cols) as i32,
        })
        .collect()
}

fn sorted(ui: &AppWindow) -> Vec<crate::ShortcutInfo> {
    let model = ui.get_shortcuts();
    let mut all: Vec<_> = (0..model.row_count()).filter_map(|i| model.row_data(i)).collect();
    // Apps first, then folders, then scripts, then the rest; page order within each.
    let rank = |kind: &str| match kind {
        "app" | "game" => 0,
        "folder" => 1,
        "command" | "file" => 2,
        _ => 3,
    };
    all.sort_by_key(|s| (rank(s.kind.as_str()), s.row, s.col));
    all
}

/// The shortcut (target, args) behind the overlay's tile `index`.
pub fn target(ui: &AppWindow, index: usize) -> Option<(slint::SharedString, slint::SharedString)> {
    sorted(ui).into_iter().nth(index).map(|s| (s.target, s.args))
}

/// Where the overlay goes ("bottom-center"...); moves it there now if it's showing.
pub fn set_position(position: &str, overlay: &OverlayWindow) {
    let position = if POSITIONS.contains(&position) { position } else { DEFAULT_POSITION };
    POSITION.with(|p| *p.borrow_mut() = position.to_string());
    if overlay.window().is_visible() {
        imp::place(position, false);
    }
}

pub fn toggle(ui: &AppWindow, overlay: &OverlayWindow) {
    if overlay.window().is_visible() {
        hide(overlay);
    } else {
        show(ui, overlay);
    }
}

pub fn show(ui: &AppWindow, overlay: &OverlayWindow) {
    let items = items(ui);
    overlay.set_cols(columns(items.len()) as i32);
    overlay.set_rows(1);
    overlay.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
    // Leave the keyboard with the app you were in: the overlay is only clicked.
    let previous = imp::foreground();
    refresh_stats(ui, overlay);
    let _ = overlay.show();
    let position = POSITION.with(|p| p.borrow().clone());
    imp::place(&position, true);
    imp::restore_foreground(previous);
    place_soon();
    crate::monitor::set_overlay_active(overlay.get_page() == 1);
    if overlay.get_page() == 2 {
        refresh_clean(ui, overlay, None);
    }
}

/// The window may only get its final size once it has been laid out, and its frame styles can be
/// set again just after showing: check and place it again a moment later.
fn place_soon() {
    for ms in [16, 150] {
        let position = POSITION.with(|p| p.borrow().clone());
        slint::Timer::single_shot(Duration::from_millis(ms), move || imp::place(&position, false));
    }
}

/// An arrow flipped the overlay to `page`: it changes size, so place it again, and take system
/// readings only while the meters show.
pub fn page_changed(ui: &AppWindow, overlay: &OverlayWindow, page: i32) {
    refresh_stats(ui, overlay);
    place_soon();
    crate::monitor::set_overlay_active(page == 1 && overlay.window().is_visible());
    if page == 2 {
        refresh_clean(ui, overlay, None);
    }
}

/// What the three temp-folder tiles say. `notes` replaces the file count (after cleaning).
fn clean_spots(notes: Option<[String; 3]>) -> Vec<CleanSpot> {
    use crate::tools::human_size;
    crate::cleaner::spots()
        .iter()
        .enumerate()
        .map(|(i, spot)| {
            let (size, count) = match crate::cleaner::measure(&spot.path) {
                Some((bytes, files)) => (human_size(bytes), format!("{files} files")),
                None if spot.system => ("—".to_string(), "Needs admin".to_string()),
                None => ("—".to_string(), "Can't open".to_string()),
            };
            let note = notes.as_ref().map(|n| n[i].clone()).filter(|n| !n.is_empty()).unwrap_or(count);
            CleanSpot { label: spot.label.into(), path: spot.path.display().to_string().into(), size: size.into(), note: note.into() }
        })
        .collect()
}

/// Shows the temp folders' state on both the app's Clean up page and the overlay's page.
fn publish(ui: slint::Weak<AppWindow>, overlay: slint::Weak<OverlayWindow>, spots: Vec<CleanSpot>, cleaning: bool) {
    let total = crate::tools::human_size(
        crate::cleaner::spots().iter().filter_map(|s| crate::cleaner::measure(&s.path)).map(|(b, _)| b).sum(),
    );
    let _ = slint::invoke_from_event_loop(move || {
        let model = ModelRc::from(Rc::new(VecModel::from(spots)));
        if let Some(ui) = ui.upgrade() {
            ui.set_clean_total(total.into());
            ui.set_clean_spots(model.clone());
            ui.set_cleaning(cleaning);
        }
        if let Some(ov) = overlay.upgrade() {
            ov.set_clean_spots(model);
            ov.set_cleaning(cleaning);
        }
    });
}

/// Measures the temp folders in the background and shows the result.
pub fn refresh_clean(ui: &AppWindow, overlay: &OverlayWindow, notes: Option<[String; 3]>) {
    if ui.get_cleaning() || overlay.get_cleaning() {
        return; // the clean in progress shows its own result
    }
    let (ui, overlay) = (ui.as_weak(), overlay.as_weak());
    std::thread::spawn(move || publish(ui, overlay, clean_spots(notes), false));
}

/// "Clean" (overlay) / "Clean temp files" (app): empties your temp folder, then the two Windows
/// folders (Windows asks for admin permission for those), and shows what was freed.
pub fn clean_temp(ui: &AppWindow, overlay: &OverlayWindow) {
    if ui.get_cleaning() || overlay.get_cleaning() {
        return;
    }
    ui.set_cleaning(true);
    overlay.set_cleaning(true);
    let (ui, overlay) = (ui.as_weak(), overlay.as_weak());
    std::thread::spawn(move || {
        use crate::cleaner;
        use crate::tools::human_size;
        let spots = cleaner::spots();
        let note = |o: cleaner::Outcome| match o.skipped {
            0 => format!("Freed {}", human_size(o.freed)),
            n => format!("Freed {} · {n} skipped", human_size(o.freed)),
        };
        let mut notes: [String; 3] = Default::default();
        let mut need_admin = false;
        for (i, spot) in spots.iter().enumerate() {
            // Readable means we're allowed in (or already running as administrator).
            if !spot.system || cleaner::measure(&spot.path).is_some() {
                notes[i] = note(cleaner::clean(&spot.path));
            } else {
                need_admin = true;
            }
        }
        if need_admin {
            // One outcome per Windows folder, in order.
            let mut results = cleaner::clean_system_elevated().map(|r| r.into_iter());
            for (i, spot) in spots.iter().enumerate() {
                if !spot.system {
                    continue;
                }
                let outcome = results.as_mut().and_then(|r| r.next());
                if notes[i].is_empty() {
                    notes[i] = match (&results, outcome) {
                        (_, Some(o)) => note(o),
                        (Some(_), None) => "Cleaned".to_string(),
                        (None, _) => "Skipped: no admin".to_string(),
                    };
                }
            }
        }
        publish(ui, overlay, clean_spots(Some(notes)), false);
    });
}

/// Copies the latest CPU / memory / GPU readings (the Monitor page's) into the overlay's meters,
/// with short details that fit a small tile.
pub fn refresh_stats(ui: &AppWindow, overlay: &OverlayWindow) {
    let metrics = ui.get_mon_metrics();
    let stats: Vec<OverlayStat> = (0..metrics.row_count())
        .filter_map(|i| metrics.row_data(i))
        .map(|m| {
            let lines: Vec<&str> = m.sub.lines().collect();
            let temp = lines
                .iter()
                .find_map(|l| l.strip_prefix("Temperature: "))
                .filter(|t| !t.starts_with("not"))
                .map(str::to_string);
            let sub = match m.label.as_str() {
                "CPU" => temp.unwrap_or_else(|| "Processor".into()),
                "GPU" => temp.or_else(|| lines.first().map(|n| n.to_string())).unwrap_or_default(),
                _ => m.sub.to_string(),
            };
            let reading = if m.detail.starts_with("not") { "—".to_string() } else { m.detail.to_string() };
            OverlayStat { label: m.label, value: m.value, reading: reading.into(), sub: sub.into() }
        })
        .collect();
    overlay.set_stats(ModelRc::from(Rc::new(VecModel::from(stats))));
}

pub fn hide(overlay: &OverlayWindow) {
    crate::monitor::set_overlay_active(false);
    let _ = overlay.hide();
}

#[cfg(windows)]
mod imp {
    use super::{EDGE_GAP, TITLE};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWINDOWATTRIBUTE,
    };
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, FindWindowW, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
        SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, GWLP_WNDPROC, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST,
        MA_NOACTIVATE, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_STYLECHANGING, WNDPROC, WS_CAPTION, WS_EX_APPWINDOW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
    };

    /// The window procedure we wrap (winit's), and which window it was wrapped for.
    static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
    static WRAPPED: AtomicIsize = AtomicIsize::new(0);

    /// Styles the overlay must never have: title bar and its buttons.
    const NO_FRAME: u32 = WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_CAPTION.0;

    fn want_ex(ex: u32) -> u32 {
        // A tool window (no taskbar button, not in Alt+Tab) that clicks don't activate.
        (ex | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) & !WS_EX_APPWINDOW.0
    }

    /// The overlay's own window procedure, in front of winit's. Whatever the window library
    /// does with the styles, there's no title bar: the whole window is the panel.
    unsafe extern "system" fn proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let old: WNDPROC = unsafe { std::mem::transmute(OLD_PROC.load(Ordering::SeqCst)) };
        match msg {
            // No non-client area at all: no title bar can be drawn.
            WM_NCCALCSIZE if wparam.0 != 0 => LRESULT(0),
            // Don't paint an active/inactive title bar.
            WM_NCACTIVATE => LRESULT(1),
            // Clicking a tile doesn't take the keyboard from the app you're in.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // Keep the title bar styles from coming back.
            WM_STYLECHANGING => unsafe {
                let change = &mut *(lparam.0 as *mut STYLESTRUCT);
                let which = wparam.0 as i32;
                if which == GWL_STYLE.0 {
                    change.styleNew &= !NO_FRAME;
                } else if which == GWL_EXSTYLE.0 {
                    change.styleNew = want_ex(change.styleNew);
                }
                CallWindowProcW(old, h, msg, wparam, lparam)
            },
            _ => unsafe { CallWindowProcW(old, h, msg, wparam, lparam) },
        }
    }

    fn hwnd() -> Option<HWND> {
        let h = unsafe { FindWindowW(None, &HSTRING::from(TITLE)) }.ok()?;
        (!h.is_invalid()).then_some(h)
    }

    pub fn foreground() -> Option<HWND> {
        let h = unsafe { GetForegroundWindow() };
        (!h.is_invalid()).then_some(h)
    }

    pub fn restore_foreground(previous: Option<HWND>) {
        if let (Some(prev), Some(me)) = (previous, hwnd()) {
            if prev != me {
                unsafe {
                    let _ = SetForegroundWindow(prev);
                }
            }
        }
    }

    /// Puts the panel in `position` ("top-left" ... "bottom-right") on the screen the mouse is
    /// on, inside the work area (clear of the taskbar), always on top.
    pub fn place(position: &str, _first: bool) {
        let Some(h) = hwnd() else { return };
        unsafe {
            // Every time, not once: showing the window again can bring its title bar back.
            style(h);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let work = info.rcWork;
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let (w, ht) = (r.right - r.left, r.bottom - r.top);
            let gap = EDGE_GAP * GetDpiForWindow(h).max(96) as i32 / 96;
            let (vertical, horizontal) = position.split_once('-').unwrap_or(("bottom", "center"));
            let x = match horizontal {
                "left" => work.left + gap,
                "right" => work.right - w - gap,
                _ => work.left + (work.right - work.left - w) / 2,
            };
            let y = if vertical == "top" { work.top + gap } else { work.bottom - ht - gap };
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Takes the title bar off for good (wraps the window procedure, once per window), and
    /// sets the tool-window styles and frosted glass. Checked on every show and move.
    unsafe fn style(h: HWND) {
        unsafe {
            let mut changed = false;
            if WRAPPED.swap(h.0 as isize, Ordering::SeqCst) != h.0 as isize {
                let new_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = proc;
                let old = SetWindowLongPtrW(h, GWLP_WNDPROC, new_proc as usize as isize);
                OLD_PROC.store(old, Ordering::SeqCst);
                changed = true;
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let st = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            if ex != want_ex(ex) || st & NO_FRAME != 0 {
                SetWindowLongPtrW(h, GWL_EXSTYLE, want_ex(ex) as isize);
                SetWindowLongPtrW(h, GWL_STYLE, (st & !NO_FRAME) as isize);
                changed = true;
            }
            if changed {
                glass(h);
                let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
            }
        }
    }

    /// Frosted glass (Windows 11): the apps behind the panel show through, blurred (acrylic),
    /// with rounded corners and a shadow drawn by Windows. Older Windows ignores these.
    unsafe fn glass(h: HWND) {
        let set = |attr: DWMWINDOWATTRIBUTE, value: u32| unsafe {
            let _ = DwmSetWindowAttribute(h, attr, (&value as *const u32).cast(), 4);
        };
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(h, &margins);
        }
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        // No backdrop, border, rounding or shadow from Windows: the window itself is invisible,
        // only the tiles drawn on it show.
        set(DWMWA_WINDOW_CORNER_PREFERENCE, 1); // DWMWCP_DONOTROUND
        set(DWMWA_SYSTEMBACKDROP_TYPE, 1); // DWMSBT_NONE
        set(DWMWA_BORDER_COLOR, 0xFFFF_FFFE); // DWMWA_COLOR_NONE
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn foreground() -> Option<()> {
        None
    }
    pub fn restore_foreground(_previous: Option<()>) {}
    pub fn place(_position: &str, _first: bool) {}
}
