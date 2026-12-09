//! Hard safety rules, enforced in code rather than just asked of Claude.
//!
//! - Every tool that changes something goes through the approval dialog
//!   (see `tools::needs_approval`).
//! - System and app folders can't be changed, and key folders (drive roots,
//!   the home folder, Desktop, Documents…) can't be moved or deleted themselves.
//! - Opening a file never runs a program or script.
//! - Deleting only ever sends to the Recycle Bin, and is refused wherever
//!   Windows would delete permanently instead.

use anyhow::{anyhow, bail, Result};
use std::path::{Component, Path, PathBuf, Prefix};

/// Shown on the Tools and About pages.
pub const RULES: &[&str] = &[
    "Every change asks for your approval first: creating folders, moving, opening, deleting, and adding or removing shortcuts.",
    "A shortcut that runs a command shows you the exact command line before you approve it, and Claude only adds commands you asked for.",
    "Scanning never deletes. Only when you ask to delete does a Delete button appear in the chat, and clicking it still asks yes or no.",
    "Delete only sends to the Recycle Bin, so you can restore it. Nothing is ever deleted permanently.",
    "Deleting is refused on drives without a Recycle Bin (USB, network), for items too big for it, and when the Recycle Bin is turned off.",
    "Moves never overwrite an existing file.",
    "Windows, Program Files, ProgramData, this app's own folder and its source-code project folder can't be changed. AppData can't be changed either, with two exceptions that can be deleted (with your approval): files and folders inside your user Temp folder, and folders left behind by an app that is no longer installed (only ones the app-leftover scan found).",
    "Drive roots and your main folders (home, Desktop, Documents, Downloads, Pictures, Videos, Music) can't be moved or deleted. What's inside them can.",
    "A folder that contains a protected folder can't be moved or deleted either, and neither can hidden settings folders in your home folder (like .claude and .ssh) or your PowerShell profile folders.",
    "Paths are checked after following shortcuts and links, so a link can't lead into a protected folder. Network paths, device paths and odd names (ending in a dot or space, or containing :, *, ?) are refused.",
    "Opening a file never runs a program or script (.exe, .bat, .ps1, .msi, shortcuts, internet shortcuts, macro documents…).",
    "Each change is checked again right before it happens, after you approve it.",
];

/// How a path is about to be used.
#[derive(Clone, Copy, PartialEq)]
pub enum Use {
    /// Moved away.
    Source,
    /// Sent to the Recycle Bin. Like `Source`, except your AppData contents may be deleted.
    Delete,
    /// Created, or moved into.
    Destination,
}

/// Lower-case, backslash-separated, no trailing separator (except a bare drive root), no `\\?\`.
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_lowercase();
    let trimmed = s.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

fn is_inside(path: &str, base: &str) -> bool {
    path == base || path.strip_prefix(base).is_some_and(|rest| rest.starts_with('\\') || base.ends_with('\\'))
}

/// Folders where nothing may be changed, on any drive (checked by their name under the drive root).
const SYSTEM_TOP_FOLDERS: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "boot",
    "perflogs",
];

/// `norm(path)`, plus the same path with links and short (8.3) names resolved, when that differs.
fn norm_forms(path: &Path) -> Vec<String> {
    let mut out = vec![norm(path)];
    if let Ok(real) = std::fs::canonicalize(path) {
        let real = norm(&real);
        if !out.contains(&real) {
            out.push(real);
        }
    }
    out
}

fn protected_trees() -> Vec<String> {
    let mut out = Vec::new();
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            out.extend(norm_forms(Path::new(&v)));
        }
    }
    if let Some(home) = dirs::home_dir() {
        out.extend(norm_forms(&home.join("AppData")));
    }
    // PowerShell runs a profile script from these folders every time it starts.
    if let Some(docs) = dirs::document_dir() {
        for sub in ["WindowsPowerShell", "PowerShell"] {
            out.extend(norm_forms(&docs.join(sub)));
        }
    }
    // The project folder this app was built from (source code, .env, skills): protected too, so a
    // dev copy can't be used to move or delete its own code. A path that doesn't exist elsewhere is harmless.
    out.extend(norm_forms(Path::new(env!("CARGO_MANIFEST_DIR"))));
    // This app's own files.
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        out.extend(norm_forms(&dir));
    }
    out
}

// ---- Leftovers of uninstalled apps --------------------------------------------
//
// `find_app_leftovers` registers folders here, but only for an app it found to be uninstalled.
// A registered folder (and what's inside it) can then be deleted even though it's in AppData or
// ProgramData. Nothing else in those places can, and the registration expires.

static LEFTOVERS: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
const LEFTOVER_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Names (letters and digits only, lower-case) that are never leftovers: Windows itself, shared
/// vendor folders, and the folders of Claude and this app.
const NEVER_LEFTOVER: &[&str] = &[
    "microsoft", "windows", "packages", "temp", "programs", "publishers", "virtualstore", "d3dscache",
    "connecteddevicesplatform", "comms", "history", "applicationdata", "claude", "claudecode", "anthropic",
    "aidesktopmanager", "nvidia", "intel", "amd", "google", "mozilla", "packagecache", "ssh", "microsoftedge",
];

/// Where leftovers may sit: directly inside one of these folders.
fn leftover_roots() -> Vec<String> {
    let mut out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        for sub in [r"AppData\Local", r"AppData\Roaming", r"AppData\LocalLow", r"AppData\Local\Programs"] {
            out.push(norm(&home.join(sub)));
        }
    }
    if let Some(pd) = std::env::var_os("ProgramData") {
        out.push(norm(Path::new(&pd)));
    }
    out
}

pub fn simple_name(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Lets `path` be deleted as the leftover of an uninstalled app. Refuses anything that isn't a
/// plain folder or file directly inside an allowed root, shared/system names, and links.
pub fn allow_leftover(path: &Path) -> Result<()> {
    let p = norm(path);
    let parent = path.parent().map(norm).unwrap_or_default();
    if !leftover_roots().contains(&parent) {
        bail!("{} isn't directly inside AppData or ProgramData.", path.display());
    }
    let name = path.file_name().map(|n| simple_name(&n.to_string_lossy())).unwrap_or_default();
    if name.is_empty() || NEVER_LEFTOVER.contains(&name.as_str()) || name.starts_with("microsoft") {
        bail!("{} is a shared or system folder, not an app's leftover.", path.display());
    }
    #[cfg(windows)]
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            bail!("{} is a link, not a real folder.", path.display()); // could point anywhere
        }
    }
    let mut list = LEFTOVERS.lock().unwrap();
    list.retain(|(_, at)| at.elapsed() < LEFTOVER_TTL);
    // Register the path as typed and as Windows resolves it (long name), so both forms match.
    for form in norm_forms(path).into_iter().chain(std::iter::once(p)) {
        if !list.iter().any(|(q, _)| *q == form) {
            list.push((form, std::time::Instant::now()));
        }
    }
    Ok(())
}

fn is_registered_leftover(p: &str) -> bool {
    let mut list = LEFTOVERS.lock().unwrap();
    list.retain(|(_, at)| at.elapsed() < LEFTOVER_TTL);
    list.iter().any(|(q, _)| is_inside(p, q))
}

/// The current user's Temp folder(s): `%TEMP%` and `%LOCALAPPDATA%\Temp`.
fn user_temp_folders() -> Vec<String> {
    let mut out = norm_forms(&std::env::temp_dir());
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        out.extend(norm_forms(&Path::new(&local).join("Temp")));
    }
    out
}

/// True for something *inside* the user's Temp folder (not the folder itself).
fn is_in_user_temp(p: &str) -> bool {
    user_temp_folders().iter().any(|t| p != t && is_inside(p, t))
}

fn key_folders() -> Vec<String> {
    let mut out: Vec<PathBuf> = [
        dirs::home_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::download_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::audio_dir(),
        dirs::public_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let Some(users) = dirs::home_dir().and_then(|h| h.parent().map(Path::to_path_buf)) {
        out.push(users);
    }
    if let Some(od) = std::env::var_os("OneDrive") {
        out.push(PathBuf::from(od));
    }
    out.iter().map(|p| norm(p)).collect()
}

/// Windows device names that must never be used as a file or folder name.
const RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2",
    "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Refuses path shapes Windows treats specially, which a plain text comparison could be fooled by:
/// network and device paths, `C:\Windows.` (trailing dot or space), `file:stream`, wildcards, `CON`.
fn check_shape(path: &Path) -> Result<()> {
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            bail!("network, device and special paths aren't allowed: {}", path.display());
        }
    }
    for c in path.components() {
        let Component::Normal(name) = c else { continue };
        let name = name.to_string_lossy();
        if name.ends_with('.') || name.ends_with(' ') {
            bail!("names ending in a dot or a space aren't allowed: {}", path.display());
        }
        if name.contains([':', '*', '?', '"', '<', '>', '|']) {
            bail!("names can't contain : * ? \" < > | ({})", path.display());
        }
        let stem = name.split('.').next().unwrap_or_default().to_lowercase();
        if RESERVED_NAMES.contains(&stem.as_str()) {
            bail!("{name} is a reserved Windows device name");
        }
    }
    Ok(())
}

/// The path with every folder above its last name resolved through links and short (8.3) names,
/// so `Downloads\link\file` (where `link` points into C:\Windows) is judged by where it really is.
/// The last name itself is left alone: moving or deleting a link only affects the link.
fn resolve_parents(path: &Path) -> PathBuf {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return path.to_path_buf() };
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = parent.to_path_buf();
    let base = loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            break real;
        }
        // This folder doesn't exist (yet): resolve the closest one that does.
        match (cur.parent().map(Path::to_path_buf), cur.file_name().map(|n| n.to_owned())) {
            (Some(up), Some(n)) => {
                tail.push(n);
                cur = up;
            }
            _ => break cur,
        }
    };
    let mut out = base;
    out.extend(tail.iter().rev());
    out.push(name);
    out
}

/// Refuses paths that must never be changed. `Source` and `Delete` also protect the key folders themselves.
/// The path is judged as typed and again after resolving links and short names.
pub fn check_changeable(path: &Path, usage: Use) -> Result<()> {
    check_shape(path)?;
    check_one(path, usage)?;
    let real = resolve_parents(path);
    if norm(&real) != norm(path) {
        check_one(&real, usage).map_err(|e| anyhow!("{e:#} (the path leads to {})", real.display()))?;
    }
    Ok(())
}

fn check_one(path: &Path, usage: Use) -> Result<()> {
    if path.components().any(|c| c == Component::ParentDir) {
        bail!("paths with '..' aren't allowed: {}", path.display());
    }
    let p = norm(path);

    // Hidden settings folders in the home folder (.claude holds the Claude CLI's login and hooks, .ssh your keys).
    if let Some(home) = dirs::home_dir() {
        if let Some(rest) = p.strip_prefix(&format!("{}\\", norm(&home))) {
            if rest.starts_with('.') {
                bail!("{} is a hidden settings folder in your home folder; it can't be changed.", path.display());
            }
        }
    }
    // A folder that holds a protected folder can't be moved or deleted either (it would take it along).
    if usage != Use::Destination {
        for base in protected_trees() {
            if p != base && is_inside(&base, &p) {
                bail!("{} contains a protected folder ({base}); it can't be moved or deleted.", path.display());
            }
        }
    }

    // Leftovers of an app that's no longer installed (found by `find_app_leftovers`).
    if usage == Use::Delete && is_registered_leftover(&p) {
        return Ok(());
    }

    // System folders on any drive: X:\Windows, X:\Program Files, …
    let mut parts = path.components().filter(|c| matches!(c, Component::Normal(_)));
    if let Some(Component::Normal(top)) = parts.next() {
        if SYSTEM_TOP_FOLDERS.contains(&top.to_string_lossy().to_lowercase().as_str()) {
            bail!("{} is a protected system location; it can't be changed.", path.display());
        }
    }
    let appdata = dirs::home_dir().map(|h| norm(&h.join("AppData")));
    for base in protected_trees() {
        if is_inside(&p, &base) {
            // Exception: items inside your own Temp folder may be deleted (never moved or created there,
            // and never the folder itself). The rest of AppData, Windows and Program Files stay blocked.
            if usage == Use::Delete && appdata.as_deref() == Some(base.as_str()) && is_in_user_temp(&p) {
                continue;
            }
            bail!("{} is inside a protected folder ({base}); it can't be changed.", path.display());
        }
    }
    if usage != Use::Destination {
        if path.parent().is_none() || (p.len() == 3 && p.ends_with(":\\")) {
            bail!("{} is a whole drive; it can't be moved or deleted.", path.display());
        }
        if key_folders().contains(&p) {
            bail!(
                "{} is one of your main folders; it can't be moved or deleted itself (what's inside it can).",
                path.display()
            );
        }
    }
    Ok(())
}

/// File types that would run something when opened.
const RUNNABLE: &[&str] = &[
    "exe", "com", "scr", "msi", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "bat", "cmd", "ps1",
    "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "cpl", "msc", "reg", "jar", "lnk", "pif", "scf",
    "application", "appref-ms", "gadget", "inf", "sys", "dll", "ocx", "url", "website", "chm", "hlp", "library-ms",
    "search-ms", "settingcontent-ms", "diagcab", "diagpkg", "xll", "wll", "iqy", "slk", "jnlp", "mst", "msp", "ps1xml",
    "psd1", "psc1", "ps2", "vb", "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "ppsm", "sldm",
    "py", "pyw", "pyz", "rb", "pl", "sh", "bash",
];

pub fn check_openable(path: &Path) -> Result<()> {
    check_shape(path)?; // `setup.exe.` would otherwise look like it has no extension
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    if RUNNABLE.contains(&ext.as_str()) {
        bail!(
            "{} would run a program or script, which isn't allowed. The user can open it themselves.",
            path.display()
        );
    }
    Ok(())
}

// ---- Recycle Bin checks ---------------------------------------------------

#[cfg(windows)]
mod win {
    use anyhow::{anyhow, bail, Result};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    };
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};

    const DRIVE_FIXED: u32 = 3;
    const BITBUCKET: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket";
    const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";

    fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
        let (key, value) = (wide(key), wide(value));
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let rc = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        (rc == 0).then_some(data)
    }

    pub struct Volume {
        pub root: String,
        capacity: u64,
    }

    /// Checks that `path` sits on a drive whose Recycle Bin will really keep it.
    pub fn recycle_volume(path: &Path) -> Result<Volume> {
        let p = wide(path);
        let mut root = [0u16; 300];
        if unsafe { GetVolumePathNameW(p.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
            bail!("couldn't find which drive {} is on", path.display());
        }
        let root_text = from_wide(&root);
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            bail!(
                "{} is on a removable or network drive ({root_text}), which has no Recycle Bin. Deleting there \
                 would be permanent, so it isn't allowed. Move it to an Archive folder instead.",
                path.display()
            );
        }

        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if reg_dword(hive, POLICIES, "NoRecycleFiles") == Some(1) {
                bail!("The Recycle Bin is turned off by a policy on this PC, so deleting would be permanent. Not allowed.");
            }
        }

        let mut vol = [0u16; 100];
        let guid = if unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), vol.as_mut_ptr(), vol.len() as u32) } != 0 {
            let name = from_wide(&vol); // \\?\Volume{GUID}\
            match (name.find('{'), name.find('}')) {
                (Some(a), Some(b)) if b > a => Some(name[a..=b].to_string()),
                _ => None,
            }
        } else {
            None
        };
        let vol_key = guid.map(|g| format!(r"{BITBUCKET}\Volume\{g}"));

        let nuke = vol_key
            .as_deref()
            .and_then(|k| reg_dword(HKEY_CURRENT_USER, k, "NukeOnDelete"))
            .or_else(|| reg_dword(HKEY_CURRENT_USER, BITBUCKET, "NukeOnDelete"));
        if nuke == Some(1) {
            bail!(
                "The Recycle Bin is set to \"Don't move files to the Recycle Bin\" for drive {root_text}, so deleting \
                 would be permanent. Not allowed. (Change it in Recycle Bin > Properties.)"
            );
        }

        let capacity = match vol_key.as_deref().and_then(|k| reg_dword(HKEY_CURRENT_USER, k, "MaxCapacity")) {
            Some(mb) => u64::from(mb) * 1024 * 1024,
            None => {
                // Unknown limit: assume Windows' smallest default, 5% of the drive.
                let mut total = 0u64;
                let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), std::ptr::null_mut(), &mut total, std::ptr::null_mut()) };
                if ok == 0 {
                    return Err(anyhow!("couldn't read the size of drive {root_text}"));
                }
                total / 20
            }
        };
        Ok(Volume { root: root_text, capacity })
    }

    impl Volume {
        pub fn check_fits(&self, bytes: u64) -> Result<()> {
            if bytes > self.capacity {
                bail!(
                    "That's {} in total, more than the Recycle Bin on {} can hold ({}). Windows would delete it \
                     permanently, so it isn't allowed. Delete fewer items at a time, or move them to an Archive folder.",
                    crate::tools::human_size(bytes),
                    self.root,
                    crate::tools::human_size(self.capacity)
                );
            }
            Ok(())
        }
    }
}

/// Refuses unless every path is on a drive whose Recycle Bin can hold the whole batch.
#[cfg(windows)]
pub fn check_recyclable(paths: &[PathBuf], total_bytes: u64) -> Result<()> {
    for path in paths {
        win::recycle_volume(path)?.check_fits(total_bytes)?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn check_recyclable(_paths: &[PathBuf], _total_bytes: u64) -> Result<()> {
    bail!("Deleting is only supported on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_system_and_key_folders() {
        assert!(check_changeable(Path::new(r"C:\Windows\System32\x.dll"), Use::Source).is_err());
        assert!(check_changeable(Path::new(r"D:\Program Files\App"), Use::Destination).is_err());
        assert!(check_changeable(Path::new(r"C:\"), Use::Source).is_err());
        assert!(check_changeable(Path::new(r"C:\Users\x\..\..\Windows"), Use::Source).is_err());
        let home = dirs::home_dir().unwrap();
        assert!(check_changeable(&home.join("AppData").join("Local").join("x"), Use::Source).is_err());
        // The app's own source code can't be moved, deleted or written to.
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("main.rs");
        for usage in [Use::Source, Use::Delete, Use::Destination] {
            assert!(check_changeable(&src, usage).is_err());
        }
        // Temp: items inside can be deleted, but not moved or created there, and not the folder itself.
        let temp = std::env::temp_dir();
        let other = home.join("AppData").join("Local").join("SomeApp").join("Cache");
        assert!(check_changeable(&temp.join("junk.tmp"), Use::Delete).is_ok());
        assert!(check_changeable(&temp.join("junk.tmp"), Use::Source).is_err());
        assert!(check_changeable(&temp.join("junk.tmp"), Use::Destination).is_err());
        assert!(check_changeable(&temp, Use::Delete).is_err());
        assert!(check_changeable(&other, Use::Delete).is_err(), "the rest of AppData stays protected");
        assert!(check_changeable(&home.join("AppData").join("Roaming").join("x"), Use::Delete).is_err());
        assert!(check_changeable(Path::new(r"C:\Windows\Temp\x.tmp"), Use::Delete).is_err());
        assert!(check_changeable(Path::new(r"C:\Program Files\App\a.dll"), Use::Delete).is_err());
        let downloads = dirs::download_dir().unwrap();
        assert!(check_changeable(&downloads, Use::Source).is_err());
        assert!(check_changeable(&downloads, Use::Destination).is_ok());
        assert!(check_changeable(&downloads.join("setup.exe"), Use::Source).is_ok());
    }

    #[test]
    fn leftovers_only_when_registered_and_in_the_right_place() {
        let home = dirs::home_dir().unwrap();
        let local = home.join("AppData").join("Local");
        let fake = local.join("ZzFakeUninstalledApp");
        // Not registered yet: protected like the rest of AppData.
        assert!(check_changeable(&fake, Use::Delete).is_err());
        allow_leftover(&fake).unwrap();
        assert!(check_changeable(&fake, Use::Delete).is_ok());
        assert!(check_changeable(&fake.join("cache").join("x.db"), Use::Delete).is_ok());
        // Only deleting, never moving, and neighbours stay protected.
        assert!(check_changeable(&fake, Use::Source).is_err());
        assert!(check_changeable(&local.join("ZzOtherApp"), Use::Delete).is_err());
        // Shared, system and misplaced folders can't be registered.
        assert!(allow_leftover(&local.join("Microsoft")).is_err());
        assert!(allow_leftover(&local.join("Packages")).is_err());
        assert!(allow_leftover(&local.join("Claude")).is_err());
        assert!(allow_leftover(&local.join("Foo").join("Bar")).is_err(), "must be directly inside the root");
        assert!(allow_leftover(Path::new(r"C:\Windows\Foo")).is_err());
        assert!(allow_leftover(Path::new(r"C:\Program Files\Foo")).is_err());
    }

    #[test]
    fn odd_path_shapes_are_refused() {
        for bad in [
            r"C:\Windows.\System32\x.dll",
            r"C:\Windows \x",
            r"C:\Users\x\Desktop\file.txt:hidden",
            r"C:\Users\x\Desktop\CON",
            r"C:\Users\x\Desktop\a*b",
            r"\\server\share\x",
            r"\\.\C:\Windows\x",
        ] {
            assert!(check_changeable(Path::new(bad), Use::Destination).is_err(), "{bad} should be refused");
            assert!(check_changeable(Path::new(bad), Use::Delete).is_err(), "{bad} should be refused");
        }
        assert!(check_openable(Path::new(r"C:\x\setup.exe.")).is_err());
        assert!(check_openable(Path::new(r"C:\x\link.url")).is_err());
        assert!(check_openable(Path::new(r"C:\x\macros.XLSM")).is_err());
        assert!(check_openable(Path::new(r"C:\x\notes.txt")).is_ok());
    }

    #[test]
    fn folders_holding_protected_folders_and_hidden_settings_are_protected() {
        // The parent of the project folder would take the (protected) source code along.
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
        assert!(check_changeable(&parent, Use::Source).is_err());
        assert!(check_changeable(&parent, Use::Delete).is_err());
        // Hidden settings folders in the home folder (the Claude CLI's login lives in .claude).
        let home = dirs::home_dir().unwrap();
        for usage in [Use::Source, Use::Delete, Use::Destination] {
            assert!(check_changeable(&home.join(".claude").join("settings.json"), usage).is_err());
            assert!(check_changeable(&home.join(".ssh"), usage).is_err());
        }
        // PowerShell profile scripts.
        let profile = dirs::document_dir().unwrap().join("WindowsPowerShell").join("profile.ps1");
        assert!(check_changeable(&profile, Use::Destination).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_link_into_a_protected_folder_is_judged_by_where_it_leads() {
        // Temp is deletable, so a junction in Temp that leads to C:\Windows must not make Windows deletable.
        let dir = std::env::temp_dir().join("adm_junction_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(r"C:\Windows")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if made {
            assert!(
                check_changeable(&link.join("System32").join("x.dll"), Use::Delete).is_err(),
                "a path through a link to C:\\Windows must be refused"
            );
            assert!(check_changeable(&link.join("notepad.exe"), Use::Delete).is_err());
        }
        let _ = std::fs::remove_dir(&link); // removes the junction only
        let _ = std::fs::remove_dir_all(&dir);
        assert!(made, "couldn't create the test junction");
    }

    #[test]
    fn never_opens_programs() {
        assert!(check_openable(Path::new(r"C:\x\setup.EXE")).is_err());
        assert!(check_openable(Path::new(r"C:\x\run.ps1")).is_err());
        assert!(check_openable(Path::new(r"C:\x\App.lnk")).is_err());
        assert!(check_openable(Path::new(r"C:\x\report.pdf")).is_ok());
        assert!(check_openable(Path::new(r"C:\x\folder")).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn recycle_bin_checks_run() {
        let dir = std::env::temp_dir();
        // The temp folder is on a fixed drive on a normal PC; this just exercises the API calls.
        let v = win::recycle_volume(&dir);
        println!("recycle check for {}: {:?}", dir.display(), v.as_ref().map(|v| &v.root).map_err(|e| e.to_string()));
        assert!(check_recyclable(&[dir.clone()], u64::MAX).is_err(), "an impossible size must be refused");
    }
}
