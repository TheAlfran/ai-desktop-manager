//! Desktop tools Claude can call. Anything that changes the machine asks the user first.

use crate::agent::PendingConfirm;
use crate::safety::{self, Use};
use crate::ui_bridge::Ui;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use sysinfo::{Disks, ProcessesToUpdate, System};
use tokio::sync::oneshot;

const MAX_DIR_ENTRIES: usize = 300;

pub struct ToolCtx {
    pub ui: Ui,
    pub pending: PendingConfirm,
    /// Answer to the chat's "Delete" card (button click), separate from the modal's answer.
    pub action: PendingConfirm,
    /// Set when the dialog was closed with "Is it safe? Ask Claude" rather than Deny.
    pub ask: AtomicBool,
}

/// How the approval dialog was closed (Deny is an error, so it isn't here).
enum Answer {
    Allow,
    /// "Is it safe? Ask Claude": answer in the chat, then ask again.
    AskClaude,
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "strict": true,
        "input_schema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }
    })
}

pub fn definitions() -> Value {
    let path = json!({ "type": "string", "description": "Absolute path. ~ expands to the home folder." });
    json!([
        tool("get_known_folders",
             "Return the absolute paths of the user's home, Desktop, Documents, Downloads, Pictures and Videos folders.",
             json!({}), &[]),
        tool("get_system_info",
             "Return OS, uptime, CPU usage, memory usage and free/total space on every disk.",
             json!({}), &[]),
        tool("list_processes",
             "List the top running processes by memory or CPU usage.",
             json!({
                 "sort_by": { "type": "string", "enum": ["memory", "cpu"] },
                 "limit": { "type": "integer", "description": "How many to return (1-50)." }
             }), &["sort_by", "limit"]),
        tool("list_directory",
             "List a folder's entries with type, size and age. Folders first, then files by size.",
             json!({ "path": path }), &["path"]),
        tool("create_folder",
             "Create a folder (and missing parents). Asks the user for approval.",
             json!({ "path": path }), &["path"]),
        tool("move_path",
             "Move or rename a file or folder. Refuses to overwrite. The destination's parent folder must exist. Asks the user for approval.",
             json!({ "from": path, "to": path }), &["from", "to"]),
        tool("open_path",
             "Open a file or folder with its default application. Asks the user for approval.",
             json!({ "path": path }), &["path"]),
        tool("move_to_recycle_bin",
             "Delete files or folders by moving them to the Windows Recycle Bin, where the user can restore them. Never deletes permanently: refused on drives without a Recycle Bin, for items too big for it, and in protected locations. Prefer moving to an Archive folder for tidying; use this only when the user wants things deleted. Asks the user for approval.",
             json!({
                 "paths": { "type": "array", "items": { "type": "string" }, "description": "Absolute paths, at most 100." }
             }), &["paths"]),
        tool("load_skill",
             "Load the full step-by-step instructions of a saved skill. Call it before a job that matches one of the skills listed in your instructions.",
             json!({ "id": { "type": "string", "description": "The skill's id, e.g. tidy-downloads." } }), &["id"]),
        tool("folder_size",
             "Measure a folder and everything inside it: total size and file count, its largest subfolders and its largest files. Can take a while on very big folders.",
             json!({
                 "path": path,
                 "limit": { "type": "integer", "description": "How many subfolders and files to list (1-50)." }
             }), &["path", "limit"]),
        tool("search_files",
             "Search a folder and everything inside it for files and folders by name, case-insensitive. A query with * is a wildcard pattern (e.g. *.msi, Screenshot*); otherwise any name containing the text matches.",
             json!({
                 "path": path,
                 "query": { "type": "string" },
                 "limit": { "type": "integer", "description": "How many matches to return (1-200)." }
             }), &["path", "query", "limit"]),
        tool("find_duplicates",
             "Find files with identical content in a folder and everything inside it. Only files of at least min_size_mb are compared.",
             json!({
                 "path": path,
                 "min_size_mb": { "type": "number", "description": "Smallest file size to compare, in MB (e.g. 1)." }
             }), &["path", "min_size_mb"]),
        tool("list_startup_items",
             "List the programs that start automatically when the user signs in to Windows (registry Run keys and Startup folders).",
             json!({}), &[]),
        tool("find_app_leftovers",
             "Check whether an app is installed (Windows' installed-programs list, Program Files, running processes) and look for folders it left behind in AppData and ProgramData. Use it for questions like \"is X installed?\" or \"does X still exist?\". If the app is gone, the leftover folders it lists as deletable can be removed with move_to_recycle_bin, but only when the user asks you to delete them.",
             json!({ "name": { "type": "string", "description": "The app's name, e.g. Discord or Adobe Reader (at least 3 letters)." } }), &["name"]),
        tool("photo_dates",
             "List the photos and videos directly inside a folder with the date each was taken (from the photo's EXIF data, or the file's modified date if it has none).",
             json!({ "path": path }), &["path"]),
        tool("list_shortcuts",
             "List the one-click shortcuts on the app's Shortcuts page: each one's name, what it opens and its kind (folder, app, file or website).",
             json!({}), &[]),
        tool("find_app",
             "Find an installed app by name, for use with add_shortcut: its Start Menu shortcut (.lnk or Steam .url), and for Microsoft Store apps (Spotify, WhatsApp, Netflix…) a shell:AppsFolder target. Returns the matches with the exact target to use.",
             json!({ "name": { "type": "string", "description": "Part of the app's name, e.g. Spotify or Visual Studio Code (at least 2 letters)." } }), &["name"]),
        tool("add_shortcut",
             "Add a one-click shortcut to the app's Shortcuts page, or update the one with the same name. The target is an absolute path to a folder, file or app, or an http(s) web address. For an app, use the target find_app returns (a Start Menu .lnk, or shell:AppsFolder\\… for a Store app), not an .exe: .exe paths change when apps update, and a Store app's WindowsApps .exe has no icon. To run a command (e.g. open WSL in a project folder), set target to the program (an .exe by full path or a name on PATH like wsl.exe) and put the command line in arguments; it runs in its own terminal window from the home folder. Only add a command the user asked for in their own words. Asks the user for approval.",
             json!({
                 "name": { "type": "string", "description": "The tile's label, e.g. Chrome or Work projects (at most 60 characters)." },
                 "target": { "type": "string", "description": "Absolute path or http(s) URL. ~ expands to the home folder. With arguments: the program, e.g. wsl.exe." },
                 "arguments": { "type": "string", "description": "Command-line arguments for a program, e.g. -d Ubuntu-22.04 --cd ~/frappe-bench. Empty string for anything that isn't a command." }
             }), &["name", "target", "arguments"]),
        tool("remove_shortcut",
             "Remove a shortcut from the app's Shortcuts page by its name. Only the tile is removed; the folder, file or app it opens is not touched. Asks the user for approval.",
             json!({ "name": { "type": "string", "description": "The shortcut's name as list_shortcuts shows it." } }), &["name"]),
    ])
}

/// Tools that only look. Every other tool changes something, so it can only run
/// through `plan_change` and the approval dialog: a new tool that isn't listed
/// here can never skip approval by accident.
const READ_ONLY: &[&str] = &[
    "get_known_folders",
    "get_system_info",
    "list_processes",
    "list_directory",
    "load_skill",
    "folder_size",
    "search_files",
    "find_duplicates",
    "list_startup_items",
    "find_app_leftovers",
    "photo_dates",
    "list_shortcuts",
    "find_app",
];

pub fn needs_approval(name: &str) -> bool {
    !READ_ONLY.contains(&name)
}

/// Shows a tool call in the chat. Loading a skill gets its own "Skill" card with the skill's name.
pub fn announce(ctx: &ToolCtx, name: &str, input: &Value) {
    if name == "load_skill" {
        let id = input["id"].as_str().unwrap_or_default().trim();
        if let Some(skill) = crate::skills::list().into_iter().find(|s| s.id.eq_ignore_ascii_case(id) || s.name.eq_ignore_ascii_case(id)) {
            ctx.ui.add_step(format!("Using the {} skill", skill.name));
            ctx.ui.set_status(format!("Using the {} skill", skill.name));
            return;
        }
    }
    let label = activity(name);
    let detail = tool_detail(input);
    ctx.ui.add_step(if detail.is_empty() { label.to_string() } else { format!("{label} · {detail}") });
    // The live line shows the step with just the last part of a path: "Searching for files · Downloads".
    let short = Path::new(&detail).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(detail);
    let short: String = short.chars().take(40).collect();
    ctx.ui.set_status(if short.is_empty() { label.to_string() } else { format!("{label} · {short}") });
}

/// What a tool call means in plain words, for the chat and the "working on it" line.
fn activity(name: &str) -> &'static str {
    match name {
        "get_known_folders" => "Finding your folders",
        "get_system_info" => "Checking system info",
        "list_processes" => "Checking running apps",
        "list_directory" => "Looking through a folder",
        "folder_size" => "Measuring folder sizes",
        "search_files" => "Searching for files",
        "find_duplicates" => "Looking for duplicate files",
        "list_startup_items" => "Checking startup apps",
        "find_app_leftovers" => "Checking an app and its leftovers",
        "photo_dates" => "Reading photo dates",
        "create_folder" => "Preparing a folder",
        "move_path" => "Moving files",
        "open_path" => "Opening a file",
        "move_to_recycle_bin" => "Getting ready to delete",
        "list_shortcuts" => "Checking your shortcuts",
        "find_app" => "Looking for an app",
        "add_shortcut" => "Adding a shortcut",
        "remove_shortcut" => "Removing a shortcut",
        _ => "Working",
    }
}

/// The interesting argument of a tool call (a path, a name…), kept short.
fn tool_detail(input: &Value) -> String {
    let text = if let Some(paths) = input["paths"].as_array() {
        format!("{} item(s)", paths.len())
    } else if let (Some(from), Some(to)) = (input["from"].as_str(), input["to"].as_str()) {
        format!("{from} → {to}")
    } else {
        ["path", "name", "query"].iter().find_map(|k| input[*k].as_str()).unwrap_or_default().to_string()
    };
    text.chars().take(120).collect()
}

pub async fn execute(name: &str, input: &Value, ctx: &ToolCtx) -> Result<String> {
    if needs_approval(name) {
        // Check the safety rules first, then ask, then act.
        let change = plan_change(name, input).await?;
        let card = if matches!(change, Change::Recycle { .. }) { "delete" } else { "change" };
        // Deleting is a two-step: a Delete button in the chat, then the yes/no dialog.
        if card == "delete" {
            action_card(ctx, card, change.prompt()).await?;
        }
        // Small reads (names, sizes) for the dialog's "Is it safe?" option.
        let review = tokio::task::block_in_place(|| change.review_text());
        let mut asked = false;
        loop {
            match confirm(ctx, change.prompt(), asked).await? {
                Answer::Allow => break,
                Answer::AskClaude => {
                    // Claude's answer goes in the chat; the user then clicks the card's button
                    // again, which reopens the dialog (without the "Ask Claude" option this time).
                    asked = true;
                    safety_check_in_chat(ctx, &review).await;
                    action_card(ctx, card, change.prompt()).await?;
                }
            }
        }
        let shortcut_change = matches!(change, Change::AddShortcut { .. } | Change::RemoveShortcut { .. });
        let result = change.apply().await;
        if shortcut_change && result.is_ok() {
            ctx.ui.refresh_shortcuts(); // the new tile shows up without reopening the page
        }
        return result;
    }
    match name {
        "get_known_folders" => known_folders(),
        "get_system_info" => system_info().await,
        "list_processes" => {
            let by_cpu = input["sort_by"].as_str() == Some("cpu");
            let limit = input["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
            list_processes(by_cpu, limit).await
        }
        "list_directory" => list_directory(&arg_path(input, "path")?).await,
        "load_skill" => crate::skills::load(input["id"].as_str().unwrap_or_default()),
        "folder_size" => {
            let path = arg_path(input, "path")?;
            let limit = input["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
            blocking(move || folder_size(&path, limit)).await
        }
        "search_files" => {
            let path = arg_path(input, "path")?;
            let query = input["query"].as_str().unwrap_or_default().trim().to_lowercase();
            if query.is_empty() || query.chars().all(|c| c == '*') {
                bail!("query must contain some text");
            }
            let limit = input["limit"].as_u64().unwrap_or(50).clamp(1, 200) as usize;
            blocking(move || search_files(&path, &query, limit)).await
        }
        "find_duplicates" => {
            let path = arg_path(input, "path")?;
            let min_mb = input["min_size_mb"].as_f64().unwrap_or(1.0).max(0.0);
            blocking(move || find_duplicates(&path, (min_mb * 1024.0 * 1024.0) as u64)).await
        }
        "list_startup_items" => startup_items().await,
        "find_app_leftovers" => find_app_leftovers(input["name"].as_str().unwrap_or_default()).await,
        "photo_dates" => {
            let path = arg_path(input, "path")?;
            blocking(move || photo_dates(&path)).await
        }
        "list_shortcuts" => Ok(list_shortcuts()),
        "find_app" => {
            let name = input["name"].as_str().unwrap_or_default().trim().to_lowercase();
            if name.chars().count() < 2 {
                bail!("give at least 2 letters of the app's name");
            }
            blocking(move || Ok(find_app(&name))).await
        }
        other => bail!("unknown tool: {other}"),
    }
}

// ---- Shortcuts page ---------------------------------------------------------

fn list_shortcuts() -> String {
    let items = crate::shortcuts::list();
    if items.is_empty() {
        return "The Shortcuts page is empty.".into();
    }
    let mut out = format!("{} shortcut(s) on the Shortcuts page:\n", items.len());
    for s in items {
        let opens = if s.args.is_empty() { s.target.clone() } else { format!("{} {}", s.target, s.args) };
        out.push_str(&format!("- {} → {opens} ({})\n", s.name, crate::shortcuts::kind_of(&s.target, &s.args)));
    }
    out
}

/// Start Menu shortcuts whose file name contains `name` (lower-case).
fn find_app(name: &str) -> String {
    let roots: Vec<PathBuf> = [
        dirs::data_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs")),
        std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut found = Vec::new();
    fn walk_menu(dir: &Path, name: &str, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 3 {
                    walk_menu(&p, name, depth + 1, found);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))
                && p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase().contains(name))
            {
                found.push(p);
            }
        }
    }
    for root in &roots {
        walk_menu(root, name, 0, &mut found);
    }
    // Uninstallers and help links are rarely what anyone wants a tile for.
    found.retain(|p| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        !["uninstall", "readme", "help", "documentation", "release notes"].iter().any(|w| stem.contains(w))
    });
    found.truncate(20);
    let store = store_apps(name);
    if found.is_empty() && store.is_empty() {
        return format!(
            "No Start Menu shortcut or Store app matches \"{name}\". Try a shorter or different name, or use search_files in Program Files for the app's .exe."
        );
    }
    let mut out = String::new();
    if !found.is_empty() {
        out.push_str(&format!("Start Menu shortcuts matching \"{name}\":\n"));
        for p in found {
            out.push_str(&format!("- {}\n", p.display()));
        }
    }
    if !store.is_empty() {
        out.push_str(&format!(
            "Microsoft Store apps matching \"{name}\" (use the target exactly as shown):\n"
        ));
        for (app_name, target) in store {
            out.push_str(&format!("- {app_name}: {target}\n"));
        }
    }
    out
}

/// Microsoft Store apps whose Start Menu name contains `name` (lower-case), as
/// (name, `shell:AppsFolder\<AppID>` target). Store apps (Spotify, WhatsApp, Netflix…) have no
/// .lnk file, so Windows' own list of Start apps is the only place to find them.
fn store_apps(name: &str) -> Vec<(String, String)> {
    const SCRIPT: &str = "Get-StartApps | Where-Object { $_.AppID -like '*!*' -and $_.Name.ToLower().Contains($env:FIND_APP) } | \
                          Select-Object -First 10 | ForEach-Object { \"$($_.Name)`t$($_.AppID)\" }";
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT]).env("FIND_APP", name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(out) = cmd.output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (app_name, id) = line.trim().split_once('\t')?;
            let target = format!("shell:AppsFolder\\{}", id.trim());
            crate::shortcuts::store_app_id(&target)?;
            Some((app_name.trim().to_string(), target))
        })
        .collect()
}

// ---- Changes (always approved first) ----------------------------------------

const MAX_RECYCLE_ITEMS: usize = 100;

/// A checked, ready-to-run change. Built by `plan_change`, shown to the user, then applied.
enum Change {
    CreateFolder(PathBuf),
    Move { from: PathBuf, to: PathBuf },
    Open(PathBuf),
    Recycle { paths: Vec<PathBuf>, total: u64 },
    /// `id` is the existing shortcut with the same name ("" = a new one).
    AddShortcut { id: String, name: String, target: String, args: String },
    RemoveShortcut { id: String, name: String, target: String },
}

/// What `add_shortcut` may point at: an http(s) address, or an absolute local path that exists.
fn shortcut_target(raw: &str) -> Result<String> {
    let raw = raw.trim().trim_matches('"');
    // A Store app from find_app. Only well-formed IDs (family!app, plain characters) get through.
    if raw.to_ascii_lowercase().starts_with("shell:") {
        return crate::shortcuts::store_app_id(raw)
            .map(|_| raw.to_string())
            .ok_or_else(|| anyhow!("only Store app targets from find_app (shell:AppsFolder\\family!app) can start with shell:"));
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if raw.chars().any(char::is_whitespace) {
            bail!("a web address can't contain spaces");
        }
        return Ok(raw.to_string());
    }
    let path = to_path(raw)?;
    let s = path.to_string_lossy();
    if s.starts_with(r"\\") || s.starts_with("//") {
        bail!("network and device paths can't be shortcuts");
    }
    if !path.exists() {
        bail!("{} doesn't exist", path.display());
    }
    // Tidy "C:\Users\me\" to "C:\Users\me" (but keep a bare drive root like "C:\").
    let shown = path.display().to_string();
    let trimmed = shown.trim_end_matches(['\\', '/']);
    Ok(if trimmed.ends_with(':') { shown } else { trimmed.to_string() })
}

/// Target and arguments for a command shortcut: the program must be an .exe or .com, by full path
/// or a name on PATH (like wsl.exe), and the arguments a single line.
fn command_target(raw: &str, args: &str) -> Result<String> {
    let raw = raw.trim().trim_matches('"');
    let target = if raw.contains(['\\', '/']) || raw.starts_with('~') { shortcut_target(raw)? } else { raw.to_string() };
    crate::shortcuts::check_args(&target, args)?;
    Ok(target)
}

/// The saved shortcut with this name (case-insensitive), if any.
fn shortcut_named(name: &str) -> Option<crate::shortcuts::Shortcut> {
    crate::shortcuts::list().into_iter().find(|s| s.name.trim().eq_ignore_ascii_case(name.trim()))
}

/// Validates a change against the safety rules without doing anything.
async fn plan_change(name: &str, input: &Value) -> Result<Change> {
    match name {
        "create_folder" => {
            let path = arg_path(input, "path")?;
            safety::check_changeable(&path, Use::Destination)?;
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            Ok(Change::CreateFolder(path))
        }
        "move_path" => {
            let from = arg_path(input, "from")?;
            let to = arg_path(input, "to")?;
            safety::check_changeable(&from, Use::Source)?;
            safety::check_changeable(&to, Use::Destination)?;
            if !from.exists() {
                bail!("{} does not exist", from.display());
            }
            if to.exists() {
                bail!("{} already exists; refusing to overwrite", to.display());
            }
            if !to.parent().is_some_and(Path::exists) {
                bail!("destination folder does not exist; create it first");
            }
            Ok(Change::Move { from, to })
        }
        "open_path" => {
            let path = arg_path(input, "path")?;
            safety::check_openable(&path)?;
            if !path.exists() {
                bail!("{} does not exist", path.display());
            }
            Ok(Change::Open(path))
        }
        "move_to_recycle_bin" => {
            let raw = input["paths"].as_array().ok_or_else(|| anyhow!("missing 'paths'"))?;
            if raw.is_empty() {
                bail!("no paths given");
            }
            if raw.len() > MAX_RECYCLE_ITEMS {
                bail!("at most {MAX_RECYCLE_ITEMS} items at a time");
            }
            let mut paths = Vec::new();
            for v in raw {
                let path = to_path(v.as_str().ok_or_else(|| anyhow!("paths must be strings"))?)?;
                safety::check_changeable(&path, Use::Delete)?;
                if !path.exists() {
                    bail!("{} does not exist", path.display());
                }
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            blocking_change(move || {
                let mut total = 0u64;
                for p in &paths {
                    if p.is_dir() {
                        let complete = walk(p, |e| total += e.size)?;
                        if !complete {
                            bail!("{} is too big to check; move it to an Archive folder instead", p.display());
                        }
                    } else {
                        total += std::fs::metadata(p)?.len();
                    }
                }
                safety::check_recyclable(&paths, total)?;
                Ok(Change::Recycle { paths, total })
            })
            .await
        }
        "add_shortcut" => {
            let name = input["name"].as_str().unwrap_or_default().trim().to_string();
            if name.is_empty() {
                bail!("a shortcut needs a name");
            }
            if name.chars().count() > 60 {
                bail!("keep the name under 60 characters");
            }
            let raw = input["target"].as_str().ok_or_else(|| anyhow!("missing 'target'"))?;
            let args = input["arguments"].as_str().unwrap_or_default().trim().to_string();
            let target = if args.is_empty() { shortcut_target(raw)? } else { command_target(raw, &args)? };
            let id = shortcut_named(&name).map(|s| s.id).unwrap_or_default();
            Ok(Change::AddShortcut { id, name, target, args })
        }
        "remove_shortcut" => {
            let name = input["name"].as_str().unwrap_or_default();
            let s = shortcut_named(name)
                .ok_or_else(|| anyhow!("there's no shortcut called \"{}\"; call list_shortcuts to see them", name.trim()))?;
            let target = if s.args.is_empty() { s.target } else { format!("{} {}", s.target, s.args) };
            Ok(Change::RemoveShortcut { id: s.id, name: s.name, target })
        }
        other => bail!("unknown tool: {other}"),
    }
}

async fn blocking_change(f: impl FnOnce() -> Result<Change> + Send + 'static) -> Result<Change> {
    tokio::task::spawn_blocking(f).await?
}

impl Change {
    /// What to tell Claude when the user asks "is this safe?": paths, sizes, ages, and what's inside folders.
    fn review_text(&self) -> String {
        let Change::Recycle { paths, total } = self else { return self.prompt() };
        let mut out = format!(
            "The user wants to move {} item(s), {} in total, to the Windows Recycle Bin (restorable):\n",
            paths.len(),
            human_size(*total)
        );
        for p in paths {
            if p.is_dir() {
                let names: Vec<String> = std::fs::read_dir(p)
                    .map(|r| r.flatten().take(15).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default();
                out.push_str(&format!("- FOLDER {} (first entries: {})\n", p.display(), names.join(", ")));
            } else {
                let meta = std::fs::metadata(p).ok();
                let size = meta.as_ref().map(|m| human_size(m.len())).unwrap_or_default();
                let age = age_text(meta.and_then(|m| m.modified().ok()));
                out.push_str(&format!("- FILE {} ({size}, modified {age})\n", p.display()));
            }
        }
        out
    }

    /// The text of the approval dialog.
    fn prompt(&self) -> String {
        match self {
            Change::CreateFolder(p) => format!("Create folder:\n{}", p.display()),
            Change::Move { from, to } => format!("Move:\n{}\n→ {}", from.display(), to.display()),
            Change::Open(p) => format!("Open with the default app:\n{}", p.display()),
            Change::Recycle { paths, total } => {
                const SHOWN: usize = 6;
                let mut text = format!(
                    "Move {} to the Recycle Bin ({}). You can restore {} from there.\n",
                    if paths.len() == 1 { "this item".to_string() } else { format!("{} items", paths.len()) },
                    human_size(*total),
                    if paths.len() == 1 { "it" } else { "them" },
                );
                for p in paths.iter().take(SHOWN) {
                    text.push_str(&format!("\n{}", p.display()));
                }
                if paths.len() > SHOWN {
                    text.push_str(&format!("\n…and {} more", paths.len() - SHOWN));
                }
                text
            }
            Change::AddShortcut { id, name, target, args } => {
                let verb = if id.is_empty() { "Add a shortcut" } else { "Update the shortcut" };
                if !args.is_empty() {
                    // Commands are the riskiest kind: show the exact command line, nothing hidden.
                    return format!(
                        "{verb} on the Shortcuts page:\n\"{name}\" runs this command in a terminal window:\n\n{target} {args}\n\nIt runs every time you click the tile. Only approve it if you recognise this command."
                    );
                }
                let mut text = format!("{verb} on the Shortcuts page:\n\"{name}\" opens {target}");
                // Make it plain that clicking this tile will start a program, whatever its name says.
                if matches!(crate::shortcuts::kind(target), "app" | "game") {
                    text.push_str("\n\nThis is a program: clicking the tile will run it.");
                }
                text
            }
            Change::RemoveShortcut { name, target, .. } => format!(
                // (for a command shortcut, `target` already holds the whole command line)
                "Remove the shortcut \"{name}\" from the Shortcuts page?\nIt opens {target}. Only the tile is removed; nothing on your PC is changed."
            ),
        }
    }

    async fn apply(self) -> Result<String> {
        match self {
            // Checked again now: the folder could have been swapped for a link while the dialog was open.
            Change::CreateFolder(path) => {
                safety::check_changeable(&path, Use::Destination)?;
                tokio::fs::create_dir_all(&path).await.with_context(|| format!("creating {}", path.display()))?;
                Ok(format!("Created {}", path.display()))
            }
            Change::Move { from, to } => {
                safety::check_changeable(&from, Use::Source)?;
                safety::check_changeable(&to, Use::Destination)?;
                if to.exists() {
                    bail!("{} appeared while waiting for approval; refusing to overwrite", to.display());
                }
                tokio::fs::rename(&from, &to)
                    .await
                    .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
                Ok(format!("Moved {} → {}", from.display(), to.display()))
            }
            Change::Open(path) => {
                safety::check_openable(&path)?;
                open::that_detached(&path).with_context(|| format!("opening {}", path.display()))?;
                Ok(format!("Opened {}", path.display()))
            }
            Change::Recycle { paths, total } => blocking(move || recycle(paths, total)).await,
            Change::AddShortcut { id, name, target, args } => {
                // Checked again: it could have gone while the dialog was open.
                let target = if args.is_empty() { shortcut_target(&target)? } else { command_target(&target, &args)? };
                crate::shortcuts::upsert(&id, &name, &target, &args)?;
                let opens = if args.is_empty() { target } else { format!("{target} {args}") };
                Ok(format!("{} the shortcut \"{name}\" → {opens}", if id.is_empty() { "Added" } else { "Updated" }))
            }
            Change::RemoveShortcut { id, name, .. } => {
                crate::shortcuts::delete(&id)?;
                Ok(format!("Removed the shortcut \"{name}\""))
            }
        }
    }
}

fn recycle(paths: Vec<PathBuf>, total: u64) -> Result<String> {
    for p in &paths {
        safety::check_changeable(p, Use::Delete)?; // again, right before deleting
    }
    trash::delete_all(&paths).map_err(|e| anyhow!("Windows couldn't move it to the Recycle Bin: {e}"))?;
    let still_there: Vec<_> = paths.iter().filter(|p| p.exists()).collect();
    if !still_there.is_empty() {
        bail!(
            "these were not moved to the Recycle Bin: {}",
            still_there.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        );
    }

    // Double-check that each item really landed in the Recycle Bin.
    let mut unconfirmed = Vec::new();
    #[cfg(windows)]
    if let Ok(items) = trash::os_limited::list() {
        let binned: std::collections::HashSet<String> =
            items.iter().map(|i| i.original_path().to_string_lossy().to_lowercase()).collect();
        unconfirmed = paths.iter().filter(|p| !binned.contains(&p.to_string_lossy().to_lowercase())).collect();
    }

    let mut out = format!("Moved {} item(s), {}, to the Recycle Bin:\n", paths.len(), human_size(total));
    out.push_str(&paths.iter().map(|p| format!("  {}", p.display())).collect::<Vec<_>>().join("\n"));
    if !unconfirmed.is_empty() {
        out.push_str(&format!(
            "\nWarning: couldn't find {} of them in the Recycle Bin listing. Tell the user to check the Recycle Bin.",
            unconfirmed.len()
        ));
    }
    Ok(out)
}

/// Runs filesystem-heavy work off the async threads.
async fn blocking(f: impl FnOnce() -> Result<String> + Send + 'static) -> Result<String> {
    tokio::task::spawn_blocking(f).await?
}

// ---- Folder walking ------------------------------------------------------

/// Stop scanning after this many entries, so a scan of a whole drive can't run forever.
const MAX_WALK: usize = 400_000;

struct WalkEntry {
    path: PathBuf,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
}

/// Visits everything under `root` without following links or junctions.
/// Returns `false` if it stopped early at `MAX_WALK` entries.
fn walk(root: &Path, mut f: impl FnMut(&WalkEntry)) -> Result<bool> {
    if !root.is_dir() {
        bail!("{} is not a folder", root.display());
    }
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(reader) = std::fs::read_dir(&dir) else { continue }; // no access: skip
        for entry in reader.flatten() {
            seen += 1;
            if seen > MAX_WALK {
                return Ok(false);
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let meta = entry.metadata().ok();
            let item = WalkEntry {
                path: entry.path(),
                is_dir: ft.is_dir(),
                size: if ft.is_dir() { 0 } else { meta.as_ref().map_or(0, |m| m.len()) },
                modified: meta.and_then(|m| m.modified().ok()),
            };
            if item.is_dir {
                stack.push(item.path.clone());
            }
            f(&item);
        }
    }
    Ok(true)
}

fn age_text(modified: Option<SystemTime>) -> String {
    modified
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .map(|d| format!("{}d ago", d.as_secs() / 86_400))
        .unwrap_or_default()
}

const STOPPED_EARLY: &str = "\n(Stopped after 400,000 items: the folder is very large, so totals are partial.)";

fn folder_size(root: &Path, limit: usize) -> Result<String> {
    use std::collections::HashMap;
    let mut total = 0u64;
    let (mut files, mut folders) = (0usize, 0usize);
    let mut by_child: HashMap<String, (bool, u64)> = HashMap::new(); // top-level name → (is folder, size)
    let mut largest: Vec<(u64, PathBuf)> = Vec::new();

    let complete = walk(root, |e| {
        let Ok(rel) = e.path.strip_prefix(root) else { return };
        let mut parts = rel.components();
        let top = parts.next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        let at_top = parts.next().is_none();
        if e.is_dir {
            folders += 1;
            if at_top {
                by_child.entry(top).or_insert((true, 0)).0 = true;
            }
            return;
        }
        files += 1;
        total += e.size;
        let slot = by_child.entry(top).or_insert((!at_top, 0));
        slot.1 += e.size;
        largest.push((e.size, e.path.clone()));
        if largest.len() > limit * 4 {
            largest.sort_by(|a, b| b.0.cmp(&a.0));
            largest.truncate(limit);
        }
    })?;
    largest.sort_by(|a, b| b.0.cmp(&a.0));
    largest.truncate(limit);

    let mut subfolders: Vec<_> = by_child.into_iter().filter(|(_, (dir, _))| *dir).collect();
    subfolders.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
    let mut out = format!(
        "{}: {} in {files} files and {folders} folders\n\nLargest subfolders:\n",
        root.display(),
        human_size(total)
    );
    for (name, (_, size)) in subfolders.iter().take(limit) {
        out.push_str(&format!("  {:>10}  {name}\n", human_size(*size)));
    }
    out.push_str("\nLargest files:\n");
    for (size, path) in &largest {
        out.push_str(&format!("  {:>10}  {}\n", human_size(*size), path.display()));
    }
    if !complete {
        out.push_str(STOPPED_EARLY);
    }
    Ok(out)
}

/// `*` matches any run of characters; everything else must match exactly.
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut rest = name;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(part) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(p) => rest = &rest[p + part.len()..],
                None => return false,
            }
        }
    }
    rest.is_empty()
}

fn search_files(root: &Path, query: &str, limit: usize) -> Result<String> {
    let mut hits = Vec::new();
    let mut count = 0usize;
    let complete = walk(root, |e| {
        let name = e.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let matched = if query.contains('*') { wildcard_match(query, &name) } else { name.contains(query) };
        if !matched {
            return;
        }
        count += 1;
        if hits.len() < limit {
            hits.push(if e.is_dir {
                format!("[DIR]  {}  {}", e.path.display(), age_text(e.modified))
            } else {
                format!("[FILE] {}  {}  {}", e.path.display(), human_size(e.size), age_text(e.modified))
            });
        }
    })?;
    let mut out = format!("{count} matches for \"{query}\" in {}\n", root.display());
    out.push_str(&hits.join("\n"));
    if count > hits.len() {
        out.push_str(&format!("\n…and {} more", count - hits.len()));
    }
    if !complete {
        out.push_str(STOPPED_EARLY);
    }
    Ok(out)
}

fn hash_file(path: &Path) -> Option<u64> {
    use std::hash::Hasher;
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.write(&buf[..n]);
    }
    Some(hasher.finish())
}

fn find_duplicates(root: &Path, min_size: u64) -> Result<String> {
    use std::collections::HashMap;
    const MAX_HASH_BYTES: u64 = 20 * 1024 * 1024 * 1024; // 20 GB of reading at most

    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let complete = walk(root, |e| {
        if !e.is_dir && e.size > 0 && e.size >= min_size {
            by_size.entry(e.size).or_default().push(e.path.clone());
        }
    })?;

    // Only files that share a size can be identical; check the big ones first.
    let mut candidates: Vec<(u64, Vec<PathBuf>)> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let mut groups: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    let mut read = 0u64;
    let mut skipped = false;
    for (size, paths) in candidates {
        if read + size * paths.len() as u64 > MAX_HASH_BYTES {
            skipped = true;
            continue;
        }
        read += size * paths.len() as u64;
        let mut by_hash: HashMap<u64, Vec<PathBuf>> = HashMap::new();
        for p in paths {
            if let Some(h) = hash_file(&p) {
                by_hash.entry(h).or_default().push(p);
            }
        }
        groups.extend(by_hash.into_values().filter(|v| v.len() > 1).map(|v| (size, v)));
    }

    groups.sort_by_key(|(size, v)| std::cmp::Reverse(size * (v.len() as u64 - 1)));
    let wasted: u64 = groups.iter().map(|(size, v)| size * (v.len() as u64 - 1)).sum();
    let mut out = format!(
        "{} groups of identical files in {} ({} could be freed by keeping one copy of each)\n",
        groups.len(),
        root.display(),
        human_size(wasted)
    );
    for (size, paths) in groups.iter().take(30) {
        out.push_str(&format!("\n{} × {} each:\n", paths.len(), human_size(*size)));
        for p in paths {
            out.push_str(&format!("  {}\n", p.display()));
        }
    }
    if groups.len() > 30 {
        out.push_str(&format!("\n…and {} more groups", groups.len() - 30));
    }
    if skipped {
        out.push_str("\n(Some very large files were not compared, to keep the scan fast.)");
    }
    if !complete {
        out.push_str(STOPPED_EARLY);
    }
    Ok(out)
}

// ---- Startup items ------------------------------------------------------

#[cfg(windows)]
pub(crate) async fn startup_items() -> Result<String> {
    const KEYS: [&str; 3] = [
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
        r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
    ];
    let mut out = String::new();
    for key in KEYS {
        let mut cmd = tokio::process::Command::new("reg");
        cmd.args(["query", key]).stdin(std::process::Stdio::null()).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let Ok(o) = cmd.output().await else { continue };
        let text = String::from_utf8_lossy(&o.stdout);
        let items: Vec<String> = text
            .lines()
            .filter_map(|line| {
                let t = line.trim();
                let i = t.find("    REG_")?;
                let value = t[i..].trim().splitn(2, "    ").nth(1).unwrap_or_default().trim();
                Some(format!("  {}  →  {value}", t[..i].trim()))
            })
            .collect();
        if !items.is_empty() {
            out.push_str(&format!("Registry {key}:\n{}\n\n", items.join("\n")));
        }
    }

    let folders = [
        dirs::config_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs\Startup")),
        std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\Startup")),
    ];
    for folder in folders.into_iter().flatten() {
        let Ok(reader) = std::fs::read_dir(&folder) else { continue };
        let names: Vec<String> = reader
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.eq_ignore_ascii_case("desktop.ini"))
            .map(|n| format!("  {n}"))
            .collect();
        if !names.is_empty() {
            out.push_str(&format!("Startup folder {}:\n{}\n\n", folder.display(), names.join("\n")));
        }
    }

    if out.is_empty() {
        out.push_str("No startup items found in the registry Run keys or Startup folders.\n");
    }
    out.push_str(
        "Note: apps turned off in Task Manager > Startup apps may still be listed here. \
         Store apps and scheduled tasks aren't included.",
    );
    Ok(out)
}

#[cfg(not(windows))]
pub(crate) async fn startup_items() -> Result<String> {
    bail!("list_startup_items only works on Windows")
}

// ---- App leftovers -------------------------------------------------------

/// Is the app installed, and what's left of it? Only when the app is really gone are its leftover
/// folders registered (in `safety`) as deletable.
async fn find_app_leftovers(name: &str) -> Result<String> {
    let query = safety::simple_name(name);
    if query.chars().count() < 3 {
        bail!("give at least 3 letters or digits of the app's name");
    }
    let installed = installed_programs(&query).await?;
    let label = name.trim().to_string();
    blocking(move || scan_leftovers(&label, &query, installed)).await
}

/// Names in Windows' list of installed programs (the Uninstall registry keys) that contain `query`.
#[cfg(windows)]
async fn installed_programs(query: &str) -> Result<Vec<String>> {
    const KEYS: [&str; 3] = [
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    let mut found: Vec<String> = Vec::new();
    for key in KEYS {
        let mut cmd = tokio::process::Command::new("reg");
        cmd.args(["query", key, "/s", "/v", "DisplayName"]).stdin(std::process::Stdio::null()).creation_flags(0x0800_0000);
        let Ok(out) = cmd.output().await else { continue };
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let Some(rest) = line.trim().strip_prefix("DisplayName") else { continue };
            let Some(i) = rest.find("REG_SZ") else { continue };
            let value = rest[i + "REG_SZ".len()..].trim().to_string();
            if safety::simple_name(&value).contains(query) && !found.contains(&value) {
                found.push(value);
            }
        }
    }
    Ok(found)
}

#[cfg(not(windows))]
async fn installed_programs(_query: &str) -> Result<Vec<String>> {
    bail!("find_app_leftovers only works on Windows")
}

fn scan_leftovers(label: &str, query: &str, installed: Vec<String>) -> Result<String> {
    let matches_name = |p: &Path| p.file_name().is_some_and(|n| safety::simple_name(&n.to_string_lossy()).contains(query));

    // Signs that the app is still there.
    let mut evidence: Vec<String> = installed.iter().map(|n| format!("listed as an installed program: {n}")).collect();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        let Some(dir) = std::env::var_os(var).map(PathBuf::from) else { continue };
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let line = format!("folder in Program Files: {}", entry.path().display());
            if matches_name(&entry.path()) && !evidence.contains(&line) {
                evidence.push(line);
            }
        }
    }
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let mut running: Vec<String> = sys
        .processes()
        .values()
        .map(|p| p.name().to_string_lossy().into_owned())
        .filter(|n| safety::simple_name(n).contains(query))
        .collect();
    running.sort();
    running.dedup();
    evidence.extend(running.into_iter().take(3).map(|n| format!("running process: {n}")));

    // Folders that carry the app's name in the places apps leave settings and data.
    let home = dirs::home_dir();
    let mut roots: Vec<PathBuf> = [std::env::var_os("LOCALAPPDATA"), std::env::var_os("APPDATA"), std::env::var_os("ProgramData")]
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .collect();
    if let Some(h) = &home {
        roots.push(h.join(r"AppData\LocalLow"));
        roots.push(h.join(r"AppData\Local\Programs"));
    }
    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();
    for root in roots {
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let path = entry.path();
            if !matches_name(&path) || candidates.iter().any(|(p, _)| *p == path) {
                continue;
            }
            let mut size = 0u64;
            if path.is_dir() {
                let _ = walk(&path, |e| size += e.size);
            } else {
                size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            }
            candidates.push((path, size));
        }
    }

    let mut out = String::new();
    if evidence.is_empty() {
        out.push_str(&format!("\"{label}\": NOT INSTALLED (no uninstall entry, no Program Files folder, not running).\n"));
    } else {
        out.push_str(&format!("\"{label}\": appears to be INSTALLED or in use:\n"));
        for e in &evidence {
            out.push_str(&format!("  - {e}\n"));
        }
    }
    if candidates.is_empty() {
        out.push_str("No leftover folders with that name in AppData or ProgramData.\n");
    } else if !evidence.is_empty() {
        out.push_str("\nFolders with that name (they belong to the installed app, so they are NOT offered for deletion):\n");
        for (p, s) in &candidates {
            out.push_str(&format!("  - {} ({})\n", p.display(), human_size(*s)));
        }
    } else {
        out.push_str("\nLeftover folders:\n");
        let mut deletable = 0;
        for (p, s) in &candidates {
            match safety::allow_leftover(p) {
                Ok(()) => {
                    deletable += 1;
                    out.push_str(&format!("  - {} ({}) can be deleted\n", p.display(), human_size(*s)));
                }
                Err(e) => out.push_str(&format!("  - {} ({}) not touched: {e:#}\n", p.display(), human_size(*s))),
            }
        }
        if deletable > 0 {
            out.push_str(
                "\nThe ones marked \"can be deleted\" can be removed with move_to_recycle_bin, but only if the user asks \
                 you to delete them.\n",
            );
        }
    }
    out.push_str(
        "\nNote: Microsoft Store apps and portable apps that never registered an uninstaller aren't detected, so \
         \"not installed\" can be wrong for those. Tell the user that.",
    );
    Ok(out)
}

// ---- Photo dates ---------------------------------------------------------

const MEDIA_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "webp", "dng", "cr2", "cr3", "nef", "arw", "gif", "mp4",
    "mov", "m4v", "avi", "3gp",
];

/// The camera's "date taken" as YYYY-MM-DD, if the file has EXIF data.
fn exif_date(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let exif = exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)).ok()?;
    let field = exif
        .get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)
        .or_else(|| exif.get_field(exif::Tag::DateTime, exif::In::PRIMARY))?;
    let text = field.display_value().to_string(); // "2023-05-01 12:34:56"
    let date = text.get(..10)?;
    (date.as_bytes().get(4) == Some(&b'-') && !date.starts_with("0000")).then(|| date.to_string())
}

/// A file time as a YYYY-MM-DD date (UTC).
fn ymd(time: SystemTime) -> Option<String> {
    let days = time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64 / 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

fn photo_dates(folder: &Path) -> Result<String> {
    use std::collections::BTreeMap;
    const MAX_FILES: usize = 1000;

    let reader = std::fs::read_dir(folder).with_context(|| format!("reading {}", folder.display()))?;
    let mut rows = Vec::new();
    let mut per_month: BTreeMap<String, usize> = BTreeMap::new();
    let (mut from_exif, mut from_modified, mut total) = (0usize, 0usize, 0usize);
    for entry in reader.flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
        if !MEDIA_EXTENSIONS.contains(&ext.as_str()) || !path.is_file() {
            continue;
        }
        total += 1;
        if total > MAX_FILES {
            continue;
        }
        let (date, source) = match exif_date(&path) {
            Some(d) => {
                from_exif += 1;
                (d, "taken")
            }
            None => {
                from_modified += 1;
                let d = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(ymd).unwrap_or_default();
                (d, "modified")
            }
        };
        if date.len() >= 7 {
            *per_month.entry(date[..7].to_string()).or_default() += 1;
        }
        rows.push(format!("  {date}  ({source})  {}", path.file_name().unwrap_or_default().to_string_lossy()));
    }
    rows.sort();

    let mut out = format!(
        "{} photos and videos in {} ({from_exif} dated by the camera, {from_modified} by modified date)\n\nPer month:\n",
        total,
        folder.display()
    );
    for (month, n) in &per_month {
        out.push_str(&format!("  {month}: {n}\n"));
    }
    out.push_str("\nFiles:\n");
    out.push_str(&rows.join("\n"));
    if total > MAX_FILES {
        out.push_str(&format!("\n…only the first {MAX_FILES} of {total} files were read"));
    }
    Ok(out)
}

/// Puts a card in the chat (`kind` "delete": Delete files… / Cancel, "change": Continue… / Cancel)
/// and waits for a click. Nothing is deleted until the user clicks here *and* says Allow in the dialog.
async fn action_card(ctx: &ToolCtx, kind: &'static str, text: String) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    *ctx.action.lock().unwrap() = Some(tx);
    ctx.ui.push_action(kind, text);
    ctx.ui.set_action_pending(true);
    ctx.ui.set_status(if kind == "delete" { "Waiting for you to click Delete" } else { "Waiting for you to click Continue" });
    let clicked = rx.await.unwrap_or(false);
    ctx.ui.set_action_pending(false);
    ctx.ui.close_actions();
    if clicked {
        Ok(())
    } else if kind == "delete" {
        bail!("The user cancelled the deletion.")
    } else {
        bail!("The user cancelled this action.")
    }
}

/// Shows the approval dialog and waits (asynchronously) for the user's answer.
/// `asked`: Claude already answered "Is it safe?" for this change, so the option is hidden.
async fn confirm(ctx: &ToolCtx, text: String, asked: bool) -> Result<Answer> {
    let (tx, rx) = oneshot::channel();
    *ctx.pending.lock().unwrap() = Some(tx);
    ctx.ask.store(false, Ordering::SeqCst);
    ctx.ui.show_confirm(text, asked);
    ctx.ui.set_status("Waiting for your approval");
    let approved = rx.await.unwrap_or(false);
    ctx.ui.hide_confirm();
    if approved {
        Ok(Answer::Allow)
    } else if ctx.ask.swap(false, Ordering::SeqCst) {
        Ok(Answer::AskClaude)
    } else {
        bail!("The user denied this action.")
    }
}

/// Asks Claude (on the user's plan, no tools) whether the change looks safe, and puts the
/// answer in the chat. `details` are the names, sizes and ages of what would change.
async fn safety_check_in_chat(ctx: &ToolCtx, details: &str) {
    ctx.ui.set_status("Asking Claude if it's safe…");
    match crate::claude_code::safety_review(details).await {
        Ok(answer) => {
            let answer = answer.trim();
            let (verdict, reasons) = answer.split_once('\n').unwrap_or((answer, ""));
            ctx.ui.push("assistant", format!("**Is it safe? {}**\n\n{}", verdict.trim(), reasons.trim()));
        }
        Err(e) => ctx.ui.push("error", format!("Couldn't ask Claude: {e:#}")),
    }
}

fn arg_path(input: &Value, key: &str) -> Result<PathBuf> {
    to_path(input[key].as_str().ok_or_else(|| anyhow!("missing '{key}'"))?)
}

/// An absolute path from Claude's input; `~` means the home folder and `..` isn't allowed.
fn to_path(raw: &str) -> Result<PathBuf> {
    let raw = raw.trim();
    if Path::new(raw).components().any(|c| c == std::path::Component::ParentDir) {
        bail!("'{raw}' contains '..'; use a plain absolute path");
    }
    let path = match raw.strip_prefix('~') {
        Some(rest) => {
            let home = dirs::home_dir().ok_or_else(|| anyhow!("no home folder"))?;
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        None => PathBuf::from(raw),
    };
    if !path.is_absolute() {
        bail!("'{raw}' is not an absolute path");
    }
    Ok(path)
}

fn known_folders() -> Result<String> {
    let entries = [
        ("home", dirs::home_dir()),
        ("desktop", dirs::desktop_dir()),
        ("documents", dirs::document_dir()),
        ("downloads", dirs::download_dir()),
        ("pictures", dirs::picture_dir()),
        ("videos", dirs::video_dir()),
    ];
    Ok(entries
        .iter()
        .filter_map(|(k, v)| v.as_ref().map(|p| format!("{k}: {}", p.display())))
        .collect::<Vec<_>>()
        .join("\n"))
}

async fn system_info() -> Result<String> {
    let mut sys = System::new();
    sys.refresh_cpu_usage();
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(250))).await;
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let mut out = format!(
        "OS: {}\nHost: {}\nUptime: {:.1} hours\nCPU: {:.0}% across {} logical cores\nMemory: {} used of {}\n",
        System::long_os_version().unwrap_or_default(),
        System::host_name().unwrap_or_default(),
        System::uptime() as f64 / 3600.0,
        sys.global_cpu_usage(),
        sys.cpus().len(),
        human_size(sys.used_memory()),
        human_size(sys.total_memory()),
    );
    for disk in Disks::new_with_refreshed_list().list() {
        out.push_str(&format!(
            "Disk {}: {} free of {}\n",
            disk.mount_point().display(),
            human_size(disk.available_space()),
            human_size(disk.total_space()),
        ));
    }
    Ok(out)
}

async fn list_processes(by_cpu: bool, limit: usize) -> Result<String> {
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    if by_cpu {
        tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(250))).await;
        sys.refresh_processes(ProcessesToUpdate::All, true);
    }
    let mut procs: Vec<_> = sys.processes().values().collect();
    if by_cpu {
        procs.sort_by(|a, b| b.cpu_usage().total_cmp(&a.cpu_usage()));
    } else {
        procs.sort_by_key(|p| std::cmp::Reverse(p.memory()));
    }
    Ok(procs
        .iter()
        .take(limit)
        .map(|p| {
            format!(
                "{:>7}  {:<32} mem {:>9}  cpu {:>5.1}%",
                p.pid().as_u32(),
                p.name().to_string_lossy(),
                human_size(p.memory()),
                p.cpu_usage()
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

async fn list_directory(path: &Path) -> Result<String> {
    let mut reader = tokio::fs::read_dir(path).await.with_context(|| format!("reading {}", path.display()))?;
    let mut dirs_found = Vec::new();
    let mut files = Vec::new();
    let now = SystemTime::now();

    while let Some(entry) = reader.next_entry().await? {
        let Ok(meta) = entry.metadata().await else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let age_days = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|d| d.as_secs() / 86_400);
        if meta.is_dir() {
            dirs_found.push((name, age_days));
        } else {
            files.push((name, meta.len(), age_days));
        }
    }

    dirs_found.sort();
    files.sort_by_key(|f| std::cmp::Reverse(f.1));
    let total = dirs_found.len() + files.len();
    let age = |d: Option<u64>| d.map(|d| format!("{d}d ago")).unwrap_or_default();

    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("{} — {} folders, {} files", path.display(), dirs_found.len(), files.len()));
    for (name, a) in &dirs_found {
        lines.push(format!("[DIR]  {name}  {}", age(*a)));
    }
    for (name, size, a) in &files {
        lines.push(format!("[FILE] {name}  {}  {}", human_size(*size), age(*a)));
    }
    if total > MAX_DIR_ENTRIES {
        lines.truncate(MAX_DIR_ENTRIES + 1);
        lines.push(format!("…and {} more entries", total - MAX_DIR_ENTRIES));
    }
    Ok(lines.join("\n"))
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_targets() {
        assert_eq!(shortcut_target("https://github.com").unwrap(), "https://github.com");
        assert!(shortcut_target("https://bad url.com").is_err());
        assert!(shortcut_target("relative\\folder").is_err());
        assert!(shortcut_target(r"C:\definitely\not\here\x.exe").is_err());
        assert!(shortcut_target(r"\\server\share").is_err());
        assert!(shortcut_target(r"C:\Windows\..\Users").is_err());
        let home = dirs::home_dir().unwrap();
        assert_eq!(shortcut_target("~").unwrap(), home.display().to_string());
    }

    #[test]
    fn command_shortcuts() {
        // A program on PATH with arguments is fine (notepad.exe is on every Windows PATH).
        assert_eq!(command_target("notepad.exe", "C:\\x.txt").unwrap(), "notepad.exe");
        assert!(command_target("notepad", "C:\\x.txt").is_ok(), "PATHEXT lookup");
        // Store app aliases (WindowsApps\wt.exe) are links is_file() can't follow; still programs.
        if let Some(local) = dirs::data_local_dir() {
            if std::fs::symlink_metadata(local.join(r"Microsoft\WindowsApps\wt.exe")).is_ok() {
                assert!(command_target("wt.exe", "-p \"Ubuntu\"").is_ok(), "app execution alias");
            }
        }
        // Arguments need a real .exe: not a folder, a missing program, or a shortcut file.
        assert!(command_target("definitely-not-a-program.exe", "-x").is_err());
        assert!(command_target("~", "-x").is_err());
        // One line only.
        assert!(command_target("notepad.exe", "a\nb").is_err());
    }

    #[test]
    fn store_app_targets() {
        let ok = r"shell:AppsFolder\SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
        assert_eq!(shortcut_target(ok).unwrap(), ok);
        assert_eq!(crate::shortcuts::kind(ok), "app");
        // Other shell: folders, odd characters and missing parts are refused.
        assert!(shortcut_target(r"shell:startup").is_err());
        assert!(shortcut_target(r"shell:AppsFolder\NoBang").is_err());
        assert!(shortcut_target(r"shell:AppsFolder\a!b & calc").is_err());
        assert!(shortcut_target(r"shell:AppsFolder\..\..\x!y").is_err());
    }

    #[test]
    fn shortcut_tools_need_approval() {
        assert!(needs_approval("add_shortcut"));
        assert!(needs_approval("remove_shortcut"));
        assert!(!needs_approval("list_shortcuts"));
        assert!(!needs_approval("find_app"));
    }

    #[test]
    fn find_app_finds_start_menu_shortcuts() {
        // Every Windows install has File Explorer or similar in the Start Menu; just make sure
        // the search runs and a nonsense name finds nothing.
        assert!(find_app("zzqqxxnotanapp").starts_with("No Start Menu shortcut"));
    }

    #[test]
    fn wildcard() {
        assert!(wildcard_match("*.msi", "setup.msi"));
        assert!(!wildcard_match("*.msi", "setup.msix"));
        assert!(wildcard_match("screenshot*", "screenshot 2024.png"));
        assert!(wildcard_match("*snip*", "my snip 1.png"));
        assert!(!wildcard_match("a*b*c", "acb"));
    }

    #[test]
    fn dates() {
        assert_eq!(ymd(SystemTime::UNIX_EPOCH).as_deref(), Some("1970-01-01"));
        assert_eq!(ymd(SystemTime::UNIX_EPOCH + Duration::from_secs(1_709_164_800)).as_deref(), Some("2024-02-29"));
    }

    #[test]
    fn scans_the_project() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let size = folder_size(&root.join("src"), 5).unwrap();
        assert!(size.contains("tools.rs"), "{size}");
        let found = search_files(root, "*.md", 50).unwrap();
        assert!(found.contains("tidy-downloads.md"), "{found}");
        let dups = find_duplicates(&root.join("skills"), 0).unwrap();
        assert!(dups.starts_with("0 groups"), "{dups}");
        assert!(photo_dates(root).unwrap().starts_with("0 photos"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn startup() {
        let out = startup_items().await.unwrap();
        assert!(out.contains("Task Manager"), "{out}");
        println!("{out}");
    }

    #[tokio::test]
    async fn every_changing_tool_is_gated() {
        // Each tool that isn't read-only must be known to plan_change (never "unknown tool").
        for d in definitions().as_array().unwrap() {
            let name = d["name"].as_str().unwrap();
            if needs_approval(name) {
                let err = plan_change(name, &json!({})).await.err().map(|e| e.to_string()).unwrap_or_default();
                assert!(!err.contains("unknown tool"), "{name} has no approval path");
            }
        }
        assert!(plan_change("format_drive", &json!({})).await.is_err());
    }

    #[tokio::test]
    async fn refuses_protected_changes() {
        let sys = json!({ "paths": [r"C:\Windows\notepad.exe"] });
        assert!(plan_change("move_to_recycle_bin", &sys).await.is_err());
        let docs = dirs::document_dir().unwrap();
        let whole = json!({ "paths": [docs.to_string_lossy()] });
        assert!(plan_change("move_to_recycle_bin", &whole).await.is_err());
        let exe = json!({ "path": r"C:\Windows\notepad.exe" });
        assert!(plan_change("open_path", &exe).await.is_err());
    }

    /// Really sends a throwaway file to the Recycle Bin, checks it's there, then restores and removes it.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore]
    async fn recycle_round_trip() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("recycle-bin-test.txt");
        std::fs::write(&file, "test").unwrap();
        let change = plan_change("move_to_recycle_bin", &json!({ "paths": [file.to_string_lossy()] })).await.unwrap();
        println!("dialog:\n{}", change.prompt());
        let out = change.apply().await.unwrap();
        println!("{out}");
        assert!(!file.exists());
        assert!(!out.contains("Warning"), "{out}");
        let item: Vec<_> = trash::os_limited::list().unwrap().into_iter().filter(|i| i.original_path() == file).collect();
        assert_eq!(item.len(), 1, "not found in the Recycle Bin");
        trash::os_limited::restore_all(item).unwrap();
        assert!(file.exists());
        std::fs::remove_file(&file).unwrap();
    }
}