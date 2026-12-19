//! Rendering. Every clickable element registers its area in `app.hits`.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap};

use super::app::*;
use super::highlight;
use super::theme::{self, *};
use crate::git::Section;

pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    app.list_areas.clear();
    // Comfortable: blank rows around the toolbar and above the footer.
    let gap = if theme::look().compact() { 0 } else { 1 };
    let [header, _gap0, tabs, _rule, _gap, body, _gap2, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(gap),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(gap),
        Constraint::Min(3),
        Constraint::Length(gap),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_header(f, app, header);
    draw_toolbar(f, app, tabs);
    let body = body.inner(ratatui::layout::Margin { horizontal: gap, vertical: 0 });
    if app.repo.is_none() && app.tab.needs_repo() {
        draw_no_repo(f, app, body);
    } else {
        (super::tools::view(app.tab).draw)(f, app, body);
    }
    super::gitx::draw(f, app, body);
    super::app::form::draw(f, app);
    draw_footer(f, app, footer);
    draw_toast(f, app, body);

    if app.modal.is_some() || app.help {
        // Dim everything behind the overlay.
        let all = f.area();
        f.buffer_mut().set_style(all, Style::new().fg(OVERLAY).add_modifier(Modifier::DIM));
        app.hits.clear();
        if app.modal.is_some() {
            draw_modal(f, app);
        } else {
            draw_help(f, app);
        }
    }
    if app.palette.is_some() || app.launcher.is_some() {
        let all = f.area();
        f.buffer_mut().set_style(all, Style::new().fg(OVERLAY).add_modifier(Modifier::DIM));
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

/// The which-key popup above the footer: the continuations of the typed keys.
fn draw_whichkey(f: &mut Frame, title: &str, next: &[super::keymap::Next]) {
    let screen = f.area();
    let col_w = 30u16;
    let width = screen.width.saturating_sub(4).max(col_w);
    let cols = (width / col_w).max(1) as usize;
    let rows = next.len().div_ceil(cols).max(1);
    let h = (rows as u16 + 2).min(screen.height.saturating_sub(3));
    let area = Rect::new(screen.x + 2, screen.bottom().saturating_sub(h + 1), width, h);
    f.render_widget(Clear, area);
    let block = theme::float_frame().border_style(Style::new().fg(ACCENT)).title(Span::styled(format!(" {title} "), bold(ACCENT))).title_bottom(Line::styled(" esc cancels ", subtle()).right_aligned());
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
        let cell = Rect::new(inner.x + c as u16 * col_w, inner.y + r as u16, col_w, 1).intersection(inner);
        let key = super::keymap::pretty(n.key);
        let line = Line::from(vec![
            Span::styled(format!("{key:>5} "), bold(ACCENT)),
            Span::styled("→ ", subtle()),
            Span::styled(truncate(&n.desc, col_w as usize - 9), if n.group { bold(MAUVE) } else { theme::text() }),
        ]);
        f.render_widget(Paragraph::new(line), cell);
    }
}

/// Body of the built-in tabs (`tools::View::draw`).
pub(super) fn draw_builtin(f: &mut Frame, app: &mut App, body: Rect) {
    {
        match app.tab {
            Tab::Status => draw_status(f, app, body),
            Tab::Log => draw_log(f, app, body),
            Tab::Branches => draw_branches(f, app, body),
            Tab::Worktrees => draw_worktrees(f, app, body),
            Tab::Stash => draw_stash(f, app, body),
            Tab::Server => draw_server(f, app, body),
            Tab::Sync => draw_sync(f, app, body),
            Tab::Docker => draw_docker(f, app, body),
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

fn draw_header(f: &mut Frame, app: &mut App, area: Rect) {
    f.buffer_mut().set_style(area, Style::new().bg(MANTLE));
    let look = theme::look();
    let logo = format!("{}devcmd", icon("\u{f489} ", "◆ ", ""));
    // Blocks keep the repository name as plain text; powerline makes it a segment.
    let mut parts = vec![(logo, ACCENT)];
    if app.repo.is_some() && look.statusline == theme::Statusline::Powerline {
        parts.push((app.repo_name.clone(), BORDER));
    }
    let mut left = theme::bar_segments(&parts, false);
    if let (Some(seg), true) = (left.iter_mut().rev().find(|s| s.content.contains(app.repo_name.as_str())), parts.len() > 1) {
        seg.style = Style::new().bg(BORDER).fg(TEXT).add_modifier(Modifier::BOLD);
    }
    left.push(Span::raw(if look.statusline == theme::Statusline::Plain { " " } else { "  " }));
    if app.repo.is_some() {
        if parts.len() == 1 {
            left.push(Span::styled(app.repo_name.clone(), bold(TEXT)));
            left.push(Span::styled("  ", subtle()));
        }
        let branch = if app.status.branch.is_empty() { "…".to_string() } else { app.status.branch.clone() };
        left.push(Span::styled(format!("{}{branch}", icon("\u{e0a0} ", "⎇ ", "")), bold(MAUVE)));
        match &app.status.upstream {
            Some(u) => {
                left.push(Span::styled(format!("  {} {u}", icon("→", "→", "->")), subtle()));
                if app.status.ahead > 0 {
                    left.push(Span::styled(format!(" {}{}", icon("↑", "↑", "+"), app.status.ahead), bold(GREEN)));
                }
                if app.status.behind > 0 {
                    left.push(Span::styled(format!(" {}{}", icon("↓", "↓", "-"), app.status.behind), bold(RED)));
                }
                if app.status.ahead == 0 && app.status.behind == 0 {
                    left.push(Span::styled(format!(" {}", icon("\u{f00c}", "✓", "ok")), Style::new().fg(GREEN)));
                }
            }
            None => left.push(Span::styled("  no upstream", subtle())),
        }
    } else {
        left.push(Span::styled(app.cwd.display().to_string(), subtle()));
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);

    let mut segs = Vec::new();
    if !app.conflicts.is_empty() {
        let n = app.conflicts.len();
        segs.push((format!("{} {n} sync conflict{}", icon("\u{f071}", "▲", "!"), if n == 1 { "" } else { "s" }), PEACH));
    }
    if let Some(s) = &app.server {
        segs.push((format!("{} serving :{}", icon("\u{f233}", "●", "*"), s.options.port), GREEN));
    }
    let mut right = Vec::new();
    if !app.jobs.is_empty() {
        right.push(Span::styled(format!("{} {} ", SPINNER[app.spinner % SPINNER.len()], app.jobs.join(", ")), Style::new().fg(YELLOW)));
    }
    let bar = theme::bar_segments(&segs, true);
    // Width of the conflict segment (with its leading arrow) for the click area.
    let conflict_w: u16 = if app.conflicts.is_empty() { 0 } else { bar.iter().take(if look.statusline == theme::Statusline::Powerline { 2 } else { 1 }).map(|s| s.width() as u16).sum() };
    right.extend(bar);
    right.push(Span::raw(" "));
    if right.len() > 1 {
        let total: u16 = right.iter().map(|s| s.width() as u16).sum();
        if conflict_w > 0 {
            let jobs_w: u16 = if app.jobs.is_empty() { 0 } else { right[0].width() as u16 };
            app.hits.push((Rect::new(area.right().saturating_sub(total) + jobs_w, area.y, conflict_w, 1), Hit::Tab(Tab::Sync)));
        }
        f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
    }
}

/// The toolbar: pinned tools, then the open tool that is not pinned (a
/// temporary slot, italic), then `/ more` for the launcher.
fn draw_toolbar(f: &mut Frame, app: &mut App, area: Rect) {
    let tools = app.toolbar_tools();
    let pinned = app.toolbar.len();
    let more = format!(" / {} ", icon("\u{f002} more", "more", "more"));
    let label = |t: &super::tools::Tool| {
        let g = t.glyph();
        if g.is_empty() { t.title.to_string() } else { format!("{g} {}", t.title) }
    };
    // The leader sequence opening each tool (`gs`), shown small before its name.
    let seqs: Vec<String> = tools.iter().map(|t| app.tool_keys(t.id).map(|k| format!("{k} ")).unwrap_or_default()).collect();
    let width = |pad: usize, titles: bool| -> usize {
        tools.iter().zip(&seqs).map(|(t, k)| k.chars().count() + if titles { label(t).chars().count() } else { 0 } + 2 * pad + 4).sum::<usize>() + more.chars().count() + 6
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
        if i == pinned {
            spans.push(Span::styled("│", Style::new().fg(BORDER)));
            x += 1;
        }
        let tab = tool.tab();
        let badge = match tab {
            Some(Tab::Status) if !app.status.files.is_empty() => format!(" {}", app.status.files.len()),
            Some(Tab::Stash) if !app.stashes.is_empty() => format!(" {}", app.stashes.len()),
            Some(Tab::Sync) if !app.conflicts.is_empty() => format!(" {}", app.conflicts.len()),
            Some(Tab::Worktrees) if app.worktrees.len() > 1 => format!(" {}", app.worktrees.len()),
            Some(Tab::Run) if app.procs.iter().any(|p| p.running()) => format!(" {}", app.procs.iter().filter(|p| p.running()).count()),
            _ => String::new(),
        };
        let active = tab == Some(app.tab);
        let temporary = i >= pinned;
        let title = if keys_only && !active { tool.glyph().to_string() } else { label(tool) };
        let key = &seqs[i];
        let mut title_style = if active { Style::new().fg(TEXT).add_modifier(Modifier::BOLD) } else { Style::new().fg(SUBTLE) };
        if temporary {
            title_style = title_style.add_modifier(Modifier::ITALIC);
        }
        let parts = [
            Span::styled(format!("{pad}{key}"), Style::new().fg(if active { ACCENT } else { OVERLAY }).add_modifier(Modifier::DIM)),
            Span::styled(title, title_style),
            Span::styled(format!("{badge}{pad}"), Style::new().fg(if tab == Some(Tab::Sync) { PEACH } else { YELLOW }).add_modifier(Modifier::BOLD)),
        ];
        let w: u16 = parts.iter().map(|p| p.width() as u16).sum();
        spans.extend(parts);
        app.hits.push((Rect::new(x, area.y, w, 1), Hit::Tool(tool.id)));
        x += w;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    // `/ more` at the right end.
    let mw = more.chars().count() as u16;
    let mr = Rect::new(area.right().saturating_sub(mw + 1), area.y, mw, 1);
    if mr.x >= x {
        f.render_widget(Paragraph::new(Line::from(vec![Span::styled(more, Style::new().fg(SUBTLE))])), mr);
        app.hits.push((mr, Hit::Key(KeyCode::Char('/'), KeyModifiers::NONE)));
    }
    // Rule separating the toolbar from the content, accented below the active tool.
    let rule = Rect::new(area.x, area.y + 1, area.width, 1).intersection(f.area());
    f.render_widget(Paragraph::new(Line::styled("─".repeat(rule.width as usize), Style::new().fg(BORDER))), rule);
    let active = app.tab.tool().id;
    if let Some((r, _)) = app.hits.iter().find(|(_, h)| matches!(h, Hit::Tool(id) if *id == active)) {
        let line = Rect::new(r.x, rule.y, r.width, 1).intersection(rule);
        f.render_widget(Paragraph::new(Line::styled("━".repeat(line.width as usize), Style::new().fg(ACCENT))), line);
    }
}

fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    f.buffer_mut().set_style(area, Style::new().bg(MANTLE));
    let key_style = theme::key_style();
    let mut spans = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    let unread = app.notes.unread;
    let badge = if unread > 0 { format!(" ● {unread} ") } else { String::new() };
    let badge_w = badge.chars().count() as u16 + if unread > 0 { 1 } else { 0 };
    // Help and quit as they are mapped now.
    let lhs = |a: &str| app.keys.lhs_of(a, &["normal"]).map(|k| app.keys.pretty(&k));
    let (help_k, quit_k) = (lhs("help"), lhs("quit"));
    let help_w = help_k.as_ref().map_or(0, |k| k.chars().count() as u16 + 8);
    let quit_w = quit_k.as_ref().map_or(0, |k| k.chars().count() as u16 + 8);
    let right_w = help_w + quit_w + badge_w;
    for h in app.hints() {
        // The key the hint's action is mapped to now; unmapped actions are left out.
        let Some(key) = app.hint_key(&h) else { continue };
        let w = (key.chars().count() + h.label.chars().count() + 3) as u16;
        if x + w > area.right().saturating_sub(right_w) {
            break;
        }
        spans.push(Span::styled(format!(" {key} "), key_style));
        spans.push(Span::styled(format!(" {}", h.label), subtle()));
        app.hits.push((Rect::new(x, area.y, w, 1), Hit::Key(h.code, h.mods)));
        spans.push(Span::raw("   "));
        x += w + 3;
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let mut right = vec![];
    if unread > 0 {
        right.push(Span::styled(badge, if theme::look().statusline == theme::Statusline::Plain { bold(PEACH) } else { pill(PEACH) }));
        right.push(Span::raw(" "));
    }
    if let Some(k) = &help_k {
        right.extend([Span::styled(format!(" {k} "), key_style), Span::styled(" help  ", subtle())]);
    }
    if let Some(k) = &quit_k {
        right.extend([Span::styled(format!(" {k} "), key_style), Span::styled(" quit ", subtle())]);
    }
    let r = Rect::new(area.right().saturating_sub(right_w), area.y, right_w, 1);
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), r);
    if unread > 0 {
        app.hits.push((Rect::new(r.x, r.y, badge_w, 1), Hit::Key(KeyCode::Char('N'), KeyModifiers::NONE)));
    }
    if help_k.is_some() {
        app.hits.push((Rect::new(r.x + badge_w, r.y, help_w, 1), Hit::Key(KeyCode::Char('?'), KeyModifiers::NONE)));
    }
    if quit_k.is_some() {
        app.hits.push((Rect::new(r.x + badge_w + help_w, r.y, quit_w, 1), Hit::Key(KeyCode::Char('q'), KeyModifiers::NONE)));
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
    let area = Rect::new(body.right().saturating_sub(w), body.bottom().saturating_sub(lines + 2), w, lines + 2);
    f.render_widget(Clear, area);
    let block = theme::float_frame().border_style(Style::new().fg(color));
    let p = Paragraph::new(Line::from(vec![Span::styled(format!("{icon} "), bold(color)), Span::styled(text, theme::text())])).wrap(Wrap { trim: true }).block(block);
    f.render_widget(p, area);
}

pub(super) fn pane_block(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    theme::pane_frame().border_style(theme::border(focused)).title(title.into()).padding(theme::pane_padding())
}

pub(super) fn title_line(text: &str, extra: Option<String>, focused: bool) -> Line<'static> {
    let mut spans = vec![Span::styled(format!(" {text} "), theme::title(focused))];
    if let Some(e) = extra {
        spans.push(Span::styled(format!("· {e} "), Style::new().fg(OVERLAY)));
    }
    Line::from(spans)
}

/// Splits the body into list and detail panes, side by side on wide screens.
pub(super) fn split(area: Rect, list_pct: u16) -> (Rect, Rect) {
    let dir = if area.width >= 100 { Direction::Horizontal } else { Direction::Vertical };
    let pct = if dir == Direction::Vertical { 40 } else { list_pct };
    let [a, b] = Layout::default().direction(dir).spacing(1).constraints([Constraint::Percentage(pct), Constraint::Percentage(100 - pct)]).areas(area);
    (a, b)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_list(f: &mut Frame, app: &mut App, id: ListId, area: Rect, block: Block<'static>, items: Vec<ListItem<'static>>, focused: bool, empty: &str) {
    let inner = block.inner(area);
    if items.is_empty() {
        let msg = vec![Line::raw(""), Line::styled(empty.to_string(), subtle())];
        f.render_widget(Paragraph::new(msg).alignment(Alignment::Center).wrap(Wrap { trim: true }).block(block), area);
        app.hits.push((inner, Hit::List(id)));
        return;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(if focused || !theme::look().cursorline { selected() } else { Style::new().bg(SELECTION) })
        .highlight_symbol(Line::styled(if focused { "▌ " } else { "  " }, Style::new().fg(ACCENT)))
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .scroll_padding(2);
    let pane = app.pane_mut(id);
    f.render_stateful_widget(list, area, &mut pane.state);
    let (len, offset) = (pane.len, pane.state.offset());
    if len > inner.height as usize {
        let mut sb = ScrollbarState::new(len.saturating_sub(inner.height as usize)).position(offset);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight).begin_symbol(None).end_symbol(None).thumb_style(Style::new().fg(SUBTLE)).track_style(Style::new().fg(BORDER)),
            area.inner(ratatui::layout::Margin { horizontal: 0, vertical: 1 }),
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
        title.spans.push(Span::styled(format!("+{}", st.added), bold(GREEN)));
        title.spans.push(Span::styled(format!(" −{} ", st.removed), bold(RED)));
    }
    let block = pane_block(title, focused).padding(Padding::new(1, 1, 0, 0));
    let block = if total > 0 && !app.detail.wrap {
        block.title_bottom(Line::styled(format!(" {total} lines "), Style::new().fg(OVERLAY)).right_aligned())
    } else {
        block
    };
    let inner = block.inner(area);
    app.detail.height = inner.height as usize;
    let total = if app.detail.wrap {
        // Rows after wrapping, so scrolling reaches the end of long paragraphs.
        let w = inner.width.max(1) as usize;
        app.detail.rows = app.detail.lines.iter().map(|l| l.width().div_ceil(w).max(1)).sum();
        app.detail.rows
    } else {
        total
    };
    app.detail.scroll_by(0);
    let start = app.detail.scroll.min(total);
    if app.detail.wrap {
        f.render_widget(Paragraph::new(app.detail.lines.clone()).wrap(Wrap { trim: false }).scroll((start as u16, 0)).block(block), area);
    } else {
        let end = (start + inner.height as usize).min(total);
        let visible: Vec<Line> = app.detail.lines[start..end].to_vec();
        // Tinted rows (added/removed lines, banners) span the whole pane width.
        let row = Rect { x: inner.x.saturating_sub(1), width: inner.width + 2, ..inner };
        for (i, l) in visible.iter().enumerate() {
            if let Some(bg) = l.style.bg {
                f.buffer_mut().set_style(Rect { y: row.y + i as u16, height: 1, ..row }, Style::new().bg(bg));
            }
        }
        f.render_widget(Paragraph::new(visible).block(block), area);
    }
    if total > inner.height as usize {
        let mut sb = ScrollbarState::new(total.saturating_sub(inner.height as usize)).position(start);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight).begin_symbol(None).end_symbol(None).thumb_style(Style::new().fg(if focused { ACCENT } else { SUBTLE })).track_style(Style::new().fg(BORDER)),
            area.inner(ratatui::layout::Margin { horizontal: 0, vertical: 1 }),
            &mut sb,
        );
    }
    app.hits.push((inner, Hit::Detail));
}

fn path_spans(path: &str) -> Vec<Span<'static>> {
    match path.rsplit_once('/') {
        Some((dir, name)) => vec![Span::styled(format!("{dir}/"), subtle()), Span::styled(name.to_string(), theme::text())],
        None => vec![Span::styled(path.to_string(), theme::text())],
    }
}

// ---------------------------------------------------------------- tabs

fn draw_no_repo(f: &mut Frame, app: &mut App, area: Rect) {
    let lines = vec![
        Line::raw(""),
        Line::styled("Not a git repository", bold(YELLOW)),
        Line::raw(""),
        Line::styled(app.cwd.display().to_string(), subtle()),
        Line::raw(""),
        Line::from(vec![Span::styled(" i ", pill(ACCENT)), Span::styled("  run git init here", theme::text())]),
        Line::from(vec![Span::styled(" 6 ", pill(ACCENT)), Span::styled("  LAN server: serve, discover and clone repositories", theme::text())]),
    ];
    let block = pane_block(title_line(app.tab.title(), None, true), false);
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center).block(block), area);
}

fn draw_status(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 36);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .status_rows
        .iter()
        .map(|row| match row {
            StatusRow::Header(section, n) => {
                let color = match section {
                    Section::Conflicted => PEACH,
                    Section::Staged => GREEN,
                    Section::Unstaged => YELLOW,
                    Section::Untracked => TEAL,
                };
                ListItem::new(Line::from(vec![Span::styled(section.title().to_uppercase(), bold(color)), Span::styled(format!("  {n}"), Style::new().fg(OVERLAY))]))
            }
            StatusRow::Spacer => ListItem::new(Line::raw("")),
            StatusRow::File(i) => {
                let file = &app.status.files[*i];
                let mut spans = vec![Span::styled(format!("{} ", file.code), bold(status_color(file.code)))];
                if let Some(orig) = &file.orig_path {
                    spans.push(Span::styled(format!("{orig} → "), subtle()));
                }
                spans.extend(path_spans(&file.path));
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let staged = app.status.files.iter().filter(|f| f.section == Section::Staged).count();
    let extra = Some(format!("{} files · {staged} staged", app.status.files.len()));
    let block = pane_block(title_line("Changes", extra, focused), focused);
    render_list(f, app, ListId::Status, list_area, block, items, focused, "✓ Working tree clean");
    draw_detail(f, app, detail_area);
}

fn draw_log(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 55);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .log
        .iter()
        .map(|l| {
            let mut spans = highlight::graph_spans(&l.graph);
            if let Some(c) = &l.commit {
                spans.push(Span::styled(format!("{} ", c.hash), Style::new().fg(YELLOW)));
                if !c.refs.is_empty() {
                    for r in c.refs.split(", ") {
                        spans.extend(highlight::ref_chip(r));
                        spans.push(Span::raw(" "));
                    }
                }
                spans.push(Span::styled(c.subject.clone(), theme::text()));
                spans.push(Span::styled(format!("  {} · {}", c.author, c.date), subtle()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut extra = if app.log_all { "all branches".to_string() } else { app.status.branch.clone() };
    if !app.gx.log_filter.is_empty() {
        extra = format!("{extra} · /{}", app.gx.log_filter);
    }
    let block = pane_block(title_line("History", Some(extra), focused), focused);
    render_list(f, app, ListId::Log, list_area, block, items, focused, "No commits yet");
    draw_detail(f, app, detail_area);
}

fn draw_branches(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 45);
    let focused = app.focus == Focus::List;
    let mut items = Vec::new();
    for b in &app.branches {
        let mut spans = Vec::new();
        if b.current {
            spans.push(Span::styled("● ", bold(GREEN)));
            spans.push(Span::styled(b.name.clone(), bold(GREEN)));
        } else if b.remote {
            spans.push(Span::styled("  ", subtle()));
            spans.push(Span::styled(b.name.clone(), Style::new().fg(MAUVE)));
        } else {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(b.name.clone(), theme::text()));
        }
        if !b.track.is_empty() {
            let t = b.track.trim_matches(['[', ']']).replace("ahead ", "↑").replace("behind ", "↓").replace(", ", " ");
            spans.push(Span::styled(format!(" {t}"), Style::new().fg(if t == "gone" { RED } else { YELLOW })));
        }
        if b.worktree.is_some() && !b.current {
            spans.push(Span::styled(" ⌂ worktree", Style::new().fg(TEAL)));
        }
        spans.push(Span::styled(format!("  {}", b.date), subtle()));
        spans.push(Span::styled(format!("  {}", b.subject), Style::new().fg(OVERLAY)));
        items.push(ListItem::new(Line::from(spans)));
    }
    let local = app.branches.iter().filter(|b| !b.remote).count();
    let extra = Some(format!("{local} local · {} remote", app.branches.len() - local));
    let block = pane_block(title_line("Branches", extra, focused), focused);
    render_list(f, app, ListId::Branches, list_area, block, items, focused, "No branches yet");
    draw_detail(f, app, detail_area);
}

fn draw_worktrees(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 50);
    let focused = app.focus == Focus::List;
    let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string());
    let items: Vec<ListItem> = app
        .worktrees
        .iter()
        .map(|w| {
            let branch = w.branch.clone().unwrap_or_else(|| if w.bare { "(bare)".into() } else { format!("detached @ {}", w.head) });
            let path = match &home {
                Some(h) if w.path.starts_with(h.as_str()) => format!("~{}", &w.path[h.len()..]),
                _ => w.path.clone(),
            };
            let current = app.repo.as_ref().is_some_and(|r| r.to_string_lossy() == w.path);
            let mut spans = vec![
                Span::styled(if current { "● " } else { "  " }, bold(GREEN)),
                Span::styled(format!("{branch:<20}"), if current { bold(GREEN) } else { bold(TEXT) }),
                Span::styled(format!(" {} ", w.head), Style::new().fg(YELLOW)),
                Span::styled(path, subtle()),
            ];
            if w.main {
                spans.push(Span::styled(" main", Style::new().fg(ACCENT)));
            }
            if w.locked {
                spans.push(Span::styled(" locked", Style::new().fg(PEACH)));
            }
            if w.prunable {
                spans.push(Span::styled(" missing", Style::new().fg(RED)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let block = pane_block(title_line("Worktrees", Some(format!("{}", app.worktrees.len())), focused), focused);
    render_list(f, app, ListId::Worktrees, list_area, block, items, focused, "No worktrees");
    draw_detail(f, app, detail_area);
}

fn draw_stash(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 40);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .stashes
        .iter()
        .map(|s| {
            ListItem::new(Line::from(vec![
                Span::styled(format!("{}  ", s.reference), Style::new().fg(YELLOW)),
                Span::styled(s.message.clone(), theme::text()),
                Span::styled(format!("  {}", s.date), subtle()),
            ]))
        })
        .collect();
    let block = pane_block(title_line("Stashes", None, focused), focused);
    render_list(f, app, ListId::Stash, list_area, block, items, focused, "No stashes – press n to stash your changes");
    draw_detail(f, app, detail_area);
}

pub(super) fn ago(ts: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let d = now.saturating_sub(ts);
    match d {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", d / 60),
        3600..86400 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}

fn draw_server(f: &mut Frame, app: &mut App, area: Rect) {
    let [top, mid, bottom] = Layout::vertical([Constraint::Length(7), Constraint::Min(5), Constraint::Length(7)]).spacing(1).areas(area);

    // This device: always server and client.
    let running = app.server_running();
    let addr = crate::util::primary_ip().map(|ip| format!("{ip}:{}", app.cfg.server.port)).unwrap_or_else(|| format!("port {}", app.cfg.server.port));
    let state = if app.server_external {
        Span::styled(" ● ONLINE · background service ", pill(GREEN))
    } else if app.server.is_some() {
        Span::styled(" ● ONLINE · while the TUI is open ", pill(YELLOW))
    } else {
        Span::styled(" ○ OFFLINE ", Style::new().bg(SELECTION).fg(SUBTLE).add_modifier(Modifier::BOLD))
    };
    let paired = app.cfg.peers.len();
    let key = |k: &str| Span::styled(format!(" {k} "), Style::new().bg(SELECTION).fg(ACCENT).add_modifier(Modifier::BOLD));
    let mut lines = vec![
        Line::from(vec![state, Span::styled(format!("  {}", app.cfg.device_name()), bold(TEXT)), Span::styled(format!("   {addr}"), subtle())]),
        Line::raw(""),
        Line::from(vec![
            Span::styled(format!("{paired} paired device{}", if paired == 1 { "" } else { "s" }), theme::text()),
            Span::styled("   ·   repositories and vaults of this device are reachable for them", subtle()),
        ]),
        Line::from(vec![key("p"), Span::styled(" pair a new device   ", subtle()), key("j"), Span::styled(" enter the code shown on another device", subtle())]),
    ];
    if app.server.is_some() {
        lines.push(Line::styled("Background service not running – devcmd service install keeps this device reachable", Style::new().fg(YELLOW)));
    }
    let block = pane_block(title_line("This device", None, false), false);
    f.render_widget(Paragraph::new(lines).block(block), top);

    // Devices and their repositories.
    let [servers_area, repos_area] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).spacing(1).areas(mid);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .servers
        .iter()
        .map(|s| {
            let (dot, note) = if s.local {
                (if running { Span::styled("● ", bold(GREEN)) } else { Span::styled("○ ", subtle()) }, Span::styled("  this device", Style::new().fg(ACCENT)))
            } else if s.paired() {
                if s.online {
                    (Span::styled("● ", bold(GREEN)), Span::styled("  paired · online", Style::new().fg(GREEN)))
                } else {
                    (Span::styled("○ ", subtle()), Span::styled("  paired · not seen", subtle()))
                }
            } else if s.id.is_empty() {
                (Span::styled("◆ ", Style::new().fg(MAUVE)), Span::styled("  manual login", subtle()))
            } else {
                (Span::styled("◆ ", Style::new().fg(PEACH)), Span::styled("  nearby · not paired", Style::new().fg(PEACH)))
            };
            ListItem::new(Line::from(vec![dot, Span::styled(s.name.clone(), bold(TEXT)), note]))
        })
        .collect();
    let scanning = app.jobs.iter().any(|j| j == "scan");
    let extra = Some(if scanning { "scanning…".into() } else { format!("{paired} paired") });
    let block = pane_block(title_line("Devices", extra, focused), focused);
    render_list(f, app, ListId::Servers, servers_area, block, items, focused, "No devices");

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
        (None, _) if app.selected_server().is_some_and(|s| !s.local && !s.paired() && !s.id.is_empty()) => "Not paired yet – press p here and enter the code there (or j for a code shown there)".to_string(),
        (None, _) => "No repositories yet – press S to share the current one".to_string(),
    };
    let mut title = app.selected_server().map(|s| format!("Repositories · {}", s.name)).unwrap_or_else(|| "Repositories".into());
    if let Some(st) = &app.remote_stats {
        use crate::sysinfo::human_bytes;
        title.push_str(&format!(
            "  ·  CPU {:.0}%  ·  RAM {} / {}  ·  {} free  ·  up {}",
            st.cpu_share() * 100.0,
            human_bytes(st.mem_used()),
            human_bytes(st.mem_total),
            human_bytes(st.disk_free),
            crate::sysinfo::human_uptime(st.uptime)
        ));
        if !app.remote_history.is_empty() {
            title.push_str(&format!("  ·  CPU 1 h {}", crate::health::sparkline(&app.remote_history, 30)));
        }
    }
    let block = pane_block(title_line(&title, Some("⏎/c clone".into()), rfocused), rfocused);
    render_list(f, app, ListId::Repos, repos_area, block, items, rfocused, &empty);

    // Activity log.
    let log: Vec<Line> = {
        let l = app.server_log.lock().unwrap();
        let h = bottom.height.saturating_sub(2) as usize;
        l.iter().rev().take(h).rev().map(|s| activity_line(s)).collect()
    };
    let log = if log.is_empty() { vec![Line::styled("No activity yet", subtle())] } else { log };
    f.render_widget(Paragraph::new(log).block(pane_block(title_line("Activity", None, false), false)), bottom);
}

/// Error lines of devices that could not be asked, above a list.
pub(super) fn error_lines(errors: &[String]) -> Vec<Line<'static>> {
    errors.iter().map(|e| Line::from(vec![Span::styled("! ", bold(PEACH)), Span::styled(e.clone(), subtle())])).collect()
}

pub(super) fn with_errors(area: Rect, errors: &[String]) -> (Option<Rect>, Rect) {
    if errors.is_empty() {
        return (None, area);
    }
    let h = errors.len().min(4) as u16;
    let [top, rest] = Layout::vertical([Constraint::Length(h), Constraint::Min(4)]).areas(area);
    (Some(top), rest)
}

fn draw_docker(f: &mut Frame, app: &mut App, area: Rect) {
    let (top, rest) = with_errors(area, &app.container_errors);
    if let Some(top) = top {
        f.render_widget(Paragraph::new(error_lines(&app.container_errors)), top);
    }
    let (list_area, detail_area) = split(rest, 45);
    let focused = app.focus == Focus::List;
    let multi = app.containers.iter().any(|c| c.host.is_some());
    let has_projects = app.containers.iter().any(|c| !c.project.is_empty());
    let mut items = Vec::new();
    for c in &app.containers {
        let (icon, color) = match c.state.as_str() {
            "running" => ("●", GREEN),
            "paused" | "restarting" => ("◐", YELLOW),
            "exited" | "dead" if !c.status.contains("(0)") => ("✗", RED),
            _ => ("○", SUBTLE),
        };
        let mut spans = vec![Span::styled(format!("{icon} "), bold(color)), Span::styled(format!("{:<22}", truncate(&c.name, 22)), bold(TEXT))];
        spans.push(Span::styled(format!(" {:<24}", truncate(&c.image, 24)), Style::new().fg(ACCENT)));
        let ports = short_ports(&c.ports);
        if !ports.is_empty() {
            spans.push(Span::styled(format!(" {ports}"), Style::new().fg(TEAL)));
        }
        spans.push(Span::styled(format!("  {}", c.status), subtle()));
        if has_projects {
            let p = if c.project.is_empty() { "–".to_string() } else { truncate(&c.project, 14) };
            spans.insert(0, Span::styled(format!("{p:<14} "), Style::new().fg(PEACH)));
        }
        if multi {
            spans.insert(0, Span::styled(format!("{:<10} ", truncate(&c.device, 10)), Style::new().fg(MAUVE)));
        }
        items.push(ListItem::new(Line::from(spans)));
    }
    let running = app.containers.iter().filter(|c| c.running()).count();
    let extra = format!("{running}/{} running", app.containers.len());
    let block = pane_block(title_line("Containers", Some(extra), focused), focused);
    let empty = if app.cfg.docker.connect.is_empty() {
        "No containers.\nOther devices' engines: devcmd docker connect <device>"
    } else {
        "No containers"
    };
    render_list(f, app, ListId::Containers, list_area, block, items, focused, empty);
    draw_detail(f, app, detail_area);
}

/// "0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp" → ":5432"
fn short_ports(ports: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in ports.split(", ") {
        if let Some((host, _)) = p.split_once("->")
            && let Some((_, port)) = host.rsplit_once(':')
        {
            let s = format!(":{port}");
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out.join(" ")
}

pub(super) fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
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
                Span::styled(format!("{:<12} ", truncate(&r.device, 12)), Style::new().fg(if r.slug.is_some() { MAUVE } else { SUBTLE })),
                Span::styled(format!("{:>5}  ", r.l.port), bold(ACCENT)),
                Span::styled(format!("{:<18}", truncate(&r.what(), 18)), if r.l.dev { bold(TEXT) } else { Style::new().fg(TEXT) }),
            ];
            if let Some(d) = &r.l.dir {
                let short = std::path::Path::new(d).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                spans.push(Span::styled(format!(" {short}"), subtle()));
            }
            match app.forwarded(r) {
                Some(local) => spans.push(Span::styled(format!("  ⇄ localhost:{local}"), bold(GREEN))),
                None if r.slug.is_some() && r.l.local_only => spans.push(Span::styled("  localhost only", subtle())),
                None => {}
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let extra = format!("{}{}", rows.len(), if app.ports_all { " · all" } else { " dev servers" });
    let block = pane_block(title_line("Ports", Some(extra), focused), focused);
    let empty = if app.ports_all { "No listening ports" } else { "No development servers running\na shows all listening ports" };
    render_list(f, app, ListId::Ports, list_area, block, items, focused, empty);
    draw_detail(f, app, detail_area);
}

fn draw_run(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = split(area, 36);
    let focused = app.focus == Focus::List;
    let spin = SPINNER[app.spinner % SPINNER.len()];
    let items: Vec<ListItem> = app
        .procs
        .iter()
        .map(|p| {
            let (icon, color) = match p.exit_code() {
                None => (spin, YELLOW),
                Some(Some(0)) => ("✓", GREEN),
                Some(None) => ("■", SUBTLE),
                Some(Some(_)) => ("✗", RED),
            };
            let secs = p.elapsed().as_secs();
            let time = if secs >= 60 { format!("{}m{:02}s", secs / 60, secs % 60) } else { format!("{secs}s") };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{icon} "), bold(color)),
                Span::styled(format!("{:<6}", p.kind.label()), Style::new().fg(ACCENT)),
                Span::styled(truncate(&p.title, 30), bold(TEXT)),
                Span::styled(format!("  {time}"), subtle()),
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
    render_list(f, app, ListId::Procs, list_area, block, items, focused, "b build · t test · d debug · L logs · u up");
    draw_detail(f, app, detail_area);
}

fn draw_clean(f: &mut Frame, app: &mut App, area: Rect) {
    if app.storage.on {
        return super::app::storage::draw(f, app, area);
    }
    let (list_area, detail_area) = split(area, 60);
    let focused = app.focus == Focus::List;
    let rows: Vec<(bool, String, String, u64, Option<u64>)> = app.visible_clean().iter().map(|e| (app.clean_marked.contains(&e.label), e.label.clone(), e.kind.clone(), e.size, e.age)).collect();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|(marked, label, kind, size, age)| {
            let size_color = if *size >= 1_000_000_000 { RED } else if *size >= 100_000_000 { PEACH } else { TEXT };
            ListItem::new(Line::from(vec![
                Span::styled(if *marked { "◉ " } else { "○ " }, bold(if *marked { PEACH } else { OVERLAY })),
                Span::styled(format!("{:>9} ", crate::sysinfo::human_bytes(*size)), bold(size_color)),
                Span::styled(format!("{:>5} ", age.map(|a| format!("{a}d")).unwrap_or_default()), subtle()),
                Span::styled(format!("{:<10} ", truncate(kind, 10)), Style::new().fg(if kind == "cache" { TEAL } else { ACCENT })),
                Span::styled(label.clone(), theme::text()),
            ]))
        })
        .collect();
    let total: u64 = rows.iter().map(|r| r.3).sum();
    let extra = format!("{} · {}", rows.len(), crate::sysinfo::human_bytes(total));
    let block = pane_block(title_line("Build output", Some(extra), focused), focused);
    let empty = if !app.clean_scanned { "Scanning …" } else if app.clean_min_age > 0 { "Nothing that old – o changes the age" } else { "No build output found – p adds a folder" };
    render_list(f, app, ListId::Clean, list_area, block, items, focused, empty);
    draw_detail(f, app, detail_area);
}

fn draw_sync(f: &mut Frame, app: &mut App, area: Rect) {
    let card_h = (app.vaults.len().clamp(1, 4) + 2) as u16;
    let [top, rest] = Layout::vertical([Constraint::Length(card_h), Constraint::Min(4)]).spacing(1).areas(area);

    let mut lines = Vec::new();
    if app.vaults.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("No vaults synced yet.  ", theme::text()),
            Span::styled("devcmd vault add <path> [--server <host>]", Style::new().fg(ACCENT)),
        ]));
    }
    for (v, st) in &app.vaults {
        let open = app.conflicts.iter().filter(|(cv, _)| cv.path == v.path).count();
        let (icon, color) = match (&st.last_error, open) {
            (Some(_), _) => ("✗", RED),
            (None, n) if n > 0 => ("▲", PEACH),
            (None, _) if st.last_sync.is_some() => ("●", GREEN),
            _ => ("○", SUBTLE),
        };
        let last = st.last_sync.map(|t| {
            let (d, h) = crate::util::local_datetime(t);
            format!("synced {d} {h}")
        });
        let mut spans = vec![
            Span::styled(format!("{icon} "), bold(color)),
            Span::styled(format!("{:<16}", v.name), bold(TEXT)),
            Span::styled(format!("⇄ {:<20}", vault_server(app, &v.remote)), Style::new().fg(ACCENT)),
            Span::styled(format!(" {}", last.unwrap_or_else(|| "never synced".into())), subtle()),
        ];
        if open > 0 {
            spans.push(Span::styled(format!("  {open} conflict{}", if open == 1 { "" } else { "s" }), bold(PEACH)));
        }
        if let Some(e) = &st.last_error {
            spans.push(Span::styled(format!("  {e}"), Style::new().fg(RED)));
        } else {
            spans.push(Span::styled(format!("  {}", v.path.display()), Style::new().fg(BORDER)));
        }
        lines.push(Line::from(spans));
    }
    let title = title_line("Vaults", Some("s sync now · service: devcmd vault install".into()), false);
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
            let mut spans = vec![Span::styled("▲ ", bold(PEACH))];
            spans.extend(path_spans(&c.path));
            spans.push(Span::styled(format!("  {} · {} ↔ {}", v.name, c.current_device, c.other_device), subtle()));
            ListItem::new(Line::from(spans))
        })
        .collect();
    let block = pane_block(title_line("Conflicts", Some(format!("{}", app.conflicts.len())), focused), focused);
    render_list(f, app, ListId::Conflicts, list_area, block, items, focused, "✓ No conflicts – everything is in sync");
    draw_detail(f, app, detail_area);
}

/// Which server a vault syncs with: this machine or the name of another one.
fn vault_server(app: &App, remote: &str) -> String {
    let Some(hp) = crate::util::host_port(remote) else { return "?".into() };
    let (host, port) = hp.rsplit_once(':').unwrap_or((hp.as_str(), ""));
    if crate::util::is_local_host(host) && port == app.cfg.server.port.to_string() {
        return "this machine".into();
    }
    app.cfg.servers.get(&hp).and_then(|k| k.name.clone()).map(|n| format!("{n} ({host})")).unwrap_or(hp)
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
    Line::from(vec![Span::styled(format!("{time}  "), subtle()), Span::styled(msg.to_string(), Style::new().fg(color))])
}

// ---------------------------------------------------------------- overlays

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

#[allow(clippy::too_many_arguments)]
fn button(app: &mut App, spans: &mut Vec<Span<'static>>, x: &mut u16, y: u16, key: &str, label: &str, code: KeyCode, mods: KeyModifiers, color: ratatui::style::Color) {
    let text = format!(" {key} {label} ");
    let w = text.chars().count() as u16;
    spans.push(Span::styled(text, pill(color)));
    spans.push(Span::raw("  "));
    app.hits.push((Rect::new(*x, y, w, 1), Hit::Key(code, mods)));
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
    let staged = app.status.files.iter().filter(|f| f.section == Section::Staged).count();
    let branch = app.status.branch.clone();
    let Some(modal) = app.modal.take() else { return };
    let mut modal = modal;
    match &mut modal {
        Modal::Confirm { title, message, danger, .. } => {
            let color = if *danger { RED } else { ACCENT };
            let area = centered(screen, 68, 10);
            f.render_widget(Clear, area);
            let block = modal_block(title, color);
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(Paragraph::new(message.clone()).style(theme::text()).wrap(Wrap { trim: true }), Rect { height: inner.height.saturating_sub(2), ..inner });
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(app, &mut spans, &mut x, y, "y", "Yes", KeyCode::Char('y'), KeyModifiers::NONE, color);
            button(app, &mut spans, &mut x, y, "n", "No", KeyCode::Char('n'), KeyModifiers::NONE, SUBTLE);
            f.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        }
        Modal::Input { title, editor, hint, .. } => {
            let area = centered(screen, 76, 10);
            f.render_widget(Clear, area);
            let block = modal_block(title, ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(Paragraph::new(Line::styled(hint.clone(), subtle())), Rect { height: 1, ..inner });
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
            button(app, &mut spans, &mut x, y, "⏎", "OK", KeyCode::Enter, KeyModifiers::NONE, ACCENT);
            button(app, &mut spans, &mut x, y, "esc", "Cancel", KeyCode::Esc, KeyModifiers::NONE, SUBTLE);
            f.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        }
        Modal::Commit { editor, amend } => {
            let area = centered(screen, 84, 20);
            f.render_widget(Clear, area);
            let block = modal_block(if *amend { "Amend last commit" } else { "Commit" }, if *amend { PEACH } else { GREEN });
            let inner = block.inner(area);
            f.render_widget(block, area);
            let info = Line::from(vec![
                Span::styled(format!("{staged} staged file{}", if staged == 1 { "" } else { "s" }), theme::text()),
                Span::styled("  on ", subtle()),
                Span::styled(branch, bold(MAUVE)),
            ]);
            f.render_widget(Paragraph::new(info), Rect { height: 1, ..inner });
            let field = Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(3));
            let len = editor.first_line_len();
            let counter_color = if len > 72 { RED } else if len > 50 { YELLOW } else { SUBTLE };
            let fb = theme::float_frame()
                .border_style(Style::new().fg(ACCENT))
                .title_bottom(Line::styled(format!(" {len}/72 "), Style::new().fg(counter_color)).right_aligned());
            let edit_area = fb.inner(field);
            f.render_widget(fb, field);
            editor.render(f, edit_area, true);
            app.editor_area = edit_area;
            app.hits.push((edit_area, Hit::Editor));
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(app, &mut spans, &mut x, y, "ctrl+s", "Commit", KeyCode::Char('s'), KeyModifiers::CONTROL, GREEN);
            let amend_label = if *amend { "[x] Amend" } else { "[ ] Amend" };
            button(app, &mut spans, &mut x, y, "ctrl+a", amend_label, KeyCode::Char('a'), KeyModifiers::CONTROL, PEACH);
            button(app, &mut spans, &mut x, y, "esc", "Cancel", KeyCode::Esc, KeyModifiers::NONE, SUBTLE);
            f.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        }
        Modal::Pairing { code, .. } => {
            let area = centered(screen, 60, 14);
            f.render_widget(Clear, area);
            let block = modal_block("Pair a device", ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let left = crate::peers::pairing_secs_left().unwrap_or(0);
            let big = crate::peers::format_code(code).chars().map(|c| if c == ' ' { "   ".to_string() } else { format!("{c} ") }).collect::<String>();
            let lines = vec![
                Line::styled(format!("Pairing code of {}", app.cfg.device_name()), subtle()),
                Line::raw(""),
                Line::styled(big.trim_end().to_string(), bold(ACCENT)).centered(),
                Line::raw(""),
                Line::from(vec![Span::styled("On the other device:  ", subtle()), Span::styled(format!("devcmd pair {code}"), bold(TEXT))]),
                Line::styled("or press j in its Devices tab and enter the code.", subtle()),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(format!("{} ", SPINNER[app.spinner % SPINNER.len()]), Style::new().fg(YELLOW)),
                    Span::styled(format!("waiting… {}:{:02} left", left / 60, left % 60), subtle()),
                ]),
            ];
            f.render_widget(Paragraph::new(lines), Rect { height: inner.height.saturating_sub(1), ..inner });
            let y = inner.bottom() - 1;
            let mut spans = Vec::new();
            let mut x = inner.x;
            button(app, &mut spans, &mut x, y, "esc", "Cancel", KeyCode::Esc, KeyModifiers::NONE, SUBTLE);
            f.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        }
        Modal::Pick { title, items, selected, action } => {
            let lw = items.iter().map(|i| i.label.chars().count().min(40)).max().unwrap_or(0);
            let dw = items.iter().map(|i| i.detail.chars().count()).max().unwrap_or(0);
            let w = (lw + dw + 10).clamp(40, 100) as u16;
            let area = centered(screen, w + 4, (items.len() as u16 + 4).min(screen.height.saturating_sub(4)).max(6));
            f.render_widget(Clear, area);
            let switches = items.iter().any(|i| i.on.is_some());
            let foot = if matches!(action, crate::tui::app::PickAction::Browse { .. }) {
                " ⏎ open/fetch · ⌫ up · d fetch · esc close "
            } else if switches {
                " ⏎/␣ toggle · esc done "
            } else {
                " ⏎ choose · esc cancel "
            };
            let block = modal_block(title, ACCENT).title_bottom(Line::styled(foot, subtle()).right_aligned());
            let inner = block.inner(area);
            f.render_widget(block, area);
            let label_w = items.iter().map(|i| i.label.chars().count()).max().unwrap_or(0).min(40);
            let list: Vec<ListItem> = items
                .iter()
                .map(|i| {
                    let mut spans = Vec::new();
                    if let Some(on) = i.on {
                        spans.push(Span::styled(if on { "● " } else { "○ " }, bold(if on { GREEN } else { SUBTLE })));
                    }
                    spans.push(Span::styled(format!("{:<label_w$}", truncate(&i.label, 40)), bold(TEXT)));
                    if !i.detail.is_empty() {
                        spans.push(Span::styled(format!("  {}", i.detail), subtle()));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            let mut state = ListState::default().with_selected(Some(*selected));
            f.render_stateful_widget(List::new(list).highlight_style(theme::selected()).highlight_symbol(Line::styled("▌ ", Style::new().fg(ACCENT))), inner, &mut state);
        }
        Modal::Output { title, lines, scroll } => {
            let area = centered(screen, screen.width.saturating_sub(10).min(110), (lines.len() as u16 + 4).min(screen.height.saturating_sub(4)).max(8));
            f.render_widget(Clear, area);
            let block = modal_block(title, RED).title_bottom(Line::styled(" any key closes · j/k scroll ", subtle()).right_aligned());
            let inner = block.inner(area);
            f.render_widget(block, area);
            let visible: Vec<Line> = lines.iter().skip(*scroll).take(inner.height as usize).cloned().collect();
            f.render_widget(Paragraph::new(visible).style(theme::text()).wrap(Wrap { trim: false }), inner);
            app.hits.push((area, Hit::Key(KeyCode::Esc, KeyModifiers::NONE)));
        }
    }
    app.modal = Some(modal);
}

fn draw_help(f: &mut Frame, app: &mut App) {
    let area = centered(f.area(), 130, 42);
    f.render_widget(Clear, area);
    let block = modal_block("Keys in effect", ACCENT).title_bottom(Line::styled(" any key or click closes · :Keymaps lists every mode ", subtle()).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let cols: [Rect; 3] = Layout::horizontal([Constraint::Percentage(33), Constraint::Percentage(33), Constraint::Percentage(34)]).spacing(2).areas(inner);
    // Help is open, so the active mode is `help`; show the view behind it.
    app.help = false;
    let groups = app.active_mappings();
    app.help = true;
    let head = |t: &str| Line::styled(t.to_string(), bold(MAUVE));
    let row = |lhs: &str, desc: &str, src: &str| {
        let mut spans = vec![Span::styled(format!("{:>11}  ", truncate(lhs, 11)), bold(ACCENT)), Span::styled(desc.to_string(), theme::text())];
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
    columns[0].extend([Line::raw(""), head("Mouse"), row("click", "select · toolbar · hints", ""), row("double", "activate (like ⏎)", "")]);
    for (lines, area) in columns.into_iter().zip(cols) {
        f.render_widget(Paragraph::new(lines), area);
    }
}
