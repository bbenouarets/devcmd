//! Commands tool: every devcmd subcommand, read from clap's command tree, with
//! its help; ⏎ opens its form (form.rs) and runs it as a Run entry. Covers
//! every CLI feature, also those without a view of their own.

use clap::CommandFactory;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::form::{self, Form};
use super::*;
use crate::tui::theme::{self as th, ACCENT, MAUVE, OVERLAY, PEACH, TEXT};
use crate::tui::ui;

/// Not offered: the TUI itself, protocol helpers, clap's help.
const EXCLUDED: &[&str] = &["tui", "mcp", "credential", "help"];

#[derive(Debug, Clone)]
pub struct Entry {
    /// `["db", "copy"]`.
    pub path: Vec<String>,
    pub about: String,
}

impl Entry {
    pub fn name(&self) -> String {
        self.path.join(" ")
    }
}

#[derive(Default)]
pub struct CommandsState {
    pub pane: Pane,
    pub all: Vec<Entry>,
    /// Indices into `all` that match the filter.
    pub shown: Vec<usize>,
    pub filter: String,
    pub filtering: bool,
}

/// Every runnable subcommand: leaves, and commands whose subcommand is optional.
pub fn entries() -> Vec<Entry> {
    fn walk(c: &clap::Command, path: &mut Vec<String>, out: &mut Vec<Entry>) {
        for s in c.get_subcommands() {
            let name = s.get_name().to_string();
            if s.is_hide_set() || EXCLUDED.contains(&name.as_str()) {
                continue;
            }
            path.push(name);
            let subs = s
                .get_subcommands()
                .filter(|x| !x.is_hide_set() && x.get_name() != "help")
                .count();
            if subs == 0 || !s.is_subcommand_required_set() {
                let about = s.get_about().map(|a| a.to_string()).unwrap_or_default();
                out.push(Entry {
                    path: path.clone(),
                    about: about.lines().next().unwrap_or("").to_string(),
                });
            }
            walk(s, path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(&crate::Cli::command(), &mut Vec::new(), &mut out);
    out
}

/// Entries whose name or description contain every word of `filter`; a
/// trailing space (`db `) means a command family: names that start with it.
pub fn matching(all: &[Entry], filter: &str) -> Vec<usize> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    let family = filter
        .ends_with(' ')
        .then(|| filter.trim_start().to_lowercase());
    let mut hits: Vec<(bool, usize)> = all
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let hay = format!("{} {}", e.name(), e.about).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
                && family
                    .as_ref()
                    .is_none_or(|f| e.name().starts_with(f.as_str()))
        })
        // Names that start with the filter first.
        .map(|(i, e)| (!e.name().starts_with(filter.trim()), i))
        .collect();
    hits.sort();
    hits.into_iter().map(|(_, i)| i).collect()
}

impl App {
    fn commands_refilter(&mut self) {
        if self.commands.all.is_empty() {
            self.commands.all = entries();
        }
        self.commands.shown = matching(&self.commands.all, &self.commands.filter);
        self.commands.pane.set_len(self.commands.shown.len());
        self.commands.pane.select(0);
        commands_detail(self, true);
    }

    /// Opens the Commands tool filtered to `filter`; a single match opens its form.
    pub(super) fn open_commands(&mut self, filter: &str) {
        self.commands.filter = filter.to_string();
        self.set_tab(Tab::Commands);
        self.commands_refilter();
        if self.commands.shown.len() == 1 {
            commands_form(self);
        }
    }

    fn selected_command(&self) -> Option<&Entry> {
        self.commands
            .shown
            .get(self.commands.pane.selected())
            .and_then(|i| self.commands.all.get(*i))
    }
}

fn commands_form(app: &mut App) {
    let Some(e) = app.selected_command() else {
        return;
    };
    let path: Vec<&str> = e.path.iter().map(String::as_str).collect();
    let f = Form::new(&path);
    app.open_form(f);
}

pub fn open(app: &mut App) {
    app.commands_refilter();
}

pub fn detail(app: &mut App, _force: bool) {
    commands_detail(app, false);
}

fn commands_detail(app: &mut App, force: bool) {
    let Some(e) = app.selected_command().cloned() else {
        app.detail = Detail {
            title: "Command".into(),
            height: app.detail.height,
            lines: vec![Line::styled("No command matches the filter.", th::subtle())],
            ..Default::default()
        };
        return;
    };
    let key = format!("cmd:{}", e.name());
    if app.detail.key == key && !force {
        return;
    }
    let path: Vec<&str> = e.path.iter().map(String::as_str).collect();
    let mut lines = Vec::new();
    if let Some(mut c) = form::command(&path) {
        let about = c
            .get_long_about()
            .or(c.get_about())
            .map(|a| a.to_string())
            .unwrap_or_default();
        for l in about.lines() {
            lines.push(Line::styled(l.to_string(), th::text()));
        }
        lines.push(Line::raw(""));
        let usage = crate::util::strip_ansi(&c.render_usage().to_string());
        lines.push(Line::styled(
            usage.replace("Usage: ", "usage  devcmd ").replace(
                &format!("devcmd {}", c.get_name()),
                &format!("devcmd {}", e.name()),
            ),
            th::bold(ACCENT),
        ));
        lines.push(Line::raw(""));
        if let Some(f) = Form::new(&path) {
            for fld in &f.fields {
                let kind = match &fld.kind {
                    form::Kind::Flag => "switch".to_string(),
                    form::Kind::Device => "device".to_string(),
                    form::Kind::Choice(v) => v
                        .iter()
                        .filter(|x| !x.is_empty())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("|"),
                    form::Kind::Text => {
                        if fld.multi {
                            "values".into()
                        } else {
                            "value".into()
                        }
                    }
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<26}", fld.label),
                        th::bold(if fld.required { PEACH } else { TEXT }),
                    ),
                    Span::styled(format!("{kind:<12} "), Style::new().fg(MAUVE)),
                    Span::styled(fld.help.clone(), th::subtle()),
                ]));
            }
            if f.terminal {
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    "Interactive: runs in the terminal (the TUI waits).",
                    Style::new().fg(OVERLAY),
                ));
            }
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "⏎ fill in the arguments and run it",
            th::subtle(),
        ));
    }
    app.detail = Detail {
        key,
        title: format!("devcmd {}", e.name()),
        lines,
        height: app.detail.height,
        ..Default::default()
    };
}

/// Typing the filter after `f`.
pub fn capture(app: &mut App, key: KeyEvent) -> bool {
    if !app.commands.filtering {
        return false;
    }
    match key.code {
        KeyCode::Esc => {
            app.commands.filtering = false;
            app.commands.filter.clear();
        }
        KeyCode::Enter | KeyCode::Down => app.commands.filtering = false,
        KeyCode::Backspace => {
            app.commands.filter.pop();
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.commands.filter.push(c)
        }
        _ => return false,
    }
    app.commands_refilter();
    true
}

pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Enter | KeyCode::Char('r') => commands_form(app),
        KeyCode::Char('f') => {
            app.commands.filtering = true;
            app.commands.filter.clear();
            app.commands_refilter();
        }
        KeyCode::Esc if !app.commands.filter.is_empty() => {
            app.commands.filter.clear();
            app.commands_refilter();
        }
        _ => {}
    }
}

pub fn hints(_app: &App) -> Vec<Hint> {
    vec![
        hint("⏎", "fill in + run", KeyCode::Enter),
        hint("f", "filter", KeyCode::Char('f')),
        hint("esc", "clear filter", KeyCode::Esc),
    ]
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 40);
    let focused = app.focus == Focus::List;
    let w = app
        .commands
        .shown
        .iter()
        .filter_map(|i| app.commands.all.get(*i))
        .map(|e| e.name().chars().count())
        .max()
        .unwrap_or(10)
        .min(26);
    let items: Vec<ListItem> = app
        .commands
        .shown
        .iter()
        .filter_map(|i| app.commands.all.get(*i))
        .map(|e| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<w$} ", e.name()), th::bold(TEXT)),
                Span::styled(e.about.clone(), th::subtle()),
            ]))
        })
        .collect();
    let extra = if app.commands.filtering || !app.commands.filter.is_empty() {
        format!(
            "/{}{}",
            app.commands.filter,
            if app.commands.filtering { "▏" } else { "" }
        )
    } else {
        format!("{} commands", app.commands.all.len())
    };
    let block = ui::pane_block(
        ui::title_line("devcmd commands", Some(extra), focused),
        focused,
    );
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Commands),
        list_area,
        block,
        items,
        focused,
        "No command matches – esc clears the filter",
    );
    ui::draw_detail(f, app, detail_area);
}

/// Launcher shortcuts: the Commands tool filtered to one command family.
pub fn open_db(app: &mut App) {
    app.open_commands("db ");
}
pub fn open_image(app: &mut App) {
    app.open_commands("image ");
}
pub fn open_expose(app: &mut App) {
    app.open_commands("expose");
}
pub fn open_devcontainer(app: &mut App) {
    app.open_commands("devcontainer ");
}
pub fn open_bench(app: &mut App) {
    app.open_commands("bench");
}
pub fn open_release(app: &mut App) {
    app.open_commands("release");
}
pub fn open_profile(app: &mut App) {
    app.open_commands("profile");
}
pub fn open_schedule(app: &mut App) {
    app.open_commands("schedule ");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_tree() {
        let all = entries();
        let names: Vec<String> = all.iter().map(Entry::name).collect();
        for want in [
            "t3 move",
            "t3 doctor",
            "t3 proxy",
            "t3 proxy trust",
            "db copy",
            "mirror restore",
            "cache",
            "cache host",
            "update",
            "dotfiles add",
            "expose",
            "wake",
        ] {
            assert!(names.iter().any(|n| n == want), "{want} missing: {names:?}");
        }
        // Groups that need a subcommand, hidden and excluded ones are not offered.
        for no in [
            "t3",
            "db",
            "mirror",
            "tui",
            "mcp",
            "credential",
            "app",
            "t3 archive-when-idle",
            "cache goprog",
        ] {
            assert!(!names.iter().any(|n| n == no), "{no} offered");
        }
        // Every offered command has a form.
        for e in &all {
            let p: Vec<&str> = e.path.iter().map(String::as_str).collect();
            assert!(Form::new(&p).is_some(), "{}", e.name());
        }
        let db: Vec<String> = matching(&all, "db ")
            .into_iter()
            .map(|i| all[i].name())
            .collect();
        assert_eq!(db, vec!["db dump", "db restore", "db copy"]);
        assert_eq!(all[matching(&all, "expose")[0]].name(), "expose");
    }
}
