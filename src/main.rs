// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod claude;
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
}

fn main() -> anyhow::Result<()> {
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

    ui.run()?;
    Ok(())
}
