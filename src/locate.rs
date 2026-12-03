//! Finding external command-line tools (`ant`, `claude`).
//!
//! An app started from the Start Menu may have an older PATH than the one a
//! fresh winget install wrote, so we also look where winget puts packages.

use std::path::PathBuf;

/// `env_var` if set, else the winget install of `winget_id`, else `exe` on PATH.
pub fn find_exe(env_var: &str, winget_id: &str, exe: &str) -> PathBuf {
    if let Some(path) = std::env::var(env_var).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
        return path.into();
    }
    #[cfg(windows)]
    if let Some(local) = dirs::data_local_dir() {
        let winget = local.join(r"Microsoft\WinGet");
        let link = winget.join("Links").join(format!("{exe}.exe"));
        if link.exists() {
            return link;
        }
        let prefix = format!("{winget_id}_");
        if let Ok(entries) = std::fs::read_dir(winget.join("Packages")) {
            for entry in entries.flatten() {
                let candidate = entry.path().join(format!("{exe}.exe"));
                if entry.file_name().to_string_lossy().starts_with(&prefix) && candidate.exists() {
                    return candidate;
                }
            }
        }
    }
    // Claude Code's native installer puts it here.
    if let Some(home) = dirs::home_dir() {
        let native = home.join(".local").join("bin").join(if cfg!(windows) { format!("{exe}.exe") } else { exe.to_string() });
        if native.exists() {
            return native;
        }
    }
    exe.into()
}
