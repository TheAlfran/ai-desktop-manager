//! The app's own settings (the Settings page), kept in
//! `%LOCALAPPDATA%\AI Desktop Manager\settings.json`.
//!
//! For now: the shortcut overlay: on or off, the two keys that open it, and where it sits.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::PathBuf;

/// Modifier bits, the same values Windows' `RegisterHotKey` takes.
pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

/// Two keys: one modifier plus one key ("Q", "5", "Space", "F2", "Left").
#[derive(Clone, Debug, PartialEq)]
pub struct Hotkey {
    pub modifier: u32,
    pub key: String,
}

impl Hotkey {
    /// What the Settings page and the overlay show, e.g. "Alt + Q".
    pub fn label(&self) -> String {
        format!("{} + {}", self.modifier_label(), self.key_label())
    }

    /// The second key as shown on a key cap: arrows as arrows.
    pub fn key_label(&self) -> String {
        match self.key.as_str() {
            "Left" => "←".into(),
            "Right" => "→".into(),
            "Up" => "↑".into(),
            "Down" => "↓".into(),
            k => k.into(),
        }
    }

    /// "Ctrl", "Alt", "Shift" or "Win".
    pub fn modifier_label(&self) -> &'static str {
        match self.modifier {
            MOD_CONTROL => "Ctrl",
            MOD_SHIFT => "Shift",
            MOD_WIN => "Win",
            _ => "Alt",
        }
    }

    /// The key's Windows virtual-key code.
    pub fn vk(&self) -> Option<u32> {
        vk_of(&self.key)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub overlay_enabled: bool,
    pub overlay_hotkey: Hotkey,
    /// "top-left" ... "bottom-right" (see `overlay::POSITIONS`).
    pub overlay_position: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            overlay_enabled: true,
            overlay_hotkey: Hotkey { modifier: MOD_ALT, key: "Q".into() },
            overlay_position: crate::overlay::DEFAULT_POSITION.into(),
        }
    }
}

fn file() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .ok_or_else(|| anyhow!("no local app data folder"))?
        .join("AI Desktop Manager")
        .join("settings.json"))
}

/// The saved settings; anything missing or unreadable falls back to the default.
pub fn load() -> Settings {
    let mut s = Settings::default();
    let Some(v) = file().ok().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return s;
    };
    if let Some(on) = v["overlay"]["enabled"].as_bool() {
        s.overlay_enabled = on;
    }
    if let Some(p) = v["overlay"]["position"].as_str().filter(|p| crate::overlay::POSITIONS.contains(p)) {
        s.overlay_position = p.to_string();
    }
    let hk = &v["overlay"]["hotkey"];
    if let (Some(m), Some(k)) = (hk["modifier"].as_u64(), hk["key"].as_str()) {
        let candidate = Hotkey { modifier: m as u32, key: k.to_string() };
        if [MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN].contains(&candidate.modifier) && candidate.vk().is_some() {
            s.overlay_hotkey = candidate;
        }
    }
    s
}

pub fn save(s: &Settings) -> Result<()> {
    let path = file()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let v = json!({
        "overlay": {
            "enabled": s.overlay_enabled,
            "hotkey": { "modifier": s.overlay_hotkey.modifier, "key": s.overlay_hotkey.key },
            "position": s.overlay_position,
        }
    });
    std::fs::write(path, serde_json::to_string_pretty(&v)?)?;
    Ok(())
}

/// Virtual-key code for a key name this app accepts: A–Z, 0–9, Space, F1–F12, arrows.
fn vk_of(key: &str) -> Option<u32> {
    match key {
        "Space" => Some(0x20),
        "Left" => Some(0x25),
        "Up" => Some(0x26),
        "Right" => Some(0x27),
        "Down" => Some(0x28),
        k if k.len() == 1 => {
            let c = k.chars().next()?;
            (c.is_ascii_uppercase() || c.is_ascii_digit()).then_some(c as u32)
        }
        k => {
            let n: u32 = k.strip_prefix('F')?.parse().ok()?;
            (1..=12).contains(&n).then_some(0x70 + n - 1)
        }
    }
}

/// Turns a key press from the Settings page's recorder into a hotkey, or says what's wrong.
/// `text` is Slint's key text: a character, or a private-use code for keys like F1.
pub fn hotkey_from_press(ctrl: bool, alt: bool, shift: bool, win: bool, text: &str) -> Result<Hotkey, String> {
    let mods: Vec<u32> = [(ctrl, MOD_CONTROL), (alt, MOD_ALT), (shift, MOD_SHIFT), (win, MOD_WIN)]
        .into_iter()
        .filter_map(|(on, m)| on.then_some(m))
        .collect();
    let key = match text {
        " " => Some("Space".to_string()),
        t => {
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase().to_string()),
                // Slint's F1–F12 are U+F704–U+F70F.
                (Some(c), None) if ('\u{F704}'..='\u{F70F}').contains(&c) => Some(format!("F{}", c as u32 - 0xF704 + 1)),
                // Slint's arrow keys: Up U+F700, Down U+F701, Left U+F702, Right U+F703.
                (Some('\u{F700}'), None) => Some("Up".into()),
                (Some('\u{F701}'), None) => Some("Down".into()),
                (Some('\u{F702}'), None) => Some("Left".into()),
                (Some('\u{F703}'), None) => Some("Right".into()),
                _ => None,
            }
        }
    };
    let Some(key) = key else {
        return Err("Use a letter, a number, Space, an arrow or F1–F12 as the second key.".into());
    };
    match mods.as_slice() {
        [m] => Ok(Hotkey { modifier: *m, key }),
        [] => Err("Hold Ctrl, Alt, Shift or Win, then press the second key.".into()),
        _ => Err("Use just two keys: one of Ctrl, Alt, Shift or Win, plus one more key.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_become_hotkeys() {
        assert_eq!(hotkey_from_press(false, true, false, false, "q").unwrap(), Hotkey { modifier: MOD_ALT, key: "Q".into() });
        assert_eq!(hotkey_from_press(true, false, false, false, " ").unwrap().label(), "Ctrl + Space");
        assert_eq!(hotkey_from_press(false, false, true, false, "\u{F705}").unwrap().key, "F2");
        assert!(hotkey_from_press(false, false, false, false, "q").is_err());
        assert!(hotkey_from_press(true, true, false, false, "q").is_err());
        assert!(hotkey_from_press(false, true, false, false, "!").is_err());
    }

    #[test]
    fn virtual_keys() {
        assert_eq!(vk_of("Q"), Some(0x51));
        assert_eq!(vk_of("7"), Some(0x37));
        assert_eq!(vk_of("Space"), Some(0x20));
        assert_eq!(vk_of("F12"), Some(0x7B));
        assert_eq!(vk_of("F13"), None);
        assert_eq!(vk_of("Left"), Some(0x25));
        assert_eq!(hotkey_from_press(true, false, false, false, "\u{F703}").unwrap().label(), "Ctrl + →");
        assert_eq!(vk_of("q"), None);
    }
}
