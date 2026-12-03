//! Credentials for the Claude API.
//!
//! Order (first match wins):
//!   1. `ANTHROPIC_API_KEY`   – an API key (env var or `.env`)
//!   2. `ANTHROPIC_AUTH_TOKEN` – an OAuth access token someone already minted
//!   3. the Anthropic CLI profile – `ant auth login` signs in through the browser;
//!      we ask `ant auth print-credentials --access-token` for a short-lived token
//!      (it refreshes the token itself when needed).
//!
//! Usage is billed to the Anthropic API account (console.anthropic.com) either way.

use anyhow::{anyhow, bail, Result};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Mutex;

pub const OAUTH_BETA: &str = "oauth-2025-04-20";
const TOKEN_TTL: Duration = Duration::from_secs(5 * 60);
pub const ANT_MISSING: &str = "The Anthropic CLI (ant) was not found. Install it from \
     https://github.com/anthropics/anthropic-cli/releases and make sure ant.exe is on your PATH \
     (or set ANT_PATH in .env to its full path).";

pub enum Auth {
    ApiKey(String),
    Token(String),
    Profile(Mutex<Option<(String, Instant)>>),
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

impl Auth {
    /// Picks the first available credential, or explains what's missing.
    pub async fn resolve() -> Result<Auth> {
        if let Some(key) = env_nonempty("ANTHROPIC_API_KEY") {
            return Ok(Auth::ApiKey(key));
        }
        if let Some(token) = env_nonempty("ANTHROPIC_AUTH_TOKEN") {
            return Ok(Auth::Token(token));
        }
        match access_token().await {
            Ok(token) => Ok(Auth::Profile(Mutex::new(Some((token, Instant::now()))))),
            Err(e) => bail!("Not signed in. Click \"Sign in\" (or put ANTHROPIC_API_KEY in .env).\n{e:#}"),
        }
    }

    /// Short label for the sidebar.
    pub fn describe(&self) -> &'static str {
        match self {
            Auth::ApiKey(_) => "Using API key from .env / environment",
            Auth::Token(_) => "Using ANTHROPIC_AUTH_TOKEN",
            Auth::Profile(_) => "Signed in with your Anthropic account",
        }
    }

    pub fn is_profile(&self) -> bool {
        matches!(self, Auth::Profile(_))
    }

    pub fn is_oauth(&self) -> bool {
        !matches!(self, Auth::ApiKey(_))
    }

    /// Adds the auth header to a request.
    pub async fn apply(&self, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder> {
        Ok(match self {
            Auth::ApiKey(key) => req.header("x-api-key", key),
            Auth::Token(token) => req.bearer_auth(token),
            Auth::Profile(cache) => {
                let mut slot = cache.lock().await;
                let fresh = slot.as_ref().filter(|(_, at)| at.elapsed() < TOKEN_TTL).map(|(t, _)| t.clone());
                let token = match fresh {
                    Some(t) => t,
                    None => {
                        let t = access_token().await?;
                        *slot = Some((t.clone(), Instant::now()));
                        t
                    }
                };
                req.bearer_auth(token)
            }
        })
    }

    /// Forget a cached token (after a 401) so the next request fetches a new one.
    pub async fn invalidate(&self) {
        if let Auth::Profile(cache) = self {
            *cache.lock().await = None;
        }
    }
}

fn ant(args: &[&str]) -> Command {
    let mut cmd = Command::new(crate::locate::find_exe("ANT_PATH", "Anthropic.Ant", "ant"));
    cmd.args(args)
        // A key or token in our environment would shadow the CLI's own profile.
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    cmd
}

async fn run_ant(args: &[&str]) -> Result<String> {
    let out = ant(args).output().await.map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow!(ANT_MISSING),
        _ => anyhow!("could not run ant: {e}"),
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("ant {}: {}", args.join(" "), err.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A current access token for the active `ant` profile.
pub async fn access_token() -> Result<String> {
    let token = run_ant(&["auth", "print-credentials", "--access-token"]).await?;
    if token.is_empty() || token.starts_with('{') {
        bail!("ant returned no access token; run \"Sign in\" again");
    }
    Ok(token)
}

/// Opens the browser sign-in and waits for it to finish.
pub async fn login() -> Result<()> {
    run_ant(&["auth", "login"]).await.map(|_| ())
}

pub async fn logout() -> Result<()> {
    run_ant(&["auth", "logout"]).await.map(|_| ())
}
