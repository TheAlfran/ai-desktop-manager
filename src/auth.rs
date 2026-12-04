//! Credentials for the optional Claude API backend (`CHAT_BACKEND=api`).
//!
//! The default backend needs none of this: it detects the Claude Code CLI and
//! uses whatever plan that CLI is signed in with (see `claude_code.rs`).
//!
//! Order (first match wins):
//!   1. `ANTHROPIC_API_KEY`    – an API key (env var or `.env`)
//!   2. `ANTHROPIC_AUTH_TOKEN` – an OAuth access token someone already minted
//!
//! Usage is billed to the Anthropic API account (console.anthropic.com).

use anyhow::{bail, Result};

pub const OAUTH_BETA: &str = "oauth-2025-04-20";

pub enum Auth {
    ApiKey(String),
    Token(String),
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

impl Auth {
    /// Picks the first available credential, or explains what's missing.
    pub fn resolve() -> Result<Auth> {
        if let Some(key) = env_nonempty("ANTHROPIC_API_KEY") {
            return Ok(Auth::ApiKey(key));
        }
        if let Some(token) = env_nonempty("ANTHROPIC_AUTH_TOKEN") {
            return Ok(Auth::Token(token));
        }
        bail!("No API credentials. Put ANTHROPIC_API_KEY in .env, or remove CHAT_BACKEND=api to use the Claude Code CLI.")
    }

    /// Short label for the sidebar.
    pub fn describe(&self) -> &'static str {
        match self {
            Auth::ApiKey(_) => "Using API key from .env / environment",
            Auth::Token(_) => "Using ANTHROPIC_AUTH_TOKEN",
        }
    }

    pub fn is_oauth(&self) -> bool {
        matches!(self, Auth::Token(_))
    }

    /// Adds the auth header to a request.
    pub fn apply(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self {
            Auth::ApiKey(key) => req.header("x-api-key", key),
            Auth::Token(token) => req.bearer_auth(token),
        }
    }
}
