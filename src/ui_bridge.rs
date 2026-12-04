//! Thread-safe handle the Tokio side uses to update the Slint UI.

use crate::monitor::{ProcRow, Snapshot};
use crate::{AppWindow, ChatMessage, DiskInfo, MetricInfo, ProcInfo};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::rc::Rc;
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

    pub fn set_monitor(&self, s: Snapshot) {
        fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
            ModelRc::from(Rc::new(VecModel::from(items)))
        }
        self.with(move |ui| {
            ui.set_mon_metrics(model(
                s.metrics
                    .into_iter()
                    .map(|m| MetricInfo { label: m.label.into(), value: m.value, detail: m.detail.into(), sub: m.sub.into() })
                    .collect(),
            ));
            ui.set_mon_net_down(s.net_down.into());
            ui.set_mon_net_up(s.net_up.into());
            ui.set_mon_disks(model(
                s.disks.into_iter().map(|d| DiskInfo { name: d.name.into(), value: d.value, detail: d.detail.into() }).collect(),
            ));
            ui.set_mon_health(model(s.health.into_iter().map(SharedString::from).collect()));
            let procs = |v: Vec<ProcRow>| -> ModelRc<ProcInfo> {
                model(v.into_iter().map(|p| ProcInfo { name: p.name.into(), cpu: p.cpu.into(), mem: p.mem.into() }).collect())
            };
            ui.set_mon_top_cpu(procs(s.top_cpu));
            ui.set_mon_top_mem(procs(s.top_mem));
            ui.set_mon_startup(s.startup.into());
        });
    }

    /// `kind`: "plan" | "plan-none" (Claude Code CLI) or "none" | "key" (API)
    pub fn set_auth(&self, kind: &'static str, text: String) {
        self.with(move |ui| {
            ui.set_auth_kind(kind.into());
            ui.set_auth_text(text.into());
        });
    }

    pub fn set_action_pending(&self, on: bool) {
        self.with(move |ui| ui.set_action_pending(on));
    }

    /// Updates the "Is it safe?" answer in the dialog; `asking` disables the button while waiting.
    pub fn set_confirm_asking(&self, asking: bool, note: String) {
        self.with(move |ui| {
            ui.set_confirm_asking(asking);
            ui.set_confirm_note(note.into());
        });
    }

    pub fn show_confirm(&self, text: String) {
        self.with(move |ui| {
            ui.set_confirm_note("".into());
            ui.set_confirm_asking(false);
            ui.set_confirm_text(text.into());
            ui.set_confirm_visible(true);
        });
    }

    pub fn hide_confirm(&self) {
        self.with(|ui| ui.set_confirm_visible(false));
    }
}
