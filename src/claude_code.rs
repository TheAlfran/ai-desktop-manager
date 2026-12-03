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

pub const LOGIN_HINT: &str = "Sign Claude Code in to your Claude Pro account: open a terminal, run \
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

/// One-line sign-in summary for the sidebar, plus whether it's usable.
pub async fn auth_summary() -> (bool, String) {
    let out = base_command(&claude_exe()).args(["auth", "status"]).stdin(Stdio::null()).output().await;
    let out = match out {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (false, "Claude Code is not installed (winget install Anthropic.ClaudeCode)".into())
        }
        Err(e) => return (false, format!("Could not run Claude Code: {e}")),
    };
    let status: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if status["loggedIn"].as_bool() == Some(true) {
        let who = status["email"].as_str().or(status["account"]["email"].as_str()).unwrap_or("");
        let plan = status["subscriptionType"].as_str().unwrap_or("Claude plan");
        (true, format!("Using your {plan} via Claude Code {who}").trim().to_string())
    } else {
        (false, "Claude Code is not signed in. Run `claude auth login` in a terminal.".into())
    }
}

/// Opens `claude auth login --claudeai` in its own console window (it may ask
/// you to paste a code) and waits for it to close.
pub async fn login() -> Result<()> {
    let exe = claude_exe();
    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(["auth", "login", "--claudeai"])
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN");
    #[cfg(windows)]
    cmd.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE: visible window for the login prompts
    let status = cmd.status().await.map_err(|e| anyhow!("could not start `claude auth login`: {e}"))?;
    if !status.success() {
        bail!("`claude auth login` did not finish ({status})");
    }
    Ok(())
}

pub async fn logout() -> Result<()> {
    let out = base_command(&claude_exe()).args(["auth", "logout"]).stdin(Stdio::null()).output().await?;
    if !out.status.success() {
        bail!("`claude auth logout` failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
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
        let mcp_config = workdir.join("mcp-config.json");
        std::fs::write(&mcp_config, serde_json::to_vec_pretty(&config)?)?;

        let model = std::env::var("CLAUDE_MODEL").ok().map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        Ok(Self { exe: claude_exe(), workdir, mcp_config, model, session: None })
    }

    pub fn reset(&mut self) {
        self.session = None;
    }

    /// Sends one user message and streams Claude's replies into the chat.
    pub async fn ask(&mut self, prompt: &str, system: &str, ui: &Ui) -> Result<()> {
        let result = self.run(prompt, system, ui).await;
        if result.is_err() {
            // Don't keep resuming a session that just failed.
            self.session = None;
        }
        result
    }

    async fn run(&mut self, prompt: &str, system: &str, ui: &Ui) -> Result<()> {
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
                    for block in msg["message"]["content"].as_array().into_iter().flatten() {
                        if block["type"] == "text" {
                            let text = block["text"].as_str().unwrap_or_default().trim();
                            if !text.is_empty() {
                                ui.push("assistant", text);
                            }
                        }
                    }
                }
                "result" => final_result = Some(msg),
                _ => {}
            }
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
            Some(_) => Ok(()),
            None if !status.success() => {
                let detail = stderr.trim();
                if looks_like_auth_error(detail) {
                    bail!("{detail}\n\n{LOGIN_HINT}");
                }
                bail!("Claude Code exited with {status}: {detail}");
            }
            None => Ok(()),
        }
    }
}

fn looks_like_auth_error(text: &str) -> bool {
    let t = text.to_lowercase();
    ["/login", "not logged in", "invalid api key", "authentication", "oauth", "log in"]
        .iter()
        .any(|k| t.contains(k))
}
