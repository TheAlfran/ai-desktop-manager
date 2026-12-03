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

## Run

```powershell
$env:ANTHROPIC_API_KEY = "sk-ant-..."
cargo run --release
```

Optional: `$env:CLAUDE_MODEL = "claude-sonnet-5-5"` to use a different model (default `claude-opus-5-5`).

## Extending

Add a tool in `tools.rs`: one entry in `definitions()` and one arm in `execute()`.
Call `confirm(ctx, "...")` before anything that changes the machine.
