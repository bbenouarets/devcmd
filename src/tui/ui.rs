//! Rendering. Every clickable element registers its area in `app.hits`.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, Padding, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap};

use super::app::*;
use super::highlight;
use super::theme::{self, *};
use crate::git::Section;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    app.list_areas.clear();
    let [header, tabs, body, footer] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(f.area());

    draw_header(f, app, header);
    draw_tabs(f, app, tabs);
    let body = body.inner(ratatui::layout::Margin { horizontal: 0, vertical: 0 });
    if app.repo.is_none() && app.tab.needs_repo() {
        draw_no_repo(f, app, body);
    } else {
        match app.tab {
            Tab::Status => draw_status(f, app, body),
            Tab::Log => draw_log(f, app, body),
            Tab::Branches => draw_branches(f, app, body),
            Tab::Worktrees => draw_worktrees(f, app, body),
            Tab::Stash => draw_stash(f, app, body),
            Tab::Server => draw_server(f, app, body),
            Tab::Sync => draw_sync(f, app, body),
        }
    }
    draw_footer(f, app, footer);
    draw_toast(f, app, body);

    if app.modal.is_some() {
        app.hits.clear();
        draw_modal(f, app);
    } else if app.help {
        app.hits.clear();
        draw_help(f, app);
    }
}

// ---------------------------------------------------------------- chrome

fn draw_header(f: &mut Frame, app: &mut App, area: Rect) {
    let mut left = vec![Span::styled(" ◆ devcmd ", pill(ACCENT)), Span::raw(" ")];
    if app.repo.is_some() {
        left.push(Span::styled(app.repo_name.clone(), bold(TEXT)));
        left.push(Span::styled("  on ", subtle()));
        let branch = if app.status.branch.is_empty() { "…".to_string() } else { app.status.branch.clone() };
        left.push(Span::styled(branch, bold(MAUVE)));
        match &app.status.upstream {
            Some(u) => {
                left.push(Span::styled(format!("  {u}"), subtle()));
                if app.status.ahead > 0 {
                    left.push(Span::styled(format!(" ↑{}", app.status.ahead), bold(GREEN)));
                }
                if app.status.behind > 0 {
                    left.push(Span::styled(format!(" ↓{}", app.status.behind), bold(RED)));
                }
                if app.status.ahead == 0 && app.status.behind == 0 {
                    left.push(Span::styled(" ✓", Style::new().fg(GREEN)));
                }
            }
            None => left.push(Span::styled("  no upstream", subtle())),
        }
    } else {
        left.push(Span::styled(app.cwd.display().to_string(), subtle()));
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);

    let mut right = Vec::new();
    if !app.conflicts.is_empty() {
        let n = app.conflicts.len();
        right.push(Span::styled(format!(" ▲ {n} sync conflict{} ", if n == 1 { "" } else { "s" }), pill(PEACH)));
        right.push(Span::raw(" "));
    }
    if !app.jobs.is_empty() {
        right.push(Span::styled(format!("{} {} ", SPINNER[app.spinner % SPINNER.len()], app.jobs.join(", ")), Style::new().fg(YELLOW)));
    }
    if let Some(s) = &app.server {
        right.push(Span::styled(format!(" ● serving :{} ", s.options.port), pill(GREEN)));
    }
    if !right.is_empty() {
        let total: u16 = right.iter().map(|s| s.content.chars().count() as u16).sum();
        if !app.conflicts.is_empty() {
            let w = right[0].content.chars().count() as u16;
            app.hits.push((Rect::new(area.right().saturating_sub(total), area.y, w, 1), Hit::Tab(Tab::Sync)));
        }
        f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
    }
}

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let mut x = area.x + 1;
    let mut spans = vec![Span::raw(" ")];
    for (i, tab) in TABS.iter().enumerate() {
        let badge = match tab {
            Tab::Status if !app.status.files.is_empty() => format!(" {}", app.status.files.len()),
            Tab::Stash if !app.stashes.is_empty() => format!(" {}", app.stashes.len()),
            Tab::Sync if !app.conflicts.is_empty() => format!(" {}", app.conflicts.len()),
            Tab::Worktrees if app.worktrees.len() > 1 => format!(" {}", app.worktrees.len()),
            _ => String::new(),
        };
        let label = format!(" {} {}{} ", i + 1, tab.title(), badge);
        let w = label.chars().count() as u16;
        if *tab == app.tab {
            spans.push(Span::styled(label, pill(ACCENT)));
        } else {
            spans.push(Span::styled(format!(" {}", i + 1), Style::new().fg(ACCENT)));
            spans.push(Span::styled(format!(" {}", tab.title()), Style::new().fg(TEXT)));
            spans.push(Span::styled(format!("{badge} "), Style::new().fg(YELLOW)));
        }
        app.hits.push((Rect::new(x, area.y, w, 1), Hit::Tab(*tab)));
        x += w + 1;
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    let mut spans = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    let right_w = 18u16;
    for h in app.hints() {
        let w = (h.key.chars().count() + h.label.chars().count() + 4) as u16;
        if x + w > area.right().saturating_sub(right_w) {
            break;
        }
        spans.push(Span::styled(format!(" {} ", h.key), Style::new().bg(SELECTION).fg(ACCENT).add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!(" {}  ", h.label), subtle()));
        app.hits.push((Rect::new(x, area.y, w, 1), Hit::Key(h.code, h.mods)));
        x += w + 1;
        spans.push(Span::raw(""));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let right = Line::from(vec![
        Span::styled(" ? ", Style::new().bg(SELECTION).fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(" help ", subtle()),
        Span::styled(" q ", Style::new().bg(SELECTION).fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(" quit ", subtle()),
    ]);
    let r = Rect::new(area.right().saturating_sub(right_w), area.y, right_w, 1);
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), r);
    app.hits.push((Rect::new(r.x + 2, r.y, 8, 1), Hit::Key(KeyCode::Char('?'), KeyModifiers::NONE)));
    app.hits.push((Rect::new(r.x + 10, r.y, 8, 1), Hit::Key(KeyCode::Char('q'), KeyModifiers::NONE)));
}

fn draw_toast(f: &mut Frame, app: &App, body: Rect) {
    let Some(t) = &app.toast else { return };
    let (icon, color) = match t.level {
        Level::Info => ("ℹ", ACCENT),
        Level::Success => ("✓", GREEN),
        Level::Error => ("✗", RED),
    };
    let text: String = t.text.chars().take(200).collect();
    let max_w = (body.width * 2 / 3).max(20);
    let w = (text.chars().count() as u16 + 6).min(max_w);
    let lines = ((text.chars().count() as u16 + 3) / (w.saturating_sub(4)).max(1) + 1).min(4);
    let area = Rect::new(body.right().saturating_sub(w + 1), body.bottom().saturating_sub(lines + 2), w, lines + 2);
    f.render_widget(Clear, area);
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().fg(color));
    let p = Paragraph::new(Line::from(vec![Span::styled(format!("{icon} "), bold(color)), Span::styled(text, theme::text())])).wrap(Wrap { trim: true }).block(block);
    f.render_widget(p, area);
}

fn pane_block(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(focused))
        .title(title.into())
        .padding(Padding::horizontal(0))
}

fn title_line(text: &str, extra: Option<String>, focused: bool) -> Line<'static> {
    let mut spans = vec![Span::styled(format!(" {text} "), theme::title(focused))];
    if let Some(e) = extra {
        spans.push(Span::styled(format!("{e} "), subtle()));
    }
    Line::from(spans)
}

/// Splits the body into list and detail panes, side by side on wide screens.
fn split(area: Rect, list_pct: u16) -> (Rect, Rect) {
    let dir = if area.width >= 100 { Direction::Horizontal } else { Direction::Vertical };
    let pct = if dir == Direction::Vertical { 40 } else { list_pct };
    let [a, b] = Layout::default().direction(dir).constraints([Constraint::Percentage(pct), Constraint::Percentage(100 - pct)]).areas(area);
    (a, b)
}

#[allow(clippy::too_many_arguments)]
fn render_list(f: &mut Frame, app: &mut App, id: ListId, area: Rect, block: Block<'static>, items: Vec<ListItem<'static>>, focused: bool, empty: &str) {
    let inner = block.inner(area);
    if items.is_empty() {
        f.render_widget(Paragraph::new(Line::styled(format!(" {empty}"), subtle())).block(block), area);
        app.hits.push((inner, Hit::List(id)));
        return;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(if focused { selected() } else { Style::new().bg(SELECTION) })
        .highlight_symbol(if focused { "▌" } else { " " })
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

fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Detail;
    let total = app.detail.lines.len();
    let extra = (total > 0).then(|| format!("{total} lines"));
    let block = pane_block(title_line(&app.detail.title, extra, focused), focused).padding(Padding::left(1));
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
                ListItem::new(Line::from(vec![Span::styled(format!(" {} ", section.title().to_uppercase()), bold(color)), Span::styled(format!("{n}"), subtle())]))
            }
            StatusRow::File(i) => {
                let file = &app.status.files[*i];
                let mut spans = vec![Span::styled(format!("  {} ", file.code), bold(status_color(file.code)))];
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
                        let (txt, color) = if let Some(b) = r.strip_prefix("HEAD -> ") {
                            (format!("◉ {b}"), GREEN)
                        } else if let Some(t) = r.strip_prefix("tag: ") {
                            (format!("⚑ {t}"), PEACH)
                        } else if r.contains('/') {
                            (r.to_string(), MAUVE)
                        } else {
                            (r.to_string(), GREEN)
                        };
                        spans.push(Span::styled(format!("[{txt}]"), bold(color)));
                        spans.push(Span::raw(" "));
                    }
                }
                spans.push(Span::styled(c.subject.clone(), theme::text()));
                spans.push(Span::styled(format!("  {} · {}", c.author, c.date), subtle()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let extra = Some(if app.log_all { "all branches".into() } else { app.status.branch.clone() });
    let block = pane_block(title_line("History", extra, focused), focused);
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
            spans.push(Span::styled(" ● ", bold(GREEN)));
            spans.push(Span::styled(b.name.clone(), bold(GREEN)));
        } else if b.remote {
            spans.push(Span::styled("   ", subtle()));
            spans.push(Span::styled(b.name.clone(), Style::new().fg(MAUVE)));
        } else {
            spans.push(Span::raw("   "));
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
        spans.push(Span::styled(format!("  {}", b.subject), Style::new().fg(BORDER)));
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
                Span::styled(if current { " ● " } else { "   " }, bold(GREEN)),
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
                Span::styled(format!(" {} ", s.reference), Style::new().fg(YELLOW)),
                Span::styled(s.message.clone(), theme::text()),
                Span::styled(format!("  {}", s.date), subtle()),
            ]))
        })
        .collect();
    let block = pane_block(title_line("Stashes", None, focused), focused);
    render_list(f, app, ListId::Stash, list_area, block, items, focused, "No stashes – press n to stash your changes");
    draw_detail(f, app, detail_area);
}

fn ago(ts: u64) -> String {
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
    let [top, mid, bottom] = Layout::vertical([Constraint::Length(6), Constraint::Min(5), Constraint::Length(8)]).areas(area);

    // Local server card.
    let running = app.server_running();
    let token = app.cfg.server.token.clone().unwrap_or_else(|| "(generated on first start)".into());
    let token_shown = if app.show_token || app.cfg.server.token.is_none() { token } else { "•".repeat(16) + "  (t: show · y: copy)" };
    let urls = app.server.as_ref().map(|s| s.urls().join("   ")).unwrap_or_else(|| format!("port {}", app.cfg.server.port));
    let state = if running { Span::styled(" ● RUNNING ", pill(GREEN)) } else { Span::styled(" ○ STOPPED ", Style::new().bg(SELECTION).fg(SUBTLE).add_modifier(Modifier::BOLD)) };
    let lines = vec![
        Line::from(vec![state, Span::styled(format!("  {}", app.cfg.server_name()), bold(TEXT)), Span::styled(format!("   {urls}"), Style::new().fg(ACCENT))]),
        Line::from(vec![Span::styled(" root   ", subtle()), Span::styled(app.cfg.repo_root().display().to_string(), theme::text())]),
        Line::from(vec![Span::styled(" token  ", subtle()), Span::styled(token_shown, Style::new().fg(YELLOW))]),
        Line::from(vec![
            Span::styled(" ", subtle()),
            Span::styled(if running { "Other machines: devcmd login <url> <token>, then devcmd clone <name>/<repo>" } else { "Press s to serve your repositories to the local network" }, subtle()),
        ]),
    ];
    let block = pane_block(title_line("Local git server", None, false), false);
    f.render_widget(Paragraph::new(lines).block(block), top);

    // Servers and repositories.
    let [servers_area, repos_area] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(mid);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .servers
        .iter()
        .map(|s| {
            let dot = if s.local {
                if running { Span::styled(" ● ", bold(GREEN)) } else { Span::styled(" ○ ", subtle()) }
            } else {
                Span::styled(" ◆ ", Style::new().fg(ACCENT))
            };
            let access = if s.local || !s.auth {
                Span::raw("")
            } else if s.has_token {
                Span::styled("  ✓ token", Style::new().fg(GREEN))
            } else {
                Span::styled("  🔒 L: login", Style::new().fg(PEACH))
            };
            ListItem::new(Line::from(vec![dot, Span::styled(s.name.clone(), bold(TEXT)), Span::styled(format!("  {}", s.url.trim_start_matches("http://")), subtle()), access]))
        })
        .collect();
    let scanning = app.jobs.iter().any(|j| j == "scan");
    let extra = Some(if scanning { "scanning…".into() } else { format!("{} found", app.servers.len()) });
    let block = pane_block(title_line("Servers", extra, focused), focused);
    render_list(f, app, ListId::Servers, servers_area, block, items, focused, "No servers");

    let rfocused = app.focus == Focus::Detail;
    let items: Vec<ListItem> = app
        .remote_repos
        .iter()
        .map(|r| {
            let mut spans = vec![Span::styled(format!(" {}", r.name), bold(TEXT))];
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
        (None, _) => "No repositories yet – press S to share the current one".to_string(),
    };
    let title = app.selected_server().map(|s| format!("Repositories · {}", s.name.trim_end_matches(" (this machine)"))).unwrap_or_else(|| "Repositories".into());
    let block = pane_block(title_line(&title, Some("⏎/c clone".into()), rfocused), rfocused);
    render_list(f, app, ListId::Repos, repos_area, block, items, rfocused, &empty);

    // Activity log.
    let log: Vec<Line> = {
        let l = app.server_log.lock().unwrap();
        let h = bottom.height.saturating_sub(2) as usize;
        l.iter().rev().take(h).rev().map(|s| activity_line(s)).collect()
    };
    let log = if log.is_empty() { vec![Line::styled(" No activity yet", subtle())] } else { log };
    f.render_widget(Paragraph::new(log).block(pane_block(title_line("Activity", None, false), false)), bottom);
}

fn draw_sync(f: &mut Frame, app: &mut App, area: Rect) {
    let card_h = (app.vaults.len().clamp(1, 4) + 2) as u16;
    let [top, rest] = Layout::vertical([Constraint::Length(card_h), Constraint::Min(4)]).areas(area);

    let mut lines = Vec::new();
    if app.vaults.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(" No vaults synced yet. ", theme::text()),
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
            Span::styled(format!(" {icon} "), bold(color)),
            Span::styled(format!("{:<16}", v.name), bold(TEXT)),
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

    let (list_area, detail_area) = split(rest, 38);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .conflicts
        .iter()
        .map(|(v, c)| {
            let mut spans = vec![Span::styled(" ▲ ", bold(PEACH))];
            spans.extend(path_spans(&c.path));
            spans.push(Span::styled(format!("  {} · {} ↔ {}", v.name, c.current_device, c.other_device), subtle()));
            ListItem::new(Line::from(spans))
        })
        .collect();
    let block = pane_block(title_line("Conflicts", Some(format!("{}", app.conflicts.len())), focused), focused);
    render_list(f, app, ListId::Conflicts, list_area, block, items, focused, "✓ No conflicts – everything is in sync");
    draw_detail(f, app, detail_area);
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
    Line::from(vec![Span::styled(format!(" {time} "), subtle()), Span::styled(msg.to_string(), Style::new().fg(color))])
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
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Line::styled(format!(" {title} "), bold(color)))
        .padding(Padding::horizontal(1))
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
            let area = centered(screen, 64, 8);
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
            let area = centered(screen, 72, 8);
            f.render_widget(Clear, area);
            let block = modal_block(title, ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            f.render_widget(Paragraph::new(Line::styled(hint.clone(), subtle())), Rect { height: 1, ..inner });
            let field = Rect::new(inner.x, inner.y + 1, inner.width, 3);
            let fb = Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().fg(ACCENT));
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
            let area = centered(screen, 80, 18);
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
            let fb = Block::bordered()
                .border_type(BorderType::Rounded)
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
    let area = centered(f.area(), 84, 30);
    f.render_widget(Clear, area);
    let block = modal_block("Keyboard & mouse", ACCENT).title_bottom(Line::styled(" any key or click closes ", subtle()).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [left, right] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(inner);

    let row = |k: &str, d: &str| Line::from(vec![Span::styled(format!("{k:>12} "), bold(ACCENT)), Span::styled(d.to_string(), theme::text())]);
    let head = |t: &str| Line::styled(t.to_string(), bold(MAUVE));
    let global = vec![
        head("Navigation"),
        row("1-7  [ ]", "switch tab"),
        row("j/k  ↑/↓", "move selection"),
        row("g/G", "first / last"),
        row("tab  h/l", "switch pane"),
        row("J/K", "scroll detail"),
        row("^d / ^u", "detail half page"),
        Line::raw(""),
        head("Git"),
        row("f", "fetch --all"),
        row("p", "pull --ff-only"),
        row("P", "push (sets upstream)"),
        row("R", "refresh"),
        Line::raw(""),
        head("Mouse"),
        row("click", "select · tabs · hints"),
        row("double", "activate (like ⏎)"),
        row("wheel", "scroll list / diff"),
        Line::raw(""),
        row("?", "this help"),
        row("q / ^c", "quit"),
    ];
    let mut tab_help = vec![head(&format!("{} tab", app.tab.title()))];
    for h in app.hints() {
        tab_help.push(row(h.key, h.label));
    }
    let extra: &[(&str, &str)] = match app.tab {
        Tab::Status => &[("X", ""), ("D", "discard everything"), ("", ""), ("Commit dialog", ""), ("ctrl+s", "commit"), ("alt+⏎", "commit"), ("ctrl+a", "toggle amend"), ("esc", "close (keeps draft)")],
        Tab::Branches => &[("X", "force delete")],
        Tab::Worktrees => &[("X", "force remove"), ("", ""), ("exit", "leave shell → back here")],
        Tab::Server => &[("⏎", "show repos / clone"), ("y", "copy token")],
        Tab::Sync => &[("⏎", "merge in editor"), ("J/K", "scroll diff"), ("", ""), ("Versions", ""), ("current", "version in the vault now"), ("other", "version set aside"), ("both", "other saved next to the note")],
        _ => &[],
    };
    for (k, d) in extra {
        if *k == "X" && d.is_empty() {
            continue;
        }
        if d.is_empty() && !k.is_empty() {
            tab_help.push(head(k));
        } else if k.is_empty() {
            tab_help.push(Line::raw(""));
        } else {
            tab_help.push(row(k, d));
        }
    }
    f.render_widget(Paragraph::new(global), left);
    f.render_widget(Paragraph::new(tab_help), right);
}
