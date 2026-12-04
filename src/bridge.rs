//! Lets Claude Code use this app's desktop tools.
//!
//! ```text
//! claude -p ──stdio/MCP──▶ ai-desktop-manager --mcp-bridge ──TCP (127.0.0.1 + token)──▶ running app
//!                                                                         └─ tools::execute (with the approval dialog)
//! ```
//!
//! The `--mcp-bridge` process is a thin MCP server: it lists the tools and forwards
//! each call to the running app, which owns the UI and therefore the Approve/Deny dialog.

use crate::tools::{self, ToolCtx};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

pub const ADDR_ENV: &str = "ADM_BRIDGE_ADDR";
pub const TOKEN_ENV: &str = "ADM_BRIDGE_TOKEN";
pub const SERVER_NAME: &str = "desktop";

pub struct Bridge {
    pub addr: String,
    pub token: String,
}

fn random_token() -> String {
    // RandomState is seeded from the OS RNG; two of them give 128 random bits.
    let part = |salt: u64| {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(salt ^ std::process::id() as u64);
        h.finish()
    };
    format!("{:016x}{:016x}", part(1), part(2))
}

// ---------------------------------------------------------------------------
// App side: accept tool calls from bridge processes.
// ---------------------------------------------------------------------------

pub async fn start(ctx: Arc<ToolCtx>) -> Result<Bridge> {
    let listener = TcpListener::bind("127.0.0.1:0").await.context("starting tool bridge")?;
    let addr = listener.local_addr()?.to_string();
    let token = random_token();
    // One tool at a time, so two approval dialogs can never race.
    let lock = Arc::new(Mutex::new(()));

    let expected = token.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (ctx, lock, expected) = (ctx.clone(), lock.clone(), expected.clone());
            tokio::spawn(async move {
                let _ = serve_call(stream, &ctx, &lock, &expected).await;
            });
        }
    });
    Ok(Bridge { addr, token })
}

async fn serve_call(stream: TcpStream, ctx: &ToolCtx, lock: &Mutex<()>, expected: &str) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await?;
    let req: Value = serde_json::from_str(&line)?;
    if req["token"].as_str() != Some(expected) {
        bail!("bad bridge token");
    }
    let name = req["name"].as_str().unwrap_or_default().to_string();
    let input = req["input"].clone();

    let _guard = lock.lock().await;
    tools::announce(ctx, &name, &input);
    let reply = match tools::execute(&name, &input, ctx).await {
        Ok(text) => json!({ "ok": true, "text": text }),
        Err(e) => json!({ "ok": false, "text": format!("Error: {e:#}") }),
    };
    // The status keeps showing this step until the next one starts (tools finish in milliseconds,
    // so resetting it to "Thinking" here would hide every step).
    write.write_all(format!("{reply}\n").as_bytes()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// `--mcp-bridge` process: a minimal MCP server over stdio.
// ---------------------------------------------------------------------------

pub fn run_mcp_server() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(mcp_loop())
}

async fn mcp_loop() -> Result<()> {
    let addr = std::env::var(ADDR_ENV).map_err(|_| anyhow!("{ADDR_ENV} not set"))?;
    let token = std::env::var(TOKEN_ENV).map_err(|_| anyhow!("{TOKEN_ENV} not set"))?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();

    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}')) else { continue };
        let Some(id) = msg.get("id").cloned() else { continue }; // notifications need no reply
        let result = match msg["method"].as_str().unwrap_or_default() {
            "initialize" => Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "ai-desktop-manager", "version": env!("CARGO_PKG_VERSION") },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": mcp_tool_list() })),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default();
                let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
                let (ok, text) = match forward(&addr, &token, name, &args).await {
                    Ok(pair) => pair,
                    Err(e) => (false, format!("The desktop app is not reachable: {e:#}")),
                };
                Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": !ok }))
            }
            other => Err(json!({ "code": -32601, "message": format!("Method not found: {other}") })),
        };
        let reply = match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
        };
        stdout.write_all(format!("{reply}\n").as_bytes()).await?;
        stdout.flush().await?;
    }
    Ok(())
}

fn mcp_tool_list() -> Vec<Value> {
    tools::definitions()
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|t| json!({ "name": t["name"], "description": t["description"], "inputSchema": t["input_schema"] }))
        .collect()
}

async fn forward(addr: &str, token: &str, name: &str, args: &Value) -> Result<(bool, String)> {
    let stream = TcpStream::connect(addr).await?;
    let (read, mut write) = stream.into_split();
    let req = json!({ "token": token, "name": name, "input": args });
    write.write_all(format!("{req}\n").as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await?;
    let reply: Value = serde_json::from_str(&line).context("bad reply from app")?;
    Ok((reply["ok"].as_bool().unwrap_or(false), reply["text"].as_str().unwrap_or_default().to_string()))
}
