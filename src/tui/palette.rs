//! Command palette (`:` or ctrl+p): fuzzy search over tabs and actions.
//!
//! Actions are collected fresh each time the palette opens:
//! - every tool of the registry (`tools::TOOLS`), pin / unpin the current one,
//! - global actions (fetch, pull, push, refresh, notifications, themes …),
//! - the key hints of every tab (`App::hints`), so actions a tab shows in its
//!   footer are found here without registering them twice,
//! - [`extra`], for actions without a key hint.
//!
//! An action runs through the same code path as its key: the palette switches
//! to the tab and replays the key.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::app::{App, Level, Tab};
use super::editor::Editor;
use super::keys::event;
use super::theme;

#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// Switch to the tab, then press the key there (`None`: stay on the current tab).
    Key(Option<Tab>, KeyCode, KeyModifiers),
    Notifications,
    Theme(String),
    /// Open a tool by id.
    Tool(&'static str),
    /// Pin (true) or unpin the tool on the toolbar and save `[tui] toolbar`.
    Pin(&'static str, bool),
    /// An action or user command by name (keymap.rs, init.lua).
    Action(String),
}

#[derive(Debug, Clone)]
pub struct PaletteAction {
    pub label: String,
    /// Where it runs / its key, shown dimmed on the right.
    pub detail: String,
    pub run: Run,
}

impl PaletteAction {
    pub fn new(label: impl Into<String>, detail: impl Into<String>, run: Run) -> Self {
        PaletteAction {
            label: label.into(),
            detail: detail.into(),
            run,
        }
    }
}

pub struct Palette {
    pub editor: Editor,
    pub items: Vec<PaletteAction>,
    /// Indices into `items` matching the query, best first.
    pub matches: Vec<usize>,
    pub selected: usize,
}

/// Actions without a key hint. Features can add theirs here.
pub fn extra(_app: &App, _out: &mut Vec<PaletteAction>) {}

/// All actions for the current state of the app.
pub fn actions(app: &mut App) -> Vec<PaletteAction> {
    let mut out = Vec::new();
    let has_repo = app.repo.is_some();
    let key_name = |c: KeyCode| match c {
        KeyCode::Char(' ') => "␣".to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "⏎".into(),
        other => format!("{other:?}").to_lowercase(),
    };
    for t in super::tools::all() {
        let key = app
            .tool_keys(t.id)
            .map(|k| format!(" · {k}"))
            .unwrap_or_default();
        out.push(PaletteAction::new(
            format!("Go to {}", t.title),
            format!("tool{key}"),
            Run::Tool(t.id),
        ));
    }
    let current = app.tab.tool().id;
    if app.toolbar.contains(&current) {
        out.push(PaletteAction::new(
            format!("Toolbar: unpin {}", app.tab.title()),
            "[tui] toolbar",
            Run::Pin(current, false),
        ));
    } else {
        out.push(PaletteAction::new(
            format!("Toolbar: pin {}", app.tab.title()),
            "[tui] toolbar",
            Run::Pin(current, true),
        ));
    }
    if has_repo {
        out.push(PaletteAction::new(
            "Git: fetch all remotes",
            "f",
            Run::Key(Some(Tab::Status), KeyCode::Char('f'), KeyModifiers::NONE),
        ));
        out.push(PaletteAction::new(
            "Git: pull (fast-forward)",
            "p",
            Run::Key(Some(Tab::Status), KeyCode::Char('p'), KeyModifiers::NONE),
        ));
        out.push(PaletteAction::new(
            "Git: push",
            "P",
            Run::Key(Some(Tab::Status), KeyCode::Char('P'), KeyModifiers::NONE),
        ));
    }
    out.push(PaletteAction::new(
        "Refresh",
        "R",
        Run::Key(None, KeyCode::Char('R'), KeyModifiers::NONE),
    ));
    out.push(PaletteAction::new("Notifications", "N", Run::Notifications));
    // init.lua: user commands first, then the keymap views.
    for (name, desc) in app.user_commands() {
        out.push(PaletteAction::new(
            name.clone(),
            format!("{desc} · user command"),
            Run::Action(name),
        ));
    }
    out.push(PaletteAction::new(
        "Keymaps: every mapping",
        "keymaps · <leader>?",
        Run::Action("keymaps".into()),
    ));
    if app.lua_dir.is_some() {
        out.push(PaletteAction::new(
            "Reload init.lua",
            "reload",
            Run::Action("reload".into()),
        ));
    }
    out.push(PaletteAction::new(
        "Help: keys of this tab",
        "?",
        Run::Key(None, KeyCode::Char('?'), KeyModifiers::NONE),
    ));
    out.push(PaletteAction::new(
        "Quit devcmd",
        "q",
        Run::Key(None, KeyCode::Char('q'), KeyModifiers::NONE),
    ));
    out.push(PaletteAction::new(
        "Theme: pick with preview …",
        "Themes tool",
        Run::Tool("themes"),
    ));
    let active = theme::current();
    for name in theme::THEMES {
        if name != active {
            out.push(PaletteAction::new(
                format!("Theme: {name}"),
                "for this session · [tui] theme",
                Run::Theme(name.to_string()),
            ));
        }
    }

    // Key hints of every tab: the current tab first.
    let current = app.tab;
    let mut order = vec![current];
    order.extend(super::tools::tabs().filter(|t| *t != current));
    for t in order {
        if t.needs_repo() && !has_repo {
            continue;
        }
        app.tab = t;
        let hints = app.hints();
        app.tab = current;
        for h in hints {
            // Navigation keys are no actions.
            if matches!(h.code, KeyCode::Char(c) if c.is_ascii_digit()) || h.label.is_empty() {
                continue;
            }
            let key = match app.hint_key(&h) {
                Some(k) if !k.is_empty() => k,
                _ if h.key.is_empty() => key_name(h.code),
                _ => h.key.to_string(),
            };
            out.push(PaletteAction::new(
                format!("{}: {}", t.label(), h.label),
                format!("{} · {key}", t.label()),
                Run::Key(Some(t), h.code, h.mods),
            ));
        }
    }
    extra(app, &mut out);
    // The same action twice (e.g. a tab hint for push): keep the first.
    let mut seen = std::collections::HashSet::new();
    out.retain(|a| seen.insert(a.label.to_lowercase()));
    out
}

/// Fuzzy score of `query` in `text`: every query character in order, case
/// insensitive. Higher is better; `None`: no match.
pub fn score(query: &str, text: &str) -> Option<i64> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let orig: Vec<char> = text.chars().collect();
    let mut score = 0i64;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    for (i, c) in t.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            let word_start = i == 0 || !orig.get(i - 1).is_some_and(|p| p.is_alphanumeric());
            score += 1;
            if word_start {
                score += 6;
            }
            if prev == Some(i.wrapping_sub(1)) {
                score += 10;
            } else if let Some(p) = prev {
                score -= (i - p).min(10) as i64 / 2;
            } else {
                score -= i.min(15) as i64 / 3;
            }
            prev = Some(i);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score * 4 - t.len() as i64 / 8)
}

impl Palette {
    pub fn new(items: Vec<PaletteAction>) -> Self {
        let mut p = Palette {
            editor: Editor::new("", false).with_placeholder("type to search tabs and actions"),
            items,
            matches: Vec::new(),
            selected: 0,
        };
        p.filter();
        p
    }

    pub fn filter(&mut self) {
        let q = self.editor.text();
        let mut m: Vec<(i64, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                score(&q, &a.label)
                    .or_else(|| score(&q, &format!("{} {}", a.label, a.detail)).map(|s| s - 20))
                    .map(|s| (s, i))
            })
            .collect();
        m.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.matches = m.into_iter().map(|(_, i)| i).collect();
        self.selected = 0;
    }

    pub fn chosen(&self) -> Option<&PaletteAction> {
        self.matches
            .get(self.selected)
            .and_then(|i| self.items.get(*i))
    }
}

impl App {
    pub fn open_palette(&mut self) {
        let items = actions(self);
        self.palette = Some(Palette::new(items));
    }

    /// Keys while the palette is open.
    pub fn palette_key(&mut self, key: KeyEvent) {
        let Some(p) = self.palette.as_mut() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.palette = None,
            KeyCode::Char('c') if ctrl => self.palette = None,
            KeyCode::Enter => {
                let run = p.chosen().map(|a| a.run.clone());
                self.palette = None;
                if let Some(run) = run {
                    self.run_palette(run);
                }
            }
            KeyCode::Down | KeyCode::Tab => {
                p.selected = (p.selected + 1).min(p.matches.len().saturating_sub(1))
            }
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                p.selected = (p.selected + 1).min(p.matches.len().saturating_sub(1))
            }
            KeyCode::Up | KeyCode::BackTab => p.selected = p.selected.saturating_sub(1),
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                p.selected = p.selected.saturating_sub(1)
            }
            KeyCode::PageDown => {
                p.selected = (p.selected + 10).min(p.matches.len().saturating_sub(1))
            }
            KeyCode::PageUp => p.selected = p.selected.saturating_sub(10),
            _ => {
                let before = p.editor.text();
                p.editor.handle_key(key);
                if p.editor.text() != before {
                    p.filter();
                }
            }
        }
    }

    pub fn run_palette(&mut self, run: Run) {
        match run {
            Run::Key(tab, code, mods) => {
                if let Some(t) = tab
                    && t != self.tab
                {
                    self.set_tab(t);
                }
                self.on_key(event(code, mods));
            }
            Run::Notifications => self.open_notifications(),
            Run::Tool(id) => {
                if let Some(t) = super::tools::find(id) {
                    self.open_tool(t);
                }
            }
            Run::Pin(id, pin) => self.pin_tool(id, pin),
            Run::Action(name) => self.run_action(&name),
            Run::Theme(name) => {
                let colors = self.cfg.tui.colors.clone();
                let warnings = super::theme::set(&name, &colors, super::theme::look());
                match warnings.first() {
                    Some(w) => self.toast(Level::Error, w.clone()),
                    None => self.toast(
                        Level::Info,
                        format!(
                            "Theme {name} – keep it with [tui] theme = \"{name}\" in the config"
                        ),
                    ),
                }
            }
        }
    }
}

/// Draws the palette over the screen.
pub fn draw(f: &mut Frame, app: &mut App) {
    let Some(p) = app.palette.as_mut() else {
        return;
    };
    let screen = f.area();
    let w = 80.min(screen.width.saturating_sub(4));
    let h = 20.min(screen.height.saturating_sub(4));
    if w < 20 || h < 6 {
        return;
    }
    let area = Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + 2.min(screen.height - h),
        w,
        h,
    );
    f.render_widget(Clear, area);
    let block = theme::float_frame()
        .border_style(Style::new().fg(theme::ACCENT))
        .title(Span::styled(
            " Command palette ",
            theme::bold(theme::ACCENT),
        ))
        .title_bottom(
            Line::styled(" ⏎ run · ↑/↓ choose · esc close ", theme::subtle()).right_aligned(),
        );
    let inner = block.inner(area);
    f.render_widget(block, area);
    let prompt = Rect::new(inner.x, inner.y, 2, 1);
    f.render_widget(
        Paragraph::new(Span::styled("› ", theme::bold(theme::ACCENT))),
        prompt,
    );
    let field = Rect::new(inner.x + 2, inner.y, inner.width.saturating_sub(2), 1);
    p.editor.render(f, field, true);
    let rows = inner.height.saturating_sub(2) as usize;
    let first = p.selected.saturating_sub(rows.saturating_sub(1));
    let mut lines = Vec::new();
    if p.matches.is_empty() {
        lines.push(Line::styled("nothing matches", theme::subtle()));
    }
    for (row, i) in p.matches.iter().enumerate().skip(first).take(rows) {
        let a = &p.items[*i];
        let sel = row == p.selected;
        let width = inner.width as usize;
        let detail_w = a.detail.chars().count() + 1;
        let label: String = a
            .label
            .chars()
            .take(width.saturating_sub(detail_w + 3))
            .collect();
        let pad = width.saturating_sub(label.chars().count() + detail_w + 2);
        let base = if sel { theme::selected() } else { Style::new() };
        lines.push(Line::from(vec![
            Span::styled(if sel { "▌ " } else { "  " }, base.fg(theme::ACCENT)),
            Span::styled(
                label,
                base.fg(theme::TEXT).add_modifier(if sel {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
            Span::styled(" ".repeat(pad), base),
            Span::styled(format!("{} ", a.detail), base.fg(theme::SUBTLE)),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines),
        Rect::new(
            inner.x,
            inner.y + 2,
            inner.width,
            inner.height.saturating_sub(2),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_scores() {
        assert!(score("psh", "Git: push").is_some());
        assert!(score("xyz", "Git: push").is_none());
        assert_eq!(score("", "anything"), Some(0));
        // Word starts and runs beat scattered letters.
        assert!(
            score("push", "Git: push").unwrap()
                > score("push", "Paired: unshare hosts").unwrap_or(i64::MIN)
        );
        assert!(
            score("dock", "Go to Docker").unwrap()
                > score("dock", "Devices: d o c k").unwrap_or(i64::MIN)
        );
        assert!(score("GO DOC", "Go to Docker").is_some());
    }

    #[test]
    fn filter_orders_best_first() {
        let items = vec![
            PaletteAction::new("Clean: delete marked", "-", Run::Notifications),
            PaletteAction::new("Go to Clean", "tab", Run::Notifications),
            PaletteAction::new("Git: commit", "c", Run::Notifications),
        ];
        let mut p = Palette::new(items);
        assert_eq!(p.matches.len(), 3);
        p.editor.set_text("go cle");
        p.filter();
        assert_eq!(p.chosen().unwrap().label, "Go to Clean");
        p.editor.set_text("commit");
        p.filter();
        assert_eq!(p.matches.len(), 1);
    }
}
