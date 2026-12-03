// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod auth;
mod bridge;
mod claude;
mod claude_code;
mod locate;
mod tools;
mod ui_bridge;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use tokio::sync::mpsc;

slint::include_modules!();

/// Events flowing from the Slint UI thread into the Tokio runtime.
pub enum UiEvent {
    UserMessage(String),
    Confirm(bool),
    Reset,
    SignIn,
    SignOut,
}

/// Load `.env` files before any threads start. Real environment variables win,
/// then the `.env` next to the executable (installed app), then the one in the
/// current folder (`cargo run` from the project).
fn load_env_files() {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(".env")));
    let cwd = std::env::current_dir().ok().map(|d| d.join(".env"));
    for path in [exe_dir, cwd].into_iter().flatten() {
        let _ = dotenvy::from_path(&path); // missing file is fine; never overrides
    }
}

fn main() -> anyhow::Result<()> {
    // Started by Claude Code as an MCP server: no window, just stdio.
    if std::env::args().any(|a| a == "--mcp-bridge") {
        return bridge::run_mcp_server();
    }

    load_env_files();
    let ui = AppWindow::new()?;
    ui.set_messages(ModelRc::from(Rc::new(VecModel::<ChatMessage>::default())));

    // Slint owns the main thread (its event loop must run there);
    // Tokio runs on a background thread and talks back via `upgrade_in_event_loop`.
    let (tx, rx) = mpsc::unbounded_channel::<UiEvent>();
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to start Tokio runtime");
        rt.block_on(agent::run(rx, weak));
    });

    let send = {
        let tx = tx.clone();
        let weak = ui.as_weak();
        move |text: SharedString| {
            let text = text.trim().to_string();
            if text.is_empty() {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui_bridge::push_now(&ui, "user", &text);
                ui.set_busy(true);
            }
            let _ = tx.send(UiEvent::UserMessage(text));
        }
    };
    ui.on_send(send.clone());
    ui.on_quick_action(send);

    ui.on_confirm({
        let tx = tx.clone();
        move |ok| {
            let _ = tx.send(UiEvent::Confirm(ok));
        }
    });

    ui.on_clear_chat({
        let tx = tx.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
                    model.set_vec(Vec::new());
                }
            }
            let _ = tx.send(UiEvent::Reset);
        }
    });

    ui.on_sign_in({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::SignIn);
        }
    });
    ui.on_sign_out({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::SignOut);
        }
    });

    ui.run()?;
    Ok(())
}
