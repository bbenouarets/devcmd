//! Rendering. Every clickable element registers its area in `app.hits`.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Clear, List, ListItem, ListState, Padding, Paragraph, ScrollbarState, Wrap,
};

use super::app::*;
use super::theme::{self, *};
use crate::git::Section;

pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    app.list_areas.clear();
    super::layout::begin(app.tab.tool().id, app.focus == Focus::Detail, &app.layout);
    let screen = f.area();
    app.sidebar.width = screen.width;
    // The sidebar (sidebar.rs): expanded while the keyboard is in it.
    let shape = app.layout.sidebar_at(screen.width, app.sidebar.focused);
    let sw = app.layout.sidebar_width(shape).min(screen.width);
    let body = if app.layout.zen && !app.sidebar.focused {
        // Zen: the tool alone, no bars.
        screen
    } else if app.layout.zen {
        let side = Rect {
            width: sw,
            ..screen
        };
        super::app::sidebar::draw(f, app, side, shape);
        Rect {
            x: screen.x + sw,
            width: screen.width - sw,
            ..screen
        }
    } else {
        // Comfortable: blank rows around the body.
        let gap = if theme::look().compact() { 0 } else { 1 };
        let [tabline, _rule, _gap, body, _gap2, status, hints] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(gap),
            Constraint::Min(3),
            Constraint::Length(gap),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(screen);
        draw_tabline(f, app, tabline, shape);
        draw_statusline(f, app, status);
        draw_hints(f, app, hints);
        let middle = Rect {
            y: _rule.y + 1,
            height: status.y.saturating_sub(_rule.y + 1),
            ..screen
        };
        if sw > 0 {
            let side = Rect {
                width: sw,
                ..middle
            };
            super::app::sidebar::draw(f, app, side, shape);
            // Its right edge resizes it.
            app.hits.push((
                Rect {
                    x: side.right() - 1,
                    width: 1,
                    ..side
                },
                Hit::Edge,
            ));
        }
        let body = Rect {
            x: body.x + sw,
            width: body.width.saturating_sub(sw),
            ..body
        };
        body.inner(ratatui::layout::Margin {
            horizontal: gap,
            vertical: 0,
        })
    };
    let (body, aside) = super::layout::aside(body);
    if app.repo.is_none() && app.tab.needs_repo() {
        draw_no_repo(f, app, body);
    } else {
        (super::tools::view(app.tab).draw)(f, app, body);
    }
    if let Some(strip) = super::layout::take_strip() {
        draw_pane_strip(f, app, strip);
    }
    // The line between list and detail: drag it (highlighted while dragged).
    app.divider = super::layout::take_divider();
    if let Some(d) = app.divider {
        app.hits.push((d.line, Hit::Divider));
        if matches!(app.drag, Some(super::app::Drag::Split(_))) {
            let glyph = if d.stacked { "━" } else { "┃" };
            let text: Vec<Line> = if d.stacked {
                vec![Line::raw(glyph.repeat(d.line.width as usize))]
            } else {
                (0..d.line.height).map(|_| Line::raw(glyph)).collect()
            };
            f.render_widget(Paragraph::new(text).style(Style::new().fg(ACCENT)), d.line);
        }
    }
    if let Some(aside) = aside {
        draw_aside(f, app, aside);
    }
    super::gitx::draw(f, app, body);
    super::app::form::draw(f, app);
    draw_toast(f, app, body);

    if app.modal.is_some() || app.help {
        // Dim everything behind the overlay.
        let all = f.area();
        f.buffer_mut()
            .set_style(all, Style::new().fg(OVERLAY).add_modifier(Modifier::DIM));
        app.hits.clear();
        if app.modal.is_some() {
            draw_modal(f, app);
        } else {
            draw_help(f, app);
        }
    }
    if app.palette.is_some() || app.launcher.is_some() {
        let all = f.area();
        f.buffer_mut()
            .set_style(all, Style::new().fg(OVERLAY).add_modifier(Modifier::DIM));
        app.hits.clear();
        super::palette::draw(f, app);
        super::launcher::draw(f, app);
    }
    if app.picker.is_some() {
        // No dimming: the view behind is the preview.
        app.hits.clear();
        super::picker::draw(f, app);
    }
    if let Some((title, next)) = app.whichkey() {
        draw_whichkey(f, &title, &next);
    }
    theme::apply(f.buffer_mut());
}

/// Narrow, low terminals show one pane at a time: this strip names both and
/// switches on click (`tab`, `<C-w>w` too).
fn draw_pane_strip(f: &mut Frame, app: &mut App, area: Rect) {
    let detail = app.focus == Focus::Detail;
    let mut spans = Vec::new();
    let mut x = area.x;
    for (i, (label, on)) in [("list", !detail), ("detail", detail)]
        .into_iter()
        .enumerate()
    {
        let text = format!(" {label} ");
        let w = text.chars().count() as u16;
        spans.push(Span::styled(
            text,
            if on {
                pill(ACCENT)
            } else {
                Style::new().fg(SUBTLE)
            },
        ));
        spans.push(Span::raw(" "));
        app.hits
            .push((Rect::new(x, area.y, w, 1), Hit::Pane(i == 1)));
        x += w + 1;
    }
    spans.push(Span::styled(
        "tab switches · <C-w>o maximises",
        Style::new().fg(OVERLAY),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Very wide terminals: the tool's keys next to it (`[tui.layout] aside`).
fn draw_aside(f: &mut Frame, app: &mut App, area: Rect) {
    let close = icon("\u{f00d}", "×", "x");
    let block = pane_block(
        title_line("Keys", Some(format!("{}  {close}", app.tab.title())), false),
        false,
    );
    let inner = block.inner(area);
    f.render_widget(block, area);
    // × hides the column (<C-w>a).
    app.hits.push((
        Rect::new(area.right().saturating_sub(4), area.y, 3, 1),
        Hit::Action("win.aside"),
    ));
    let mut y = inner.y;
    let key_w = 9usize;
    let hints = app.hints();
    let keys = app.hint_keys(&hints);
    for (h, key) in hints.into_iter().zip(keys) {
        if y >= inner.bottom() {
            break;
        }
        let Some(key) = key else { continue };
        let line = Line::from(vec![
            Span::styled(theme::fit_right(&key, key_w), bold(ACCENT)),
            Span::raw("  "),
            Span::styled(
                theme::fit(h.label, (inner.width as usize).saturating_sub(key_w + 2)),
                theme::text(),
            ),
        ]);
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(Paragraph::new(line), row);
        app.hits.push((row, Hit::Key(h.code, h.mods)));
        y += 1;
    }
    // The window keys, always.
    let win = [
        ("^w < >", "pane size"),
        ("^w =", "reset layout"),
        ("^w o", "maximise pane"),
        ("^w z", "zen"),
        ("^w hjkl", "move focus"),
        ("^b", "sidebar"),
        ("^w e", "into the sidebar"),
        ("^w c", "fold panel"),
        ("^w a", "this column"),
    ];
    if y + 2 + win.len() as u16 <= inner.bottom() {
        y += 1;
        f.render_widget(
            Paragraph::new(theme::section("window", None, MAUVE)),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
        for (k, label) in win {
            let line = Line::from(vec![
                Span::styled(theme::fit_right(k, key_w), bold(ACCENT)),
                Span::raw("  "),
                Span::styled(label, subtle()),
            ]);
            f.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
            y += 1;
        }
    }
}

/// The which-key popup above the footer: the continuations of the typed keys.
fn draw_whichkey(f: &mut Frame, title: &str, next: &[super::keymap::Next]) {
    let screen = f.area();
    let col_w = 30u16;
    let width = screen.width.saturating_sub(4).max(col_w);
    let cols = (width / col_w).max(1) as usize;
    let rows = next.len().div_ceil(cols).max(1);
    let h = (rows as u16 + 2).min(screen.height.saturating_sub(3));
    let area = Rect::new(
        screen.x + 2,
        screen.bottom().saturating_sub(h + 1),
        width,
        h,
    );
    f.render_widget(Clear, area);
    let block = theme::float_frame()
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(format!(" {title} "), bold(ACCENT)))
        .title_bottom(Line::styled(" esc cancels ", subtle()).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if next.is_empty() {
        f.render_widget(Paragraph::new(Line::styled("no mappings", subtle())), inner);
        return;
    }
    for (i, n) in next.iter().enumerate() {
        let (c, r) = (i / rows, i % rows);
        if r as u16 >= inner.height {
            continue;
        }
        let cell =
            Rect::new(inner.x + c as u16 * col_w, inner.y + r as u16, col_w, 1).intersection(inner);
        let key = super::keymap::pretty(n.key);
        let line = Line::from(vec![
            Span::styled(format!("{key:>5} "), bold(ACCENT)),
            Span::styled("→ ", subtle()),
            Span::styled(
                truncate(&n.desc, col_w as usize - 9),
                if n.group { bold(MAUVE) } else { theme::text() },
            ),
        ]);
        f.render_widget(Paragraph::new(line), cell);
    }
}

/// Body of the built-in tabs (`tools::View::draw`).
pub(super) fn draw_builtin(f: &mut Frame, app: &mut App, body: Rect) {
    {
        match app.tab {
            Tab::Server => draw_server(f, app, body),
            Tab::Sync => draw_sync(f, app, body),
            Tab::Ports => draw_ports(f, app, body),
            Tab::Run => draw_run(f, app, body),
            Tab::Clean => draw_clean(f, app, body),
            Tab::Monitor => super::monitor::draw(f, app, body),
            Tab::Security => super::security::draw(f, app, body),
            Tab::Repos => super::repos::draw(f, app, body),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- chrome

/// The top bar: the devcmd segment, then the toolbar (like a tabline).
fn draw_tabline(f: &mut Frame, app: &mut App, area: Rect, shape: super::layout::Sidebar) {
    f.buffer_mut().set_style(area, Style::new().bg(MANTLE));
    let breadcrumb = shape == super::layout::Sidebar::Expanded;
    // Sidebar hidden: ☰ opens it for the keyboard.
    let menu = if shape == super::layout::Sidebar::Hidden {
        format!(" {} ", icon("\u{f0c9}", "☰", "="))
    } else {
        String::new()
    };
    let mw = menu.chars().count() as u16;
    if mw > 0 {
        let r = Rect { width: mw, ..area };
        f.render_widget(
            Paragraph::new(Span::styled(menu, Style::new().fg(SUBTLE))),
            r,
        );
        app.hits.push((r, Hit::Action("win.explorer")));
    }
    let area = Rect {
        x: area.x + mw,
        width: area.width.saturating_sub(mw),
        ..area
    };
    let logo = theme::bar_segments(
        &[(format!("{}devcmd", icon("\u{f489} ", "◆ ", "")), ACCENT)],
        false,
    );
    let w: u16 = logo.iter().map(|s| s.width() as u16).sum();
    f.render_widget(Paragraph::new(Line::from(logo)), area);
    let rest = Rect {
        x: area.x + w,
        width: area.width.saturating_sub(w),
        ..area
    };
    if !breadcrumb {
        return draw_toolbar(f, app, rest);
    }
    // Next to the expanded sidebar: where you are, and the launcher.
    let line = super::app::sidebar::breadcrumb(app, rest);
    f.render_widget(Paragraph::new(line), rest);
    let more = format!(" / {} ", icon("\u{f002} tools", "tools", "tools"));
    let mw = more.chars().count() as u16;
    let mr = Rect::new(area.right().saturating_sub(mw + 1), area.y, mw, 1);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(more, Style::new().fg(SUBTLE)))),
        mr,
    );
    app.hits
        .push((mr, Hit::Key(KeyCode::Char('/'), KeyModifiers::NONE)));
    let rule = Rect::new(f.area().x, area.y + 1, f.area().width, 1).intersection(f.area());
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(rule.width as usize),
            Style::new().fg(BORDER),
        )),
        rule,
    );
}

/// The mode word of the statusline (like Neovim's NORMAL / INSERT) and its colour.
fn mode_word(app: &App) -> (&'static str, ratatui::style::Color) {
    let (chain, overlay) = app.key_chain();
    match chain.first().map(String::as_str) {
        _ if !app.seq.is_empty() => ("PENDING", YELLOW),
        _ if app.sidebar.focused && !overlay => ("TOOLS", MAUVE),
        Some("palette" | "launcher") if overlay => ("COMMAND", PEACH),
        Some("help") if overlay => ("HELP", MAUVE),
        Some("picker") if overlay => ("THEMES", MAUVE),
        Some("prompt" | "form" | "editor" | "filter" | "text") if overlay => ("INSERT", GREEN),
        Some(_) if overlay => ("GIT", TEAL),
        _ => ("NORMAL", ACCENT),
    }
}

/// The statusline (lualine-like): mode and tool on the left, repository and
/// branch, background jobs; conflicts, the server, the device, notifications
/// and the time on the right. Honours `[tui] statusline`.
fn draw_statusline(f: &mut Frame, app: &mut App, area: Rect) {
    f.buffer_mut().set_style(area, Style::new().bg(MANTLE));
    let look = theme::look();
    let (word, color) = mode_word(app);
    let mut place = app.tab.label().to_uppercase();
    if app.focus == Focus::Detail && !matches!(app.tab, Tab::Start) {
        place.push_str(&format!(" {} DETAIL", icon("\u{e0b1}", "›", ">")));
    }
    if app.layout.prefs(app.tab.tool().id).maximized {
        place.push_str(&format!(" {}", icon("\u{f065}", "⤢", "[max]")));
    }
    let glyph = app.tab.tool().glyph();
    let tool = if glyph.is_empty() {
        place
    } else {
        format!("{glyph} {place}")
    };
    let mut parts = vec![(word.to_string(), color), (tool, BORDER)];
    // Repository and branch: a segment of their own with powerline, text otherwise.
    let repo = app.repo.is_some().then(|| {
        let branch = if app.status.branch.is_empty() {
            "…".to_string()
        } else {
            app.status.branch.clone()
        };
        (app.repo_name.clone(), branch)
    });
    if let (Some((name, branch)), theme::Statusline::Powerline) = (&repo, look.statusline) {
        parts.push((
            format!("{name} {}{branch}", icon("\u{e0a0} ", "⎇ ", "@")),
            SELECTION,
        ));
    }
    let mut left = theme::bar_segments(&parts, false);
    // The tool segment reads as text on the bar colour, not as a pill.
    for s in left
        .iter_mut()
        .filter(|s| s.style.bg == Some(BORDER) || s.style.bg == Some(SELECTION))
    {
        if s.content.trim().is_empty()
            || s.content
                .chars()
                .all(|c| ('\u{e0b0}'..='\u{e0b3}').contains(&c))
        {
            continue;
        }
        s.style = s.style.fg(TEXT);
    }
    left.push(Span::raw(" "));
    match &repo {
        Some((name, branch)) => {
            if look.statusline != theme::Statusline::Powerline {
                left.push(Span::styled(format!("{name} "), bold(TEXT)));
                left.push(Span::styled(
                    format!("{}{branch}", icon("\u{e0a0} ", "⎇ ", "@")),
                    bold(MAUVE),
                ));
            }
            match &app.status.upstream {
                Some(_) if app.status.ahead == 0 && app.status.behind == 0 => {
                    left.push(Span::styled(
                        format!(" {}", icon("\u{f00c}", "✓", "=")),
                        Style::new().fg(GREEN),
                    ))
                }
                Some(_) => {
                    if app.status.ahead > 0 {
                        left.push(Span::styled(
                            format!(" {}{}", icon("↑", "↑", "+"), app.status.ahead),
                            bold(GREEN),
                        ));
                    }
                    if app.status.behind > 0 {
                        left.push(Span::styled(
                            format!(" {}{}", icon("↓", "↓", "-"), app.status.behind),
                            bold(RED),
                        ));
                    }
                }
                None => left.push(Span::styled(" no upstream", subtle())),
            }
            let changed = app.status.files.len();
            if changed > 0 {
                left.push(Span::styled(
                    format!("  {} {changed}", icon("\u{f044}", "✎", "~")),
                    Style::new().fg(YELLOW),
                ));
            }
        }
        None => left.push(Span::styled(
            crate::tui::ui::truncate(&app.cwd.display().to_string(), 40),
            subtle(),
        )),
    }
    if !app.seq.is_empty() {
        let typed: String = app.seq.iter().map(|k| super::keymap::pretty(*k)).collect();
        left.push(Span::styled(format!("  {typed}"), bold(YELLOW)));
    }
    if !app.jobs.is_empty() {
        left.push(Span::styled(
            format!(
                "  {} {}",
                SPINNER[app.spinner % SPINNER.len()],
                app.jobs.join(", ")
            ),
            Style::new().fg(YELLOW),
        ));
    }

    // Right: (text, colour, click) segments.
    let mut segs: Vec<(String, ratatui::style::Color, Option<Hit>)> = Vec::new();
    if !app.conflicts.is_empty() {
        let n = app.conflicts.len();
        segs.push((
            format!(
                "{} {n} conflict{}",
                theme::State::Warn.glyph(),
                if n == 1 { "" } else { "s" }
            ),
            PEACH,
            Some(Hit::Tab(Tab::Sync)),
        ));
    }
    if let Some(s) = &app.server {
        segs.push((
            format!("{} :{}", icon("\u{f233}", "●", "*"), s.options.port),
            GREEN,
            None,
        ));
    }
    if app.notes.unread > 0 {
        segs.push((
            format!("{} {}", icon("\u{f0f3}", "●", "!"), app.notes.unread),
            PEACH,
            Some(Hit::Key(KeyCode::Char('N'), KeyModifiers::NONE)),
        ));
    }
    segs.push((
        format!("{}{}", icon("\u{f108} ", "", ""), app.cfg.device_name()),
        SELECTION,
        None,
    ));
    segs.push((clock(), ACCENT, None));
    let pairs: Vec<(String, ratatui::style::Color)> =
        segs.iter().map(|(t, c, _)| (t.clone(), *c)).collect();
    let mut right = theme::bar_segments(&pairs, true);
    for s in right.iter_mut().filter(|s| s.style.bg == Some(SELECTION)) {
        if !s
            .content
            .chars()
            .all(|c| ('\u{e0b0}'..='\u{e0b3}').contains(&c))
        {
            s.style = s.style.fg(TEXT);
        }
    }
    let right_w: u16 = right.iter().map(|s| s.width() as u16).sum::<u16>() + 1;
    // Click areas: each segment's width as bar_segments lays it out.
    let w_of = |n: usize| -> u16 {
        theme::bar_segments(&pairs[..n], true)
            .iter()
            .map(|s| s.width() as u16)
            .sum()
    };
    let x0 = area.right().saturating_sub(right_w);
    for (i, (_, _, hit)) in segs.iter().enumerate() {
        if let Some(h) = hit {
            let (a, b) = (w_of(i), w_of(i + 1));
            app.hits.push((Rect::new(x0 + a, area.y, b - a, 1), *h));
        }
    }
    right.push(Span::raw(" "));
    let left_area = Rect {
        width: area.width.saturating_sub(right_w + 1),
        ..area
    };
    f.render_widget(
        Paragraph::new(Line::from(theme::fit_spans(left, left_area.width as usize))),
        left_area,
    );
    f.render_widget(
        Paragraph::new(Line::from(right)).alignment(Alignment::Right),
        area,
    );
}

/// Local time `HH:MM` for the statusline.
fn clock() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::util::local_datetime(now).1
}

/// The toolbar: pinned tools, then the open tool that is not pinned (a
/// temporary slot, italic), then `/ more` for the launcher.
fn draw_toolbar(f: &mut Frame, app: &mut App, area: Rect) {
    let tools = app.toolbar_tools();
    let pinned = app.toolbar.len();
    let more = format!(" / {} ", icon("\u{f002} more", "more", "more"));
    let label = |t: &super::tools::Tool| {
        let g = t.glyph();
        if g.is_empty() {
            t.title.to_string()
        } else {
            format!("{g} {}", t.title)
        }
    };
    // The leader sequence opening each tool (`gs`), shown small before its name.
    let seqs: Vec<String> = tools
        .iter()
        .map(|t| {
            app.tool_keys(t.id)
                .map(|k| format!("{k} "))
                .unwrap_or_default()
        })
        .collect();
    let width = |pad: usize, titles: bool| -> usize {
        tools
            .iter()
            .zip(&seqs)
            .map(|(t, k)| {
                k.chars().count() + if titles { label(t).chars().count() } else { 0 } + 2 * pad + 4
            })
            .sum::<usize>()
            + more.chars().count()
            + 6
    };
    // Too narrow: less padding, then only the keys of inactive tools.
    let compact = theme::look().compact();
    let (pad, keys_only) = if !compact && width(2, true) <= area.width as usize {
        ("  ", false)
    } else if width(1, true) <= area.width as usize {
        (" ", false)
    } else {
        (" ", true)
    };
    let mut x = area.x + 1;
    let mut spans = vec![Span::raw(" ")];
    for (i, tool) in tools.iter().enumerate() {
        if x >= area.right() {
            break;
        }
        if i == pinned {
            spans.push(Span::styled("│", Style::new().fg(BORDER)));
            x += 1;
        }
        let tab = tool.tab();
        let badge = super::app::sidebar::badge(app, tool)
            .map(|(n, _)| format!(" {n}"))
            .unwrap_or_default();
        let active = tool.id == app.tab.tool().id;
        let temporary = i >= pinned;
        let title = if keys_only && !active {
            tool.glyph().to_string()
        } else {
            label(tool)
        };
        let key = &seqs[i];
        let mut title_style = if active {
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(SUBTLE)
        };
        if temporary {
            title_style = title_style.add_modifier(Modifier::ITALIC);
        }
        let parts = [
            Span::styled(
                format!("{pad}{key}"),
                Style::new()
                    .fg(if active { ACCENT } else { OVERLAY })
                    .add_modifier(Modifier::DIM),
            ),
            Span::styled(title, title_style),
            Span::styled(
                format!("{badge}{pad}"),
                Style::new()
                    .fg(if tab == Some(Tab::Sync) {
                        PEACH
                    } else {
                        YELLOW
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        let w: u16 = parts.iter().map(|p| p.width() as u16).sum();
        spans.extend(parts);
        app.hits
            .push((Rect::new(x, area.y, w, 1), Hit::Tool(tool.id)));
        x += w;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    // `/ more` at the right end.
    let mw = more.chars().count() as u16;
    let mr = Rect::new(area.right().saturating_sub(mw + 1), area.y, mw, 1);
    if mr.x >= x {
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                more,
                Style::new().fg(SUBTLE),
            )])),
            mr,
        );
        app.hits
            .push((mr, Hit::Key(KeyCode::Char('/'), KeyModifiers::NONE)));
    }
    // Rule separating the toolbar from the content, accented below the active tool.
    let rule = Rect::new(f.area().x, area.y + 1, f.area().width, 1).intersection(f.area());
    f.render_widget(
        Paragraph::new(Line::styled(
            "─".repeat(rule.width as usize),
            Style::new().fg(BORDER),
        )),
        rule,
    );
    let active = app.tab.tool().id;
    if let Some((r, _)) = app
        .hits
        .iter()
        .find(|(_, h)| matches!(h, Hit::Tool(id) if *id == active))
    {
        let line = Rect::new(r.x, rule.y, r.width, 1).intersection(rule);
        f.render_widget(
            Paragraph::new(Line::styled(
                "━".repeat(line.width as usize),
                Style::new().fg(ACCENT),
            )),
            line,
        );
    }
}

/// The bottom row (like Neovim's command line): the keys of the tool, help
/// and quit on the right.
fn draw_hints(f: &mut Frame, app: &mut App, area: Rect) {
    let key_style = theme::key_style();
    let mut spans = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    // Help and quit as they are mapped now.
    let lhs = |a: &str| app.keys.lhs_of(a, &["normal"]).map(|k| app.keys.pretty(&k));
    let (help_k, quit_k) = (lhs("help"), lhs("quit"));
    let help_w = help_k.as_ref().map_or(0, |k| k.chars().count() as u16 + 8);
    let quit_w = quit_k.as_ref().map_or(0, |k| k.chars().count() as u16 + 8);
    let right_w = help_w + quit_w;
    let hints = app.hints();
    let keys = app.hint_keys(&hints);
    for (h, key) in hints.into_iter().zip(keys) {
        // The key the hint's action is mapped to now; unmapped actions are left out.
        let Some(key) = key else { continue };
        let w = (key.chars().count() + h.label.chars().count() + 3) as u16;
        if x + w > area.right().saturating_sub(right_w) {
            break;
        }
        spans.push(Span::styled(format!(" {key} "), key_style));
        spans.push(Span::styled(format!(" {}", h.label), subtle()));
        app.hits
            .push((Rect::new(x, area.y, w, 1), Hit::Key(h.code, h.mods)));
        spans.push(Span::raw("   "));
        x += w + 3;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let mut right = vec![];
    if let Some(k) = &help_k {
        right.extend([
            Span::styled(format!(" {k} "), key_style),
            Span::styled(" help  ", subtle()),
        ]);
    }
    if let Some(k) = &quit_k {
        right.extend([
            Span::styled(format!(" {k} "), key_style),
            Span::styled(" quit ", subtle()),
        ]);
    }
    let r = Rect::new(area.right().saturating_sub(right_w), area.y, right_w, 1);
    f.render_widget(
        Paragraph::new(Line::from(right)).alignment(Alignment::Right),
        r,
    );
    if help_k.is_some() {
        app.hits.push((
            Rect::new(r.x, r.y, help_w, 1),
            Hit::Key(KeyCode::Char('?'), KeyModifiers::NONE),
        ));
    }
    if quit_k.is_some() {
        app.hits.push((
            Rect::new(r.x + help_w, r.y, quit_w, 1),
            Hit::Key(KeyCode::Char('q'), KeyModifiers::NONE),
        ));
    }
}

fn draw_toast(f: &mut Frame, app: &App, body: Rect) {
    let Some(t) = &app.toast else { return };
    let (icon, color) = match t.level {
        Level::Info => (icon("\u{f05a}", "ℹ", "i"), ACCENT),
        Level::Success => (icon("\u{f00c}", "✓", "ok"), GREEN),
        Level::Error => (icon("\u{f00d}", "✗", "x"), RED),
    };
    let text: String = t.text.chars().take(200).collect();
    let max_w = (body.width * 2 / 3).max(20);
    let w = (text.chars().count() as u16 + 6).min(max_w);
    let lines = ((text.chars().count() as u16 + 3) / (w.saturating_sub(4)).max(1) + 1).min(4);
    let area = Rect::new(
        body.right().saturating_sub(w),
        body.bottom().saturating_sub(lines + 2),
        w,
        lines + 2,
    );
    f.render_widget(Clear, area);
    let block = theme::float_frame().border_style(Style::new().fg(color));
    let p = Paragraph::new(Line::from(vec![
        Span::styled(format!("{icon} "), bold(color)),
        Span::styled(text, theme::text()),
    ]))
    .wrap(Wrap { trim: true })
    .block(block);
    f.render_widget(p, area);
}

/// A pane title: the name on the left, counts or state on the right.
pub(super) struct Title {
    pub left: Line<'static>,
    pub right: Option<Line<'static>>,
}

impl Title {
    /// The title for a pane `width` columns wide: the right part is cut
    /// (`…`) so it never covers the name, and dropped when too little room is left.
    pub fn fit(mut self, width: u16) -> Title {
        let room = (width as usize).saturating_sub(self.left.width() + 4);
        if let Some(r) = self.right.take() {
            if r.width() <= room {
                self.right = Some(r);
            } else if room >= 8 {
                let style = r.style;
                let mut spans = theme::fit_spans(r.spans, room - 1);
                spans.push(Span::raw(" "));
                self.right = Some(Line::from(spans).style(style));
            }
        }
        self
    }
}

impl From<Line<'static>> for Title {
    fn from(left: Line<'static>) -> Title {
        Title { left, right: None }
    }
}

impl From<&str> for Title {
    fn from(s: &str) -> Title {
        Title {
            left: Line::raw(s.to_string()),
            right: None,
        }
    }
}

/// The frame of every pane: `[tui] border`, the accent colour when focused,
/// the title on the left and its counts on the right.
pub(super) fn pane_block(title: impl Into<Title>, focused: bool) -> Block<'static> {
    let t = title.into();
    let mut b = theme::pane_frame()
        .border_style(theme::border(focused))
        .title(t.left)
        .padding(theme::pane_padding());
    if let Some(r) = t.right {
        b = b.title(r.right_aligned());
    }
    b
}

/// `text` as a pane title (bold accent when focused) with `extra` – counts,
/// state, a hint – right-aligned in quiet colours.
pub(super) fn title_line(text: &str, extra: Option<String>, focused: bool) -> Title {
    let mark = if focused {
        icon("\u{f054} ", "▸ ", "> ")
    } else {
        ""
    };
    let left = Line::from(vec![Span::styled(
        format!(" {mark}{text} "),
        theme::title(focused),
    )]);
    let right = extra.filter(|e| !e.is_empty()).map(|e| {
        Line::from(Span::styled(
            format!(" {e} "),
            Style::new().fg(if focused { SUBTLE } else { OVERLAY }),
        ))
    });
    Title { left, right }
}

/// Splits the body into list and detail panes (`list_pct` = the list's
/// share): the shared layout decides side by side, stacked, tabs or
/// maximised, and applies the focus and the user's size (layout.rs).
pub(super) fn split(area: Rect, list_pct: u16) -> (Rect, Rect) {
    super::layout::split(area, list_pct)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_list(
    f: &mut Frame,
    app: &mut App,
    id: ListId,
    area: Rect,
    block: Block<'static>,
    items: Vec<ListItem<'static>>,
    focused: bool,
    empty: &str,
) {
    let inner = block.inner(area);
    if items.is_empty() {
        let msg = empty_state(empty, app.spinner);
        let pad = (inner.height as usize).saturating_sub(msg.len()) / 3;
        let lines: Vec<Line> = std::iter::repeat_n(Line::raw(""), pad).chain(msg).collect();
        f.render_widget(
            Paragraph::new(lines)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .block(block),
            area,
        );
        app.hits.push((inner, Hit::List(id)));
        return;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(if focused || !theme::look().cursorline {
            selected()
        } else {
            Style::new().bg(SELECTION)
        })
        .highlight_symbol(Line::styled(
            if focused { "▌ " } else { "  " },
            Style::new().fg(ACCENT),
        ))
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .scroll_padding(2);
    let pane = app.pane_mut(id);
    f.render_stateful_widget(list, area, &mut pane.state);
    let (len, offset) = (pane.len, pane.state.offset());
    if len > inner.height as usize {
        let mut sb =
            ScrollbarState::new(len.saturating_sub(inner.height as usize)).position(offset);
        f.render_stateful_widget(
            theme::scrollbar(focused),
            area.inner(ratatui::layout::Margin {
                horizontal: 0,
                vertical: 1,
            }),
            &mut sb,
        );
    }
    app.hits.push((inner, Hit::List(id)));
    app.list_areas.push((id, inner));
}

/// What an empty list says, in one visual language: a loading line with a
/// spinner (text ending in `…`), an error (`✗ …`), a success (`✓ …`) or a
/// message; further lines (or the part after ` – `) are hints, where
/// `k label · k label` shows the keys like the footer does.
pub(super) fn empty_state(text: &str, spinner: usize) -> Vec<Line<'static>> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    let (first, inline_hint) = match first.split_once(" – ") {
        Some((a, b)) => (a, Some(b)),
        None => (first, None),
    };
    let mut out = Vec::new();
    if let Some(rest) = first.strip_prefix("✗ ") {
        out.push(Line::from(theme::State::Err.label(rest)));
    } else if let Some(rest) = first.strip_prefix("✓ ") {
        out.push(Line::from(theme::State::Ok.label(rest)));
    } else if first.ends_with('…') {
        out.push(Line::from(vec![
            Span::styled(
                format!("{} ", SPINNER[spinner % SPINNER.len()]),
                bold(YELLOW),
            ),
            Span::styled(first.to_string(), subtle()),
        ]));
    } else if is_key_list(first) {
        out.push(Line::styled("Nothing here yet", bold(SUBTLE)));
        out.push(Line::raw(""));
        out.push(key_line(first));
    } else {
        out.push(Line::styled(first.to_string(), bold(SUBTLE)));
    }
    let hints: Vec<&str> = inline_hint.into_iter().chain(lines).collect();
    if !hints.is_empty() {
        out.push(Line::raw(""));
    }
    for h in hints {
        out.push(if is_key_list(h) {
            key_line(h)
        } else {
            Line::styled(h.trim().to_string(), Style::new().fg(OVERLAY))
        });
    }
    out
}

/// `b build · t test`: every part starts with a short key.
fn is_key_list(s: &str) -> bool {
    let parts: Vec<&str> = s.split(" · ").collect();
    let key = |k: &str| {
        k.chars().count() == 1
            || k.contains('+')
            || k.starts_with('^')
            || k.starts_with('<')
            || ["esc", "tab", "enter", "space"].contains(&k)
    };
    parts.iter().all(|p| {
        p.trim()
            .split_once(' ')
            .is_some_and(|(k, rest)| !rest.is_empty() && key(k))
    })
}

/// Keys and labels styled like the footer.
fn key_line(s: &str) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, p) in s.split(" · ").enumerate() {
        if i > 0 {
            spans.push(Span::raw("   "));
        }
        let (k, label) = p.trim().split_once(' ').unwrap_or((p, ""));
        spans.push(Span::styled(format!(" {k} "), theme::key_style()));
        spans.push(Span::styled(format!(" {label}"), subtle()));
    }
    Line::from(spans)
}

/// The rows of a long list that fit into `height`: moves the pane's scroll
/// offset like a `List` would (selection visible, two rows of padding) and
/// returns the visible range. Build only those rows, then [`render_window`].
pub(super) fn list_window(
    app: &mut App,
    id: ListId,
    height: u16,
    total: usize,
) -> std::ops::Range<usize> {
    let pane = app.pane_mut(id);
    let h = height as usize;
    if h == 0 || total == 0 {
        return 0..0;
    }
    let sel = pane.selected();
    let pad = 2.min(h.saturating_sub(1) / 2);
    let mut off = pane.state.offset();
    if sel < off + pad {
        off = sel.saturating_sub(pad);
    }
    if sel + pad >= off + h {
        off = (sel + pad + 1).saturating_sub(h);
    }
    off = off.min(total.saturating_sub(h));
    *pane.state.offset_mut() = off;
    off..(off + h).min(total)
}

/// Draws the visible rows of a long list (`items` = the rows of `window`
/// from [`list_window`]) – virtualised: a 20 000 commit log costs as much as
/// one screen. Looks and behaves like [`render_list`].
#[allow(clippy::too_many_arguments)]
pub(super) fn render_window(
    f: &mut Frame,
    app: &mut App,
    id: ListId,
    area: Rect,
    block: Block<'static>,
    items: Vec<ListItem<'static>>,
    window: std::ops::Range<usize>,
    focused: bool,
    empty: &str,
) {
    let inner = block.inner(area);
    let pane = app.pane_mut(id);
    let (total, sel) = (pane.len, pane.selected());
    if total == 0 || items.is_empty() {
        return render_list(f, app, id, area, block, items, focused, empty);
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(if focused || !theme::look().cursorline {
            selected()
        } else {
            Style::new().bg(SELECTION)
        })
        .highlight_symbol(Line::styled(
            if focused { "▌ " } else { "  " },
            Style::new().fg(ACCENT),
        ))
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always);
    let mut state = ListState::default().with_selected(sel.checked_sub(window.start));
    f.render_stateful_widget(list, area, &mut state);
    if total > inner.height as usize {
        let mut sb =
            ScrollbarState::new(total.saturating_sub(inner.height as usize)).position(window.start);
        f.render_stateful_widget(
            theme::scrollbar(false),
            area.inner(ratatui::layout::Margin {
                horizontal: 0,
                vertical: 1,
            }),
            &mut sb,
        );
    }
    app.hits.push((inner, Hit::List(id)));
    app.list_areas.push((id, inner));
}

pub(super) fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Detail;
    let total = app.detail.lines.len();
    let mut title = title_line(&app.detail.title, None, focused);
    if let Some(st) = app.detail.stats {
        title.right = Some(Line::from(vec![
            Span::styled(format!(" +{}", st.added), bold(GREEN)),
            Span::styled(format!(" −{} ", st.removed), bold(RED)),
        ]));
    }
    let block = pane_block(title, focused).padding(Padding::new(1, 1, 0, 0));
    let block = if total > 0 && !app.detail.wrap {
        block.title_bottom(
            Line::styled(format!(" {total} lines "), Style::new().fg(OVERLAY)).right_aligned(),
        )
    } else {
        block
    };
    let inner = block.inner(area);
    app.detail.height = inner.height as usize;
    if total == 0 {
        let msg = empty_state("Nothing selected – pick an entry in the list", app.spinner);
        let pad = (inner.height as usize).saturating_sub(msg.len()) / 3;
        let lines: Vec<Line> = std::iter::repeat_n(Line::raw(""), pad).chain(msg).collect();
        f.render_widget(
            Paragraph::new(lines)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .block(block),
            area,
        );
        app.hits.push((inner, Hit::Detail));
        return;
    }
    let total = if app.detail.wrap {
        // Rows after wrapping, so scrolling reaches the end of long paragraphs.
        let w = inner.width.max(1) as usize;
        app.detail.rows = app
            .detail
            .lines
            .iter()
            .map(|l| l.width().div_ceil(w).max(1))
            .sum();
        app.detail.rows
    } else {
        total
    };
    app.detail.scroll_by(0);
    let start = app.detail.scroll.min(total);
    if app.detail.wrap {
        f.render_widget(
            Paragraph::new(app.detail.lines.clone())
                .wrap(Wrap { trim: false })
                .scroll((start as u16, 0))
                .block(block),
            area,
        );
    } else {
        let end = (start + inner.height as usize).min(total);
        let visible: Vec<Line> = app.detail.lines[start..end].to_vec();
        // Tinted rows (added/removed lines, banners) span the whole pane width.
        let row = Rect {
            x: inner.x.saturating_sub(1),
            width: inner.width + 2,
            ..inner
        };
        for (i, l) in visible.iter().enumerate() {
            if let Some(bg) = l.style.bg {
                f.buffer_mut().set_style(
                    Rect {
                        y: row.y + i as u16,
                        height: 1,
                        ..row
                    },
                    Style::new().bg(bg),
                );
            }
        }
        f.render_widget(Paragraph::new(visible).block(block), area);
    }
    if total > inner.height as usize {
        let mut sb =
            ScrollbarState::new(total.saturating_sub(inner.height as usize)).position(start);
        f.render_stateful_widget(
            theme::scrollbar(focused),
            area.inner(ratatui::layout::Margin {
                horizontal: 0,
                vertical: 1,
            }),
            &mut sb,
        );
    }
    app.hits.push((inner, Hit::Detail));
}

// ---------------------------------------------------------------- tabs

fn draw_no_repo(f: &mut Frame, app: &mut App, area: Rect) {
    let lines = vec![
        Line::raw(""),
        Line::styled("Not a git repository", bold(YELLOW)),
        Line::raw(""),
        Line::styled(app.cwd.display().to_string(), subtle()),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" i ", pill(ACCENT)),
            Span::styled("  run git init here", theme::text()),
        ]),
        Line::from(vec![
            Span::styled(" 6 ", pill(ACCENT)),
            Span::styled(
                "  LAN server: serve, discover and clone repositories",
                theme::text(),
            ),
        ]),
    ];
    let block = pane_block(title_line(app.tab.title(), None, true), false);
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .block(block),
        area,
    );
}

pub(super) fn ago(ts: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let d = now.saturating_sub(ts);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86400 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}

fn draw_server(f: &mut Frame, app: &mut App, area: Rect) {
    let [top, mid, bottom] = Layout::vertical([
        Constraint::Length(7),
        Constraint::Min(5),
        Constraint::Length(7),
    ])
    .spacing(1)
    .areas(area);

    // This device: always server and client.
    let running = app.server_running();
    let addr = crate::util::primary_ip()
        .map(|ip| format!("{ip}:{}", app.cfg.server.port))
        .unwrap_or_else(|| format!("port {}", app.cfg.server.port));
    let state = if app.server_external {
        theme::badge(
            &format!(
                "{} ONLINE · background service",
                theme::State::Running.glyph()
            ),
            GREEN,
        )
    } else if app.server.is_some() {
        theme::badge(
            &format!(
                "{} ONLINE · while the TUI is open",
                theme::State::Running.glyph()
            ),
            YELLOW,
        )
    } else {
        theme::badge(&format!("{} OFFLINE", theme::State::Off.glyph()), SUBTLE)
    };
    let paired = app.cfg.peers.len();
    let key = |k: &str| {
        Span::styled(
            format!(" {k} "),
            Style::new()
                .bg(SELECTION)
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD),
        )
    };
    let mut lines = vec![
        Line::from(vec![
            state,
            Span::styled(format!("  {}", app.cfg.device_name()), bold(TEXT)),
            Span::styled(format!("   {addr}"), subtle()),
        ]),
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                format!(
                    "{paired} paired device{}",
                    if paired == 1 { "" } else { "s" }
                ),
                theme::text(),
            ),
            Span::styled(
                "   ·   repositories and vaults of this device are reachable for them",
                subtle(),
            ),
        ]),
        Line::from(vec![
            key("p"),
            Span::styled(" pair a new device   ", subtle()),
            key("j"),
            Span::styled(" enter the code shown on another device", subtle()),
        ]),
    ];
    if app.server.is_some() {
        lines.push(Line::styled(
            "Background service not running – devcmd service install keeps this device reachable",
            Style::new().fg(YELLOW),
        ));
    }
    let block = pane_block(title_line("This device", None, false), false);
    f.render_widget(Paragraph::new(lines).block(block), top);

    // Devices and their repositories.
    let [servers_area, repos_area] =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)])
            .spacing(1)
            .areas(mid);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .servers
        .iter()
        .map(|s| {
            let nearby = icon("\u{f1eb} ", "◆ ", "? ");
            let (dot, note) = if s.local {
                (
                    (if running {
                        theme::State::Running
                    } else {
                        theme::State::Off
                    })
                    .span(),
                    Span::styled("this device", Style::new().fg(ACCENT)),
                )
            } else if s.paired() {
                if s.online {
                    (
                        theme::State::Running.span(),
                        Span::styled("paired · online", Style::new().fg(GREEN)),
                    )
                } else {
                    (
                        theme::State::Off.span(),
                        Span::styled("paired · not seen", subtle()),
                    )
                }
            } else if s.id.is_empty() {
                (
                    Span::styled(nearby, bold(MAUVE)),
                    Span::styled("manual login", subtle()),
                )
            } else {
                (
                    Span::styled(nearby, bold(PEACH)),
                    Span::styled("nearby · not paired", Style::new().fg(PEACH)),
                )
            };
            let name_w = (servers_area.width as usize)
                .saturating_sub(4 + 2 + 20 + 2)
                .clamp(8, 24);
            ListItem::new(Line::from(vec![
                dot,
                Span::styled(format!("{} ", theme::fit(&s.name, name_w)), bold(TEXT)),
                note,
            ]))
        })
        .collect();
    let scanning = app.jobs.iter().any(|j| j == "scan");
    let extra = Some(if scanning {
        "scanning…".into()
    } else {
        format!("{paired} paired")
    });
    let block = pane_block(title_line("Devices", extra, focused), focused);
    render_list(
        f,
        app,
        ListId::Servers,
        servers_area,
        block,
        items,
        focused,
        "No devices",
    );

    let rfocused = app.focus == Focus::Detail;
    let items: Vec<ListItem> = app
        .remote_repos
        .iter()
        .map(|r| {
            let mut spans = vec![Span::styled(r.name.clone(), bold(TEXT))];
            if let Some(h) = &r.head {
                spans.push(Span::styled(format!("  {h}"), Style::new().fg(MAUVE)));
            }
            if let Some(ts) = r.last_activity {
                spans.push(Span::styled(format!("  {}", ago(ts)), subtle()));
            }
            if let Some(c) = &r.last_commit {
                spans.push(Span::styled(format!("  {c}"), theme::text()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let loading = app.jobs.iter().any(|j| j == "repos");
    let empty = match (&app.remote_error, loading) {
        (_, true) => "loading…".to_string(),
        (Some(e), _) => format!("✗ {e}"),
        (None, _)
            if app
                .selected_server()
                .is_some_and(|s| !s.local && !s.paired() && !s.id.is_empty()) =>
        {
            "Not paired yet – press p here and enter the code there (or j for a code shown there)"
                .to_string()
        }
        (None, _) => "No repositories yet – press S to share the current one".to_string(),
    };
    let title = app
        .selected_server()
        .map(|s| format!("Repositories · {}", s.name))
        .unwrap_or_else(|| "Repositories".into());
    let mut stats = String::new();
    if let Some(st) = &app.remote_stats {
        use crate::sysinfo::human_bytes;
        stats.push_str(&format!(
            "CPU {:.0}% · RAM {} / {} · {} free · up {}",
            st.cpu_share() * 100.0,
            human_bytes(st.mem_used()),
            human_bytes(st.mem_total),
            human_bytes(st.disk_free),
            crate::sysinfo::human_uptime(st.uptime)
        ));
        if !app.remote_history.is_empty() && repos_area.width > 110 {
            stats.push_str(&format!(
                " · 1 h {}",
                crate::health::sparkline(&app.remote_history, 20)
            ));
        }
    }
    let block = pane_block(
        title_line(&title, Some(stats), rfocused).fit(repos_area.width),
        rfocused,
    );
    render_list(
        f,
        app,
        ListId::Repos,
        repos_area,
        block,
        items,
        rfocused,
        &empty,
    );

    // Activity log.
    let log: Vec<Line> = {
        let l = app.server_log.lock().unwrap();
        let h = bottom.height.saturating_sub(2) as usize;
        l.iter()
            .rev()
            .take(h)
            .rev()
            .map(|s| activity_line(s))
            .collect()
    };
    let log = if log.is_empty() {
        vec![Line::styled("No activity yet", subtle())]
    } else {
        log
    };
    f.render_widget(
        Paragraph::new(log).block(pane_block(title_line("Activity", None, false), false)),
        bottom,
    );
}

/// Error lines of devices that could not be asked, above a list.
pub(super) fn error_lines(errors: &[String]) -> Vec<Line<'static>> {
    errors
        .iter()
        .map(|e| {
            Line::from(vec![
                Span::styled("! ", bold(PEACH)),
                Span::styled(e.clone(), subtle()),
            ])
        })
        .collect()
}

pub(super) fn with_errors(area: Rect, errors: &[String]) -> (Option<Rect>, Rect) {
    if errors.is_empty() {
        return (None, area);
    }
    let h = errors.len().min(4) as u16;
    let [top, rest] = Layout::vertical([Constraint::Length(h), Constraint::Min(4)]).areas(area);
    (Some(top), rest)
}

pub(super) fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!(
            "{}…",
            s.chars().take(n.saturating_sub(1)).collect::<String>()
        )
    }
}

fn draw_ports(f: &mut Frame, app: &mut App, area: Rect) {
    let (top, rest) = with_errors(area, &app.port_errors);
    if let Some(top) = top {
        f.render_widget(Paragraph::new(error_lines(&app.port_errors)), top);
    }
    let (list_area, detail_area) = split(rest, 55);
    let focused = app.focus == Focus::List;
    let rows: Vec<_> = app.visible_ports().into_iter().cloned().collect();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| {
            let mut spans = vec![
                Span::styled(
                    format!("{} ", theme::fit(&r.device, 12)),
                    Style::new().fg(if r.slug.is_some() { MAUVE } else { SUBTLE }),
                ),
                Span::styled(
                    format!("{}  ", theme::fit_right(&r.l.port.to_string(), 5)),
                    bold(ACCENT),
                ),
                Span::styled(
                    theme::fit(&r.what(), 18),
                    if r.l.dev {
                        bold(TEXT)
                    } else {
                        Style::new().fg(TEXT)
                    },
                ),
            ];
            if let Some(d) = &r.l.dir {
                let short = std::path::Path::new(d)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                spans.push(Span::styled(format!(" {short}"), subtle()));
            }
            match app.forwarded(r) {
                Some(local) => spans.push(Span::styled(
                    format!("  {} localhost:{local}", icon("\u{f0c1}", "⇄", "<>")),
                    bold(GREEN),
                )),
                None if r.slug.is_some() && r.l.local_only => {
                    spans.push(Span::styled("  localhost only", subtle()))
                }
                None => {}
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let extra = format!(
        "{}{}",
        rows.len(),
        if app.ports_all {
            " · all"
        } else {
            " dev servers"
        }
    );
    let block = pane_block(title_line("Ports", Some(extra), focused), focused);
    let empty = if app.ports_all {
        "No listening ports"
    } else {
        "No development servers running\na shows all listening ports"
    };
    render_list(
        f,
        app,
        ListId::Ports,
        list_area,
        block,
        items,
        focused,
        empty,
    );
    draw_detail(f, app, detail_area);
}

fn draw_run(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 36);
    let focused = app.focus == Focus::List;
    let spin = SPINNER[app.spinner % SPINNER.len()];
    // State · kind · title · duration (right-aligned), in the list's width.
    let title_w = (list_area.width as usize)
        .saturating_sub(4 + 2 + 7 + 8 + 2)
        .max(8);
    let items: Vec<ListItem> = app
        .procs
        .iter()
        .map(|p| {
            let state = match p.exit_code() {
                None => Span::styled(format!("{spin} "), bold(YELLOW)),
                Some(Some(0)) => theme::State::Ok.span(),
                Some(None) => theme::State::Stopped.span(),
                Some(Some(_)) => theme::State::Err.span(),
            };
            let secs = p.elapsed().as_secs();
            let time = if secs >= 60 {
                format!("{}m{:02}s", secs / 60, secs % 60)
            } else {
                format!("{secs}s")
            };
            ListItem::new(Line::from(vec![
                state,
                Span::styled(theme::fit(p.kind.label(), 7), Style::new().fg(ACCENT)),
                Span::styled(theme::fit(&p.title, title_w), bold(TEXT)),
                Span::styled(theme::fit_right(&time, 8), subtle()),
            ]))
        })
        .collect();
    let running = app.procs.iter().filter(|p| p.running()).count();
    let push = app.repo.as_deref().and_then(crate::hooks::summary);
    let extra = match (running, push) {
        (0, None) => None,
        (0, Some(p)) => Some(p),
        (n, None) => Some(format!("{n} running")),
        (n, Some(p)) => Some(format!("{n} running · {p}")),
    };
    let block = pane_block(title_line("Runs", extra, focused), focused);
    render_list(
        f,
        app,
        ListId::Procs,
        list_area,
        block,
        items,
        focused,
        "No runs yet\nb build · t test · d debug · L logs · u up",
    );
    draw_detail(f, app, detail_area);
}

fn draw_clean(f: &mut Frame, app: &mut App, area: Rect) {
    if app.storage.on {
        return super::app::storage::draw(f, app, area);
    }
    let (list_area, detail_area) = split(area, 60);
    let focused = app.focus == Focus::List;
    let rows: Vec<(bool, String, String, u64, Option<u64>)> = app
        .visible_clean()
        .iter()
        .map(|e| {
            (
                app.clean_marked.contains(&e.label),
                e.label.clone(),
                e.kind.clone(),
                e.size,
                e.age,
            )
        })
        .collect();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|(marked, label, kind, size, age)| {
            let size_color = if *size >= 1_000_000_000 {
                RED
            } else if *size >= 100_000_000 {
                PEACH
            } else {
                TEXT
            };
            ListItem::new(Line::from(vec![
                if *marked {
                    theme::State::Marked.span()
                } else {
                    Span::styled(
                        format!("{} ", theme::State::Off.glyph()),
                        Style::new().fg(OVERLAY),
                    )
                },
                Span::styled(
                    format!(
                        "{} ",
                        theme::fit_right(&crate::sysinfo::human_bytes(*size), 9)
                    ),
                    bold(size_color),
                ),
                Span::styled(
                    format!(
                        "{} ",
                        theme::fit_right(&age.map(|a| format!("{a}d")).unwrap_or_default(), 5)
                    ),
                    subtle(),
                ),
                Span::styled(
                    format!("{} ", theme::fit(kind, 10)),
                    Style::new().fg(if kind == "cache" { TEAL } else { ACCENT }),
                ),
                Span::styled(label.clone(), theme::text()),
            ]))
        })
        .collect();
    let total: u64 = rows.iter().map(|r| r.3).sum();
    let extra = format!("{} · {}", rows.len(), crate::sysinfo::human_bytes(total));
    let block = pane_block(title_line("Build output", Some(extra), focused), focused);
    let empty = if !app.clean_scanned {
        "Scanning …"
    } else if app.clean_min_age > 0 {
        "Nothing that old – o changes the age"
    } else {
        "No build output found – p adds a folder"
    };
    render_list(
        f,
        app,
        ListId::Clean,
        list_area,
        block,
        items,
        focused,
        empty,
    );
    draw_detail(f, app, detail_area);
}

fn draw_sync(f: &mut Frame, app: &mut App, area: Rect) {
    let card_h = (app.vaults.len().clamp(1, 4) + 2) as u16;
    let [top, rest] = Layout::vertical([Constraint::Length(card_h), Constraint::Min(4)])
        .spacing(1)
        .areas(area);

    let mut lines = Vec::new();
    if app.vaults.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("No vaults synced yet.  ", theme::text()),
            Span::styled(
                "devcmd vault add <path> [--server <host>]",
                Style::new().fg(ACCENT),
            ),
        ]));
    }
    for (v, st) in &app.vaults {
        let open = app
            .conflicts
            .iter()
            .filter(|(cv, _)| cv.path == v.path)
            .count();
        let state = match (&st.last_error, open) {
            (Some(_), _) => theme::State::Err,
            (None, n) if n > 0 => theme::State::Warn,
            (None, _) if st.last_sync.is_some() => theme::State::Ok,
            _ => theme::State::Off,
        };
        let last = st.last_sync.map(|t| {
            let (d, h) = crate::util::local_datetime(t);
            format!("synced {d} {h}")
        });
        let mut spans = vec![
            state.span(),
            Span::styled(theme::fit(&v.name, 16), bold(TEXT)),
            Span::styled(
                format!(
                    "{} {}",
                    icon("\u{f021}", "⇄", "<>"),
                    theme::fit(&vault_server(app, &v.remote), 20)
                ),
                Style::new().fg(ACCENT),
            ),
            Span::styled(
                format!(" {}", last.unwrap_or_else(|| "never synced".into())),
                subtle(),
            ),
        ];
        if open > 0 {
            spans.push(Span::styled(
                format!("  {open} conflict{}", if open == 1 { "" } else { "s" }),
                bold(PEACH),
            ));
        }
        if let Some(e) = &st.last_error {
            spans.push(Span::styled(format!("  {e}"), Style::new().fg(RED)));
        } else {
            spans.push(Span::styled(
                format!("  {}", v.path.display()),
                Style::new().fg(BORDER),
            ));
        }
        lines.push(Line::from(spans));
    }
    let title = title_line(
        "Vaults",
        Some("s sync now · service: devcmd vault install".into()),
        false,
    );
    f.render_widget(Paragraph::new(lines).block(pane_block(title, false)), top);

    if app.scheduled.on {
        return super::app::schedules::draw(f, app, rest);
    }
    let (list_area, detail_area) = split(rest, 38);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .conflicts
        .iter()
        .map(|(v, c)| {
            let mut spans = vec![theme::State::Warn.span()];
            spans.extend(super::app::gitview::path_spans(&c.path));
            spans.push(Span::styled(
                format!("  {} · {} ↔ {}", v.name, c.current_device, c.other_device),
                subtle(),
            ));
            ListItem::new(Line::from(spans))
        })
        .collect();
    let block = pane_block(
        title_line(
            "Conflicts",
            Some(format!("{}", app.conflicts.len())),
            focused,
        ),
        focused,
    );
    render_list(
        f,
        app,
        ListId::Conflicts,
        list_area,
        block,
        items,
        focused,
        "✓ No conflicts – everything is in sync",
    );
    draw_detail(f, app, detail_area);
}

/// Which server a vault syncs with: this machine or the name of another one.
fn vault_server(app: &App, remote: &str) -> String {
    let Some(hp) = crate::util::host_port(remote) else {
        return "?".into();
    };
    let (host, port) = hp.rsplit_once(':').unwrap_or((hp.as_str(), ""));
    if crate::util::is_local_host(host) && port == app.cfg.server.port.to_string() {
        return "this machine".into();
    }
    app.cfg
        .servers
        .get(&hp)
        .and_then(|k| k.name.clone())
        .map(|n| format!("{n} ({host})"))
        .unwrap_or(hp)
}

fn activity_line(s: &str) -> Line<'static> {
    let (time, msg) = s.split_once(' ').unwrap_or(("", s));
    let color = if msg.contains("push") || msg.contains("created") {
        GREEN
    } else if msg.contains("fetch") {
        ACCENT
    } else if msg.contains("error") {
        RED
    } else {
        TEXT
    };
    Line::from(vec![
        Span::styled(format!("{time}  "), subtle()),
        Span::styled(msg.to_string(), Style::new().fg(color)),
    ])
}

// ---------------------------------------------------------------- overlays

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

#[allow(clippy::too_many_arguments)]
fn button(
    app: &mut App,
    spans: &mut Vec<Span<'static>>,
    x: &mut u16,
    y: u16,
    key: &str,
    label: &str,
    code: KeyCode,
    mods: KeyModifiers,
    color: ratatui::style::Color,
) {
    let text = format!(" {key} {label} ");
    let w = text.chars().count() as u16;
    spans.push(Span::styled(text, pill(color)));
    spans.push(Span::raw("  "));
    app.hits
        .push((Rect::new(*x, y, w, 1), Hit::Key(code, mods)));
    *x += w + 2;
}

fn modal_block(title: &str, color: ratatui::style::Color) -> Block<'static> {
    theme::float_frame()
        .border_style(Style::new().fg(color))
        .title(Line::styled(format!(" {title} "), bold(color)))
        .padding(Padding::new(2, 2, 1, 0))
}

fn draw_modal(f: &mut Frame, app: &mut App) {
    let screen = f.area();
    let staged = app
        .status
        .files
        .iter()
        .filter(|f| f.section == Section::Staged)
        .count();
    let branch = app.status.branch.clone();
    let Some(modal) = app.modal.take() else {
        return;
    };
    let mut modal = modal;
    match &mut modal {
        Modal::Confirm {
            title,
            message,
            danger,
            ..
        } => {
            let color = if *danger { RED } else { ACCENT };
            let area = centered(screen, 68, 10);
            f.render_widget(Clear, area);
            let block = modal_block(title, color);
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(
                Paragraph::new(message.clone())
                    .style(theme::text())
                    .wrap(Wrap { trim: true }),
                Rect {
                    height: inner.height.saturating_sub(2),
                    ..inner
                },
            );
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "y",
                "Yes",
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                color,
            );
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "n",
                "No",
                KeyCode::Char('n'),
                KeyModifiers::NONE,
                SUBTLE,
            );
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
        Modal::Input {
            title,
            editor,
            hint,
            ..
        } => {
            let area = centered(screen, 76, 10);
            f.render_widget(Clear, area);
            let block = modal_block(title, ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(
                Paragraph::new(Line::styled(hint.clone(), subtle())),
                Rect { height: 1, ..inner },
            );
            let field = Rect::new(inner.x, inner.y + 1, inner.width, 3);
            let fb = theme::float_frame().border_style(Style::new().fg(ACCENT));
            let edit_area = fb.inner(field);
            f.render_widget(fb, field);
            editor.render(f, edit_area, true);
            app.editor_area = edit_area;
            app.hits.push((edit_area, Hit::Editor));
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "⏎",
                "OK",
                KeyCode::Enter,
                KeyModifiers::NONE,
                ACCENT,
            );
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "esc",
                "Cancel",
                KeyCode::Esc,
                KeyModifiers::NONE,
                SUBTLE,
            );
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
        Modal::Commit { editor, amend } => {
            let area = centered(screen, 84, 20);
            f.render_widget(Clear, area);
            let block = modal_block(
                if *amend {
                    "Amend last commit"
                } else {
                    "Commit"
                },
                if *amend { PEACH } else { GREEN },
            );
            let inner = block.inner(area);
            f.render_widget(block, area);
            let info = Line::from(vec![
                Span::styled(
                    format!("{staged} staged file{}", if staged == 1 { "" } else { "s" }),
                    theme::text(),
                ),
                Span::styled("  on ", subtle()),
                Span::styled(branch, bold(MAUVE)),
            ]);
            f.render_widget(Paragraph::new(info), Rect { height: 1, ..inner });
            let field = Rect::new(
                inner.x,
                inner.y + 1,
                inner.width,
                inner.height.saturating_sub(3),
            );
            let len = editor.first_line_len();
            let counter_color = if len > 72 {
                RED
            } else if len > 50 {
                YELLOW
            } else {
                SUBTLE
            };
            let fb = theme::float_frame()
                .border_style(Style::new().fg(ACCENT))
                .title_bottom(
                    Line::styled(format!(" {len}/72 "), Style::new().fg(counter_color))
                        .right_aligned(),
                );
            let edit_area = fb.inner(field);
            f.render_widget(fb, field);
            editor.render(f, edit_area, true);
            app.editor_area = edit_area;
            app.hits.push((edit_area, Hit::Editor));
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "ctrl+s",
                "Commit",
                KeyCode::Char('s'),
                KeyModifiers::CONTROL,
                GREEN,
            );
            let amend_label = if *amend { "[x] Amend" } else { "[ ] Amend" };
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "ctrl+a",
                amend_label,
                KeyCode::Char('a'),
                KeyModifiers::CONTROL,
                PEACH,
            );
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "esc",
                "Cancel",
                KeyCode::Esc,
                KeyModifiers::NONE,
                SUBTLE,
            );
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
        Modal::Pairing { code, .. } => {
            let area = centered(screen, 60, 14);
            f.render_widget(Clear, area);
            let block = modal_block("Pair a device", ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let left = crate::peers::pairing_secs_left().unwrap_or(0);
            let big = crate::peers::format_code(code)
                .chars()
                .map(|c| {
                    if c == ' ' {
                        "   ".to_string()
                    } else {
                        format!("{c} ")
                    }
                })
                .collect::<String>();
            let lines = vec![
                Line::styled(
                    format!("Pairing code of {}", app.cfg.device_name()),
                    subtle(),
                ),
                Line::raw(""),
                Line::styled(big.trim_end().to_string(), bold(ACCENT)).centered(),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("On the other device:  ", subtle()),
                    Span::styled(format!("devcmd pair {code}"), bold(TEXT)),
                ]),
                Line::styled(
                    "or press j in its Devices tab and enter the code.",
                    subtle(),
                ),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(
                        format!("{} ", SPINNER[app.spinner % SPINNER.len()]),
                        Style::new().fg(YELLOW),
                    ),
                    Span::styled(
                        format!("waiting… {}:{:02} left", left / 60, left % 60),
                        subtle(),
                    ),
                ]),
            ];
            f.render_widget(
                Paragraph::new(lines),
                Rect {
                    height: inner.height.saturating_sub(1),
                    ..inner
                },
            );
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(
                app,
                &mut spans,
                &mut x,
                y,
                "esc",
                "Cancel",
                KeyCode::Esc,
                KeyModifiers::NONE,
                SUBTLE,
            );
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
        Modal::Pick {
            title,
            items,
            selected,
            action,
        } => {
            let lw = items
                .iter()
                .map(|i| i.label.chars().count().min(40))
                .max()
                .unwrap_or(0);
            let dw = items
                .iter()
                .map(|i| i.detail.chars().count())
                .max()
                .unwrap_or(0);
            let w = (lw + dw + 10).clamp(40, 100) as u16;
            let area = centered(
                screen,
                w + 4,
                (items.len() as u16 + 4)
                    .min(screen.height.saturating_sub(4))
                    .max(6),
            );
            f.render_widget(Clear, area);
            let switches = items.iter().any(|i| i.on.is_some());
            let foot = if matches!(action, crate::tui::app::PickAction::Browse { .. }) {
                " ⏎ open/fetch · ⌫ up · d fetch · esc close "
            } else if switches {
                " ⏎/␣ toggle · esc done "
            } else {
                " ⏎ choose · esc cancel "
            };
            let block = modal_block(title, ACCENT)
                .title_bottom(Line::styled(foot, subtle()).right_aligned());
            let inner = block.inner(area);
            f.render_widget(block, area);
            let label_w = items
                .iter()
                .map(|i| i.label.chars().count())
                .max()
                .unwrap_or(0)
                .min(40);
            let list: Vec<ListItem> = items
                .iter()
                .map(|i| {
                    let mut spans = Vec::new();
                    if let Some(on) = i.on {
                        spans.push(
                            (if on {
                                theme::State::Running
                            } else {
                                theme::State::Off
                            })
                            .span(),
                        );
                    }
                    spans.push(Span::styled(
                        format!("{:<label_w$}", truncate(&i.label, 40)),
                        bold(TEXT),
                    ));
                    if !i.detail.is_empty() {
                        spans.push(Span::styled(format!("  {}", i.detail), subtle()));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(
                List::new(list)
                    .highlight_style(theme::selected())
                    .highlight_symbol(Line::styled("▌ ", Style::new().fg(ACCENT))),
                inner,
                &mut state,
            );
        }
        Modal::Output {
            title,
            lines,
            scroll,
        } => {
            let area = centered(
                screen,
                screen.width.saturating_sub(10).min(110),
                (lines.len() as u16 + 4)
                    .min(screen.height.saturating_sub(4))
                    .max(8),
            );
            f.render_widget(Clear, area);
            let block = modal_block(title, RED).title_bottom(
                Line::styled(" any key closes · j/k scroll ", subtle()).right_aligned(),
            );
            let inner = block.inner(area);
            f.render_widget(block, area);
            let visible: Vec<Line> = lines
                .iter()
                .skip(*scroll)
                .take(inner.height as usize)
                .cloned()
                .collect();
            f.render_widget(
                Paragraph::new(visible)
                    .style(theme::text())
                    .wrap(Wrap { trim: false }),
                inner,
            );
            app.hits
                .push((area, Hit::Key(KeyCode::Esc, KeyModifiers::NONE)));
        }
    }
    app.modal = Some(modal);
}

fn draw_help(f: &mut Frame, app: &mut App) {
    let area = centered(f.area(), 130, 42);
    f.render_widget(Clear, area);
    let block = modal_block("Keys in effect", ACCENT).title_bottom(
        Line::styled(
            " any key or click closes · :Keymaps lists every mode ",
            subtle(),
        )
        .right_aligned(),
    );
    let inner = block.inner(area);
    f.render_widget(block, area);
    let cols: [Rect; 3] = Layout::horizontal([
        Constraint::Percentage(33),
        Constraint::Percentage(33),
        Constraint::Percentage(34),
    ])
    .spacing(2)
    .areas(inner);
    // Help is open, so the active mode is `help`; show the view behind it.
    app.help = false;
    let groups = app.active_mappings();
    app.help = true;
    let head = |t: &str| Line::styled(t.to_string(), bold(MAUVE));
    let row = |lhs: &str, desc: &str, src: &str| {
        let mut spans = vec![
            Span::styled(format!("{:>11}  ", truncate(lhs, 11)), bold(ACCENT)),
            Span::styled(desc.to_string(), theme::text()),
        ];
        if !src.is_empty() {
            spans.push(Span::styled(format!("  {src}"), Style::new().fg(PEACH)));
        }
        Line::from(spans)
    };
    // Normal mode: plain keys | leader sequences; the tool's own keys on the right.
    let mut columns: [Vec<Line>; 3] = Default::default();
    for (i, (title, items)) in groups.iter().enumerate() {
        if i == 0 && groups.len() > 1 {
            columns[0].push(head(title));
            columns[1].push(head("Leader"));
            for (lhs, desc, src) in items {
                let c = if lhs.starts_with("<leader>") { 1 } else { 0 };
                columns[c].push(row(&lhs.replace("<leader>", "␣"), desc, src));
            }
        } else {
            columns[2].push(head(title));
            for (lhs, desc, src) in items {
                columns[2].push(row(lhs, desc, src));
            }
            columns[2].push(Line::raw(""));
        }
    }
    columns[0].extend([
        Line::raw(""),
        head("Mouse"),
        row("click", "select · toolbar · hints", ""),
        row("double", "activate (like ⏎)", ""),
    ]);
    for (lines, area) in columns.into_iter().zip(cols) {
        f.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_never_cover_the_name() {
        let t = || {
            title_line(
                "Repositories",
                Some("CPU 61% · RAM 20 GB / 30 GB".into()),
                false,
            )
        };
        assert_eq!(t().fit(80).right.unwrap().width(), 29);
        let cut = t().fit(40).right.unwrap();
        assert!(cut.width() <= 40 - 4 - 14 && cut.to_string().contains('…'));
        assert!(t().fit(24).right.is_none());
    }
}
