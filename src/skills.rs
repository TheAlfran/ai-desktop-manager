//! Skills: Markdown files with step-by-step instructions for common jobs.
//!
//! Each skill is `<id>.md` in `%LOCALAPPDATA%\AI Desktop Manager\skills`, with a
//! small header:
//!
//! ```text
//! ---
//! name: Tidy Downloads
//! description: One line saying when to use it.
//! ---
//! The instructions…
//! ```
//!
//! The built-in skills are copied there on first run (and again if deleted), so
//! the user can edit them or add their own. Enabled skills are listed in the
//! system prompt; Claude calls the `load_skill` tool to read one in full.

use anyhow::{anyhow, bail, Result};
use std::collections::HashSet;
use std::path::PathBuf;

const BUILT_IN: &[(&str, &str)] = &[
    ("tidy-downloads", include_str!("../skills/tidy-downloads.md")),
    ("desktop-cleanup", include_str!("../skills/desktop-cleanup.md")),
    ("disk-space-report", include_str!("../skills/disk-space-report.md")),
    ("find-duplicates", include_str!("../skills/find-duplicates.md")),
    ("startup-check", include_str!("../skills/startup-check.md")),
    ("screenshot-organizer", include_str!("../skills/screenshot-organizer.md")),
    ("installer-cleanup", include_str!("../skills/installer-cleanup.md")),
    ("health-report", include_str!("../skills/health-report.md")),
    ("project-finder", include_str!("../skills/project-finder.md")),
    ("photo-sorter", include_str!("../skills/photo-sorter.md")),
    ("explain-file", include_str!("../skills/explain-file.md")),
    ("archive-old-files", include_str!("../skills/archive-old-files.md")),
    ("add-shortcuts", include_str!("../skills/add-shortcuts.md")),
];

/// Starting point for new skills. Copied into the folder but never offered to Claude.
const TEMPLATE_ID: &str = "TEMPLATE";
const TEMPLATE: &str = include_str!("../skills/TEMPLATE.md");

pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    /// "none" | "moves" | "deletes", or "" when the header doesn't say.
    pub changes: String,
    /// Tool names from the `tools:` header.
    pub tools: Vec<String>,
    pub enabled: bool,
    pub body: String,
}

fn app_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir().ok_or_else(|| anyhow!("no local app data folder"))?.join("AI Desktop Manager"))
}

pub fn dir() -> Result<PathBuf> {
    Ok(app_dir()?.join("skills"))
}

fn disabled_file() -> Result<PathBuf> {
    Ok(app_dir()?.join("disabled-skills.txt"))
}

fn same_text(a: &str, b: &str) -> bool {
    a.replace("\r\n", "\n").trim() == b.replace("\r\n", "\n").trim()
}

/// Copies the built-in skills into the skills folder, and updates them when the app ships
/// a newer version, but never overwrites a skill the user has edited.
///
/// `skills\.builtin\<id>.md` keeps the version that was last copied in. A skill file
/// that still matches it hasn't been edited, so it's safe to replace.
pub fn seed() -> Result<()> {
    let dir = dir()?;
    let pristine_dir = dir.join(".builtin");
    std::fs::create_dir_all(&pristine_dir)?;
    let all = BUILT_IN.iter().copied().chain(std::iter::once((TEMPLATE_ID, TEMPLATE)));
    for (id, text) in all {
        let path = dir.join(format!("{id}.md"));
        let pristine = pristine_dir.join(format!("{id}.md"));
        let current = std::fs::read_to_string(&path).ok();
        let last_shipped = std::fs::read_to_string(&pristine).ok();
        let unedited = match (&current, &last_shipped) {
            (None, _) => true,                                  // missing: copy it in
            (Some(c), _) if same_text(c, text) => true,         // already up to date
            (Some(c), Some(old)) => same_text(c, old),          // unchanged since we copied it
            (Some(_), None) => false,                           // unknown history: keep it
        };
        if unedited {
            if !current.as_deref().is_some_and(|c| same_text(c, text)) {
                std::fs::write(&path, text)?;
            }
            std::fs::write(&pristine, text)?;
        }
    }
    Ok(())
}

fn parse(id: &str, text: &str, enabled: bool) -> Skill {
    let text = text.replace("\r\n", "\n");
    let (mut name, mut description, mut changes) = (id.to_string(), String::new(), String::new());
    let mut tools = Vec::new();
    let mut body = text.as_str();
    if let Some(rest) = text.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let v = v.split(" #").next().unwrap_or_default().trim(); // allow "# comment"
                    match k.trim() {
                        "name" => name = v.to_string(),
                        "description" => description = v.to_string(),
                        "changes" => changes = v.to_lowercase(),
                        "tools" => {
                            tools = v.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
                        }
                        _ => {}
                    }
                }
            }
            body = rest[end + 4..].trim_start_matches(['-', '\n']);
        }
    }
    Skill { id: id.to_string(), name, description, changes, tools, enabled, body: body.trim().to_string() }
}

fn disabled() -> HashSet<String> {
    disabled_file()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

/// Every skill in the folder, sorted by name. Read fresh each time, so edits apply at once.
pub fn list() -> Vec<Skill> {
    let off = disabled();
    let Ok(dir) = dir() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut skills: Vec<Skill> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_string();
            if id.eq_ignore_ascii_case(TEMPLATE_ID) {
                return None;
            }
            let text = std::fs::read_to_string(&path).ok()?;
            let enabled = !off.contains(&id);
            Some(parse(&id, &text, enabled))
        })
        .collect();
    skills.sort_by_key(|s| s.name.to_lowercase());
    skills
}

pub fn set_enabled(id: &str, on: bool) -> Result<()> {
    let mut off = disabled();
    if on {
        off.remove(id);
    } else {
        off.insert(id.to_string());
    }
    let mut ids: Vec<_> = off.into_iter().collect();
    ids.sort();
    std::fs::create_dir_all(app_dir()?)?;
    std::fs::write(disabled_file()?, ids.join("\n"))?;
    Ok(())
}

/// The full instructions of an enabled skill, for the `load_skill` tool.
pub fn load(id: &str) -> Result<String> {
    let id = id.trim().trim_end_matches(".md");
    let skills = list();
    let Some(skill) = skills.iter().find(|s| s.id.eq_ignore_ascii_case(id) || s.name.eq_ignore_ascii_case(id)) else {
        let ids: Vec<_> = skills.iter().filter(|s| s.enabled).map(|s| s.id.as_str()).collect();
        bail!("no skill called '{id}'. Available: {}", ids.join(", "));
    };
    if !skill.enabled {
        bail!("the '{}' skill is turned off on the Tools page", skill.name);
    }
    Ok(format!("Skill: {}\n\n{}", skill.name, skill.body))
}

/// The part of the system prompt that lists the enabled skills (empty if none).
pub fn prompt_section() -> String {
    let lines: Vec<String> = list()
        .iter()
        .filter(|s| s.enabled)
        .map(|s| format!("- {}: {} — {}", s.id, s.name, s.description))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\n\nSkills are saved step-by-step guides for common jobs. When a request matches one, \
         or the user asks for one by name, call load_skill with its id first and follow it. \
         Available skills:\n{}",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a skill may change, from its `changes:` header.
    const CHANGES: &[&str] = &["none", "moves", "deletes"];

    /// Sections every skill must have, in this order.
    const SECTIONS: &[&str] =
        &["## Goal", "## Ask first", "## Steps", "## Rules", "## Output", "## If something goes wrong"];

    /// Checks every built-in skill (and the template) follows the skill anatomy, and that
    /// its `changes` header matches the tools it lists.
    #[test]
    fn built_ins_follow_the_anatomy() {
        let defs = crate::tools::definitions();
        let known: Vec<&str> = defs.as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();

        for (id, text) in BUILT_IN.iter().copied().chain(std::iter::once((TEMPLATE_ID, TEMPLATE))) {
            let s = parse(id, text, true);
            assert_ne!(s.name, id, "{id}: no name");
            assert!(s.description.len() > 20, "{id}: description too short");
            if id != TEMPLATE_ID {
                assert!(s.description.contains("Use when"), "{id}: description should say when to use it");
            }
            assert!(CHANGES.contains(&s.changes.as_str()), "{id}: changes must be none, moves or deletes");
            assert!(!s.tools.is_empty(), "{id}: no tools listed");

            let mut last = 0;
            for section in SECTIONS {
                let at = s.body.find(section).unwrap_or_else(|| panic!("{id}: missing {section}"));
                assert!(at >= last, "{id}: {section} is out of order");
                last = at;
            }

            for tool in &s.tools {
                assert!(known.contains(&tool.as_str()), "{id}: unknown tool {tool}");
                if id != TEMPLATE_ID {
                    assert!(s.body.contains(tool.as_str()), "{id}: lists {tool} but never uses it");
                }
            }
            let changing: Vec<_> = s.tools.iter().filter(|t| crate::tools::needs_approval(t)).collect();
            let deletes = s.tools.iter().any(|t| t == "move_to_recycle_bin");
            match s.changes.as_str() {
                "none" => assert!(changing.is_empty(), "{id}: changes: none but uses {changing:?}"),
                "moves" => assert!(!changing.is_empty() && !deletes, "{id}: changes: moves doesn't match its tools"),
                _ => assert!(deletes, "{id}: changes: deletes but doesn't use move_to_recycle_bin"),
            }
        }
    }

    #[test]
    fn template_is_never_offered() {
        let t = parse(TEMPLATE_ID, TEMPLATE, true);
        assert_eq!(t.name, "My new skill");
        assert!(BUILT_IN.iter().all(|(id, _)| *id != TEMPLATE_ID));
    }
}
