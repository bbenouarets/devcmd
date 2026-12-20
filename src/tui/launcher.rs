//! Tool launcher (`/`), telescope-like: a fuzzy filter over all tools, the
//! results with icon, key and title, and a preview with the description and
//! keys of the selected tool. Recently used tools come first.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::app::{App, Hit};
use super::editor::Editor;
use super::palette::score;
use super::theme;
use super::tools::{self, Kind, Tool};

pub struct Launcher {
    pub editor: Editor,
    /// Matching tools, best first.
    pub matches: Vec<&'static Tool>,
    pub selected: usize,
    /// First visible result.
    pub scroll: usize,
}

impl Launcher {
    pub fn new(recent: &[&'static str]) -> Self {
        let mut l = Launcher {
            editor: Editor::new("", false).with_placeholder("type to filter tools"),
            matches: Vec::new(),
            selected: 0,
            scroll: 0,
        };
        l.filter(recent);
        l
    }

    /// Re-ranks for the query: fuzzy score on the title (then id and
    /// description, lower), ties and the empty query by recent use, then registry order.
    pub fn filter(&mut self, recent: &[&'static str]) {
        let q = self.editor.text();
        let rank = |t: &Tool| recent.iter().position(|r| *r == t.id).unwrap_or(usize::MAX);
        let mut m: Vec<(i64, usize, usize, &'static Tool)> = tools::all()
            .into_iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let s = score(&q, t.title)
                    .or_else(|| score(&q, t.id))
                    .or_else(|| in_description(&q, t.description))?;
                Some((s, rank(t), i, t))
            })
            .collect();
        m.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        self.matches = m.into_iter().map(|(.., t)| t).collect();
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn chosen(&self) -> Option<&'static Tool> {
        self.matches.get(self.selected).copied()
    }
}

/// Words of the query found in the description (not fuzzy: that matches
/// nearly every sentence); ranks below title matches.
fn in_description(q: &str, description: &str) -> Option<i64> {
    let d = description.to_lowercase();
    let words: Vec<String> = q.split_whitespace().map(|w| w.to_lowercase()).collect();
    (!words.is_empty() && words.iter().all(|w| d.contains(w.as_str()))).then_some(-40)
}

impl App {
    pub fn open_launcher(&mut self) {
        self.launcher = Some(Launcher::new(&self.recent));
    }

    pub fn launcher_key(&mut self, key: KeyEvent) {
        let recent = self.recent.clone();
        let Some(l) = self.launcher.as_mut() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let last = l.matches.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => self.launcher = None,
            KeyCode::Char('c') if ctrl => self.launcher = None,
            KeyCode::Enter => {
                let tool = l.chosen();
                self.launcher = None;
                if let Some(t) = tool {
                    self.open_tool(t);
                }
            }
            KeyCode::Down | KeyCode::Tab => l.selected = (l.selected + 1).min(last),
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                l.selected = (l.selected + 1).min(last)
            }
            KeyCode::Up | KeyCode::BackTab => l.selected = l.selected.saturating_sub(1),
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                l.selected = l.selected.saturating_sub(1)
            }
            KeyCode::PageDown => l.selected = (l.selected + 10).min(last),
            KeyCode::PageUp => l.selected = l.selected.saturating_sub(10),
            _ => {
                let before = l.editor.text();
                l.editor.handle_key(key);
                if l.editor.text() != before {
                    l.filter(&recent);
                }
            }
        }
    }

    /// A click on a result opens it.
    pub fn launcher_click(&mut self, i: usize) {
        let Some(t) = self
            .launcher
            .as_ref()
            .and_then(|l| l.matches.get(i).copied())
        else {
            return;
        };
        self.launcher = None;
        self.open_tool(t);
    }

    /// Footer hints of a view tool (for the preview), as if it were active.
    /// The tool's own mappings (one row per action), then its notes.
    fn hints_of(&mut self, t: &Tool) -> Vec<(String, String)> {
        let mut rows: Vec<(String, String)> = Vec::new();
        for (_, lhs, m) in self
            .keys
            .list()
            .into_iter()
            .filter(|(mode, ..)| mode == t.id)
        {
            let lhs = self
                .keys
                .pretty(&super::keymap::parse_seq(&lhs, &self.keys.leader).unwrap_or_default());
            let desc = if m.desc.is_empty() {
                m.target()
            } else {
                m.desc.clone()
            };
            match rows.iter_mut().find(|r| r.1 == desc) {
                Some(r) => r.0 = format!("{} {lhs}", r.0),
                None => rows.push((lhs, desc)),
            }
        }
        for (k, d) in t
            .help
            .iter()
            .filter(|(k, d)| !k.is_empty() && !d.is_empty())
        {
            if !rows.iter().any(|r| r.1 == *d) {
                rows.push((k.to_string(), d.to_string()));
            }
        }
        rows
    }
}

/// Draws the launcher over the (dimmed) screen.
pub fn draw(f: &mut Frame, app: &mut App) {
    let Some(l) = app.launcher.as_ref() else {
        return;
    };
    let chosen = l.chosen();
    let hints = chosen.map(|t| app.hints_of(t)).unwrap_or_default();
    let pinned = |id: &str| app.toolbar.contains(&id);
    let seqs: std::collections::HashMap<&str, String> = tools::all()
        .iter()
        .map(|t| (t.id, app.tool_keys(t.id).unwrap_or_default()))
        .collect();
    let chosen_key =
        chosen.map(
            |t| match app.keys.lhs_of(&format!("tool.open:{}", t.id), &["normal"]) {
                Some(k) => format!("key {}", app.keys.notation(&k)),
                None => format!(
                    "no key – devcmd.keymap.set(\"n\", \"…\", \"tool.open:{}\")",
                    t.id
                ),
            },
        );
    let Some(l) = app.launcher.as_mut() else {
        return;
    };
    let screen = f.area();
    let w = 104.min(screen.width.saturating_sub(4));
    let h = 24.min(screen.height.saturating_sub(2));
    if w < 30 || h < 8 {
        return;
    }
    let area = Rect::new(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, area);
    let wide = w >= 70;
    let [results, preview] = if wide {
        Layout::horizontal([Constraint::Percentage(48), Constraint::Percentage(52)])
            .spacing(1)
            .areas(area)
    } else {
        [area, Rect::default()]
    };

    // Results: prompt, then the list.
    let count = format!(" {}/{} ", l.matches.len(), tools::all().len());
    let block = theme::float_frame()
        .border_style(Style::new().fg(theme::ACCENT))
        .title(Span::styled(" Tools ", theme::bold(theme::ACCENT)))
        .title(Line::styled(count, theme::subtle()).right_aligned())
        .title_bottom(
            Line::styled(" ⏎ open · ↑/↓ choose · esc close ", theme::subtle()).right_aligned(),
        );
    let inner = block.inner(results);
    f.render_widget(block, results);
    f.render_widget(
        Paragraph::new(Span::styled("› ", theme::bold(theme::ACCENT))),
        Rect::new(inner.x, inner.y, 2, 1),
    );
    l.editor.render(
        f,
        Rect::new(inner.x + 2, inner.y, inner.width.saturating_sub(2), 1),
        true,
    );
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(inner.width as usize),
            Style::new().fg(theme::BORDER),
        )),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
    let rows = inner.height.saturating_sub(2) as usize;
    if l.selected < l.scroll {
        l.scroll = l.selected;
    } else if rows > 0 && l.selected >= l.scroll + rows {
        l.scroll = l.selected + 1 - rows;
    }
    let width = inner.width as usize;
    let mut lines = Vec::new();
    if l.matches.is_empty() {
        lines.push(Line::styled("no tool matches", theme::subtle()));
    }
    for (i, t) in l.matches.iter().enumerate().skip(l.scroll).take(rows) {
        let sel = i == l.selected;
        let base = if sel { theme::selected() } else { Style::new() };
        let glyph = t.glyph();
        let icon = if glyph.is_empty() {
            String::new()
        } else {
            format!("{glyph} ")
        };
        let key = seqs.get(t.id).cloned().unwrap_or_default();
        let tag = if pinned(t.id) { "" } else { "more" };
        let used = 2
            + icon.chars().count()
            + t.title.chars().count()
            + key.chars().count()
            + tag.chars().count()
            + 3;
        lines.push(Line::from(vec![
            Span::styled(if sel { "▌ " } else { "  " }, base.fg(theme::ACCENT)),
            Span::styled(
                icon,
                base.fg(if sel { theme::ACCENT } else { theme::SUBTLE }),
            ),
            Span::styled(
                t.title,
                base.fg(theme::TEXT).add_modifier(if sel {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
            ),
            Span::styled(" ".repeat(width.saturating_sub(used)), base),
            Span::styled(format!("{tag} "), base.fg(theme::OVERLAY)),
            Span::styled(
                format!("{key:>1} "),
                base.fg(theme::ACCENT).add_modifier(Modifier::BOLD),
            ),
        ]));
        app.hits.push((
            Rect::new(inner.x, inner.y + 2 + (i - l.scroll) as u16, inner.width, 1),
            Hit::Launcher(i),
        ));
    }
    f.render_widget(
        Paragraph::new(lines),
        Rect::new(inner.x, inner.y + 2, inner.width, rows as u16),
    );

    if !wide {
        return;
    }
    // Preview of the selected tool.
    let block = theme::float_frame()
        .border_style(Style::new().fg(theme::BORDER))
        .title(Span::styled(" Preview ", theme::bold(theme::SUBTLE)));
    let inner = block.inner(preview);
    f.render_widget(block, preview);
    let Some(t) = chosen else { return };
    let head = |s: &str| Line::styled(s.to_string(), theme::bold(theme::MAUVE));
    let glyph = t.glyph();
    let mut text = vec![
        Line::from(vec![
            Span::styled(
                if glyph.is_empty() {
                    String::new()
                } else {
                    format!("{glyph}  ")
                },
                theme::bold(theme::ACCENT),
            ),
            Span::styled(t.title, theme::bold(theme::TEXT)),
        ]),
        Line::raw(""),
        Line::styled(t.description, theme::text()),
        Line::raw(""),
    ];
    let mut facts = vec![chosen_key.unwrap_or_default()];
    facts.push(if pinned(t.id) {
        "on the toolbar".into()
    } else {
        "temporary slot (pin: [tui] toolbar)".into()
    });
    if t.needs_repo {
        facts.push("needs a git repository".into());
    }
    if matches!(t.kind, Kind::Overlay(_)) {
        facts.push("opens over the current view".into());
    }
    text.push(Line::styled(facts.join(" · "), theme::subtle()));
    if !hints.is_empty() {
        text.push(Line::raw(""));
        text.push(head("Keys"));
        for (k, label) in hints {
            text.push(Line::from(vec![
                Span::styled(format!("{k:>6}  "), theme::bold(theme::ACCENT)),
                Span::styled(label, theme::text()),
            ]));
        }
    }
    f.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking() {
        let mut l = Launcher::new(&[]);
        assert_eq!(l.matches.len(), tools::all().len());
        assert_eq!(l.chosen().unwrap().id, "git");
        // Recently used first.
        l.filter(&["docker", "devices"]);
        assert_eq!(l.matches[0].id, "docker");
        assert_eq!(l.matches[1].id, "devices");
        // Fuzzy on titles, then descriptions.
        l.editor.set_text("dock");
        l.filter(&[]);
        assert_eq!(l.chosen().unwrap().id, "docker");
        l.editor.set_text("colour");
        l.filter(&[]);
        assert_eq!(l.chosen().unwrap().id, "themes");
        l.editor.set_text("compose");
        l.filter(&[]);
        assert_eq!(
            l.matches.iter().map(|t| t.id).collect::<Vec<_>>(),
            ["docker"]
        );
        l.editor.set_text("zzzz");
        l.filter(&[]);
        assert!(l.chosen().is_none());
    }
}
