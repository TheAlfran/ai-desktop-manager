//! Minimal async Claude Messages API client over raw HTTP (there is no official Rust SDK).

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

const API_URL: &str = "https://api.anthropic.com/v1/messages";
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
const MAX_ATTEMPTS: u32 = 3;

pub struct Claude {
    http: reqwest::Client,
    api_key: String,
    model: String,
}

impl Claude {
    /// Reads `ANTHROPIC_API_KEY` and an optional `CLAUDE_MODEL` override.
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .ok_or_else(|| anyhow!("ANTHROPIC_API_KEY is not set. Set it and restart the app."))?;
        let model = std::env::var("CLAUDE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(600))
            .build()?;
        Ok(Self { http, api_key, model })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Server-side refusal fallbacks are only accepted on some models.
    fn supports_fallbacks(&self) -> bool {
        ["claude-opus-5-5", "claude-opus-5", "claude-fable-5-1", "claude-fable-5-2", "claude-sonnet-5-5"]
            .contains(&self.model.as_str())
    }

    /// One Messages API call. Retries 408/429/5xx and connection errors.
    pub async fn send(&self, system: &str, tools: &Value, messages: &[Value]) -> Result<Value> {
        let mut body = json!({
            "model": self.model,
            "max_tokens": 16000,
            "system": system,
            "tools": tools,
            "messages": messages,
            "output_config": { "effort": "medium" },
            // Auto-caching: caches tools + system + history up to the last block.
            "cache_control": { "type": "ephemeral" },
        });
        if self.supports_fallbacks() {
            body["fallbacks"] = json!("default");
        }

        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut req = self
                .http
                .post(API_URL)
                .header("x-api-key", &self.api_key)
                .header("anthropic-version", API_VERSION)
                .json(&body);
            if self.supports_fallbacks() {
                req = req.header("anthropic-beta", FALLBACK_BETA);
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) if attempt < MAX_ATTEMPTS && (e.is_connect() || e.is_timeout()) => {
                    tokio::time::sleep(backoff(attempt, None)).await;
                    continue;
                }
                Err(e) => return Err(e).context("request to the Claude API failed"),
            };

            let status = resp.status();
            let should_retry_header = resp
                .headers()
                .get("x-should-retry")
                .and_then(|v| v.to_str().ok())
                .map(|v| v == "true");
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let value: Value = resp.json().await.context("invalid JSON from the Claude API")?;

            if status.is_success() {
                return Ok(value);
            }

            let code = status.as_u16();
            let retryable = should_retry_header.unwrap_or(code == 408 || code == 429 || code >= 500);
            if retryable && attempt < MAX_ATTEMPTS {
                tokio::time::sleep(backoff(attempt, retry_after)).await;
                continue;
            }
            let msg = value["error"]["message"].as_str().unwrap_or("unknown error");
            bail!("Claude API error {code}: {msg}");
        }
    }
}

fn backoff(attempt: u32, retry_after: Option<u64>) -> Duration {
    Duration::from_secs(retry_after.unwrap_or(1 << attempt).min(30))
}
