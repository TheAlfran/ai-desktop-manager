# AI Desktop Manager

A native desktop assistant built with **Rust + Tokio + Slint** that uses Claude to inspect and tidy your machine.

- Tray mode (`src/tray.rs`): closing the window keeps the app running in the notification area;
  click the icon to open it, right-click › Quit to exit. "Start with Windows" starts it in the
  tray (`--tray`). If the tray icon can't be added, closing the window quits as before.
- Shortcut overlay (`src/overlay.rs`): a frosted-glass panel (Windows 11 acrylic) at the bottom
  of the screen, over any app, with your first 10 shortcuts numbered 1–9, 0. Opened with a
  two-key shortcut set on the Settings page (default Alt + Q, saved in
  `%LOCALAPPDATA%\AI Desktop Manager\settings.json`); press a number to open, Esc to close.
- Live CPU / memory gauges in the sidebar (Tokio interval task + `sysinfo`)
- Chat with Claude, which can call local tools:
  - `get_known_folders`, `get_system_info`, `list_processes`, `list_directory` (read-only)
  - `create_folder`, `move_path`, `open_path` — each one pops an **Approve / Deny** dialog first
  - `move_to_recycle_bin` — delete only to the Recycle Bin, never permanently
- Safety rules enforced in code (`src/safety.rs`): every change needs approval, moves refuse to
  overwrite, system/app folders are protected, opening never runs programs, and deleting is
  refused wherever Windows would delete permanently (no Recycle Bin, too big for it, or turned off).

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
- `src/tools.rs` – tool schemas (`strict: true`) and their implementations.

## Prerequisites (Windows)

1. Rust: `winget install Rustlang.Rustup` (then open a new terminal)
2. MSVC linker: Visual Studio Build Tools with the **Desktop development with C++** workload
3. The Claude Code CLI, signed in (see below). No API key is needed

## Chat

The chat runs the unmodified Claude Code CLI (`claude -p`) signed in with your
own Claude Pro/Max plan, so usage counts against your plan's limits instead of
API billing. The app has no login of its own: it detects the CLI and uses
whatever account it's signed in with. The sidebar's **Account** box shows the
plan it found (e.g. "Using your Claude Pro plan via Claude Code").

1. `winget install Anthropic.ClaudeCode`
2. Sign the CLI in once: run `claude auth login` in a terminal.

If the CLI is missing or signed out, the Account box says what to do. Click
**Check again** (or just send a message; the app re-checks) once it's fixed. To
sign out or switch accounts, use `claude auth logout` / `claude auth login`.
If `claude` isn't found, set `CLAUDE_PATH=` in `.env` to its full path.

How it's wired: each message runs `claude -p --output-format stream-json`
(resuming the same session) with Claude Code's built-in tools turned off
(`--tools ""`). The app's own tools are offered over MCP: Claude Code starts
`ai-desktop-manager.exe --mcp-bridge`, which forwards each tool call to the
running app over 127.0.0.1 with a random token, so the Approve/Deny dialog
still guards every change.

Each person runs chat on their own Claude account: anyone you give the app to
installs Claude Code and signs in with their own plan. Anthropic's terms don't
allow routing *other people's* requests through your plan, so never share your
own sign-in.

Optional settings (`CLAUDE_MODEL`, `CLAUDE_PATH`) go in a `.env` file: see
`.env.example`. They're read from real environment variables, then `.env` next to
the executable (the installed app), then `.env` in the current folder (`cargo run`).

## Run / install

```powershell
cargo run --release      # run from the project
.\install.ps1            # install to %LOCALAPPDATA%\Programs + Start Menu shortcut (copies .env too)
.\install.ps1 -Uninstall # remove it
```

## Extending

Add a tool in `tools.rs`: one entry in `definitions()`, then either
- a read-only tool: add its name to `READ_ONLY` and an arm in `execute()`, or
- a tool that changes something: a `Change` variant, checked in `plan_change()` (call the
  `safety::check_*` functions there), with its dialog text in `prompt()` and the work in `apply()`.

Any tool not in `READ_ONLY` always goes through the approval dialog.
