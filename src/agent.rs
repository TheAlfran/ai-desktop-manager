//! Tokio side: routes UI events, runs the Claude tool-use loop, and streams system stats.

use crate::auth;
use crate::bridge;
use crate::claude::Claude;
use crate::claude_code::{self, ClaudeCode};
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
    /// Re-read credentials (after sign-in / sign-out).
    ReloadAuth,
}

pub type PendingConfirm = Arc<Mutex<Option<oneshot::Sender<bool>>>>;

/// `CHAT_BACKEND=api` uses the Claude API (billed per use); anything else uses
/// the Claude Code CLI signed in with your own Claude plan.
fn use_api_backend() -> bool {
    std::env::var("CHAT_BACKEND").is_ok_and(|v| v.trim().eq_ignore_ascii_case("api"))
}

pub async fn run(mut rx: mpsc::UnboundedReceiver<UiEvent>, weak: slint::Weak<AppWindow>) {
    let ui = Ui(weak);
    tokio::spawn(stats_loop(ui.clone()));

    let pending: PendingConfirm = Arc::default();
    let ctx = Arc::new(ToolCtx { ui: ui.clone(), pending: pending.clone() });
    let api = use_api_backend();
    let (agent_tx, agent_rx) = mpsc::unbounded_channel();
    tokio::spawn(agent_worker(agent_rx, ui.clone(), ctx, api));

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
            UiEvent::SignIn | UiEvent::SignOut => {
                let signing_in = matches!(event, UiEvent::SignIn);
                let (ui, agent_tx) = (ui.clone(), agent_tx.clone());
                // Runs beside the worker, so the window stays responsive while the browser is open.
                tokio::spawn(async move {
                    ui.set_signing_in(true);
                    ui.set_status(if signing_in {
                        "Finish signing in in your browser…"
                    } else {
                        "Signing out…"
                    });
                    let result = match (api, signing_in) {
                        (true, true) => auth::login().await,
                        (true, false) => auth::logout().await,
                        (false, true) => claude_code::login().await,
                        (false, false) => claude_code::logout().await,
                    };
                    match result {
                        Ok(()) => {
                            let _ = agent_tx.send(AgentCmd::ReloadAuth);
                        }
                        Err(e) => {
                            ui.push("error", format!("{e:#}"));
                            ui.set_status("Ready");
                        }
                    }
                    ui.set_signing_in(false);
                });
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

enum Backend {
    /// Claude Code CLI on your Claude plan.
    Plan(Option<ClaudeCode>),
    /// Claude API, billed per use.
    Api { claude: Option<Claude>, history: Vec<Value> },
}

async fn agent_worker(mut rx: mpsc::UnboundedReceiver<AgentCmd>, ui: Ui, ctx: Arc<ToolCtx>, api: bool) {
    let system = system_prompt();
    let mut backend = if api {
        Backend::Api { claude: connect(&ui, false).await, history: Vec::new() }
    } else {
        let started = match bridge::start(ctx.clone()).await {
            Ok(b) => ClaudeCode::new(&b),
            Err(e) => Err(e),
        };
        let cc = match started {
            Ok(cc) => Some(cc),
            Err(e) => {
                ui.push("error", format!("Could not set up Claude Code: {e:#}"));
                None
            }
        };
        refresh_plan_auth(&ui).await;
        Backend::Plan(cc)
    };

    while let Some(cmd) = rx.recv().await {
        match (&mut backend, cmd) {
            (Backend::Plan(cc), AgentCmd::Reset) => {
                if let Some(cc) = cc {
                    cc.reset();
                }
                ui.set_status("New conversation");
            }
            (Backend::Api { history, .. }, AgentCmd::Reset) => {
                history.clear();
                ui.set_status("New conversation");
            }
            (Backend::Plan(_), AgentCmd::ReloadAuth) => refresh_plan_auth(&ui).await,
            (Backend::Api { claude, .. }, AgentCmd::ReloadAuth) => *claude = connect(&ui, true).await,
            (Backend::Plan(cc), AgentCmd::Message(text)) => {
                match cc {
                    None => ui.push("error", "Claude Code isn't set up; see the error above."),
                    Some(cc) => {
                        ui.set_status("Thinking…");
                        if let Err(e) = cc.ask(&text, &system, &ui).await {
                            ui.push("error", format!("{e:#}"));
                        }
                    }
                }
                ui.set_busy(false);
                ui.set_status("Ready");
            }
            (Backend::Api { claude, history }, AgentCmd::Message(text)) => {
                match claude.as_ref() {
                    None => ui.push("error", "You're not signed in. Click \"Sign in\" in the sidebar, or put ANTHROPIC_API_KEY in .env and restart."),
                    Some(claude) => {
                        let start = history.len();
                        history.push(json!({ "role": "user", "content": text }));
                        if let Err(e) = run_turn(claude, &system, &ctx, history).await {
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

async fn refresh_plan_auth(ui: &Ui) {
    let (ok, text) = claude_code::auth_summary().await;
    ui.set_auth(if ok { "plan" } else { "plan-none" }, text);
    ui.set_status(if ok { "Ready · Claude plan" } else { "Not signed in" });
}

/// Resolves credentials and shows the result in the sidebar.
/// `report` puts a failure in the chat (after a sign-in/out); at startup the sidebar is enough.
async fn connect(ui: &Ui, report: bool) -> Option<Claude> {
    match Claude::connect().await {
        Ok(c) => {
            let kind = if c.auth().is_profile() { "profile" } else { "key" };
            ui.set_auth(kind, c.auth().describe().to_string());
            ui.set_status(format!("Ready · {}", c.model()));
            Some(c)
        }
        Err(e) => {
            ui.set_auth("none", "Not signed in".to_string());
            ui.set_status("Not signed in");
            if report {
                ui.push("error", format!("{e:#}"));
            }
            None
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
