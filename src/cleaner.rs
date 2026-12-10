//! "Clean temp files" (the overlay's third page): empties the three folders people clean by hand
//! from Win + R:
//!
//! - `temp`     → `C:\Windows\Temp`
//! - `prefetch` → `C:\Windows\Prefetch`
//! - `%temp%`   → your own temp folder
//!
//! Only what's *inside* those folders goes; the folders stay. Files that are in use, or that
//! Windows won't let go of, are skipped. Links (junctions, symlinks) are removed as links: what
//! they point to is never touched.
//!
//! The two Windows folders need administrator rights. Cleaning starts a second copy of the app
//! (`--clean-system-temp <result file>`) with Windows' admin prompt; it cleans just those two
//! folders and writes what it freed and skipped to the result file. If you say no, they're left
//! alone.

use std::fs;
use std::path::{Path, PathBuf};

/// Started elevated by `clean_system_elevated`: cleans the Windows folders, writes the result.
pub const ADMIN_ARG: &str = "--clean-system-temp";

pub struct Spot {
    /// What you'd type in Win + R.
    pub label: &'static str,
    pub path: PathBuf,
    /// Needs administrator rights.
    pub system: bool,
}

pub fn spots() -> Vec<Spot> {
    let windir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    vec![
        Spot { label: "temp", path: windir.join("Temp"), system: true },
        Spot { label: "prefetch", path: windir.join("Prefetch"), system: true },
        Spot { label: "%temp%", path: std::env::temp_dir(), system: false },
    ]
}

/// Size and file count of what's inside `dir`, or `None` if we may not look inside it.
pub fn measure(dir: &Path) -> Option<(u64, u64)> {
    let entries = fs::read_dir(dir).ok()?;
    let mut total = (0u64, 0u64);
    for e in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(e.path()) else { continue };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            if let Some((b, n)) = measure(&e.path()) {
                total.0 += b;
                total.1 += n;
            }
        } else if meta.is_file() {
            total.0 += meta.len();
            total.1 += 1;
        }
    }
    Some(total)
}

/// What cleaning a folder did.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Outcome {
    pub freed: u64,
    /// Files left behind: in use by a running app, or not ours to delete.
    pub skipped: u64,
}

impl std::ops::AddAssign for Outcome {
    fn add_assign(&mut self, o: Outcome) {
        self.freed += o.freed;
        self.skipped += o.skipped;
    }
}

/// Deletes what's inside `dir` (never `dir` itself).
pub fn clean(dir: &Path) -> Outcome {
    let mut out = Outcome::default();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            out += remove(&e.path());
        }
    }
    out
}

/// Removes one entry, skipping whatever is in use or refuses.
fn remove(path: &Path) -> Outcome {
    let skipped = Outcome { freed: 0, skipped: 1 };
    let Ok(meta) = fs::symlink_metadata(path) else { return skipped };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        // A link: remove the link, never what it points to.
        return match fs::remove_dir(path).or_else(|_| fs::remove_file(path)) {
            Ok(()) => Outcome::default(),
            Err(_) => skipped,
        };
    }
    if meta.is_dir() {
        let mut out = Outcome::default();
        match fs::read_dir(path) {
            Ok(entries) => {
                for e in entries.flatten() {
                    out += remove(&e.path());
                }
            }
            Err(_) => out.skipped += 1, // a folder we may not open
        }
        let _ = fs::remove_dir(path); // only if it's empty now
        return out;
    }
    let size = meta.len();
    if meta.permissions().readonly() {
        let mut p = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        let _ = fs::set_permissions(path, p);
    }
    match fs::remove_file(path) {
        Ok(()) => Outcome { freed: size, skipped: 0 },
        Err(_) => skipped,
    }
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}
#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

/// The `--clean-system-temp <result file>` copy: clean the Windows folders and write one line
/// per folder, "freed skipped", in `spots()` order.
pub fn run_admin_clean(result: Option<PathBuf>) -> i32 {
    let lines: Vec<String> = spots()
        .iter()
        .filter(|s| s.system)
        .map(|s| {
            let o = clean(&s.path);
            format!("{} {}", o.freed, o.skipped)
        })
        .collect();
    match result {
        Some(p) if fs::write(&p, lines.join("\n")).is_ok() => 0,
        _ => 1,
    }
}

/// Where the elevated copy leaves its result.
fn result_file() -> Option<PathBuf> {
    let dir = dirs::data_local_dir()?.join("AI Desktop Manager");
    fs::create_dir_all(&dir).ok()?;
    Some(dir.join("clean-result.txt"))
}

/// Cleans the Windows folders through an elevated copy of the app (Windows asks first) and
/// waits for it. One outcome per Windows folder, or `None` if it didn't run.
#[cfg(windows)]
pub fn clean_system_elevated() -> Option<Vec<Outcome>> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let exe = HSTRING::from(std::env::current_exe().ok()?.as_os_str());
    let verb = HSTRING::from("runas");
    let result = result_file()?;
    let _ = fs::remove_file(&result);
    let args = HSTRING::from(format!("{ADMIN_ARG} \"{}\"", result.display()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).ok()?; // fails when the admin prompt is declined
        if info.hProcess.is_invalid() {
            return None;
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
    }
    let text = fs::read_to_string(&result).ok()?;
    let _ = fs::remove_file(&result);
    let outcomes = text
        .lines()
        .map(|l| {
            let mut n = l.split(' ').map(|x| x.parse::<u64>().unwrap_or(0));
            Outcome { freed: n.next().unwrap_or(0), skipped: n.next().unwrap_or(0) }
        })
        .collect();
    Some(outcomes)
}

#[cfg(not(windows))]
pub fn clean_system_elevated() -> Option<Vec<Outcome>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_inside_but_keeps_the_folder() {
        let root = std::env::temp_dir().join(format!("adm-clean-test-{}", std::process::id()));
        fs::create_dir_all(root.join("sub/deeper")).unwrap();
        fs::write(root.join("a.tmp"), b"12345").unwrap();
        fs::write(root.join("sub/deeper/b.tmp"), b"123").unwrap();
        assert_eq!(measure(&root), Some((8, 2)));
        assert_eq!(clean(&root), Outcome { freed: 8, skipped: 0 });
        assert!(root.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir(&root).unwrap();
    }
}
