//! Data for the History page: recently downloaded files and installed applications.
//!
//! Downloads come from `downloads.rs` (browser records, the Downloads folder and our own log),
//! so they stay listed after a file is moved or deleted. Installed apps come from the Windows
//! "Uninstall" registry keys, read with one PowerShell call. Everything here is blocking, so
//! callers run it on a background thread.

use crate::tools::human_size;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_DEPTH: usize = 2;

/// What `show_in_folder` gets for a file that is in the Recycle Bin.
pub const RECYCLE_BIN: &str = "recycle-bin";

/// One row on the page. Plain strings so it can cross threads before becoming a Slint struct.
pub struct Entry {
    pub name: String,
    pub kind: String,     // downloads: "Installer", "Archive", ...; apps: the publisher
    pub detail: String,   // downloads: size; apps: version and size
    pub date: String,     // YYYY-MM-DD, "" when unknown
    pub path: String,     // downloads only: where it was saved
    pub status: String,   // downloads only: "" (still there) | "moved" | "recycled" | "deleted"
    pub source: String,   // downloads only: "Chrome · github.com", "" when unknown
    pub location: String, // downloads only: where it is now, for "Show"; "" when gone
}

/// Download history, newest first, including files that were moved or deleted.
pub fn downloads() -> Vec<Entry> {
    crate::downloads::history()
}

/// Files in `dir` and up to `MAX_DEPTH` folder levels below it: (modified, size, path).
pub(crate) fn collect_files(dir: &Path, depth: usize, out: &mut Vec<(SystemTime, u64, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let path = entry.path();
        if meta.is_dir() {
            if depth < MAX_DEPTH {
                collect_files(&path, depth + 1, out);
            }
        } else if meta.is_file() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == "desktop.ini" || name.ends_with(".crdownload") || name.ends_with(".part") || name.ends_with(".tmp") {
                continue; // system files and downloads still in progress
            }
            out.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), path));
        }
    }
}

pub(crate) fn kind_of(path: &Path) -> &'static str {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "exe" | "msi" | "msix" | "msixbundle" | "appx" | "appinstaller" => "Installer",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "iso" => "Archive",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "rtf" | "csv" | "md" => "Document",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" => "Image",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "mp3" | "wav" | "flac" | "m4a" => "Media",
        "bat" | "cmd" | "ps1" | "vbs" | "js" | "py" | "sh" => "Script",
        _ => "File",
    }
}

/// Installed applications, newest install first (apps with no install date go last, A to Z).
#[cfg(windows)]
pub fn apps() -> Vec<Entry> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const SCRIPT: &str = r#"
$keys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
$apps = Get-ItemProperty -Path $keys -ErrorAction SilentlyContinue |
  Where-Object { $_.DisplayName -and -not $_.SystemComponent -and -not $_.ParentKeyName } |
  Select-Object @{n='n';e={$_.DisplayName}}, @{n='v';e={$_.DisplayVersion}}, @{n='p';e={$_.Publisher}},
                @{n='d';e={$_.InstallDate}}, @{n='s';e={$_.EstimatedSize}}
ConvertTo-Json -Compress -InputObject @($apps)
"#;

    let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(text.trim()) else {
        return Vec::new();
    };

    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<(String, Entry)> = Vec::new(); // (sortable date, row)
    for it in &items {
        let s = |k: &str| it[k].as_str().unwrap_or("").trim().to_string();
        let name = s("n");
        if name.is_empty() || !seen.insert(name.to_lowercase()) {
            continue;
        }
        let raw = match &it["d"] {
            serde_json::Value::String(t) => t.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        let date = if raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_digit()) {
            format!("{}-{}-{}", &raw[..4], &raw[4..6], &raw[6..])
        } else {
            String::new()
        };
        let mut detail = Vec::new();
        if !s("v").is_empty() {
            detail.push(format!("v{}", s("v")));
        }
        if let Some(kb) = it["s"].as_u64().filter(|kb| *kb > 0) {
            detail.push(human_size(kb * 1024));
        }
        rows.push((
            date.clone(),
            Entry { name, kind: s("p"), detail: detail.join(" · "), date, path: String::new(), status: String::new(), source: String::new(), location: String::new() },
        ));
    }
    rows.sort_by(|a, b| match (a.0.is_empty(), b.0.is_empty()) {
        (false, false) => b.0.cmp(&a.0).then(a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase())),
        (false, true) => std::cmp::Ordering::Less,
        (true, false) => std::cmp::Ordering::Greater,
        (true, true) => a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()),
    });
    rows.into_iter().map(|(_, e)| e).collect()
}

#[cfg(not(windows))]
pub fn apps() -> Vec<Entry> {
    Vec::new()
}

/// Opens File Explorer with the file selected. Read-only: nothing is run or changed.
pub fn show_in_folder(path: &str) {
    if path == RECYCLE_BIN {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer").arg("shell:RecycleBinFolder").spawn();
        }
        return;
    }
    let p = Path::new(path);
    if !p.exists() {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(format!("/select,{path}")).spawn();
    }
    #[cfg(not(windows))]
    if let Some(dir) = p.parent() {
        let _ = open::that_detached(dir);
    }
}

/// UTC date as YYYY-MM-DD.
pub(crate) fn date_of(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let z = secs.div_euclid(86_400) + 719_468; // days since 0000-03-01
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}
