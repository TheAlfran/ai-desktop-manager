//! "Start with Windows": the app's entry in the signed-in user's Run key
//! (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), the same list Task Manager's
//! Startup apps tab shows. Per user, no administrator rights needed, off until turned on.

use anyhow::{bail, Result};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager records Startup apps the user turned off (first byte 3 = off).
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE: &str = "AI Desktop Manager";

/// Passed when Windows starts the app at sign-in: it starts in the tray, without a window.
pub const TRAY_ARG: &str = "--tray";

/// This program, quoted.
fn exe() -> Result<String> {
    Ok(format!("\"{}\"", std::env::current_exe()?.display()))
}

/// The command Windows runs at sign-in: this program, started in the tray.
fn command() -> Result<String> {
    Ok(format!("{} {TRAY_ARG}", exe()?))
}

/// On: there's an entry, it starts this copy of the app, and Task Manager hasn't turned it off.
pub fn is_enabled() -> bool {
    let Some(cmd) = imp::get_string(RUN_KEY, VALUE) else { return false };
    // Entries made before tray mode have no `--tray`; they still count.
    let this = [command(), exe()].into_iter().flatten().any(|c| c.eq_ignore_ascii_case(&cmd));
    let turned_off = imp::get_binary(APPROVED_KEY, VALUE).and_then(|b| b.first().copied()).is_some_and(|b| b & 1 == 1);
    this && !turned_off
}

/// True for a `cargo run` build, which shouldn't be what Windows starts at sign-in.
pub fn is_dev_build() -> bool {
    cfg!(debug_assertions)
}

pub fn set(on: bool) -> Result<()> {
    if on {
        if is_dev_build() {
            bail!("this is a development build: turn it on in the installed app");
        }
        imp::set_string(RUN_KEY, VALUE, &command()?)?;
        // Clear a "turned off in Task Manager" mark so it really starts again.
        imp::delete(APPROVED_KEY, VALUE);
    } else {
        imp::delete(RUN_KEY, VALUE);
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use anyhow::{anyhow, Result};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    fn get_raw(key: &str, value: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
        let (key, value) = (HSTRING::from(key), HSTRING::from(value));
        unsafe {
            let mut len = 0u32;
            if RegGetValueW(HKEY_CURRENT_USER, &key, &value, flags, None, None, Some(&mut len)) != ERROR_SUCCESS || len == 0 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            if RegGetValueW(HKEY_CURRENT_USER, &key, &value, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
                != ERROR_SUCCESS
            {
                return None;
            }
            buf.truncate(len as usize);
            Some(buf)
        }
    }

    pub fn get_string(key: &str, value: &str) -> Option<String> {
        let raw = get_raw(key, value, RRF_RT_REG_SZ)?;
        let wide: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        Some(String::from_utf16_lossy(&wide))
    }

    pub fn get_binary(key: &str, value: &str) -> Option<Vec<u8>> {
        get_raw(key, value, RRF_RT_REG_BINARY)
    }

    pub fn set_string(key: &str, value: &str, data: &str) -> Result<()> {
        let wide: Vec<u16> = data.encode_utf16().chain(Some(0)).collect();
        let err = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(value),
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            )
        };
        if err == ERROR_SUCCESS { Ok(()) } else { Err(anyhow!("couldn't write the startup entry (error {})", err.0)) }
    }

    pub fn delete(key: &str, value: &str) {
        unsafe {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(value));
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use anyhow::{bail, Result};
    pub fn get_string(_: &str, _: &str) -> Option<String> {
        None
    }
    pub fn get_binary(_: &str, _: &str) -> Option<Vec<u8>> {
        None
    }
    pub fn set_string(_: &str, _: &str, _: &str) -> Result<()> {
        bail!("only on Windows")
    }
    pub fn delete(_: &str, _: &str) {}
}

#[cfg(all(test, windows))]
mod tests {
    use super::imp;

    /// Writes, reads and deletes a throwaway value (not the Run key).
    #[test]
    fn registry_round_trip() {
        const KEY: &str = r"Software\AI Desktop Manager\test";
        imp::set_string(KEY, "autostart-test", r#""C:\Program Files\x y\app.exe""#).unwrap();
        assert_eq!(imp::get_string(KEY, "autostart-test").as_deref(), Some(r#""C:\Program Files\x y\app.exe""#));
        imp::delete(KEY, "autostart-test");
        assert_eq!(imp::get_string(KEY, "autostart-test"), None);
    }
}
