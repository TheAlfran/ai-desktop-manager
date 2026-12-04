// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod auth;
mod bridge;
mod claude;
mod claude_code;
mod custom_rules;
mod locate;
mod monitor;
mod safety;
mod skills;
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
    /// The ■ button: stop the reply being worked on.
    Stop,
    /// "Is it safe?" in the approval dialog.
    AskSafe,
    /// Delete (true) / Cancel (false) buttons on the chat's delete card.
    Action(bool),
    /// "Check again": look for the Claude Code CLI and its sign-in once more.
    Recheck,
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

/// Fill the Tools and About pages: tool list from `tools::definitions()`,
/// plus version, backend and model.
fn set_static_info(ui: &AppWindow) {
    const APPROVAL: &str = "Asks the user for approval.";
    let tools: Vec<ToolInfo> = tools::definitions()
        .as_array()
        .map(|defs| {
            defs.iter()
                .map(|d| {
                    let name = d["name"].as_str().unwrap_or_default();
                    let desc = d["description"].as_str().unwrap_or_default();
                    ToolInfo {
                        name: name.into(),
                        description: desc.replace(APPROVAL, "").trim().into(),
                        needs_approval: tools::needs_approval(name),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    ui.set_tools(ModelRc::from(Rc::new(VecModel::from(tools))));
    let rules: Vec<SharedString> = safety::RULES.iter().map(|r| SharedString::from(*r)).collect();
    ui.set_rules(ModelRc::from(Rc::new(VecModel::from(rules))));

    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    // "Is it safe?" asks Claude through the CLI, so it's only offered on the plan backend.
    ui.set_confirm_can_ask(!agent::use_api_backend());
    let model = std::env::var("CLAUDE_MODEL").ok().map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
    if agent::use_api_backend() {
        ui.set_backend_text("Claude API (billed per use)".into());
        ui.set_model_text(model.unwrap_or_else(|| claude::DEFAULT_MODEL.to_string()).into());
    } else {
        ui.set_backend_text("Claude Code with your Claude plan".into());
        ui.set_model_text(model.unwrap_or_else(|| "Claude Code default".to_string()).into());
    }
}

/// Re-reads the user's rules into the Tools page.
fn refresh_rules(ui: &AppWindow) {
    let list: Vec<RuleInfo> = custom_rules::list()
        .into_iter()
        .map(|r| RuleInfo { id: r.id.into(), title: r.title.into(), text: r.text.into(), enabled: r.enabled })
        .collect();
    ui.set_user_rules(ModelRc::from(Rc::new(VecModel::from(list))));
}

/// Runs a rule change, shows any error in the status bar, then refreshes the list.
fn rule_change(weak: &slint::Weak<AppWindow>, result: anyhow::Result<()>) {
    if let Some(ui) = weak.upgrade() {
        if let Err(e) = result {
            ui.set_status(format!("Couldn't save the rule: {e:#}").into());
        }
        refresh_rules(&ui);
    }
}

/// Re-reads the skills folder into the Tools page.
fn refresh_skills(ui: &AppWindow) {
    let list: Vec<SkillInfo> = skills::list()
        .into_iter()
        .map(|s| SkillInfo {
            id: s.id.into(),
            name: s.name.into(),
            description: s.description.into(),
            changes: s.changes.into(),
            tools: s.tools.join(", ").into(),
            enabled: s.enabled,
        })
        .collect();
    ui.set_skills(ModelRc::from(Rc::new(VecModel::from(list))));
}

fn main() -> anyhow::Result<()> {
    // Started by Claude Code as an MCP server: no window, just stdio.
    if std::env::args().any(|a| a == "--mcp-bridge") {
        return bridge::run_mcp_server();
    }

    load_env_files();
    // Slint's GPU renderer keeps ~100 MB of driver memory around; this UI is plain text and
    // bars, so draw on the CPU instead (~30 MB). Set SLINT_BACKEND=winit (in .env) to go back.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }
    let ui = AppWindow::new()?;
    ui.set_messages(ModelRc::from(Rc::new(VecModel::<ChatMessage>::default())));
    set_static_info(&ui);
    if let Err(e) = skills::seed() {
        eprintln!("could not set up the skills folder: {e:#}");
    }
    if let Ok(dir) = skills::dir() {
        ui.set_skills_folder(dir.display().to_string().into());
    }
    refresh_skills(&ui);
    refresh_rules(&ui);

    ui.on_toggle_rule({
        let weak = ui.as_weak();
        move |id, on| rule_change(&weak, custom_rules::set_enabled(&id, on))
    });
    ui.on_save_rule({
        let weak = ui.as_weak();
        move |id, title, text| rule_change(&weak, custom_rules::upsert(&id, &title, &text))
    });
    ui.on_delete_rule({
        let weak = ui.as_weak();
        move |id| rule_change(&weak, custom_rules::delete(&id))
    });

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
                if !ui.get_ai_ready() {
                    return; // the AI assistant is off (no Claude CLI); the chat is disabled
                }
                ui_bridge::set_suggestions_now(&ui, Vec::new()); // the old suggestions no longer apply
                ui_bridge::push_now(&ui, "user", &text);
                ui_bridge::begin_process_now(&ui); // shows "working on it" until the reply is in
                ui.set_busy(true);
            }
            let _ = tx.send(UiEvent::UserMessage(text));
        }
    };
    ui.on_send(send.clone());

    // Used by the Run buttons on the Skills tab and the sidebar's quick actions.
    ui.on_run_skill({
        let weak = ui.as_weak();
        move |id| {
            let Some(ui) = weak.upgrade() else { return };
            match skills::list().into_iter().find(|s| s.id == id.as_str()) {
                None => ui.set_status(
                    format!("The \"{id}\" skill isn't in the skills folder. Click Reload on the Skills tab to restore it.").into(),
                ),
                Some(skill) if !skill.enabled => ui.set_status(
                    format!("The {} skill is turned off. Turn it on in Tools > Skills to use this button.", skill.name).into(),
                ),
                Some(skill) => {
                    ui.set_page("chat".into());
                    send(format!("Use the \"{}\" skill.", skill.name).into());
                }
            }
        }
    });
    ui.on_toggle_skill({
        let weak = ui.as_weak();
        move |id, on| {
            if let Err(e) = skills::set_enabled(&id, on) {
                eprintln!("could not save skill setting: {e:#}");
            }
            if let Some(ui) = weak.upgrade() {
                refresh_skills(&ui);
            }
        }
    });
    ui.on_reload_skills({
        let weak = ui.as_weak();
        move || {
            let _ = skills::seed();
            if let Some(ui) = weak.upgrade() {
                refresh_skills(&ui);
            }
        }
    });
    ui.on_open_skills_folder(|| {
        if let Ok(dir) = skills::dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = open::that_detached(dir);
        }
    });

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
                ui_bridge::set_suggestions_now(&ui, Vec::new());
            }
            let _ = tx.send(UiEvent::Reset);
        }
    });

    ui.on_stop({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::Stop);
        }
    });

    ui.on_ask_safe({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::AskSafe);
        }
    });

    ui.on_action({
        let tx = tx.clone();
        move |go| {
            let _ = tx.send(UiEvent::Action(go));
        }
    });

    // The monitor only does its heavier readings while its page is open.
    ui.on_monitor_visible(monitor::set_active);

    ui.on_open_install_guide(|| {
        let _ = open::that_detached("https://docs.claude.com/en/docs/claude-code/setup");
    });

    ui.on_recheck({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::Recheck);
        }
    });

    ui.run()?;
    Ok(())
}
