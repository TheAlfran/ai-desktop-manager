//! Thread-safe handle the Tokio side uses to update the Slint UI.

use crate::{AppWindow, ChatMessage};
use slint::{ComponentHandle, Model, VecModel, Weak};
use std::time::Duration;

/// Append a message. Must be called on the UI thread.
pub fn push_now(ui: &AppWindow, role: &str, text: &str) {
    if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
        model.push(ChatMessage { role: role.into(), text: text.into() });
    }
    // Scroll after the ListView has had a chance to lay out the new row.
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(30), move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_scroll_to_bottom();
        }
    });
}

#[derive(Clone)]
pub struct Ui(pub Weak<AppWindow>);

impl Ui {
    fn with(&self, f: impl FnOnce(AppWindow) + Send + 'static) {
        // Fails only once the window is gone, which is fine to ignore.
        let _ = self.0.upgrade_in_event_loop(f);
    }

    pub fn push(&self, role: &'static str, text: impl Into<String>) {
        let text = text.into();
        self.with(move |ui| push_now(&ui, role, &text));
    }

    pub fn set_busy(&self, busy: bool) {
        self.with(move |ui| ui.set_busy(busy));
    }

    pub fn set_status(&self, status: impl Into<String>) {
        let status = status.into();
        self.with(move |ui| ui.set_status(status.into()));
    }

    pub fn set_host(&self, host: String) {
        self.with(move |ui| ui.set_host_text(host.into()));
    }

    pub fn set_stats(&self, cpu: f32, mem_pct: f32, cpu_text: String, mem_text: String) {
        self.with(move |ui| {
            ui.set_cpu_usage(cpu);
            ui.set_mem_usage(mem_pct);
            ui.set_cpu_text(cpu_text.into());
            ui.set_mem_text(mem_text.into());
        });
    }

    /// `kind`: "plan" | "plan-none" (Claude Code) or "none" | "key" | "profile" (API)
    pub fn set_auth(&self, kind: &'static str, text: String) {
        self.with(move |ui| {
            ui.set_auth_kind(kind.into());
            ui.set_auth_text(text.into());
        });
    }

    pub fn set_signing_in(&self, on: bool) {
        self.with(move |ui| ui.set_signing_in(on));
    }

    pub fn show_confirm(&self, text: String) {
        self.with(move |ui| {
            ui.set_confirm_text(text.into());
            ui.set_confirm_visible(true);
        });
    }

    pub fn hide_confirm(&self) {
        self.with(|ui| ui.set_confirm_visible(false));
    }
}
