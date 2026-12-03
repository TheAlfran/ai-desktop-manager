# AI Desktop Manager

A native desktop assistant built with **Rust + Tokio + Slint** that uses Claude to inspect and tidy your machine.

- Live CPU / memory gauges in the sidebar (Tokio interval task + `sysinfo`)
- Chat with Claude, which can call local tools:
  - `get_known_folders`, `get_system_info`, `list_processes`, `list_directory` (read-only)
  - `create_folder`, `move_path`, `open_path` — each one pops an **Approve / Deny** dialog first
- No delete tool on purpose; moves refuse to overwrite.

## Architecture

```
 main thread (Slint event loop)          background thread (Tokio runtime)
 ┌──────────────────────────┐  UiEvent   ┌───────────────────────────────────┐
 │ AppWindow (ui/app.slint) │ ─────────▶ │ agent::run  (event router)        │
 │  send / confirm / clear  │  mpsc      │   ├─ agent_worker: Claude loop    │
 │                          │ ◀───────── │   │    └─ tools::execute          │
 └──────────────────────────┘ upgrade_in │   └─ stats_loop (every 2 s)       │
                              _event_loop└───────────────────────────────────┘
```

- `src/main.rs` – builds the window, starts Tokio on a thread, wires callbacks.
- `src/ui_bridge.rs` – `Ui` handle: thread-safe UI updates via `Weak::upgrade_in_event_loop`.
- `src/agent.rs` – conversation state, tool-use loop, approval routing (`oneshot` channels), stats.
- `src/claude.rs` – Messages API over `reqwest` (retries, prompt caching, refusal fallbacks).
- `src/tools.rs` – tool schemas (`strict: true`) and their implementations.

## Prerequisites (Windows)

1. Rust: `winget install Rustlang.Rustup` (then open a new terminal)
2. MSVC linker: Visual Studio Build Tools with the **Desktop development with C++** workload
3. An Anthropic API key

## Chat backends

### Your Claude plan (default) — personal use only

The chat runs the unmodified Claude Code CLI (`claude -p`) signed in with your
own Claude Pro/Max plan, so usage counts against your plan's limits instead of
API billing.

1. `winget install Anthropic.ClaudeCode`
2. Click **Sign in with Claude** in the sidebar (or run `claude auth login`).

How it's wired: each message runs `claude -p --output-format stream-json`
(resuming the same session) with Claude Code's built-in tools turned off
(`--tools ""`). The app's own tools are offered over MCP: Claude Code starts
`ai-desktop-manager.exe --mcp-bridge`, which forwards each tool call to the
running app over 127.0.0.1 with a random token, so the Approve/Deny dialog
still guards every change.

Anthropic's terms don't allow routing *other people's* requests through your
plan. If you share this app, switch those builds to the API backend.

### Claude API — `CHAT_BACKEND=api` in `.env`

Billed per use to an Anthropic API account (console.anthropic.com). Two ways to
connect:

**Sign in with Anthropic (no key to manage).** Install the Anthropic CLI
(`winget install Anthropic.Ant`), open the app and click **Sign in with
Anthropic** in the sidebar. `ant auth login` opens your browser; afterwards the
app gets short-lived tokens from `ant auth print-credentials --access-token`.
**Sign out** runs `ant auth logout`. If `ant` isn't found, set `ANT_PATH=` in
`.env` to the full path of `ant.exe`.

**API key.** Copy `.env.example` to `.env` and paste your key after
`ANTHROPIC_API_KEY=`. `.env` is git-ignored, so it is never committed or pushed.

The app uses the first of: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, then the
`ant` sign-in. Settings are read from real environment variables, then `.env`
next to the executable (the installed app), then `.env` in the current folder
(`cargo run`). Optional `CLAUDE_MODEL=` picks another model (default
`claude-opus-5-5`).

## Run / install

```powershell
cargo run --release      # run from the project
.\install.ps1            # install to %LOCALAPPDATA%\Programs + Start Menu shortcut (copies .env too)
.\install.ps1 -Uninstall # remove it
```

## Extending

Add a tool in `tools.rs`: one entry in `definitions()` and one arm in `execute()`.
Call `confirm(ctx, "...")` before anything that changes the machine.
