//! The sidebar (like a file tree in Neovim or the activity bar of an
//! editor): every tool by group, the Git panels below Git, counts as badges.
//!
//! Three shapes (layout.rs, `[tui.layout] sidebar`):
//! - **expanded:** groups that fold, tool names, badges and leader keys;
//! - **rail:** a column of icons;
//! - **hidden.**
//!
//! `auto` picks one by the terminal width. `<C-b>` switches between expanded
//! and icons, `<C-w>b` cycles through all three, `<C-w>e` moves the keyboard
//! into the tree (shown expanded while it has the focus): `j`/`k`, `⏎`/`l`
//! open, `space` folds a group, `h` goes to the group, `esc` returns.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::*;
use crate::tui::layout::Sidebar;
use crate::tui::theme::{
    self as th, ACCENT, BORDER, DARK, MANTLE, MAUVE, OVERLAY, PEACH, SELECTION, SUBTLE, TEXT,
    YELLOW,
};
use crate::tui::tools::{self, PANELS, Tool};

/// Keyboard state of the sidebar.
#[derive(Debug, Default)]
pub struct Nav {
    /// The keys go to the tree (`<C-w>e`).
    pub focused: bool,
    /// Selected row while focused.
    pub sel: usize,
    /// Width of the last frame (the sidebar's `auto` shape for the keys).
    pub width: u16,
}

/// The groups: name, tool ids, folded by default. Tools of no group
/// (pickers, tools of init.lua) are listed under the last one.
pub const GROUPS: [(&str, &[&str], bool); 6] = [
    (
        "Workspace",
        &["start", "git", "run", "ports", "docker", "commands"],
        false,
    ),
    (
        "Devices",
        &["devices", "sync", "repos", "backups", "skills"],
        false,
    ),
    ("T3 Code", &["t3", "t3chat"], false),
    (
        "System",
        &["monitor", "security", "clean", "cache", "updates"],
        false,
    ),
    ("Customize", &["dotfiles", "themes", "plugins"], false),
    ("More", &[], true),
];

/// A row of the tree.
#[derive(Clone, Copy)]
pub enum Row {
    Group(usize),
    Tool(&'static Tool),
    /// A Git panel below Git.
    Panel(Tab),
}

/// The tools of group `i`.
pub fn group_tools(i: usize) -> Vec<&'static Tool> {
    let (_, ids, _) = GROUPS[i];
    if i + 1 < GROUPS.len() {
        return ids
            .iter()
            .filter_map(|id| tools::all().into_iter().find(|t| t.id == *id))
            .collect();
    }
    let listed: Vec<&str> = GROUPS.iter().flat_map(|g| g.1.iter().copied()).collect();
    tools::all()
        .into_iter()
        .filter(|t| !listed.contains(&t.id))
        .collect()
}

/// The group a tool is listed in.
pub fn group_of(id: &str) -> &'static str {
    GROUPS
        .iter()
        .find(|g| g.1.contains(&id))
        .map_or(GROUPS[GROUPS.len() - 1].0, |g| g.0)
}

fn folded(app: &App, i: usize) -> bool {
    app.layout.group_folded(GROUPS[i].0, GROUPS[i].2)
}

/// The rows of the expanded tree (`rail`: the icons, groups as gaps, no
/// "More").
pub fn rows(app: &App, rail: bool) -> Vec<Row> {
    let mut out = Vec::new();
    let git_open = app.repo.is_some() && gitview::is_panel(app.tab);
    for i in 0..GROUPS.len() {
        if rail && i + 1 == GROUPS.len() {
            break;
        }
        let list = group_tools(i);
        if list.is_empty() {
            continue;
        }
        out.push(Row::Group(i));
        if !rail && folded(app, i) {
            continue;
        }
        for t in list {
            out.push(Row::Tool(t));
            if !rail && git_open && t.id == "git" {
                out.extend(PANELS.iter().map(|p| Row::Panel(p.2)));
            }
        }
    }
    if rail && matches!(out.first(), Some(Row::Group(_))) {
        out.remove(0);
    }
    out
}

/// The row of the current view: its Git panel, its tool or its group.
fn active_row(app: &App, rows: &[Row]) -> Option<usize> {
    let id = app.tab.tool().id;
    rows.iter()
        .position(|r| matches!(r, Row::Panel(t) if *t == app.tab))
        .or_else(|| {
            rows.iter()
                .position(|r| matches!(r, Row::Tool(t) if t.id == id))
        })
        .or_else(|| {
            rows.iter()
                .position(|r| matches!(r, Row::Group(i) if GROUPS[*i].0 == group_of(id)))
        })
}

/// A count next to a tool: changed files, sync conflicts, running processes.
pub fn badge(app: &App, tool: &Tool) -> Option<(String, ratatui::style::Color)> {
    match tool.tab()? {
        Tab::Status if !app.status.files.is_empty() => {
            Some((app.status.files.len().to_string(), YELLOW))
        }
        Tab::Sync if !app.conflicts.is_empty() => Some((app.conflicts.len().to_string(), PEACH)),
        Tab::Run if app.procs.iter().any(|p| p.running()) => Some((
            app.procs.iter().filter(|p| p.running()).count().to_string(),
            YELLOW,
        )),
        _ => None,
    }
}

fn panel_count(app: &App, tab: Tab) -> Option<usize> {
    let n = match tab {
        Tab::Status => app.status.files.len(),
        Tab::Branches => app.branches.len(),
        Tab::Stash => app.stashes.len(),
        Tab::Worktrees => app.worktrees.len(),
        _ => return None,
    };
    (n > 0).then_some(n)
}

// ---------------------------------------------------------------- drawing

/// Draws the sidebar into `area` (its right column is the border).
pub fn draw(f: &mut Frame, app: &mut App, area: Rect, shape: Sidebar) {
    if area.width < 3 || area.height < 2 {
        return;
    }
    f.buffer_mut().set_style(area, Style::new().bg(MANTLE));
    let border = Rect {
        x: area.right() - 1,
        width: 1,
        ..area
    };
    for y in border.top()..border.bottom() {
        f.render_widget(
            Paragraph::new(Span::styled("│", Style::new().fg(BORDER))),
            Rect {
                y,
                height: 1,
                ..border
            },
        );
    }
    let inner = Rect {
        width: area.width - 1,
        ..area
    };
    let list = Rect {
        height: inner.height - 1,
        ..inner
    };
    let footer = Rect {
        y: inner.bottom() - 1,
        height: 1,
        ..inner
    };
    let rail = shape == Sidebar::Rail;
    let rows = rows(app, rail);
    let focused = app.sidebar.focused;
    let active = active_row(app, &rows);
    if focused {
        app.sidebar.sel = app.sidebar.sel.min(rows.len().saturating_sub(1));
    }
    let keep = if focused {
        Some(app.sidebar.sel)
    } else {
        active
    };
    let h = list.height as usize;
    let offset = keep
        .map_or(0, |k| (k + 2).saturating_sub(h))
        .min(rows.len().saturating_sub(h));
    for (n, row) in rows.iter().enumerate().skip(offset).take(h) {
        let r = Rect {
            y: list.y + (n - offset) as u16,
            height: 1,
            ..list
        };
        let on = active == Some(n);
        let sel = focused && app.sidebar.sel == n;
        if rail {
            draw_rail_row(f, app, r, *row, on);
        } else {
            draw_row(f, app, r, *row, on, sel, rows.get(n + 1));
        }
    }
    // Footer: collapse / expand.
    let key = app
        .keys
        .lhs_of("win.sidebar", &["normal"])
        .map(|k| app.keys.pretty(&k))
        .unwrap_or_default();
    let line = if rail {
        Line::from(Span::styled(
            format!(" {} ", th::icon("\u{f101}", "»", ">>")),
            Style::new().fg(SUBTLE),
        ))
    } else {
        let left = format!(" {} collapse", th::icon("\u{f100}", "«", "<<"));
        let pad =
            (footer.width as usize).saturating_sub(left.chars().count() + key.chars().count() + 1);
        Line::from(vec![
            Span::styled(left, Style::new().fg(SUBTLE)),
            Span::raw(" ".repeat(pad)),
            Span::styled(key, Style::new().fg(OVERLAY)),
        ])
    };
    f.render_widget(Paragraph::new(line), footer);
    app.hits.push((footer, Hit::Action("win.sidebar")));
}

fn draw_row(
    f: &mut Frame,
    app: &mut App,
    r: Rect,
    row: Row,
    on: bool,
    sel: bool,
    next: Option<&Row>,
) {
    let w = r.width as usize;
    let bar = |on: bool| Span::styled(if on { "▌" } else { " " }, Style::new().fg(ACCENT));
    let base = if sel {
        Style::new().bg(ACCENT).fg(DARK)
    } else if on {
        Style::new().bg(SELECTION)
    } else {
        Style::new()
    };
    let (left, right, hit): (Vec<Span<'static>>, Option<Span<'static>>, Hit) = match row {
        Row::Group(i) => {
            let chevron = if folded(app, i) {
                th::icon("\u{f105}", "▸", "+")
            } else {
                th::icon("\u{f107}", "▾", "-")
            };
            let n = if folded(app, i) {
                Some(Span::styled(
                    group_tools(i).len().to_string(),
                    Style::new().fg(OVERLAY),
                ))
            } else {
                None
            };
            let style = if sel {
                base
            } else {
                Style::new()
                    .fg(if on { MAUVE } else { OVERLAY })
                    .add_modifier(Modifier::BOLD)
            };
            (
                vec![
                    Span::raw(" "),
                    Span::styled(format!("{chevron} {}", GROUPS[i].0.to_uppercase()), style),
                ],
                n,
                Hit::Group(i),
            )
        }
        Row::Tool(t) => {
            let g = t.glyph();
            let label = if g.is_empty() {
                t.title.to_string()
            } else {
                format!("{g} {}", t.title)
            };
            let style = if sel {
                base.add_modifier(Modifier::BOLD)
            } else if on {
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
            } else if matches!(t.kind, tools::Kind::Overlay(_)) {
                Style::new().fg(SUBTLE).add_modifier(Modifier::ITALIC)
            } else {
                Style::new().fg(SUBTLE)
            };
            let right = match badge(app, t) {
                Some((n, c)) => Some(Span::styled(
                    n,
                    if sel {
                        base
                    } else {
                        Style::new().fg(c).add_modifier(Modifier::BOLD)
                    },
                )),
                None => app.tool_keys(t.id).map(|k| {
                    Span::styled(
                        k,
                        if sel {
                            base
                        } else {
                            Style::new().fg(OVERLAY).add_modifier(Modifier::DIM)
                        },
                    )
                }),
            };
            (
                vec![bar(on), Span::raw(" "), Span::styled(label, style)],
                right,
                Hit::Tool(t.id),
            )
        }
        Row::Panel(tab) => {
            let last = !matches!(next, Some(Row::Panel(_)));
            let branch = if last {
                th::icon("└", "└", "`")
            } else {
                th::icon("├", "├", "|")
            };
            let title = PANELS.iter().find(|p| p.2 == tab).map_or("", |p| p.1);
            let style = if sel {
                base
            } else if on {
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(SUBTLE)
            };
            let right = panel_count(app, tab).map(|n| {
                Span::styled(
                    n.to_string(),
                    if sel { base } else { Style::new().fg(OVERLAY) },
                )
            });
            (
                vec![
                    bar(on),
                    Span::styled(format!("   {branch} "), Style::new().fg(BORDER)),
                    Span::styled(title, style),
                ],
                right,
                Hit::Tab(tab),
            )
        }
    };
    // Fit: the name gives way to the badge.
    let right_w = right.as_ref().map_or(0, |s| s.width() + 1);
    let mut used = 0usize;
    let mut spans = Vec::new();
    for s in left {
        let room = w.saturating_sub(right_w + used);
        if room == 0 {
            break;
        }
        let text = if s.width() > room {
            th::fit(&s.content, room)
        } else {
            s.content.to_string()
        };
        used += Span::raw(text.clone()).width();
        spans.push(Span::styled(text, s.style));
    }
    if let Some(rs) = right {
        spans.push(Span::raw(
            " ".repeat(w.saturating_sub(used + rs.width() + 1)),
        ));
        spans.push(rs);
        spans.push(Span::raw(" "));
    }
    f.render_widget(Paragraph::new(Line::from(spans)).style(base), r);
    app.hits.push((r, hit));
}

fn draw_rail_row(f: &mut Frame, app: &mut App, r: Rect, row: Row, on: bool) {
    let Row::Tool(t) = row else {
        return;
    };
    let g = t.glyph();
    let g = if g.is_empty() {
        t.title.chars().next().unwrap_or('?').to_string()
    } else {
        g.to_string()
    };
    let dot = badge(app, t)
        .map(|(_, c)| Span::styled("•", Style::new().fg(c)))
        .unwrap_or(Span::raw(" "));
    let style = if on {
        Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(SUBTLE)
    };
    let line = Line::from(vec![
        Span::styled(if on { "▌" } else { " " }, Style::new().fg(ACCENT)),
        Span::styled(format!(" {g}"), style),
        dot,
    ]);
    f.render_widget(
        Paragraph::new(line).style(if on {
            Style::new().bg(SELECTION)
        } else {
            Style::new()
        }),
        r,
    );
    app.hits.push((r, Hit::Tool(t.id)));
}

/// The top bar next to an expanded sidebar: where you are instead of the
/// toolbar (`Workspace › Git › Files`); clicking the group focuses the tree.
pub fn breadcrumb(app: &mut App, area: Rect) -> Line<'static> {
    let tool = app.tab.tool();
    let sep = Span::styled(
        format!(" {} ", th::icon("\u{f054}", "›", ">")),
        Style::new().fg(OVERLAY),
    );
    let group = group_of(tool.id);
    let g = tool.glyph();
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(group.to_string(), Style::new().fg(SUBTLE)),
        sep.clone(),
        Span::styled(
            if g.is_empty() {
                tool.title.to_string()
            } else {
                format!("{g} {}", tool.title)
            },
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
    ];
    let gw = (group.chars().count()) as u16;
    app.hits.push((
        Rect::new(area.x + 2, area.y, gw, 1),
        Hit::Action("win.explorer"),
    ));
    if let Some((_, title)) = tools::panel(app.tab) {
        spans.extend([
            sep,
            Span::styled(title.to_string(), Style::new().fg(ACCENT)),
        ]);
    }
    Line::from(spans)
}

// ---------------------------------------------------------------- keys

/// Moves the keyboard into the tree (or back out).
pub fn focus(app: &mut App, on: bool) {
    app.sidebar.focused = on;
    if on {
        let rows = rows(app, false);
        app.sidebar.sel = active_row(app, &rows).unwrap_or(0);
    }
}

/// Keys while the tree has the focus; false: not a tree key.
pub fn key(app: &mut App, ev: KeyEvent) -> bool {
    if ev
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    let rows = rows(app, false);
    if rows.is_empty() {
        app.sidebar.focused = false;
        return false;
    }
    let last = rows.len() - 1;
    let sel = app.sidebar.sel.min(last);
    match ev.code {
        KeyCode::Down | KeyCode::Char('j') => app.sidebar.sel = (sel + 1).min(last),
        KeyCode::Up | KeyCode::Char('k') => app.sidebar.sel = sel.saturating_sub(1),
        KeyCode::Home | KeyCode::Char('g') => app.sidebar.sel = 0,
        KeyCode::End | KeyCode::Char('G') => app.sidebar.sel = last,
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Char('o') => {
            activate(app, rows[sel])
        }
        KeyCode::Char(' ') => match rows[sel] {
            Row::Group(i) => toggle_group(app, i),
            r => activate(app, r),
        },
        KeyCode::Left | KeyCode::Char('h') => match rows[sel] {
            Row::Group(i) if !folded(app, i) => toggle_group(app, i),
            Row::Group(_) => {}
            _ => {
                app.sidebar.sel = rows[..sel]
                    .iter()
                    .rposition(|r| matches!(r, Row::Group(_)))
                    .unwrap_or(0)
            }
        },
        KeyCode::Esc | KeyCode::Tab | KeyCode::BackTab => app.sidebar.focused = false,
        _ => return false,
    }
    true
}

fn activate(app: &mut App, row: Row) {
    match row {
        Row::Group(i) => toggle_group(app, i),
        Row::Tool(t) => {
            app.sidebar.focused = false;
            app.open_tool(t);
        }
        Row::Panel(tab) => {
            app.sidebar.focused = false;
            gitview::switch(app, tab);
        }
    }
}

/// Folds or unfolds group `i` (the selection stays on it).
pub fn toggle_group(app: &mut App, i: usize) {
    app.layout.toggle_group(GROUPS[i].0);
    if app.sidebar.focused {
        app.sidebar.sel = rows(app, false)
            .iter()
            .position(|r| matches!(r, Row::Group(g) if *g == i))
            .unwrap_or(0);
    }
}

/// Footer hints while the tree has the focus.
pub fn hints() -> Vec<Hint> {
    vec![
        hint("⏎", "open", KeyCode::Enter),
        hint("space", "fold group", KeyCode::Char(' ')),
        hint("h", "to group", KeyCode::Char('h')),
        hint("esc", "back to the tool", KeyCode::Esc),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_view_has_a_group() {
        for t in tools::TOOLS.iter().filter(|t| t.tab().is_some()) {
            assert_ne!(group_of(t.id), "More", "{} has no group", t.id);
        }
        // Pickers land in "More".
        assert!(group_tools(GROUPS.len() - 1).iter().any(|t| t.id == "db"));
    }
}
