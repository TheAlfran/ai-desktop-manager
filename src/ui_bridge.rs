//! Thread-safe handle the Tokio side uses to update the Slint UI.

use crate::monitor::{ProcRow, Snapshot};
use crate::{AppWindow, ChatMessage, DiskInfo, MetricInfo, ProcInfo};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::rc::Rc;
use std::time::Duration;

/// Sidebar account footer: a short title and one detail line from the auth summary.
/// "Using your Claude Pro plan via Claude Code\nme@x.com" → ("Claude Pro", "me@x.com").
fn account_lines(kind: &str, text: &str) -> (String, String) {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    let second = lines.next().unwrap_or("").trim();
    match kind {
        "plan" => {
            let plan = first
                .strip_prefix("Using your ")
                .and_then(|s| s.split(" plan").next())
                .unwrap_or("Claude")
                .to_string();
            (plan, if second.is_empty() { "via Claude Code".into() } else { second.into() })
        }
        "key" => ("Claude API".into(), first.into()),
        "plan-none" => ("Not signed in".into(), "Claude Code isn't ready".into()),
        _ => ("No API key".into(), "AI assistant is off".into()),
    }
}

/// Two letters for the avatar: from the email's name part, else the PC name.
fn initials(detail: &str, host: &str) -> String {
    let src = if detail.contains('@') { detail.split('@').next().unwrap_or("") } else { host };
    let letters: String = src.chars().filter(|c| c.is_alphanumeric()).take(2).collect();
    if letters.is_empty() { "PC".into() } else { letters.to_uppercase() }
}

/// Append a message. Must be called on the UI thread.
pub fn push_now(ui: &AppWindow, role: &str, text: &str) {
    if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
        let blocks = if role == "assistant" {
            ModelRc::from(Rc::new(VecModel::from(reply_blocks(text))))
        } else {
            ModelRc::default()
        };
        model.push(ChatMessage { role: role.into(), text: text.into(), blocks, ..Default::default() });
    }
    // Scroll after the ListView has had a chance to lay out the new row.
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(30), move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_scroll_to_bottom();
        }
    });
}

fn close_actions_now(ui: &AppWindow) {
    if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
        for i in 0..model.row_count() {
            if let Some(mut m) = model.row_data(i) {
                if m.role == "action" && !m.done {
                    m.done = true;
                    model.set_row_data(i, m);
                }
            }
        }
    }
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

    /// Re-reads shortcuts.json into the Shortcuts page (and fetches any new app icons).
    pub fn refresh_shortcuts(&self) {
        self.with(|ui| {
            crate::refresh_shortcuts(&ui);
            crate::load_shortcut_icons(&ui.as_weak());
        });
    }

    pub fn set_busy(&self, busy: bool) {
        self.with(move |ui| ui.set_busy(busy));
    }

    pub fn set_status(&self, status: impl Into<String>) {
        let status = status.into();
        self.with(move |ui| ui.set_status(status.into()));
    }

    pub fn set_host(&self, host: String) {
        self.with(move |ui| {
            // "NAME · Windows 11 Pro" → the sidebar shows the name and the OS on two lines.
            let (name, os) = host.split_once(" · ").unwrap_or((host.as_str(), ""));
            ui.set_host_name(name.into());
            ui.set_host_os(os.into());
            ui.set_host_text(host.into());
        });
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
                model(v.into_iter().map(|p| ProcInfo { name: p.name.into(), cpu: p.cpu.into(), mem: p.mem.into(), share: p.share }).collect())
            };
            ui.set_mon_top_cpu(procs(s.top_cpu));
            ui.set_mon_top_mem(procs(s.top_mem));
            ui.set_mon_startup(s.startup.into());
        });
    }

    /// `kind`: "plan" | "plan-none" (Claude Code CLI) or "none" | "key" (API)
    pub fn set_auth(&self, kind: &'static str, text: String) {
        let (title, detail) = account_lines(kind, &text);
        self.with(move |ui| {
            ui.set_account_initials(initials(&detail, &ui.get_host_name()).into());
            ui.set_account_title(title.into());
            ui.set_account_detail(detail.into());
            ui.set_auth_kind(kind.into());
            ui.set_auth_text(text.into());
            ui.set_auth_checked(true);
        });
    }

    pub fn set_action_pending(&self, on: bool) {
        self.with(move |ui| ui.set_action_pending(on));
    }

    /// Puts a card with a button and Cancel in the chat. `kind`: "delete" (Delete files…) or
    /// "change" (Continue…). Older cards are closed first, so only this one has live buttons.
    pub fn push_action(&self, kind: &'static str, text: String) {
        self.with(move |ui| {
            close_actions_now(&ui);
            push_now(&ui, "action", &text);
            if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
                let last = model.row_count() - 1;
                if let Some(mut m) = model.row_data(last) {
                    m.steps = kind.into();
                    model.set_row_data(last, m);
                }
            }
        });
    }

    /// Takes the buttons off every action card (it was answered, or the reply ended).
    pub fn close_actions(&self) {
        self.with(|ui| close_actions_now(&ui));
    }

    /// `asked`: "Is it safe?" was already answered in the chat, so the dialog doesn't offer it again.
    pub fn show_confirm(&self, text: String, asked: bool) {
        self.with(move |ui| {
            ui.set_confirm_asked(asked);
            ui.set_confirm_text(text.into());
            ui.set_confirm_visible(true);
        });
    }

    pub fn hide_confirm(&self) {
        self.with(|ui| ui.set_confirm_visible(false));
    }
}

// ---- Suggested follow-ups ---------------------------------------------------------

const SUGGESTION_TAG: &str = "[suggestions]";
const MAX_SUGGESTIONS: usize = 3;
const MAX_SUGGESTION_CHARS: usize = 40;

/// Splits the `[suggestions] a | b | c` line that replies end with off the reply text.
/// Returns the reply without that line, and the suggestions if there was one.
pub fn split_suggestions(text: &str) -> (String, Option<Vec<String>>) {
    let mut kept: Vec<&str> = Vec::new();
    let mut found: Option<Vec<String>> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.len() >= SUGGESTION_TAG.len() && t[..SUGGESTION_TAG.len()].eq_ignore_ascii_case(SUGGESTION_TAG) {
            let items: Vec<String> = t[SUGGESTION_TAG.len()..]
                .split('|')
                .map(|s| s.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '.' | '-' | '*')).trim())
                .filter(|s| !s.is_empty())
                .take(MAX_SUGGESTIONS)
                .map(|s| s.chars().take(MAX_SUGGESTION_CHARS).collect())
                .collect();
            if !items.is_empty() {
                found = Some(items);
            }
        } else {
            kept.push(line);
        }
    }
    (kept.join("\n").trim().to_string(), found)
}

/// Shown when a reply came without its own suggestions.
pub fn default_suggestions() -> Vec<String> {
    ["Check system health", "What's using my disk space?", "Is anything slowing my PC?"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Replaces the suggestion buttons. Must be called on the UI thread.
pub fn set_suggestions_now(ui: &AppWindow, items: Vec<String>) {
    ui.set_suggestions(ModelRc::from(Rc::new(VecModel::from(items.into_iter().map(SharedString::from).collect::<Vec<_>>()))));
}

impl Ui {
    pub fn set_suggestions(&self, items: Vec<String>) {
        self.with(move |ui| set_suggestions_now(&ui, items));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_suggestion_line_off() {
        let (body, s) = split_suggestions("Your disk is 80% full.\n\n[suggestions] Show biggest folders | Find duplicates | \"Tidy Downloads\".");
        assert_eq!(body, "Your disk is 80% full.");
        assert_eq!(s.unwrap(), vec!["Show biggest folders", "Find duplicates", "Tidy Downloads"]);
    }

    #[test]
    fn keeps_replies_without_one_and_caps_the_list() {
        let (body, s) = split_suggestions("Hello there.");
        assert_eq!((body.as_str(), s), ("Hello there.", None));
        let (_, s) = split_suggestions("x\n[Suggestions] a | b | c | d | e");
        assert_eq!(s.unwrap().len(), MAX_SUGGESTIONS);
        // A reply that is only the line leaves no text behind.
        let (body, s) = split_suggestions("[suggestions] a | b");
        assert!(body.is_empty() && s.is_some());
    }
}

// ---- The "how I worked it out" container of each reply ---------------------------------
//
// Every reply gets one `process` row, opened when the message is sent. Tool calls, skills and the
// assistant's in-between remarks are added to it as steps; the final answer is a normal row below.
// When the reply is done the row becomes a closed accordion ("Worked through 3 steps · 12s"), or
// disappears if there were no steps.

fn active_process(model: &VecModel<ChatMessage>) -> Option<usize> {
    (0..model.row_count()).rev().find(|&i| model.row_data(i).is_some_and(|r| r.role == "process" && !r.done))
}

/// Opens the container for the reply that's about to come. Must be called on the UI thread.
pub fn begin_process_now(ui: &AppWindow) {
    if let Some(model) = ui.get_messages().as_any().downcast_ref::<VecModel<ChatMessage>>() {
        model.push(ChatMessage { role: "process".into(), ..Default::default() });
    }
}

fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

impl Ui {
    /// Adds a step (a tool call, a skill, a remark) to the current reply's container.
    pub fn add_step(&self, step: impl Into<String>) {
        let step = step.into();
        self.with(move |ui| {
            let messages = ui.get_messages();
            let Some(model) = messages.as_any().downcast_ref::<VecModel<ChatMessage>>() else { return };
            let i = match active_process(model) {
                Some(i) => i,
                None => {
                    model.push(ChatMessage { role: "process".into(), ..Default::default() });
                    model.row_count() - 1
                }
            };
            let mut row = model.row_data(i).unwrap_or_default();
            let mut steps = row.steps.to_string();
            if !steps.is_empty() {
                steps.push('\n');
            }
            steps.push_str(&step);
            row.steps = steps.into();
            row.count += 1;
            model.set_row_data(i, row);
        });
    }

    /// Closes the current reply's container into a summary, or removes it if nothing happened.
    /// `stopped`: the user clicked Stop; the summary says so (and stays even with no steps).
    pub fn end_process(&self, took: Duration, stopped: bool) {
        self.with(move |ui| {
            let messages = ui.get_messages();
            let Some(model) = messages.as_any().downcast_ref::<VecModel<ChatMessage>>() else { return };
            let Some(i) = active_process(model) else { return };
            let mut row = model.row_data(i).unwrap_or_default();
            if row.count == 0 && !stopped {
                model.remove(i);
                return;
            }
            row.done = true;
            row.stopped = stopped;
            let steps = match row.count {
                0 => String::new(),
                1 => " after 1 step".to_string(),
                n => format!(" after {n} steps"),
            };
            row.text = if stopped {
                format!("Stopped{steps} · {}", duration_text(took))
            } else {
                format!(
                    "Worked through {} step{} · {}",
                    row.count,
                    if row.count == 1 { "" } else { "s" },
                    duration_text(took)
                )
            }
            .into();
            model.set_row_data(i, row);
        });
    }
}

impl Ui {
    /// A remark Claude makes on the way ("Scanning the home folder"): added as a step, and its first
    /// line becomes the live status until the next step.
    pub fn add_remark(&self, remark: String) {
        let first = remark.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
        let mut line: String = first.chars().take(70).collect();
        if first.chars().count() > 70 {
            line.push('…');
        }
        let line = line.trim_end_matches(['.', ':']).to_string();
        if !line.is_empty() {
            self.set_status(line);
        }
        self.add_step(remark);
    }
}

// ---- Formatted replies (bold, bullets, numbered lists) ----------------------------------
//
// Replies are Markdown. Slint's StyledText renders paragraphs, bullet and numbered lists, bold,
// italics, inline code and links, but not headings, code blocks, tables, quotes or rules, so those
// are turned into something it can show. Each paragraph or list becomes its own block, which the
// chat lays out with a gap between blocks.

/// Rewrites what StyledText can't render: headings become bold lines, fences and rules go,
/// quote markers are dropped, and table rows become plain text.
fn tidy_markdown(text: &str) -> String {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            continue; // code fence: keep the lines inside as ordinary text
        }
        if t.len() >= 3 && t.chars().all(|c| matches!(c, '-' | '*' | '_' | ' ')) && !t.contains(|c: char| c.is_alphanumeric()) && t.chars().filter(|c| !c.is_whitespace()).count() >= 3 && !t.starts_with("- ") {
            out.push(String::new()); // horizontal rule → just a gap
            continue;
        }
        if let Some(rest) = t.strip_prefix('#') {
            let title = rest.trim_start_matches('#').trim();
            if !title.is_empty() {
                out.push(format!("**{}**", title.trim_matches('*')));
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix('>') {
            out.push(rest.trim_start().to_string());
            continue;
        }
        if t.starts_with('|') && t.ends_with('|') {
            if t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                continue; // table divider row
            }
            out.push(t.trim_matches('|').split('|').map(str::trim).collect::<Vec<_>>().join(" · "));
            continue;
        }
        // Four spaces outside a list would be a code block, which StyledText can't show.
        let is_list = t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") || t.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if line.starts_with("    ") && !is_list {
            out.push(t.to_string());
            continue;
        }
        out.push(line.trim_end().to_string());
    }
    out.join("\n")
}

/// One laid-out piece of a reply: a paragraph, or one list item with its bullet or number.
struct Block {
    marker: String, // "" for a paragraph, "•" or "3." for a list item
    indent: i32,    // nesting level of a list item
    text: String,   // Markdown of the paragraph or the item's content
}

fn list_marker(line: &str) -> Option<(String, i32, String)> {
    let indent = (line.len() - line.trim_start().len()) as i32 / 2;
    let t = line.trim_start();
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(bullet) {
            return Some(("•".into(), indent, rest.trim().to_string()));
        }
    }
    let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
    if !digits.is_empty() && digits.len() <= 3 {
        let rest = &t[digits.len()..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{digits}."), indent, rest.trim().to_string()));
        }
    }
    None
}

fn split_blocks(text: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut open = false; // whether the last block can take more lines
    for line in tidy_markdown(text).lines() {
        if line.trim().is_empty() {
            open = false;
            continue;
        }
        if let Some((marker, indent, rest)) = list_marker(line) {
            blocks.push(Block { marker, indent, text: rest });
            open = true;
            continue;
        }
        match blocks.last_mut() {
            // A wrapped item line or the next line of a paragraph: keep it with its block.
            Some(last) if open => {
                last.text.push('\n');
                last.text.push_str(line.trim());
            }
            _ => {
                blocks.push(Block { marker: String::new(), indent: 0, text: line.trim().to_string() });
                open = true;
            }
        }
    }
    blocks
}

fn styled(markdown: &str) -> slint::StyledText {
    slint::StyledText::from_markdown(markdown).unwrap_or_else(|_| slint::StyledText::from_plain_text(markdown))
}

/// The reply as laid-out blocks: paragraphs 12px apart, list items 6px apart, each list item with
/// its bullet or number in its own column so wrapped lines line up with the text.
pub fn reply_blocks(text: &str) -> Vec<crate::ReplyBlock> {
    let blocks = split_blocks(text);
    let mut out = Vec::with_capacity(blocks.len());
    for (i, b) in blocks.iter().enumerate() {
        let top = match (i.checked_sub(1).map(|p| &blocks[p]), b.marker.is_empty()) {
            (None, _) => 0.0,
            (Some(prev), false) if !prev.marker.is_empty() => 6.0, // item after item
            (Some(_), false) => 8.0,                               // list after a paragraph
            (Some(_), true) => 14.0,                               // a new paragraph
        };
        out.push(crate::ReplyBlock { marker: b.marker.clone().into(), indent: b.indent, top, text: styled(&b.text) });
    }
    out
}

#[cfg(test)]
mod markdown_tests {
    use super::*;

    #[test]
    fn tidies_what_styled_text_cannot_show() {
        let t = tidy_markdown("## Health report\n```\ncode\n```\n---\n> quoted\n| a | b |\n|---|---|\n| 1 | 2 |\n- item");
        assert_eq!(t, "**Health report**\ncode\n\nquoted\na · b\n1 · 2\n- item");
    }

    #[test]
    fn splits_paragraphs_and_list_items() {
        let reply = "Here's your report:\n\n- **Fix:** Drive C is almost full\n  and wraps here\n- **OK:** CPU at 6%\n\nTop three things to do:\n1. Free up space\n2. Cut startup apps\n   - Steam\n\nI haven't changed anything.";
        let b = split_blocks(reply);
        let shape: Vec<(&str, i32)> = b.iter().map(|b| (b.marker.as_str(), b.indent)).collect();
        assert_eq!(shape, vec![("", 0), ("•", 0), ("•", 0), ("", 0), ("1.", 0), ("2.", 0), ("•", 1), ("", 0)]);
        assert_eq!(b[1].text, "**Fix:** Drive C is almost full\nand wraps here");
        for block in &b {
            assert!(slint::StyledText::from_markdown(&block.text).is_ok(), "{} should parse", block.text);
        }
    }
}
