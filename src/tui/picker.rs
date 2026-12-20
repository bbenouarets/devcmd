//! Theme picker (the Themes tool): colour schemes and styling options with a
//! live preview, like `:colorscheme` with telescope. Moving through the list
//! re-themes the whole UI at once; ⏎ saves the `[tui]` keys, esc reverts.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::app::{App, Hit, Level};
use super::theme::{self, BorderStyle, Choice, Density, Icons, Look, Statusline};
use crate::config::{Config, TuiConfig};

/// A styling option of the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    Border,
    Statusline,
    Icons,
    Transparent,
    Density,
    Cursorline,
}

impl Opt {
    const ALL: [Opt; 6] = [
        Opt::Border,
        Opt::Statusline,
        Opt::Icons,
        Opt::Transparent,
        Opt::Density,
        Opt::Cursorline,
    ];

    fn label(self) -> &'static str {
        match self {
            Opt::Border => "border",
            Opt::Statusline => "statusline",
            Opt::Icons => "icons",
            Opt::Transparent => "transparent",
            Opt::Density => "density",
            Opt::Cursorline => "cursorline",
        }
    }

    fn value(self, l: &Look) -> &'static str {
        let yes_no = |b: bool| if b { "true" } else { "false" };
        match self {
            Opt::Border => l.border.name(),
            Opt::Statusline => l.statusline.name(),
            Opt::Icons => l.icons.name(),
            Opt::Transparent => yes_no(l.transparent),
            Opt::Density => l.density.name(),
            Opt::Cursorline => yes_no(l.cursorline),
        }
    }

    fn cycle(self, l: &mut Look, d: isize) {
        match self {
            Opt::Border => l.border = BorderStyle::cycle(l.border, d),
            Opt::Statusline => l.statusline = Statusline::cycle(l.statusline, d),
            Opt::Icons => l.icons = Icons::cycle(l.icons, d),
            Opt::Transparent => l.transparent = !l.transparent,
            Opt::Density => l.density = Density::cycle(l.density, d),
            Opt::Cursorline => l.cursorline = !l.cursorline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Header(&'static str),
    Theme(&'static str),
    Opt(Opt),
}

pub struct Picker {
    pub rows: Vec<Row>,
    pub selected: usize,
    /// First visible row.
    pub scroll: usize,
    /// What is previewed (and saved with ⏎).
    pub theme: String,
    pub look: Look,
}

impl Picker {
    pub fn new(theme: &str, look: Look) -> Self {
        let mut rows = vec![Row::Header("Colour scheme")];
        rows.extend(theme::THEMES.iter().map(|t| Row::Theme(t)));
        rows.push(Row::Header("Style"));
        rows.extend(Opt::ALL.iter().map(|o| Row::Opt(*o)));
        let current = theme::canonical(theme).unwrap_or("catppuccin-mocha");
        let selected = rows
            .iter()
            .position(|r| *r == Row::Theme(current))
            .unwrap_or(1);
        Picker {
            rows,
            selected,
            scroll: 0,
            theme: current.to_string(),
            look,
        }
    }

    /// Moves the selection within its section (schemes or style), so walking
    /// to the style options does not preview every scheme on the way.
    fn step(&mut self, delta: isize) {
        let theme_row = |r: &Row| matches!(r, Row::Theme(_));
        let here = theme_row(&self.rows[self.selected]);
        for _ in 0..delta.unsigned_abs() {
            let i = self.selected as isize + delta.signum();
            match self.rows.get(i as usize) {
                Some(r) if i >= 0 && !matches!(r, Row::Header(_)) && theme_row(r) == here => {
                    self.selected = i as usize
                }
                _ => return,
            }
        }
    }

    /// `tab`: between the schemes (at the previewed one) and the style options.
    fn switch_section(&mut self) {
        self.selected = match self.rows[self.selected] {
            Row::Theme(_) => self
                .rows
                .iter()
                .position(|r| matches!(r, Row::Opt(_)))
                .unwrap_or(self.selected),
            _ => self
                .rows
                .iter()
                .position(|r| *r == Row::Theme(theme::canonical(&self.theme).unwrap_or("")))
                .unwrap_or(1),
        };
    }

    /// The selection changed: a scheme row previews that scheme.
    fn follow(&mut self) {
        if let Some(Row::Theme(t)) = self.rows.get(self.selected) {
            self.theme = t.to_string();
        }
    }

    /// Writes the choice into `[tui]`; an alias of the same scheme stays as it is.
    pub fn store(&self, tui: &mut TuiConfig) {
        if theme::canonical(&tui.theme) != Some(self.theme.as_str()) {
            tui.theme = self.theme.clone();
        }
        self.look.store(tui);
    }
}

impl App {
    pub fn open_theme_picker(&mut self) {
        self.picker = Some(Picker::new(&self.cfg.tui.theme, theme::look()));
    }

    fn preview_picker(&mut self) {
        if let Some(p) = &self.picker {
            theme::set(&p.theme, &self.cfg.tui.colors, p.look);
        }
    }

    pub fn picker_key(&mut self, key: KeyEvent) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let opt = match p.rows.get(p.selected) {
            Some(Row::Opt(o)) => Some(*o),
            _ => None,
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.picker = None;
                self.apply_tui_config();
                return;
            }
            KeyCode::Char('c') if ctrl => {
                self.picker = None;
                self.apply_tui_config();
                return;
            }
            KeyCode::Enter => return self.save_picker(),
            KeyCode::Tab | KeyCode::BackTab => p.switch_section(),
            KeyCode::Down | KeyCode::Char('j') => p.step(1),
            KeyCode::Char('n') if ctrl => p.step(1),
            KeyCode::Up | KeyCode::Char('k') => p.step(-1),
            KeyCode::Char('p') if ctrl => p.step(-1),
            KeyCode::PageDown => p.step(10),
            KeyCode::PageUp => p.step(-10),
            KeyCode::Home | KeyCode::Char('g') => p.step(-100),
            KeyCode::End | KeyCode::Char('G') => p.step(100),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') if opt.is_some() => {
                opt.unwrap_or(Opt::Border).cycle(&mut p.look, 1)
            }
            KeyCode::Left | KeyCode::Char('h') if opt.is_some() => {
                opt.unwrap_or(Opt::Border).cycle(&mut p.look, -1)
            }
            _ => return,
        }
        p.follow();
        self.preview_picker();
    }

    /// A click: select the row (an option: change it).
    pub fn picker_click(&mut self, i: usize) {
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        match p.rows.get(i) {
            Some(Row::Theme(_)) => p.selected = i,
            Some(Row::Opt(o)) => {
                p.selected = i;
                o.cycle(&mut p.look, 1);
            }
            _ => return,
        }
        p.follow();
        self.preview_picker();
    }

    /// Wheel over the launcher or picker.
    pub fn overlay_scroll(&mut self, delta: isize) {
        if let Some(p) = self.picker.as_mut() {
            p.step(delta);
            p.follow();
            return self.preview_picker();
        }
        if let Some(l) = self.launcher.as_mut() {
            l.selected = (l.selected as isize + delta)
                .clamp(0, l.matches.len().saturating_sub(1) as isize)
                as usize;
        }
    }

    fn save_picker(&mut self) {
        let Some(p) = self.picker.take() else { return };
        match self.save_tui(|tui| p.store(tui)) {
            Ok(()) => self.toast(
                Level::Success,
                format!(
                    "Saved theme {} to [tui] in {}",
                    p.theme,
                    self.config_path().display()
                ),
            ),
            Err(e) => self.toast(Level::Error, format!("Cannot save the theme: {e:#}")),
        }
        self.apply_tui_config();
    }

    /// Where `[tui]` changes are written.
    pub fn config_path(&self) -> std::path::PathBuf {
        self.tui_config_path.clone().unwrap_or_else(Config::path)
    }

    /// Changes `[tui]` in the config file and in the running app. The file is
    /// read again first and only `[tui]` changes, so other settings stay as they are.
    pub fn save_tui(&mut self, change: impl Fn(&mut TuiConfig)) -> anyhow::Result<()> {
        let path = self.config_path();
        let mut cfg = Config::load_raw_at(&path)?;
        change(&mut cfg.tui);
        cfg.save_at(&path)?;
        change(&mut self.cfg.tui);
        Ok(())
    }

    /// Pins a tool on the toolbar (or removes it) and saves `[tui] toolbar`.
    pub fn pin_tool(&mut self, id: &'static str, pin: bool) {
        let mut bar: Vec<String> = self.toolbar.iter().map(|s| s.to_string()).collect();
        bar.retain(|t| t != id);
        if pin {
            bar.push(id.to_string());
        }
        let res = self.save_tui(|tui| tui.toolbar = bar.clone());
        self.apply_tui_config();
        if !pin && self.tab.tool().id == id {
            self.transient = Some(id);
        }
        match res {
            Ok(()) => self.toast(
                Level::Success,
                format!(
                    "{} {} the toolbar",
                    if pin { "Pinned to" } else { "Removed from" },
                    id
                ),
            ),
            Err(e) => self.toast(Level::Error, format!("Cannot save the toolbar: {e:#}")),
        }
    }
}

/// Draws the picker at the right, without dimming: the UI behind is the preview.
pub fn draw(f: &mut Frame, app: &mut App) {
    let Some(p) = app.picker.as_mut() else { return };
    let screen = f.area();
    // Below the toolbar, at the right: the toolbar, footer and lists stay visible.
    let top = if theme::look().compact() { 3 } else { 4 };
    let w = 46.min(screen.width.saturating_sub(2));
    let h = (p.rows.len() as u16 + 5).min(screen.height.saturating_sub(top + 2));
    if w < 30 || h < 8 {
        return;
    }
    let area = Rect::new(screen.right().saturating_sub(w + 1), screen.y + top, w, h);
    f.render_widget(Clear, area);
    let block = theme::float_frame()
        .border_style(Style::new().fg(theme::ACCENT))
        .title(Span::styled(" Themes ", theme::bold(theme::ACCENT)))
        .title_bottom(
            Line::styled(" tab style · ←/→ · ⏎ save · esc revert ", theme::subtle())
                .right_aligned(),
        );
    let inner = block.inner(area);
    f.render_widget(block, area);
    let list_h = inner.height.saturating_sub(2) as usize;
    if p.selected < p.scroll {
        p.scroll = p.selected.saturating_sub(1);
    } else if p.selected >= p.scroll + list_h {
        p.scroll = p.selected + 1 - list_h;
    }
    let saved = theme::canonical(&app.cfg.tui.theme).unwrap_or("catppuccin-mocha");
    let width = inner.width as usize;
    let mut lines = Vec::new();
    for (i, row) in p.rows.iter().enumerate().skip(p.scroll).take(list_h) {
        let sel = i == p.selected;
        let base = if sel { theme::selected() } else { Style::new() };
        let marker = Span::styled(if sel { "▌ " } else { "  " }, base.fg(theme::ACCENT));
        let (left, right): (Span, Span) = match row {
            Row::Header(h) => (
                Span::styled(h.to_string(), theme::bold(theme::MAUVE)),
                Span::raw(""),
            ),
            Row::Theme(t) => {
                let mut tags = Vec::new();
                if *t == saved {
                    tags.push("saved");
                }
                if theme::is_light(t) {
                    tags.push("light");
                }
                (
                    Span::styled(
                        t.to_string(),
                        base.fg(theme::TEXT).add_modifier(if sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                    ),
                    Span::styled(tags.join(" · "), base.fg(theme::SUBTLE)),
                )
            }
            Row::Opt(o) => (
                Span::styled(o.label().to_string(), base.fg(theme::TEXT)),
                Span::styled(
                    format!("‹ {} ›", o.value(&p.look)),
                    base.fg(theme::ACCENT).add_modifier(Modifier::BOLD),
                ),
            ),
        };
        let pad = width.saturating_sub(2 + left.width() + right.width() + 1);
        let line = if matches!(row, Row::Header(_)) {
            Line::from(vec![left])
        } else {
            Line::from(vec![
                marker,
                left,
                Span::styled(" ".repeat(pad), base),
                right,
                Span::styled(" ", base),
            ])
        };
        app.hits.push((
            Rect::new(inner.x, inner.y + lines.len() as u16, inner.width, 1),
            Hit::Picker(i),
        ));
        lines.push(line);
    }
    f.render_widget(
        Paragraph::new(lines),
        Rect {
            height: list_h as u16,
            ..inner
        },
    );
    // Swatches of the previewed scheme (drawn in default colours, recoloured by theme::apply).
    let mut sw = vec![Span::styled("palette ", theme::subtle())];
    for c in [
        theme::ACCENT,
        theme::GREEN,
        theme::RED,
        theme::YELLOW,
        theme::MAUVE,
        theme::TEAL,
        theme::PEACH,
        theme::TEXT,
        theme::SUBTLE,
    ] {
        sw.push(Span::styled("██", Style::new().fg(c)));
    }
    f.render_widget(
        Paragraph::new(Line::from(sw)),
        Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_store() {
        let mut p = Picker::new("default", Look::DEFAULT);
        assert_eq!(p.rows[p.selected], Row::Theme("catppuccin-mocha"));
        p.step(-1);
        assert_eq!(p.selected, 1, "the header is skipped");
        p.step(3);
        p.follow();
        assert_eq!(p.theme, "catppuccin-latte");
        // The schemes end before the style options; tab switches and comes back.
        p.step(100);
        assert_eq!(p.rows[p.selected], Row::Theme("terminal"));
        p.switch_section();
        assert_eq!(p.rows[p.selected], Row::Opt(Opt::Border));
        p.step(-1);
        assert_eq!(p.rows[p.selected], Row::Opt(Opt::Border));
        p.switch_section();
        assert_eq!(p.rows[p.selected], Row::Theme("catppuccin-latte"));
        // Alias of the same scheme stays; another scheme is written.
        let mut tui = TuiConfig {
            theme: "default".into(),
            ..Default::default()
        };
        Picker::new("default", Look::DEFAULT).store(&mut tui);
        assert_eq!(tui.theme, "default");
        p.look.border = BorderStyle::Thick;
        p.store(&mut tui);
        assert_eq!(
            (tui.theme.as_str(), tui.border.as_str()),
            ("catppuccin-latte", "thick")
        );
        // Options cycle.
        let mut look = Look::DEFAULT;
        Opt::Transparent.cycle(&mut look, 1);
        Opt::Statusline.cycle(&mut look, -1);
        assert_eq!(
            (look.transparent, look.statusline),
            (false, Statusline::Plain)
        );
    }
}
