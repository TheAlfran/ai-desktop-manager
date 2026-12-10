// Hide the console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod autostart;
mod bridge;
mod cleaner;
mod claude_code;
mod custom_rules;
mod downloads;
mod frame;
mod history;
mod locate;
mod monitor;
mod overlay;
mod running;
mod safety;
mod settings;
mod shortcuts;
mod single_instance;
mod skills;
mod tools;
mod tray;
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
    // "Is it safe?" in the approval dialog asks Claude through the CLI.
    ui.set_confirm_can_ask(true);
    let model = std::env::var("CLAUDE_MODEL").ok().map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
    ui.set_backend_text("Claude Code with your Claude plan".into());
    ui.set_model_text(model.unwrap_or_else(|| "Claude Code default".to_string()).into());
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

/// Re-reads the saved shortcuts into the Shortcuts page, each placed in its grid cell.
fn refresh_shortcuts(ui: &AppWindow) {
    let items = shortcuts::list();
    let cells = shortcuts::layout(&items, shortcuts::GRID_COLS);
    let rows = cells.iter().map(|(_, r)| r + 1).max().unwrap_or(0);
    let list: Vec<ShortcutInfo> = items
        .into_iter()
        .zip(cells)
        .map(|(s, (col, row))| {
            let is_running = running::is_running(&s.id);
            // Commands always get the page's built-in terminal icon, not the program's own
            // (wt.exe, wsl.exe…: the same few programs run many different commands).
            let icon = if s.args.is_empty() {
                shortcuts::cached_icon(&s.target).and_then(|p| slint::Image::load_from_path(&p).ok())
            } else {
                None
            };
            ShortcutInfo {
                id: s.id.into(),
                name: s.name.into(),
                kind: shortcuts::kind_of(&s.target, &s.args).into(),
                target: s.target.into(),
                args: s.args.into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                col: col as i32,
                row: row as i32,
                running: is_running,
            }
        })
        .collect();
    ui.set_shortcut_rows(rows as i32);
    ui.set_shortcuts(ModelRc::from(Rc::new(VecModel::from(list))));
}

/// Updates just the tiles' "running" flags in place (replacing the model would interrupt a drag).
fn apply_running(ui: &AppWindow) {
    let model = ui.get_shortcuts();
    for i in 0..model.row_count() {
        if let Some(mut row) = model.row_data(i) {
            let now = running::is_running(&row.id);
            if row.running != now {
                row.running = now;
                model.set_row_data(i, row);
            }
        }
    }
}

/// Extracts any app icons that aren't cached yet on a plain thread (it starts PowerShell),
/// then redraws the page with them.
fn load_shortcut_icons(weak: &slint::Weak<AppWindow>) {
    let weak = weak.clone();
    let targets: Vec<String> =
        shortcuts::list().into_iter().filter(|s| s.args.is_empty()).map(|s| s.target).collect();
    std::thread::spawn(move || {
        if shortcuts::ensure_icons(&targets) {
            let _ = weak.upgrade_in_event_loop(|ui| refresh_shortcuts(&ui));
        }
    });
}

/// Runs a shortcut change, shows any error in the status bar, then refreshes the list.
fn shortcut_change(weak: &slint::Weak<AppWindow>, result: anyhow::Result<()>) {
    if let Some(ui) = weak.upgrade() {
        if let Err(e) = result {
            ui.set_status(format!("Couldn't save the shortcut: {e:#}").into());
        }
        refresh_shortcuts(&ui);
    }
    load_shortcut_icons(weak);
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

/// Rows shown on one page of the History page.
const HIST_PAGE_SIZE: usize = 50;

thread_local! {
    /// Everything the last History scan found: (downloads, installed apps). UI thread only.
    static HIST_ROWS: std::cell::RefCell<(Vec<HistoryItem>, Vec<HistoryItem>)> = Default::default();
}

/// True when every word of the search appears somewhere in the row (case-insensitive).
fn hist_matches(it: &HistoryItem, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let status = match it.status.as_str() {
        "moved" => "moved",
        "recycled" => "recycle bin recycled",
        "deleted" => "deleted gone",
        _ => "",
    };
    let hay = format!(
        "{} {} {} {} {} {} {} {status}",
        it.name, it.kind, it.detail, it.date, it.source, it.path, it.location
    )
    .to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Filters the loaded History rows by the search box and shows one page of the open tab.
fn apply_hist_view(ui: &AppWindow) {
    let query = ui.get_hist_query().to_lowercase();
    let words: Vec<String> = query.split_whitespace().map(String::from).collect();
    // Status chips on the Downloads tab: "all" | "here" | "moved" | "recycled" | "deleted".
    let status = ui.get_hist_status();
    let status_ok = |it: &HistoryItem| match status.as_str() {
        "all" | "" => true,
        "here" => it.status.is_empty(),
        s => it.status == s,
    };
    HIST_ROWS.with(|h| {
        let h = h.borrow();
        let downloads: Vec<&HistoryItem> =
            h.0.iter().filter(|it| status_ok(it) && hist_matches(it, &words)).collect();
        let apps: Vec<&HistoryItem> = h.1.iter().filter(|it| hist_matches(it, &words)).collect();
        ui.set_hist_downloads_count(downloads.len() as i32);
        ui.set_hist_apps_count(apps.len() as i32);

        let rows = if ui.get_hist_tab() == "apps" { &apps } else { &downloads };
        let pages = rows.len().div_ceil(HIST_PAGE_SIZE).max(1);
        let page = (ui.get_hist_page().max(0) as usize).min(pages - 1);
        ui.set_hist_page(page as i32);
        ui.set_hist_pages(pages as i32);
        ui.set_hist_matches(rows.len() as i32);
        let shown: Vec<HistoryItem> =
            rows.iter().skip(page * HIST_PAGE_SIZE).take(HIST_PAGE_SIZE).map(|it| (*it).clone()).collect();
        ui.set_hist_rows(ModelRc::from(Rc::new(VecModel::from(shown))));
    });
}

fn main() -> anyhow::Result<()> {
    // Started by Claude Code as an MCP server: no window, just stdio.
    if std::env::args().any(|a| a == "--mcp-bridge") {
        return bridge::run_mcp_server();
    }

    // Started with admin rights by the overlay's "Clean" button: clean the Windows temp folders.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == cleaner::ADMIN_ARG) {
        std::process::exit(cleaner::run_admin_clean(args.get(i + 1).map(std::path::PathBuf::from)));
    }

    // Already open? Show that window instead of starting a second copy.
    let instance = match single_instance::claim() {
        single_instance::Start::First(listener) => listener,
        single_instance::Start::AlreadyRunning => return Ok(()),
    };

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
    refresh_shortcuts(&ui);
    load_shortcut_icons(&ui.as_weak());

    instance.listen({
        let weak = ui.as_weak();
        move || {
            let _ = weak.upgrade_in_event_loop(|ui| show_window(&ui));
        }
    });

    ui.on_open_shortcut({
        let weak = ui.as_weak();
        move |target, args| {
            let item = shortcuts::list()
                .into_iter()
                .find(|s| s.target == target.as_str() && s.args == args.as_str())
                .unwrap_or_else(|| shortcuts::Shortcut {
                    id: String::new(),
                    name: target.to_string(),
                    target: target.to_string(),
                    args: args.to_string(),
                    pos: None,
                });
            let weak = weak.clone();
            // Off the UI thread: it looks through other apps' and File Explorer's windows.
            std::thread::spawn(move || {
                let msg = running::open(&item);
                let _ = weak.upgrade_in_event_loop(move |ui| ui.set_status(msg.into()));
            });
        }
    });
    ui.on_quit_shortcut({
        let weak = ui.as_weak();
        move |id, force| {
            let Some(item) = shortcuts::list().into_iter().find(|s| s.id == id.as_str()) else { return };
            let weak = weak.clone();
            // Off the UI thread: it talks to File Explorer and other apps' windows.
            std::thread::spawn(move || {
                let msg = running::quit(&item, force);
                let _ = weak.upgrade_in_event_loop(move |ui| ui.set_status(msg.into()));
            });
        }
    });
    running::start({
        let weak = ui.as_weak();
        move || {
            let _ = weak.upgrade_in_event_loop(|ui| apply_running(&ui));
        }
    });
    ui.on_save_shortcut({
        let weak = ui.as_weak();
        move |id, name, target, args| shortcut_change(&weak, shortcuts::upsert(&id, &name, &target, &args))
    });
    ui.on_delete_shortcut({
        let weak = ui.as_weak();
        move |id| shortcut_change(&weak, shortcuts::delete(&id))
    });
    ui.on_move_shortcut({
        let weak = ui.as_weak();
        move |id, col, row| {
            let result = shortcuts::move_to(&id, col.max(0) as u32, row.max(0) as u32, shortcuts::GRID_COLS);
            shortcut_change(&weak, result)
        }
    });
    ui.on_pick_shortcut_folder({
        let weak = ui.as_weak();
        move || {
            if let (Some(path), Some(ui)) = (shortcuts::pick_folder(), weak.upgrade()) {
                ui.set_shortcut_edit_target(path.into());
            }
        }
    });
    ui.on_pick_shortcut_file({
        let weak = ui.as_weak();
        move || {
            if let (Some(path), Some(ui)) = (shortcuts::pick_file(), weak.upgrade()) {
                ui.set_shortcut_edit_target(path.into());
            }
        }
    });

    ui.on_toggle_rule({
        let weak = ui.as_weak();
        move |id, on| rule_change(&weak, custom_rules::set_enabled(&id, on))
    });

    ui.set_autostart(autostart::is_enabled());
    ui.set_autostart_dev(autostart::is_dev_build());
    ui.on_set_autostart({
        let weak = ui.as_weak();
        move |on| {
            let Some(ui) = weak.upgrade() else { return };
            match autostart::set(on) {
                Ok(()) => ui.set_status(
                    if on { "AI Desktop Manager will start in the tray when you sign in to Windows." } else { "AI Desktop Manager won't start at sign-in." }.into(),
                ),
                Err(e) => ui.set_status(format!("Couldn't change Start with Windows: {e:#}").into()),
            }
            // Show what's really set, not what was clicked.
            ui.set_autostart(autostart::is_enabled());
        }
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

    // History page: scan on a plain thread (file and registry reads block), then hand rows to the UI.
    let history_busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    ui.on_history_refresh({
        let weak = ui.as_weak();
        move || {
            use std::sync::atomic::Ordering;
            if history_busy.swap(true, Ordering::SeqCst) {
                return; // a scan is already running
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_hist_loading(true);
            }
            let weak = weak.clone();
            let busy = history_busy.clone();
            std::thread::spawn(move || {
                let downloads = history::downloads();
                let apps = history::apps();
                busy.store(false, Ordering::SeqCst);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let to_items = |rows: Vec<history::Entry>| -> Vec<HistoryItem> {
                        rows.into_iter()
                            .map(|e| HistoryItem {
                                name: e.name.into(),
                                kind: e.kind.into(),
                                detail: e.detail.into(),
                                date: e.date.into(),
                                path: e.path.into(),
                                status: e.status.into(),
                                source: e.source.into(),
                                location: e.location.into(),
                            })
                            .collect()
                    };
                    ui.set_hist_total(downloads.len() as i32); // sidebar badge: all downloads, unfiltered
                    HIST_ROWS.with(|h| *h.borrow_mut() = (to_items(downloads), to_items(apps)));
                    apply_hist_view(&ui);
                    ui.set_hist_loading(false);
                });
            });
        }
    });
    // Fill the History badge (download count) without waiting for that page to be opened.
    ui.invoke_history_refresh();

    // Search, tab and page changes only re-filter the rows already loaded: no disk reads.
    ui.on_hist_view_changed({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                apply_hist_view(&ui);
            }
        }
    });
    ui.on_history_show(|path| history::show_in_folder(&path));

    ui.on_open_install_guide(|| {
        let _ = open::that_detached("https://docs.claude.com/en/docs/claude-code/setup");
    });

    ui.on_recheck({
        let tx = tx.clone();
        move || {
            let _ = tx.send(UiEvent::Recheck);
        }
    });

    // No title bar: the app draws its own window buttons and drag areas (see frame.rs).
    ui.on_win_drag({
        let weak = ui.as_weak();
        move || {
            frame::start_drag();
            // Windows now moves the window and keeps the mouse-up to itself, so the UI would think
            // the button is still held on the drag area, and send every later click there
            // (nothing else could be clicked). Tell it the button is up, once this press is handled.
            let weak = weak.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    use slint::platform::{PointerEventButton, WindowEvent};
                    let window = ui.window();
                    let _ = window.dispatch_event_with_result(WindowEvent::PointerReleased {
                        position: slint::LogicalPosition::new(-1.0, -1.0),
                        button: PointerEventButton::Left,
                    });
                    let _ = window.dispatch_event_with_result(WindowEvent::PointerExited);
                }
            });
        }
    });
    ui.on_win_minimize(frame::minimize);
    ui.on_win_toggle_maximize(frame::toggle_maximize);
    ui.on_win_close(frame::close);
    // The real window only exists once the event loop is running, so set it up just after
    // start-up: take the title bar off and colour the window border to match.
    slint::Timer::single_shot(std::time::Duration::from_millis(30), || set_up_frame(200));

    // Shortcut overlay: a glass panel over any app, opened with the two keys set in Settings.
    let overlay_win = OverlayWindow::new()?;

    // Tray mode: an icon in the notification area; closing the window hides it there.
    // Its hidden window also receives the overlay's shortcut.
    let tray_ok = tray::install({
        let weak = ui.as_weak();
        let overlay_weak = overlay_win.as_weak();
        move |action| match action {
            tray::Action::Overlay => {
                if let (Some(ui), Some(ov)) = (weak.upgrade(), overlay_weak.upgrade()) {
                    if ui.get_overlay_enabled() {
                        overlay::toggle(&ui, &ov);
                    }
                }
            }
            tray::Action::Open => {
                if let Some(ui) = weak.upgrade() {
                    show_window(&ui);
                }
            }
            tray::Action::Quit => {
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.hide();
                }
                tray::remove();
                let _ = slint::quit_event_loop();
            }
        }
    });
    if !tray_ok {
        eprintln!("could not add the tray icon: closing the window will quit the app");
    }
    let prefs = Rc::new(std::cell::RefCell::new(settings::load()));
    apply_overlay_settings(&ui, &prefs.borrow());
    overlay::set_position(&prefs.borrow().overlay_position, &overlay_win);
    wire_overlay(&ui, &overlay_win, &prefs);
    // Keep the overlay's CPU / memory / GPU meters current while they show.
    let overlay_stats = slint::Timer::default();
    overlay_stats.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), {
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move || {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                if ov.get_page() == 1 && ov.window().is_visible() {
                    overlay::refresh_stats(&ui, &ov);
                }
            }
        }
    });
    overlay_win.on_clean_temp({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move || {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                overlay::clean_temp(&ui, &ov);
            }
        }
    });
    ui.on_clean_temp({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move || {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                overlay::clean_temp(&ui, &ov);
            }
        }
    });
    ui.on_clean_refresh({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move || {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                overlay::refresh_clean(&ui, &ov, None);
            }
        }
    });
    overlay_win.on_page_changed({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move |page| {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                overlay::page_changed(&ui, &ov, page);
            }
        }
    });

    ui.window().on_close_requested(|| {
        if tray::is_active() {
            tray::hint_once();
        } else {
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });
    // Maximise / restore icon on the button follows the window (also after Win+Up, snapping,
    // double-clicking the drag area...).
    let max_timer = slint::Timer::default();
    max_timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(250), {
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let m = frame::is_maximized();
                if ui.get_win_maximized() != m {
                    ui.set_win_maximized(m);
                }
            }
        }
    });

    // Started by Windows at sign-in ("Start with Windows"): stay in the tray until clicked.
    let start_in_tray = tray_ok && std::env::args().any(|a| a == autostart::TRAY_ARG);
    if !start_in_tray {
        ui.show()?;
    }
    // Keeps running while the window is hidden in the tray; only Quit (or closing the window
    // when there's no tray icon) ends it.
    slint::run_event_loop_until_quit()?;
    tray::remove();
    Ok(())
}

/// Shows the overlay settings on the Settings page and registers (or drops) its shortcut.
fn apply_overlay_settings(ui: &AppWindow, s: &settings::Settings) {
    let label = s.overlay_hotkey.label();
    ui.set_overlay_enabled(s.overlay_enabled);
    ui.set_overlay_hotkey(label.clone().into());
    ui.set_overlay_hotkey_mod(s.overlay_hotkey.modifier_label().into());
    ui.set_overlay_hotkey_key(s.overlay_hotkey.key_label().into());
    ui.set_overlay_position(s.overlay_position.clone().into());
    if !s.overlay_enabled {
        tray::clear_hotkey();
        ui.set_overlay_error("".into());
        return;
    }
    let ok = s.overlay_hotkey.vk().is_some_and(|vk| tray::set_hotkey(s.overlay_hotkey.modifier, vk));
    ui.set_overlay_error(if ok { String::new() } else { format!("Another app already uses {label}. Pick other keys.") }.into());
}

/// The Settings page's overlay controls, and the overlay's own buttons and keys.
fn wire_overlay(ui: &AppWindow, overlay_win: &OverlayWindow, prefs: &Rc<std::cell::RefCell<settings::Settings>>) {
    ui.on_set_overlay_enabled({
        let (weak, ov, prefs) = (ui.as_weak(), overlay_win.as_weak(), prefs.clone());
        move |on| {
            let Some(ui) = weak.upgrade() else { return };
            prefs.borrow_mut().overlay_enabled = on;
            if let Err(e) = settings::save(&prefs.borrow()) {
                ui.set_status(format!("Couldn't save the setting: {e:#}").into());
            }
            apply_overlay_settings(&ui, &prefs.borrow());
            if !on {
                if let Some(ov) = ov.upgrade() {
                    overlay::hide(&ov);
                }
            }
        }
    });
    // While the keys are being recorded, the old shortcut is let go, or pressing it again would
    // open the overlay instead of reaching the recorder.
    ui.on_overlay_recording({
        let (weak, prefs) = (ui.as_weak(), prefs.clone());
        move |on| {
            let Some(ui) = weak.upgrade() else { return };
            if on {
                tray::clear_hotkey();
                ui.set_overlay_error("".into());
            } else {
                apply_overlay_settings(&ui, &prefs.borrow());
            }
        }
    });
    ui.on_set_overlay_hotkey({
        let (weak, prefs) = (ui.as_weak(), prefs.clone());
        move |ctrl, alt, shift, win, text| {
            let Some(ui) = weak.upgrade() else { return };
            let hotkey = match settings::hotkey_from_press(ctrl, alt, shift, win, &text) {
                Ok(h) => h,
                Err(msg) => {
                    apply_overlay_settings(&ui, &prefs.borrow());
                    ui.set_overlay_error(msg.into());
                    return;
                }
            };
            let free = hotkey.vk().is_some_and(|vk| tray::set_hotkey(hotkey.modifier, vk));
            if !free {
                apply_overlay_settings(&ui, &prefs.borrow());
                ui.set_overlay_error(format!("Another app already uses {}. Pick other keys.", hotkey.label()).into());
                return;
            }
            prefs.borrow_mut().overlay_hotkey = hotkey.clone();
            if let Err(e) = settings::save(&prefs.borrow()) {
                ui.set_status(format!("Couldn't save the setting: {e:#}").into());
            }
            apply_overlay_settings(&ui, &prefs.borrow());
            ui.set_status(format!("Press {} in any app to open your shortcuts.", hotkey.label()).into());
        }
    });
    ui.on_set_overlay_position({
        let (weak, ov, prefs) = (ui.as_weak(), overlay_win.as_weak(), prefs.clone());
        move |position| {
            let Some(ui) = weak.upgrade() else { return };
            prefs.borrow_mut().overlay_position = position.to_string();
            if let Err(e) = settings::save(&prefs.borrow()) {
                ui.set_status(format!("Couldn't save the setting: {e:#}").into());
            }
            ui.set_overlay_position(position.clone());
            if let Some(ov) = ov.upgrade() {
                overlay::set_position(&position, &ov);
            }
        }
    });
    ui.on_preview_overlay({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move || {
            if let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) {
                overlay::toggle(&ui, &ov);
            }
        }
    });

    overlay_win.on_open({
        let (weak, ov) = (ui.as_weak(), overlay_win.as_weak());
        move |index| {
            let (Some(ui), Some(ov)) = (weak.upgrade(), ov.upgrade()) else { return };
            if index < 0 || index as usize >= ov.get_items().row_count() {
                return; // a number with no shortcut behind it
            }
            // The overlay stays up: only its shortcut closes it.
            if let Some((target, args)) = overlay::target(&ui, index as usize) {
                ui.invoke_open_shortcut(target, args);
            }
        }
    });
    overlay_win.on_open_app({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_page("shortcuts".into());
                show_window(&ui);
            }
        }
    });
}

/// Brings the main window back (from the tray, minimised, or behind other windows).
fn show_window(ui: &AppWindow) {
    let _ = ui.show();
    ui.window().set_minimized(false);
    single_instance::bring_to_front();
    // If the window was made anew while it was hidden, take its title bar off again.
    slint::Timer::single_shot(std::time::Duration::ZERO, || set_up_frame(200));
}

/// Takes the Windows title bar off the main window and colours its border. The window can take
/// a moment to appear (slower in debug builds), so keep looking until it does instead of trying
/// once: a missed try leaves the Windows title bar on.
fn set_up_frame(tries_left: u32) {
    if single_instance::own_windows().is_empty() {
        if tries_left > 0 {
            slint::Timer::single_shot(std::time::Duration::from_millis(30), move || set_up_frame(tries_left - 1));
        }
        return;
    }
    single_instance::style_title_bar();
    frame::install();
}
