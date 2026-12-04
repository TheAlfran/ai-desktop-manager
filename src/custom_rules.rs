//! The user's own rules: short instructions Claude always follows, managed on the Tools page.
//!
//! Unlike the safety rules in `safety.rs`, these are instructions to Claude, not code checks,
//! so they can't loosen anything the app enforces. Stored in
//! `%LOCALAPPDATA%\AI Desktop Manager\rules.json`.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::PathBuf;

pub struct Rule {
    pub id: String,
    pub title: String,
    pub text: String,
    pub enabled: bool,
}

const DEFAULTS: &[(&str, &str)] = &[
    ("Keep answers concise", "Prefer short replies and bullet points unless I ask for more detail."),
    ("Match project style", "Follow the conventions already in the codebase. Keep changes small and focused."),
    ("Protect sensitive info", "Never share API keys, passwords, or private credentials in chat."),
];

#[cfg(test)]
thread_local! {
    /// Lets tests use a temporary file instead of the real rules.json.
    static TEST_FILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

const MAX_TITLE: usize = 80;
const MAX_TEXT: usize = 1000;

fn file() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(p) = TEST_FILE.with(|f| f.borrow().clone()) {
        return Ok(p);
    }
    Ok(dirs::data_local_dir()
        .ok_or_else(|| anyhow!("no local app data folder"))?
        .join("AI Desktop Manager")
        .join("rules.json"))
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("r{nanos:x}")
}

fn defaults() -> Vec<Rule> {
    DEFAULTS
        .iter()
        .enumerate()
        .map(|(i, (title, text))| Rule { id: format!("default-{i}"), title: title.to_string(), text: text.to_string(), enabled: true })
        .collect()
}

/// All rules, in the user's order. Before the file exists, the defaults.
pub fn list() -> Vec<Rule> {
    let Ok(path) = file() else { return defaults() };
    let Ok(raw) = std::fs::read_to_string(path) else { return defaults() };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else { return defaults() };
    items
        .iter()
        .filter_map(|v| {
            Some(Rule {
                id: v["id"].as_str()?.to_string(),
                title: v["title"].as_str()?.to_string(),
                text: v["text"].as_str().unwrap_or_default().to_string(),
                enabled: v["enabled"].as_bool().unwrap_or(true),
            })
        })
        .collect()
}

fn save(rules: &[Rule]) -> Result<()> {
    let path = file()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let items: Vec<Value> = rules
        .iter()
        .map(|r| json!({ "id": r.id, "title": r.title, "text": r.text, "enabled": r.enabled }))
        .collect();
    std::fs::write(path, serde_json::to_vec_pretty(&items)?)?;
    Ok(())
}

/// Adds a rule (empty `id`) or updates an existing one.
pub fn upsert(id: &str, title: &str, text: &str) -> Result<()> {
    let (title, text) = (title.trim(), text.trim());
    if title.is_empty() || text.is_empty() {
        bail!("a rule needs a title and a description");
    }
    if title.chars().count() > MAX_TITLE || text.chars().count() > MAX_TEXT {
        bail!("keep the title under {MAX_TITLE} characters and the description under {MAX_TEXT}");
    }
    let mut rules = list();
    match rules.iter_mut().find(|r| !id.is_empty() && r.id == id) {
        Some(r) => {
            r.title = title.to_string();
            r.text = text.to_string();
        }
        None => rules.push(Rule { id: new_id(), title: title.to_string(), text: text.to_string(), enabled: true }),
    }
    save(&rules)
}

pub fn set_enabled(id: &str, on: bool) -> Result<()> {
    let mut rules = list();
    if let Some(r) = rules.iter_mut().find(|r| r.id == id) {
        r.enabled = on;
    }
    save(&rules)
}

pub fn delete(id: &str) -> Result<()> {
    let mut rules = list();
    rules.retain(|r| r.id != id);
    save(&rules)
}

/// The part of the system prompt with the enabled rules (empty if none).
pub fn prompt_section() -> String {
    let lines: Vec<String> = list()
        .iter()
        .filter(|r| r.enabled)
        .map(|r| format!("- {}: {}", r.title, r.text.replace('\n', " ")))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\n\nThe user's own rules. Always follow them. If one ever conflicts with what a tool \
         allows, the tool's safety checks win; tell the user.\n{}",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn defaults_are_valid() {
        let d = super::defaults();
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|r| r.enabled && !r.title.is_empty() && !r.text.is_empty()));
    }

    #[test]
    fn add_edit_toggle_delete() {
        use super::*;
        let path = std::env::temp_dir().join(format!("adm-rules-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        TEST_FILE.with(|f| *f.borrow_mut() = Some(path.clone()));

        assert_eq!(list().len(), 3, "starts with the defaults");
        upsert("", "No jargon", "Explain things in plain words.").unwrap();
        let added = list().into_iter().find(|r| r.title == "No jargon").unwrap();
        assert!(added.enabled);
        assert!(prompt_section().contains("No jargon: Explain things in plain words."));

        upsert(&added.id, "No jargon", "Use plain words.").unwrap();
        set_enabled(&added.id, false).unwrap();
        let edited = list().into_iter().find(|r| r.id == added.id).unwrap();
        assert_eq!(edited.text, "Use plain words.");
        assert!(!prompt_section().contains("No jargon"), "turned-off rules aren't sent");

        assert!(upsert("", " ", "x").is_err(), "empty title is refused");
        delete(&added.id).unwrap();
        assert_eq!(list().len(), 3);
        delete("default-1").unwrap();
        assert_eq!(list().len(), 2, "defaults can be deleted too");

        let _ = std::fs::remove_file(&path);
    }
}
