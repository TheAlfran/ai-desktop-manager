//! Chat backend that runs the unmodified Claude Code CLI (`claude -p`) signed in
//! with the user's own Claude plan, so usage counts against that plan's limits.
//!
//! Personal use only: Anthropic's terms don't allow routing other people's
//! requests through your plan. Builds you give to others must use an API key.

use crate::bridge::{Bridge, ADDR_ENV, SERVER_NAME, TOKEN_ENV};
use crate::ui_bridge::Ui;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub const LOGIN_HINT: &str = "Sign the Claude Code CLI in to your Claude plan: open a terminal, run \
     `claude auth login`, finish in the browser, then send your message again.";

pub struct ClaudeCode {
    exe: PathBuf,
    workdir: PathBuf,
    mcp_config: PathBuf,
    model: Option<String>,
    session: Option<String>,
}

fn claude_exe() -> PathBuf {
    crate::locate::find_exe("CLAUDE_PATH", "Anthropic.ClaudeCode", "claude")
}

fn base_command(exe: &PathBuf) -> Command {
    let mut cmd = Command::new(exe);
    // Without these, Claude Code would bill an API key instead of the plan.
    cmd.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN").kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// Detects the Claude Code CLI and the account it's signed in with.
/// Returns whether it's usable plus a one-line sidebar summary. The app never
/// handles credentials itself: sign in or out with `claude auth login` / `logout`.
pub async fn auth_summary() -> (bool, String) {
    let out = base_command(&claude_exe()).args(["auth", "status"]).stdin(Stdio::null()).output().await;
    let out = match out {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (
                false,
                "Claude Code CLI not found. Install it with `winget install Anthropic.ClaudeCode`, \
                 sign in once with `claude auth login`, then click Check again."
                    .into(),
            )
        }
        Err(e) => return (false, format!("Could not run the Claude Code CLI: {e}")),
    };
    let status: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if status["loggedIn"].as_bool() == Some(true) {
        let who = status["email"].as_str().or(status["account"]["email"].as_str()).unwrap_or("");
        let plan = match status["subscriptionType"].as_str() {
            Some(p) if !p.is_empty() => format!("Claude {}", capitalize(p)),
            _ => "Claude".to_string(),
        };
        (true, format!("Using your {plan} plan via Claude Code\n{who}").trim().to_string())
    } else {
        (
            false,
            "Claude Code CLI found, but it isn't signed in. Run `claude auth login` in a terminal, \
             then click Check again."
                .into(),
        )
    }
}

const REVIEW_SYSTEM: &str = "You check whether files are safe to delete on a Windows PC. You can't run tools; \
    judge only from the paths, names, sizes and ages you're given. The items go to the Recycle Bin, so they can \
    be restored. Reply in plain text, at most 6 short lines, no markdown. The first line is exactly one of: \
    SAFE TO DELETE, PROBABLY SAFE, CAUTION, NOT RECOMMENDED. Then the reasons: name anything that looks \
    important (personal documents, app settings or logins, saved data, browser profiles, game saves, system \
    files) and what deleting it could lose or break. If you can't tell, say so.";

/// A one-off, tool-free question to Claude (on the same plan) about whether `details` are safe to delete.
/// Separate from the chat session, so it works while a chat turn is waiting for approval.
pub async fn safety_review(details: &str) -> Result<String> {
    let workdir = dirs::data_local_dir()
        .ok_or_else(|| anyhow!("no local app data folder"))?
        .join("AI Desktop Manager")
        .join("claude-workspace");
    std::fs::create_dir_all(&workdir)?;
    let model = std::env::var("CLAUDE_MODEL")
        .ok()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "sonnet".to_string()); // a short check doesn't need the biggest model

    let mut cmd = base_command(&claude_exe());
    cmd.current_dir(&workdir)
        .args(["-p", "--output-format", "text", "--tools", "", "--strict-mcp-config"])
        .args(["--no-session-persistence", "--disable-slash-commands", "--permission-mode", "dontAsk"])
        .args(["--model", &model])
        .args(["--append-system-prompt", REVIEW_SYSTEM])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow!("Claude Code (claude) was not found."),
        _ => anyhow!("could not start Claude Code: {e}"),
    })?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    stdin.write_all(format!("Is this safe to delete?\n\n{details}").as_bytes()).await?;
    drop(stdin);

    let out = tokio::time::timeout(std::time::Duration::from_secs(120), child.wait_with_output())
        .await
        .map_err(|_| anyhow!("Claude took too long to answer"))??;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        let detail = if text.is_empty() { err.trim().to_string() } else { text };
        if looks_like_auth_error(&detail) {
            bail!("{detail}\n\n{LOGIN_HINT}");
        }
        bail!("Claude Code: {detail}");
    }
    Ok(text)
}

/// Deletes `mcp-config-<pid>.json` files (and the old shared `mcp-config.json`) left by apps that are no longer running.
fn remove_stale_configs(dir: &std::path::Path) {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = if name == "mcp-config.json" {
            true
        } else {
            match name.strip_prefix("mcp-config-").and_then(|n| n.strip_suffix(".json")).and_then(|n| n.parse::<u32>().ok()) {
                Some(pid) => pid != std::process::id() && sys.process(sysinfo::Pid::from_u32(pid)).is_none(),
                None => false,
            }
        };
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

impl ClaudeCode {
    pub fn new(bridge: &Bridge) -> Result<Self> {
        // A dedicated, empty working folder: no stray CLAUDE.md or project settings get loaded.
        let workdir = dirs::data_local_dir()
            .ok_or_else(|| anyhow!("no local app data folder"))?
            .join("AI Desktop Manager")
            .join("claude-workspace");
        std::fs::create_dir_all(&workdir)?;

        let exe = std::env::current_exe()?;
        let config = json!({
            "mcpServers": {
                (SERVER_NAME): {
                    "type": "stdio",
                    "command": exe,
                    "args": ["--mcp-bridge"],
                    "env": { (ADDR_ENV): bridge.addr, (TOKEN_ENV): bridge.token },
                }
            }
        });
        // One config file per running app, so two copies (or a dev restart) never overwrite each
        // other's port and token.
        remove_stale_configs(&workdir);
        let mcp_config = workdir.join(format!("mcp-config-{}.json", std::process::id()));
        std::fs::write(&mcp_config, serde_json::to_vec_pretty(&config)?)?;

        let model = std::env::var("CLAUDE_MODEL").ok().map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        Ok(Self { exe: claude_exe(), workdir, mcp_config, model, session: None })
    }

    pub fn reset(&mut self) {
        self.session = None;
    }

    /// Sends one user message and streams Claude's replies into the chat.
    pub async fn ask(&mut self, prompt: &str, system: &str, ui: &Ui) -> Result<()> {
        match self.run(prompt, system, ui).await {
            Ok(suggestions) => {
                ui.set_suggestions(suggestions.unwrap_or_else(crate::ui_bridge::default_suggestions));
                Ok(())
            }
            Err(e) => {
                // Don't keep resuming a session that just failed.
                self.session = None;
                Err(e)
            }
        }
    }

    async fn run(&mut self, prompt: &str, system: &str, ui: &Ui) -> Result<Option<Vec<String>>> {
        let mut cmd = base_command(&self.exe);
        cmd.current_dir(&self.workdir)
            .args(["-p", "--output-format", "stream-json", "--verbose"])
            // Only this app's tools: no shell, no file editing, no web.
            .args(["--tools", ""])
            .arg("--mcp-config")
            .arg(&self.mcp_config)
            .arg("--strict-mcp-config")
            .args(["--allowedTools", &format!("mcp__{SERVER_NAME}")])
            .args(["--permission-mode", "dontAsk"])
            .args(["--append-system-prompt", system])
            // Approval dialogs can take a while; don't let the tool call time out.
            .env("MCP_TOOL_TIMEOUT", "900000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(model) = &self.model {
            cmd.args(["--model", model]);
        }
        if let Some(session) = &self.session {
            cmd.args(["--resume", session]);
        }

        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow!(
                "Claude Code (claude) was not found. Install it with `winget install Anthropic.ClaudeCode`, \
                 or set CLAUDE_PATH in .env."
            ),
            _ => anyhow!("could not start Claude Code: {e}"),
        })?;

        // The prompt goes over stdin, so its length and quoting never matter.
        let mut stdin = child.stdin.take().context("no stdin")?;
        stdin.write_all(prompt.as_bytes()).await?;
        drop(stdin);

        let mut stderr = child.stderr.take().context("no stderr")?;
        let stderr_task = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });

        let mut lines = BufReader::new(child.stdout.take().context("no stdout")?).lines();
        let mut final_result: Option<Value> = None;
        let mut suggestions: Option<Vec<String>> = None; // follow-up buttons from the reply
        let mut held: Option<String> = None; // latest text: the answer if nothing follows it
        while let Some(line) = lines.next_line().await? {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(id) = msg["session_id"].as_str() {
                self.session = Some(id.to_string());
            }
            match msg["type"].as_str().unwrap_or_default() {
                "system" if msg["subtype"] == "init" => {
                    let connected = msg["mcp_servers"].as_array().is_some_and(|servers| {
                        servers.iter().any(|s| s["name"] == SERVER_NAME && s["status"] == "connected")
                    });
                    if !connected {
                        ui.push("error", "The desktop tools didn't connect to Claude Code; it can chat but not inspect your PC.");
                    }
                }
                // "<synthetic>" messages repeat an error that the result line reports anyway.
                "assistant" if msg["message"]["model"] != "<synthetic>" => {
                    // More output followed the text we were holding, so it was a remark on the way,
                    // not the answer: it goes into the reply's "worked through" container.
                    if let Some(remark) = held.take() {
                        ui.add_remark(remark);
                    }
                    let content = msg["message"]["content"].as_array().cloned().unwrap_or_default();
                    let uses_tools = content.iter().any(|b| b["type"] == "tool_use");
                    let mut texts = Vec::new();
                    for block in &content {
                        if block["type"] == "text" {
                            let (body, found) = crate::ui_bridge::split_suggestions(block["text"].as_str().unwrap_or_default().trim());
                            if found.is_some() {
                                suggestions = found;
                            }
                            if !body.is_empty() {
                                texts.push(body);
                            }
                        }
                    }
                    let text = texts.join("\n\n");
                    if !text.is_empty() {
                        if uses_tools {
                            ui.add_remark(text);
                        } else {
                            held = Some(text); // the answer, unless more work follows
                        }
                    }
                }
                "result" => final_result = Some(msg),
                _ => {}
            }
        }

        // Nothing came after the last text: that was the answer.
        if let Some(answer) = held.take() {
            ui.push("assistant", answer);
        }
        let status = child.wait().await?;
        let stderr = stderr_task.await.unwrap_or_default();
        match final_result {
            Some(r) if r["is_error"].as_bool() == Some(true) => {
                let text = r["result"].as_str().unwrap_or(r["subtype"].as_str().unwrap_or("unknown error"));
                if looks_like_auth_error(text) {
                    bail!("{text}\n\n{LOGIN_HINT}");
                }
                bail!("Claude Code: {text}");
            }
            Some(_) => Ok(suggestions),
            None if !status.success() => {
                let detail = stderr.trim();
                if looks_like_auth_error(detail) {
                    bail!("{detail}\n\n{LOGIN_HINT}");
                }
                bail!("Claude Code exited with {status}: {detail}");
            }
            None => Ok(suggestions),
        }
    }
}

fn looks_like_auth_error(text: &str) -> bool {
    let t = text.to_lowercase();
    ["/login", "not logged in", "invalid api key", "authentication", "oauth", "log in"]
        .iter()
        .any(|k| t.contains(k))
}
