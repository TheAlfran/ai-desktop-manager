//! Which shortcut tiles are open right now, and closing them from the page.
//!
//! An app tile counts as running while a process started from its program runs; a folder tile
//! while a File Explorer window shows that folder. A plain thread checks every few seconds and
//! tells the UI when the set changes. Websites, files and command tiles are never "running":
//! there's no telling which browser tab, editor or terminal belongs to them.

use crate::shortcuts::{self, Shortcut};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const POLL: Duration = Duration::from_secs(3);
/// How long a resolved .lnk / Steam folder is trusted before it's looked up again.
const MATCHER_TTL: Duration = Duration::from_secs(60);

/// How a tile's processes or windows are recognised.
#[derive(Clone, Debug, PartialEq)]
enum Matcher {
    /// Processes started from this exact program file (lower-case, backslashes).
    Exe(String),
    /// Any process whose program is inside this folder (a Steam game; an app installed with
    /// Squirrel like Discord, whose shortcut runs `Update.exe`), except the updater itself.
    Dir { dir: String, skip: Option<String> },
    /// A Store app: its processes run from `WindowsApps\<name>_<version>_<arch>_<res>_<publisher>\`.
    /// `skip`: programs the package's manifest gives to its other entries or its startup task
    /// (Spotify's Xbox Game Bar widget, CLI, launcher...), which run without the app being open.
    Store { name: String, publisher: String, skip: Vec<String> },
    /// File Explorer windows showing this folder.
    Folder(String),
}

static RUNNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static WAKE: OnceLock<Mutex<mpsc::Sender<()>>> = OnceLock::new();

/// True when the tile with this id was running at the last check.
pub fn is_running(id: &str) -> bool {
    RUNNING.lock().ok().and_then(|r| r.as_ref().map(|s| s.contains(id))).unwrap_or(false)
}

/// Check again now instead of waiting for the next poll (after opening or closing something).
pub fn wake() {
    if let Some(tx) = WAKE.get().and_then(|m| m.lock().ok()) {
        let _ = tx.send(());
    }
}

/// Starts the background check. `changed` runs (on that thread) whenever the running set changes.
pub fn start(changed: impl Fn() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<()>();
    if WAKE.set(Mutex::new(tx)).is_err() {
        return; // already running
    }
    std::thread::spawn(move || {
        let _com = Com::init();
        let mut sys = System::new();
        let mut cache: HashMap<(String, String), Option<Matcher>> = HashMap::new();
        let mut cache_age = Instant::now();
        loop {
            if cache_age.elapsed() > MATCHER_TTL {
                cache.clear();
                cache_age = Instant::now();
            }
            let items = shortcuts::list();
            let matchers: Vec<(String, Matcher)> = items
                .iter()
                .filter_map(|s| {
                    let m = cache.entry((s.target.clone(), s.args.clone())).or_insert_with(|| matcher(s)).clone()?;
                    Some((s.id.clone(), m))
                })
                .collect();
            let procs = processes(&mut sys);
            let folders = if matchers.iter().any(|(_, m)| matches!(m, Matcher::Folder(_))) {
                explorer_folders()
            } else {
                Vec::new()
            };
            let now: HashSet<String> = matchers
                .iter()
                .filter(|(_, m)| match m {
                    Matcher::Folder(f) => folders.iter().any(|w| w == f),
                    m => procs.iter().any(|(_, exe)| exe_matches(m, exe)),
                })
                .map(|(id, _)| id.clone())
                .collect();
            let differs = {
                let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                let differs = r.as_ref() != Some(&now);
                *r = Some(now);
                differs
            };
            if differs {
                changed();
            }
            // Sleep until the next poll, or sooner when woken; drain extra wake-ups.
            if rx.recv_timeout(POLL).is_ok() {
                std::thread::sleep(Duration::from_millis(400)); // let a just-closed window go
                while rx.try_recv().is_ok() {}
            }
        }
    });
}

/// Closes what a tile opened. Folders: their File Explorer windows. Apps: `force` = false asks
/// each of its windows to close (WM_CLOSE, like clicking X, so it can ask to save);
/// `force` = true ends its processes. Returns a line for the status bar.
pub fn quit(item: &Shortcut, force: bool) -> String {
    let _com = Com::init();
    let name = &item.name;
    let Some(m) = matcher(item) else {
        return format!("Can't tell which windows belong to {name}.");
    };
    let msg = match &m {
        Matcher::Folder(f) => {
            let n = close_explorer_windows(f);
            if n == 0 { format!("{name} isn't open.") } else { format!("Closed {name}.") }
        }
        m => {
            let mut sys = System::new();
            let pids: HashSet<Pid> =
                processes(&mut sys).into_iter().filter(|(_, exe)| exe_matches(m, exe)).map(|(p, _)| p).collect();
            if pids.is_empty() {
                format!("{name} isn't running.")
            } else if force {
                let ended = pids.iter().filter(|p| sys.process(**p).is_some_and(|p| p.kill())).count();
                if ended == pids.len() {
                    format!("Force-quit {name}.")
                } else {
                    format!("Couldn't end every part of {name} (some may need administrator rights).")
                }
            } else {
                let n = close_windows_of(&pids);
                if n == 0 {
                    format!("{name} has no open windows (it may be in the system tray). Use Force quit to end it.")
                } else {
                    format!("Asked {name} to close.")
                }
            }
        }
    };
    wake();
    msg
}

/// Lower-case, backslashes, no trailing separator: how paths are compared here.
fn norm(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn matcher(s: &Shortcut) -> Option<Matcher> {
    if !s.args.trim().is_empty() {
        return None; // commands: can't tell which terminal is theirs
    }
    if let Some(id) = shortcuts::store_app_id(&s.target) {
        let (family, app) = id.split_once('!')?;
        let (name, publisher) = family.rsplit_once('_')?;
        let skip = store_package_dir(family)
            .and_then(|dir| std::fs::read_to_string(dir.join("AppxManifest.xml")).ok())
            .map(|xml| manifest_helpers(&xml, app))
            .unwrap_or_default();
        return Some(Matcher::Store { name: name.to_lowercase(), publisher: publisher.to_lowercase(), skip });
    }
    let target = Path::new(&s.target);
    match shortcuts::kind(&s.target) {
        "folder" => Some(Matcher::Folder(norm(target))),
        "game" => steam_game_dir(&s.target).map(|d| Matcher::Dir { dir: norm(&d), skip: None }),
        "app" => {
            let ext = target.extension()?.to_string_lossy().to_lowercase();
            match ext.as_str() {
                "exe" => program_matcher(target, ""),
                "lnk" => {
                    let (path, args) = resolve_lnk(target)?;
                    if path.is_dir() {
                        Some(Matcher::Folder(norm(&path)))
                    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                        program_matcher(&path, &args)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Usually the program itself. Squirrel installs (Discord, Slack, Teams classic…) start through
/// `Update.exe --processStart X.exe`, which runs the real app from a versioned subfolder.
fn program_matcher(exe: &Path, args: &str) -> Option<Matcher> {
    let file = exe.file_name()?.to_string_lossy().to_lowercase();
    if file == "update.exe" || args.to_lowercase().contains("--processstart") {
        let dir = norm(exe.parent()?);
        // Never a whole drive or a shared system folder.
        if dir.matches('\\').count() < 2 || dir.contains("\\windows\\") {
            return None;
        }
        return Some(Matcher::Dir { dir, skip: Some(file) });
    }
    Some(Matcher::Exe(norm(exe)))
}

fn exe_matches(m: &Matcher, exe: &str) -> bool {
    match m {
        Matcher::Exe(p) => exe == p,
        Matcher::Dir { dir, skip } => {
            exe.len() > dir.len() + 1
                && exe.starts_with(dir.as_str())
                && exe.as_bytes()[dir.len()] == b'\\'
                // Only the stub right in the folder; the real app is in a subfolder (app-1.0.9\…).
                && skip.as_deref().is_none_or(|s| exe[dir.len() + 1..] != *s)
        }
        Matcher::Store { name, publisher, skip } => exe
            .split_once("\\windowsapps\\")
            .and_then(|(_, rest)| rest.split_once('\\'))
            .is_some_and(|(pkg, file)| {
                pkg.starts_with(&format!("{name}_"))
                    && pkg.ends_with(&format!("_{publisher}"))
                    && !skip.iter().any(|s| s == file)
            }),
        Matcher::Folder(_) => false,
    }
}

/// Every process with a known program path, as (pid, normalised path).
fn processes(sys: &mut System) -> Vec<(Pid, String)> {
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
    );
    sys.processes().iter().filter_map(|(pid, p)| Some((*pid, norm(p.exe()?)))).collect()
}

/// Programs in a Store package that run without the app `app` being open: those of the
/// package's other `<Application>` entries (a Game Bar widget, a CLI…) and of its startup task.
/// Lower-case, backslashes, relative to the package folder. (The app's own entry can't be used to
/// find *its* program instead: Spotify's names a small launcher that starts the real Spotify.exe.)
fn manifest_helpers(xml: &str, app: &str) -> Vec<String> {
    let attr = |tag: &str, key: &str| -> Option<String> {
        let start = tag.find(&format!(" {key}=\""))? + key.len() + 3;
        let len = tag[start..].find('"')?;
        Some(tag[start..start + len].replace('/', "\\").to_lowercase())
    };
    let tags = xml.split('<').map(|t| t.split('>').next().unwrap_or(""));
    let mut own = None;
    let mut helpers = Vec::new();
    for tag in tags {
        let Some(exe) = attr(tag, "Executable") else { continue };
        if tag.starts_with("Application ") {
            if attr(tag, "Id").is_some_and(|id| id.eq_ignore_ascii_case(app)) {
                own = Some(exe);
            } else {
                helpers.push(exe);
            }
        } else if tag.contains("Category=\"windows.startupTask\"") {
            helpers.push(exe);
        }
    }
    helpers.retain(|e| Some(e) != own.as_ref());
    helpers.sort();
    helpers.dedup();
    helpers
}

/// Where a Store package is installed (`C:\Program Files\WindowsApps\<full name>`), from its family name.
#[cfg(windows)]
fn store_package_dir(family: &str) -> Option<PathBuf> {
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    unsafe {
        let family = HSTRING::from(family);
        let (mut count, mut len) = (0u32, 0u32);
        let _ = GetPackagesByPackageFamily(&family, &mut count, None, &mut len, None);
        if count == 0 || len == 0 {
            return None;
        }
        let mut names = vec![PWSTR::null(); count as usize];
        let mut buf = vec![0u16; len as usize];
        if GetPackagesByPackageFamily(&family, &mut count, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(buf.as_mut_ptr())))
            != ERROR_SUCCESS
        {
            return None;
        }
        let full = names.first()?;
        let mut plen = 0u32;
        let _ = GetPackagePathByFullName(PCWSTR(full.0), &mut plen, None);
        let mut path = vec![0u16; plen.max(1) as usize];
        if GetPackagePathByFullName(PCWSTR(full.0), &mut plen, Some(PWSTR(path.as_mut_ptr()))) != ERROR_SUCCESS {
            return None;
        }
        Some(PathBuf::from(from_wide(&path)))
    }
}

#[cfg(not(windows))]
fn store_package_dir(_: &str) -> Option<PathBuf> {
    None
}

/// A Steam game's install folder: `<library>\steamapps\common\<installdir>`, where the library
/// is whichever of Steam's libraries holds `appmanifest_<id>.acf`.
fn steam_game_dir(target: &str) -> Option<PathBuf> {
    let id = shortcuts::steam_app_id(target)?;
    let root = shortcuts::steam_root(target);
    let mut libraries = vec![root.clone()];
    if let Ok(text) = std::fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf")) {
        libraries.extend(vdf_values(&text, "path").map(PathBuf::from));
    }
    libraries.into_iter().find_map(|lib| {
        let manifest = std::fs::read_to_string(lib.join("steamapps").join(format!("appmanifest_{id}.acf"))).ok()?;
        let dir = vdf_values(&manifest, "installdir").next()?;
        let path = lib.join(r"steamapps\common").join(dir);
        path.is_dir().then_some(path)
    })
}

/// Values of `"key"  "value"` lines in a Steam .vdf/.acf file (backslashes unescaped).
fn vdf_values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    text.lines().filter_map(move |line| {
        let parts: Vec<&str> = line.split('"').collect();
        (parts.len() >= 5 && parts[1].eq_ignore_ascii_case(key) && !parts[3].is_empty())
            .then(|| parts[3].replace("\\\\", "\\"))
    })
}

/// `file:///C:/Users/me/My%20Stuff` → `c:\users\me\my stuff` (normalised). Other URLs → None.
fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:///")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(norm(Path::new(&String::from_utf8_lossy(&out).into_owned())))
}

// ---- Windows: COM, shortcuts, File Explorer windows, closing windows ---------

/// COM for this thread while it's alive (needed for .lnk files and File Explorer's windows).
struct Com(bool);

impl Com {
    fn init() -> Self {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            return Com(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
        }
        #[allow(unreachable_code)]
        Com(false)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(windows)]
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// What a .lnk shortcut points at: (program or folder, its arguments).
#[cfg(windows)]
fn resolve_lnk(lnk: &Path) -> Option<(PathBuf, String)> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
        let mut args = [0u16; 1024];
        let _ = link.GetArguments(&mut args);
        let path = from_wide(&path);
        (!path.is_empty()).then(|| (PathBuf::from(path), from_wide(&args)))
    }
}

#[cfg(not(windows))]
fn resolve_lnk(_: &Path) -> Option<(PathBuf, String)> {
    None
}

/// File Explorer windows (and tabs) as (folder they show, the window).
#[cfg(windows)]
fn explorer_windows() -> Vec<(String, windows::Win32::UI::Shell::IWebBrowser2)> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellWindows, IWebBrowser2, ShellWindows};
    let mut out = Vec::new();
    unsafe {
        let Ok(list) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_ALL) else { return out };
        let count = list.Count().unwrap_or(0);
        for i in 0..count {
            let Ok(disp) = list.Item(&VARIANT::from(i)) else { continue };
            let Ok(browser) = disp.cast::<IWebBrowser2>() else { continue };
            let Ok(url) = browser.LocationURL() else { continue };
            if let Some(path) = file_url_path(&url.to_string()) {
                out.push((path, browser));
            }
        }
    }
    out
}

#[cfg(windows)]
fn explorer_folders() -> Vec<String> {
    explorer_windows().into_iter().map(|(p, _)| p).collect()
}

#[cfg(windows)]
fn close_explorer_windows(folder: &str) -> usize {
    explorer_windows().into_iter().filter(|(p, _)| p == folder).filter(|(_, w)| unsafe { w.Quit().is_ok() }).count()
}

/// Every top-level window, front to back (z-order).
#[cfg(windows)]
fn all_windows() -> Vec<windows::Win32::Foundation::HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let mut found: Vec<HWND> = Vec::new();
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        found.push(hwnd);
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut Vec<HWND> as isize));
    }
    found
}

#[cfg(windows)]
fn window_pid(h: windows::Win32::Foundation::HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// A window you'd see on the taskbar: visible, not hidden away by Windows (cloaked: other
/// desktops, suspended Store apps), top-level (no owner), titled, and not a tool window.
#[cfg(windows)]
fn is_main_window(h: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowLongW, GetWindowTextLengthW, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
    };
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        IsWindowVisible(h).as_bool()
            && cloaked == 0
            && GetWindow(h, GW_OWNER).map_or(true, |o| o.is_invalid())
            && GetWindowTextLengthW(h) > 0
            && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
    }
}

/// The main windows of these processes, front-most first.
#[cfg(windows)]
fn app_windows(pids: &HashSet<Pid>) -> Vec<windows::Win32::Foundation::HWND> {
    all_windows().into_iter().filter(|&h| pids.contains(&Pid::from_u32(window_pid(h))) && is_main_window(h)).collect()
}

/// The window that was in front before this app: the front-most window on screen (not
/// minimised) that isn't one of ours. Clicking a tile puts this app in front, so the window you
/// were just using sits right behind it, like the taskbar's "last active" window.
#[cfg(windows)]
fn front_window_but_ours() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::IsIconic;
    let me = std::process::id();
    all_windows().into_iter().find(|&h| window_pid(h) != me && is_main_window(h) && !unsafe { IsIconic(h) }.as_bool())
}

/// Posts WM_CLOSE to each of these processes' windows. Returns how many.
#[cfg(windows)]
fn close_windows_of(pids: &HashSet<Pid>) -> usize {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    app_windows(pids).into_iter().filter(|&h| unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()).count()
}

/// What clicking a tile did to its open window.
enum Toggled {
    /// It had no window (not running, or only in the tray): open it the normal way.
    NoWindow,
    Raised,
    Minimized,
}

/// Like clicking an app on the taskbar: if the tile's window was the one in front, minimise it;
/// otherwise restore it if minimised and bring it to the front.
#[cfg(windows)]
fn toggle_window(m: &Matcher) -> Toggled {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_MINIMIZE, SW_RESTORE, SW_SHOW};
    let windows: Vec<HWND> = match m {
        Matcher::Folder(f) => explorer_windows()
            .into_iter()
            .filter(|(p, _)| p == f)
            .filter_map(|(_, w)| unsafe { w.HWND() }.ok().filter(|h| h.0 != 0).map(|h| HWND(h.0 as *mut _)))
            .collect(),
        m => {
            let mut sys = System::new();
            let pids: HashSet<Pid> =
                processes(&mut sys).into_iter().filter(|(_, exe)| exe_matches(m, exe)).map(|(p, _)| p).collect();
            app_windows(&pids)
        }
    };
    let Some(&first) = windows.first() else { return Toggled::NoWindow };
    unsafe {
        if let Some(front) = front_window_but_ours().filter(|f| windows.contains(f)) {
            let _ = ShowWindow(front, SW_MINIMIZE);
            return Toggled::Minimized;
        }
        // Folders come from File Explorer's own list, not z-order: prefer one that's on screen.
        let h = windows.iter().copied().find(|&h| !IsIconic(h).as_bool()).unwrap_or(first);
        let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(h);
    }
    Toggled::Raised
}

#[cfg(not(windows))]
fn toggle_window(_: &Matcher) -> Toggled {
    Toggled::NoWindow
}

/// A tile was clicked. Already open: bring its window to the front, or minimise it if it was
/// already the one in front (like the taskbar); this also stops Chrome and folders opening a new
/// window each time. Not open: open it. Returns a line for the status bar.
pub fn open(item: &Shortcut) -> String {
    let _com = Com::init();
    let msg = match matcher(item).map(|m| toggle_window(&m)) {
        Some(Toggled::Raised) => format!("Switched to {}.", item.name),
        Some(Toggled::Minimized) => format!("Minimized {}.", item.name),
        _ => shortcuts::launch(&item.target, &item.args),
    };
    wake();
    msg
}

#[cfg(not(windows))]
fn explorer_folders() -> Vec<String> {
    Vec::new()
}
#[cfg(not(windows))]
fn close_explorer_windows(_: &str) -> usize {
    0
}
#[cfg(not(windows))]
fn close_windows_of(_: &HashSet<Pid>) -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_become_paths() {
        assert_eq!(file_url_path("file:///C:/Users/Me/My%20Stuff").as_deref(), Some(r"c:\users\me\my stuff"));
        assert_eq!(file_url_path("file:///D:/").as_deref(), Some("d:"));
        assert_eq!(file_url_path("https://example.com"), None);
        assert_eq!(file_url_path(""), None);
    }

    #[test]
    fn programs_match_their_processes() {
        let chrome = Matcher::Exe(r"c:\program files\google\chrome\application\chrome.exe".into());
        assert!(exe_matches(&chrome, r"c:\program files\google\chrome\application\chrome.exe"));
        assert!(!exe_matches(&chrome, r"c:\program files\google\chrome\application\other.exe"));

        let discord = program_matcher(Path::new(r"C:\Users\me\AppData\Local\Discord\Update.exe"), "--processStart Discord.exe").unwrap();
        assert!(exe_matches(&discord, r"c:\users\me\appdata\local\discord\app-1.0.9\discord.exe"));
        assert!(!exe_matches(&discord, r"c:\users\me\appdata\local\discord\update.exe"));
        assert!(!exe_matches(&discord, r"c:\users\me\appdata\local\discordx\discord.exe"));
        // Discord's own shortcut runs the Discord.exe stub at the top; the real app is in app-*.
        let stub = program_matcher(Path::new(r"C:\Users\me\AppData\Local\Discord\Discord.exe"), "--processStart Discord.exe").unwrap();
        assert!(exe_matches(&stub, r"c:\users\me\appdata\local\discord\app-1.0.9\discord.exe"));
        assert!(!exe_matches(&stub, r"c:\users\me\appdata\local\discord\discord.exe"));

        let spotify = Matcher::Store {
            name: "spotifyab.spotifymusic".into(),
            publisher: "zpdnekdrzrea0".into(),
            skip: vec!["spotifyxboxgamebarwebview.exe".into()],
        };
        let pkg = r"c:\program files\windowsapps\spotifyab.spotifymusic_1.250.1_x64__zpdnekdrzrea0";
        assert!(exe_matches(&spotify, &format!(r"{pkg}\spotify.exe")));
        // Its Xbox Game Bar widget keeps running in the background: not the app.
        assert!(!exe_matches(&spotify, &format!(r"{pkg}\spotifyxboxgamebarwebview.exe")));
        assert!(!exe_matches(&spotify, r"c:\program files\windowsapps\other_1.0_x64__zpdnekdrzrea0\spotify.exe"));
    }

    #[test]
    fn manifest_lists_background_helpers() {
        // Trimmed from Spotify's real AppxManifest.xml.
        let xml = r#"<Package><Applications>
            <Application Id="Spotify" Executable="SpotifyMigrator.exe" EntryPoint="Windows.FullTrustApplication">
              <desktop2:FirewallRules Executable="Spotify.exe">
              <desktop:Extension Category="windows.startupTask" Executable="SpotifyStartupTask.exe" EntryPoint="x">
              <com:ExeServer Executable="Spotify.exe" DisplayName="Spotify" Arguments="-ToastActivated">
            </Application>
            <Application Id="SpotifyCli" Executable="spotify_cli.exe" EntryPoint="x"></Application>
            <Application Id="Widget" Executable="SpotifyXboxGamebarWebView.exe" EntryPoint="x"></Application>
            </Applications></Package>"#;
        assert_eq!(
            manifest_helpers(xml, "Spotify"),
            vec!["spotify_cli.exe", "spotifystartuptask.exe", "spotifyxboxgamebarwebview.exe"]
        );
    }

    #[test]
    fn steam_vdf_values() {
        let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}";
        assert_eq!(vdf_values(text, "path").collect::<Vec<_>>(), vec![r"D:\SteamLibrary".to_string()]);
    }

    // Opens the saved tile named in LIVE_TILE, as a click would: cargo test live_open -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_open() {
        let name = std::env::var("LIVE_TILE").expect("set LIVE_TILE");
        let item = shortcuts::list().into_iter().find(|s| s.name == name).expect("no such tile");
        println!("RESULT: {}", open(&item));
    }

    // Prints what each saved shortcut matches and whether it runs: cargo test live_shortcuts -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_shortcuts() {
        let _com = Com::init();
        let mut sys = System::new();
        let procs = processes(&mut sys);
        let folders = explorer_folders();
        println!("explorer windows: {folders:?}");
        for s in shortcuts::list() {
            let m = matcher(&s);
            let on = match &m {
                Some(Matcher::Folder(f)) => folders.contains(f),
                Some(m) => procs.iter().any(|(_, e)| exe_matches(m, e)),
                None => false,
            };
            println!("{:<22} running={on:<5} {m:?}", s.name);
        }
    }

    #[test]
    fn commands_and_links_are_never_running() {
        let s = |target: &str, args: &str| Shortcut { id: "x".into(), name: "x".into(), target: target.into(), args: args.into(), pos: None };
        assert_eq!(matcher(&s("wt.exe", "-p Ubuntu")), None);
        assert_eq!(matcher(&s("https://example.com", "")), None);
        assert!(matches!(
            matcher(&s(r"shell:AppsFolder\SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "")),
            Some(Matcher::Store { name, publisher, .. }) if name == "spotifyab.spotifymusic" && publisher == "zpdnekdrzrea0"
        ));
    }
}
