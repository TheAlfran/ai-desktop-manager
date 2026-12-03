//! Desktop tools Claude can call. Anything that changes the machine asks the user first.

use crate::agent::PendingConfirm;
use crate::ui_bridge::Ui;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use sysinfo::{Disks, ProcessesToUpdate, System};
use tokio::sync::oneshot;

const MAX_DIR_ENTRIES: usize = 300;

pub struct ToolCtx {
    pub ui: Ui,
    pub pending: PendingConfirm,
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
    ])
}

pub async fn execute(name: &str, input: &Value, ctx: &ToolCtx) -> Result<String> {
    match name {
        "get_known_folders" => known_folders(),
        "get_system_info" => system_info().await,
        "list_processes" => {
            let by_cpu = input["sort_by"].as_str() == Some("cpu");
            let limit = input["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
            list_processes(by_cpu, limit).await
        }
        "list_directory" => list_directory(&arg_path(input, "path")?).await,
        "create_folder" => {
            let path = arg_path(input, "path")?;
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            confirm(ctx, format!("Create folder:\n{}", path.display())).await?;
            tokio::fs::create_dir_all(&path).await.with_context(|| format!("creating {}", path.display()))?;
            Ok(format!("Created {}", path.display()))
        }
        "move_path" => {
            let from = arg_path(input, "from")?;
            let to = arg_path(input, "to")?;
            if !from.exists() {
                bail!("{} does not exist", from.display());
            }
            if to.exists() {
                bail!("{} already exists; refusing to overwrite", to.display());
            }
            if !to.parent().is_some_and(Path::exists) {
                bail!("destination folder does not exist; create it first");
            }
            confirm(ctx, format!("Move:\n{}\n→ {}", from.display(), to.display())).await?;
            tokio::fs::rename(&from, &to)
                .await
                .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
            Ok(format!("Moved {} → {}", from.display(), to.display()))
        }
        "open_path" => {
            let path = arg_path(input, "path")?;
            if !path.exists() {
                bail!("{} does not exist", path.display());
            }
            confirm(ctx, format!("Open with the default app:\n{}", path.display())).await?;
            open::that_detached(&path).with_context(|| format!("opening {}", path.display()))?;
            Ok(format!("Opened {}", path.display()))
        }
        other => bail!("unknown tool: {other}"),
    }
}

/// Shows the approval dialog and waits (asynchronously) for the user's answer.
async fn confirm(ctx: &ToolCtx, text: String) -> Result<()> {
    let (tx, rx) = oneshot::channel();
    *ctx.pending.lock().unwrap() = Some(tx);
    ctx.ui.show_confirm(text);
    ctx.ui.set_status("Waiting for your approval…");
    let approved = rx.await.unwrap_or(false);
    ctx.ui.hide_confirm();
    if approved {
        Ok(())
    } else {
        bail!("The user denied this action.")
    }
}

fn arg_path(input: &Value, key: &str) -> Result<PathBuf> {
    let raw = input[key].as_str().ok_or_else(|| anyhow!("missing '{key}'"))?.trim();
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
