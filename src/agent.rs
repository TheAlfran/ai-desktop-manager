//! Tokio side: routes UI events, runs the Claude tool-use loop, and streams system stats.

use crate::claude::Claude;
use crate::tools::{self, ToolCtx};
use crate::ui_bridge::Ui;
use crate::{AppWindow, UiEvent};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sysinfo::System;
use tokio::sync::{mpsc, oneshot};

const MAX_STEPS: usize = 25;
const MAX_TOOL_OUTPUT: usize = 40_000;

enum AgentCmd {
    Message(String),
    Reset,
}

pub type PendingConfirm = Arc<Mutex<Option<oneshot::Sender<bool>>>>;

pub async fn run(mut rx: mpsc::UnboundedReceiver<UiEvent>, weak: slint::Weak<AppWindow>) {
    let ui = Ui(weak);
    tokio::spawn(stats_loop(ui.clone()));

    let pending: PendingConfirm = Arc::default();
    let (agent_tx, agent_rx) = mpsc::unbounded_channel();
    tokio::spawn(agent_worker(agent_rx, ui.clone(), pending.clone()));

    // Approvals are answered here, not in the worker, because the worker
    // is blocked inside a tool call while it waits for one.
    while let Some(event) = rx.recv().await {
        match event {
            UiEvent::UserMessage(text) => {
                let _ = agent_tx.send(AgentCmd::Message(text));
            }
            UiEvent::Reset => {
                let _ = agent_tx.send(AgentCmd::Reset);
            }
            UiEvent::Confirm(ok) => {
                if let Some(sender) = pending.lock().unwrap().take() {
                    let _ = sender.send(ok);
                }
            }
        }
    }
}

async fn stats_loop(ui: Ui) {
    ui.set_host(format!(
        "{} · {}",
        System::host_name().unwrap_or_else(|| "this computer".into()),
        System::long_os_version().unwrap_or_default()
    ));
    let mut sys = System::new();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let cpu = sys.global_cpu_usage();
        let (used, total) = (sys.used_memory(), sys.total_memory());
        let pct = if total > 0 { used as f32 / total as f32 * 100.0 } else { 0.0 };
        ui.set_stats(
            cpu,
            pct,
            format!("{cpu:.0}%"),
            format!("{} / {}", tools::human_size(used), tools::human_size(total)),
        );
    }
}

async fn agent_worker(mut rx: mpsc::UnboundedReceiver<AgentCmd>, ui: Ui, pending: PendingConfirm) {
    let claude = match Claude::from_env() {
        Ok(c) => {
            ui.set_status(format!("Ready · {}", c.model()));
            Some(c)
        }
        Err(e) => {
            ui.push("error", e.to_string());
            None
        }
    };
    let ctx = ToolCtx { ui: ui.clone(), pending };
    let system = system_prompt();
    let mut history: Vec<Value> = Vec::new();

    while let Some(cmd) = rx.recv().await {
        match cmd {
            AgentCmd::Reset => {
                history.clear();
                ui.set_status("New conversation");
            }
            AgentCmd::Message(text) => {
                match claude.as_ref() {
                    None => ui.push("error", "ANTHROPIC_API_KEY is not set. Set it and restart the app."),
                    Some(claude) => {
                        let start = history.len();
                        history.push(json!({ "role": "user", "content": text }));
                        if let Err(e) = run_turn(claude, &system, &ctx, &mut history).await {
                            // Roll back so the history never ends in an unanswered tool_use.
                            history.truncate(start);
                            ui.push("error", format!("{e:#}"));
                        }
                    }
                }
                ui.set_busy(false);
                ui.set_status("Ready");
            }
        }
    }
}

async fn run_turn(claude: &Claude, system: &str, ctx: &ToolCtx, history: &mut Vec<Value>) -> Result<()> {
    let tool_defs = tools::definitions();

    for step in 0..MAX_STEPS {
        ctx.ui.set_status(if step == 0 { "Thinking…" } else { "Continuing…" });
        let resp = claude.send(system, &tool_defs, history).await?;
        let stop = resp["stop_reason"].as_str().unwrap_or_default().to_string();
        if stop == "refusal" {
            bail!("Claude declined this request.");
        }

        let content = resp["content"].clone();
        let blocks = content.as_array().cloned().unwrap_or_default();
        for block in &blocks {
            if block["type"] == "text" {
                let text = block["text"].as_str().unwrap_or_default().trim();
                if !text.is_empty() {
                    ctx.ui.push("assistant", text);
                }
            }
        }
        // Append the full content (incl. thinking/fallback blocks), not just the text.
        history.push(json!({ "role": "assistant", "content": content }));

        match stop.as_str() {
            "tool_use" => {
                let mut results = Vec::new();
                for block in blocks.iter().filter(|b| b["type"] == "tool_use") {
                    let name = block["name"].as_str().unwrap_or_default();
                    ctx.ui.push("tool", format!("{name} {}", block["input"]));
                    ctx.ui.set_status(format!("Running {name}…"));
                    let (mut output, is_error) = match tools::execute(name, &block["input"], ctx).await {
                        Ok(out) => (out, false),
                        Err(e) => (format!("Error: {e:#}"), true),
                    };
                    if output.len() > MAX_TOOL_OUTPUT {
                        let cut = (0..=MAX_TOOL_OUTPUT).rev().find(|i| output.is_char_boundary(*i)).unwrap_or(0);
                        output.truncate(cut);
                        output.push_str("\n…(output truncated)");
                    }
                    results.push(json!({
                        "type": "tool_result",
                        "tool_use_id": block["id"],
                        "content": output,
                        "is_error": is_error,
                    }));
                }
                // All results go back in a single user message.
                history.push(json!({ "role": "user", "content": results }));
            }
            "max_tokens" => bail!("The response hit the output limit. Try a narrower request."),
            _ => return Ok(()),
        }
    }
    bail!("Stopped after {MAX_STEPS} steps without finishing.")
}

fn system_prompt() -> String {
    let home = dirs::home_dir().map(|p| p.display().to_string()).unwrap_or_default();
    format!(
        "You are AI Desktop Manager, an assistant that runs on the user's own computer \
         ({os}, home folder {home}). You help them understand and tidy their machine: \
         system health, running processes, disk space, and files and folders.\n\n\
         Use the tools to look before you answer; don't guess at file names or numbers. \
         Paths must be absolute; call get_known_folders when you need the Desktop, \
         Downloads or Documents path. Actions that change things (create_folder, move_path, \
         open_path) show the user an approval dialog; if they deny one, accept that and \
         don't retry it. For a multi-file reorganisation, describe the plan and wait for \
         the user to agree before moving anything. Never delete files: there is no tool for it. \
         Keep replies short and plain-text (no markdown tables); the chat window shows raw text.",
        os = std::env::consts::OS,
    )
}
