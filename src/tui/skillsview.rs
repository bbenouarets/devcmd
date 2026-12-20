//! Skills tool: the agent skills linked into git repositories here and on
//! the paired devices (`devcmd skills`), what is missing here, and sync
//! (link, or clone and link) with one key.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::skills::{self as sk, Manifest, Skill, State};
use crate::tui::theme::{self as th, GREEN, MAUVE, OVERLAY, RED, TEXT, YELLOW};
use crate::tui::ui;

/// A row of the list.
#[derive(Debug, Clone)]
pub enum Row {
    /// A device ("this device" first), its count.
    Device(String, String),
    /// A skill here.
    Own(Skill),
    /// A link here that is not synced: name, why.
    Skipped(String, String),
    /// A skill of another device and its state here.
    Remote(String, Skill, State),
    /// An unreachable device.
    Failed(String, String),
}

#[derive(Default)]
pub struct SkillsState {
    pub pane: Pane,
    pub rows: Vec<Row>,
    pub loading: bool,
    pub loaded: bool,
}

/// Everything a refresh found (built off the UI thread).
struct Found {
    own: Manifest,
    remote: Vec<Manifest>,
    failed: Vec<(String, String)>,
    states: Vec<Vec<State>>,
}

fn rows(device: &str, f: Found) -> Vec<Row> {
    let mut out = vec![Row::Device(
        format!("{device} (here)"),
        format!("{} linked", f.own.skills.len()),
    )];
    out.extend(f.own.skills.into_iter().map(Row::Own));
    out.extend(f.own.skipped.into_iter().map(|(k, w)| Row::Skipped(k, w)));
    for (m, states) in f.remote.into_iter().zip(f.states) {
        let missing = states.iter().filter(|s| **s != State::Linked).count();
        out.push(Row::Device(
            m.device.clone(),
            if missing == 0 {
                "all here".into()
            } else {
                format!("{missing} missing here")
            },
        ));
        out.extend(
            m.skills
                .into_iter()
                .zip(states)
                .map(|(s, st)| Row::Remote(m.device.clone(), s, st)),
        );
    }
    out.extend(f.failed.into_iter().map(|(d, e)| Row::Failed(d, e)));
    out
}

pub fn open(app: &mut App) {
    if !app.skills.loaded {
        refresh(app);
    }
}

pub fn refresh(app: &mut App) {
    if app.skills.loading {
        return;
    }
    app.skills.loading = true;
    let device = app.cfg.device_name();
    app.spawn("skills", move || {
        let home = dirs::home_dir().unwrap_or_default();
        let own = sk::scan(&home);
        let (remote, failed, states) = match crate::config::Config::load() {
            Ok(mut cfg) if !cfg.peers.is_empty() => {
                let (remote, failed) = sk::remote(&mut cfg, None).unwrap_or_default();
                let local = sk::Local::scan(&cfg, &home);
                let states = remote
                    .iter()
                    .map(|m| {
                        m.skills
                            .iter()
                            .map(|s| sk::state(&home, &local, s))
                            .collect()
                    })
                    .collect();
                (remote, failed, states)
            }
            _ => (Vec::new(), Vec::new(), Vec::new()),
        };
        let rows = rows(
            &device,
            Found {
                own,
                remote,
                failed,
                states,
            },
        );
        JobResult::Tool(Box::new(move |app: &mut App| {
            app.skills.loading = false;
            app.skills.loaded = true;
            app.skills.rows = rows;
            app.skills.pane.set_len(app.skills.rows.len());
            if app.tab == Tab::Skills {
                app.reload_detail(true);
            }
        }))
    });
}

fn selected(app: &App) -> Option<&Row> {
    app.skills.rows.get(app.skills.pane.selected())
}

fn synced(app: &mut App, r: Result<String, String>) {
    match r {
        Ok(out) => app.toast(Level::Success, super::form::summary(&out)),
        Err(e) => app.show_error(&e),
    }
    refresh(app);
}

fn missing(app: &App) -> (usize, usize) {
    let mut link = 0;
    let mut clone = 0;
    for r in &app.skills.rows {
        match r {
            Row::Remote(_, _, State::Ready(_)) => link += 1,
            Row::Remote(_, _, State::NoRepo) => clone += 1,
            _ => {}
        }
    }
    (link, clone)
}

pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('s') | KeyCode::Enter => {
            let (link, _) = missing(app);
            if link == 0 {
                return app.toast(
                    Level::Info,
                    "Nothing to link – c also clones missing repositories",
                );
            }
            app.devcmd_bg("skills sync", vec!["skills".into(), "sync".into()], synced);
        }
        KeyCode::Char('c') => {
            let (link, clone) = missing(app);
            if link + clone == 0 {
                return app.toast(
                    Level::Info,
                    "Every skill of the paired devices is linked here",
                );
            }
            let msg = format!(
                "Link {link} skill(s) and clone {clone} missing repositories into the first project folder?"
            );
            app.ask_yes("Sync skills with clones", &msg, false, |app| {
                app.devcmd_bg(
                    "skills sync --clone",
                    vec!["skills".into(), "sync".into(), "--clone".into()],
                    synced,
                )
            });
        }
        KeyCode::Char('a') => {
            let on = !app.cfg.skills.auto;
            app.devcmd_bg(
                "skills auto",
                vec![
                    "skills".into(),
                    "auto".into(),
                    if on { "on" } else { "off" }.into(),
                ],
                |app, r| {
                    app.reload_config();
                    synced(app, r)
                },
            );
        }
        _ => {}
    }
}

pub fn hints(_app: &App) -> Vec<Hint> {
    vec![
        hint("s", "link missing", KeyCode::Char('s')),
        hint("c", "clone + link", KeyCode::Char('c')),
        hint("a", "auto sync", KeyCode::Char('a')),
        hint("R", "refresh", KeyCode::Char('R')),
    ]
}

fn state_text(st: &State) -> (th::State, String) {
    match st {
        State::Linked => (th::State::Ok, "linked here".into()),
        State::Ready(p) => (
            th::State::Running,
            format!("can be linked → {}", p.display()),
        ),
        State::NoRepo => (th::State::Off, "repository not here (c clones it)".into()),
        State::NoPath(p) => (
            th::State::Warn,
            format!("{} missing – pull the repository", p.display()),
        ),
        State::Taken(w) => (th::State::Err, format!("name taken here ({w})")),
    }
}

pub fn detail(app: &mut App, _force: bool) {
    let field = |k: &str, v: String, c| {
        Line::from(vec![
            Span::styled(format!("{k:<10}"), th::subtle()),
            Span::styled(v, Style::new().fg(c)),
        ])
    };
    let home = dirs::home_dir().unwrap_or_default();
    let mut lines = Vec::new();
    let mut title = "Skills".to_string();
    let skill_lines = |s: &Skill, lines: &mut Vec<Line<'static>>| {
        lines.push(field("agent", s.agent().to_string(), MAUVE));
        lines.push(field(
            "link",
            home.join(&s.dir).join(&s.name).display().to_string(),
            TEXT,
        ));
        lines.push(field("repo", s.repo.clone(), TEXT));
        lines.push(field(
            "origin",
            s.url
                .clone()
                .unwrap_or_else(|| "none (cannot be cloned)".into()),
            if s.url.is_some() { TEXT } else { YELLOW },
        ));
        lines.push(field(
            "path",
            if s.path.is_empty() {
                "(the repository itself)".into()
            } else {
                s.path.clone()
            },
            TEXT,
        ));
        lines.push(field("target", s.target.clone(), OVERLAY));
    };
    match selected(app).cloned() {
        _ if app.skills.loading && app.skills.rows.is_empty() => lines.push(Line::styled(
            "Looking at the skills here and on the paired devices …",
            th::subtle(),
        )),
        None => {
            lines.push(Line::styled("No linked skills.", th::bold(TEXT)));
            lines.push(Line::raw(""));
            lines.push(Line::styled(format!("Skills that are symlinks into a git repository below {} are linked the same way on every paired device: the same repository is found below the project folders (by origin, else by folder name).", sk::AGENT_DIRS.map(|a| format!("~/{}", a.1)).join(", ")), th::text()));
        }
        Some(Row::Device(d, n)) => {
            title = d.clone();
            lines.push(field("skills", n, TEXT));
            lines.push(field(
                "auto",
                if app.cfg.skills.auto {
                    "on – the service links new skills every 10 minutes".into()
                } else {
                    "off (a turns it on)".into()
                },
                if app.cfg.skills.auto { GREEN } else { OVERLAY },
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled("s links what is missing here · c also clones missing repositories · nothing is overwritten; broken links are repaired", th::subtle()));
        }
        Some(Row::Own(s)) => {
            title = format!("{} · here", s.name);
            skill_lines(&s, &mut lines);
        }
        Some(Row::Skipped(k, why)) => {
            title = k.clone();
            lines.push(field("not synced", why, YELLOW));
            lines.push(Line::raw(""));
            lines.push(Line::styled("Only links into a git repository are synced. A broken link is repaired when a paired device has the skill (s).", th::subtle()));
        }
        Some(Row::Remote(d, s, st)) => {
            title = format!("{} · {d}", s.name);
            let (glyph, text) = state_text(&st);
            lines.push(Line::from(vec![
                glyph.span(),
                Span::styled(text, th::text()),
            ]));
            lines.push(Line::raw(""));
            skill_lines(&s, &mut lines);
        }
        Some(Row::Failed(d, e)) => {
            title = d;
            lines.push(field("error", e, RED));
        }
    }
    let key = format!(
        "sk:{}:{title}:{}",
        app.skills.pane.selected(),
        app.skills.rows.len()
    );
    app.detail = Detail {
        key,
        title,
        lines,
        height: app.detail.height,
        wrap: true,
        ..Default::default()
    };
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 50);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .skills
        .rows
        .iter()
        .map(|r| match r {
            Row::Device(d, n) => ListItem::new(Line::from(vec![
                Span::styled(d.clone(), th::bold(MAUVE)),
                Span::styled(format!("  {n}"), th::subtle()),
            ])),
            Row::Own(s) => ListItem::new(Line::from(vec![
                Span::raw("  "),
                th::State::Ok.span(),
                Span::styled(format!("{:<24}", ui::truncate(&s.name, 24)), th::text()),
                Span::styled(format!(" {}", s.repo), th::subtle()),
            ])),
            Row::Skipped(k, why) => ListItem::new(Line::from(vec![
                Span::raw("  "),
                th::State::Warn.span(),
                Span::styled(
                    format!(
                        "{:<24}",
                        ui::truncate(k.rsplit('/').next().unwrap_or(k), 24)
                    ),
                    th::text(),
                ),
                Span::styled(format!(" {why}"), Style::new().fg(YELLOW)),
            ])),
            Row::Remote(_, s, st) => {
                let (glyph, text) = state_text(st);
                let short = match st {
                    State::Ready(_) => "can be linked".to_string(),
                    _ => text,
                };
                ListItem::new(Line::from(vec![
                    Span::raw("  "),
                    glyph.span(),
                    Span::styled(format!("{:<24}", ui::truncate(&s.name, 24)), th::text()),
                    Span::styled(format!(" {short}"), th::subtle()),
                ]))
            }
            Row::Failed(d, e) => ListItem::new(Line::from(vec![
                Span::styled(d.clone(), th::bold(OVERLAY)),
                Span::styled(format!("  {}", ui::truncate(e, 60)), Style::new().fg(RED)),
            ])),
        })
        .collect();
    let (link, clone) = missing(app);
    let extra = if app.skills.loading {
        "loading …".to_string()
    } else if link + clone == 0 {
        "in sync".into()
    } else {
        format!("{} missing", link + clone)
    };
    let block = ui::pane_block(ui::title_line("Skills", Some(extra), focused), focused);
    let empty = if app.skills.loading {
        "Looking for skills …"
    } else {
        "No linked skills here or on the paired devices"
    };
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Skills),
        list_area,
        block,
        items,
        focused,
        empty,
    );
    ui::draw_detail(f, app, detail_area);
}
