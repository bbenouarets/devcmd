//! Backups tool: repository mirrors of paired devices (`devcmd mirror`) with
//! the age of their last update and of the newest snapshot of uncommitted
//! changes (WIP); update now, restore a working repository (target folder,
//! optionally with the WIP), add, remove, and let devices back up this one.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::form::Form;
use super::*;
use crate::mirror::Listed;
use crate::tui::theme::{self as th, GREEN, MAUVE, OVERLAY, RED, TEAL, TEXT, YELLOW};
use crate::tui::ui;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Row {
    /// A mirror (device, all or one repository).
    Mirror(usize),
    /// Mirror index, repository index.
    Repo(usize, usize),
}

#[derive(Default)]
pub struct BackupsState {
    pub pane: Pane,
    pub list: Vec<Listed>,
    pub rows: Vec<Row>,
}

pub fn rows(list: &[Listed]) -> Vec<Row> {
    let mut out = Vec::new();
    for (i, l) in list.iter().enumerate() {
        out.push(Row::Mirror(i));
        out.extend((0..l.repos.len()).map(|r| Row::Repo(i, r)));
    }
    out
}

impl App {
    fn backups_reload(&mut self) {
        self.reload_config();
        self.backups.list = crate::mirror::listing(&self.cfg);
        self.backups.rows = rows(&self.backups.list);
        self.backups.pane.set_len(self.backups.rows.len());
        if self.tab == Tab::Backups {
            self.reload_detail(true);
        }
    }

    fn backups_row(&self) -> Option<Row> {
        self.backups.rows.get(self.backups.pane.selected()).copied()
    }

    /// The mirror of the selected row and its repository (if a repository is selected).
    fn backups_sel(&self) -> Option<(&Listed, Option<&crate::mirror::RepoRow>)> {
        match self.backups_row()? {
            Row::Mirror(i) => Some((self.backups.list.get(i)?, None)),
            Row::Repo(i, r) => {
                let l = self.backups.list.get(i)?;
                Some((l, l.repos.get(r)))
            }
        }
    }

    fn backups_restore(&mut self) {
        let Some((l, Some(r))) = self.backups_sel() else {
            return self.toast(Level::Info, "Select a mirrored repository");
        };
        let (slug, repo, wip) = (l.slug.clone(), r.repo.clone(), r.wip_at.is_some());
        let name = repo
            .trim_end_matches(".git")
            .rsplit('/')
            .next()
            .unwrap_or(&repo)
            .to_string();
        let dir = self.cwd.join(&name).to_string_lossy().to_string();
        self.ask_text(
            &format!("Restore {repo} from {}", l.device),
            "target folder (must not exist yet)",
            &dir,
            move |app, dir| {
                if dir.is_empty() {
                    return;
                }
                let dir = crate::util::expand_tilde(&dir);
                if std::path::Path::new(&dir).exists() {
                    return app.toast(
                        Level::Error,
                        format!("{dir} exists already – choose a new folder"),
                    );
                }
                let mut args = vec![
                    "mirror".to_string(),
                    "restore".into(),
                    slug.clone(),
                    repo.clone(),
                    dir.clone(),
                ];
                if !wip {
                    return app.run_devcmd(format!("restore {repo}"), args, false);
                }
                let items = vec![
                    PickItem::new(
                        "With the uncommitted changes",
                        "apply the newest WIP snapshot too (--wip)",
                        "wip",
                    ),
                    PickItem::new(
                        "Commits only",
                        "branches, tags, remotes and stash entries",
                        "",
                    ),
                ];
                app.ask_pick("Restore the WIP snapshot too?", items, move |app, v| {
                    if v == "wip" {
                        args.push("--wip".into());
                    }
                    app.run_devcmd(format!("restore {repo}"), args, false);
                });
            },
        );
    }

    fn backups_remove(&mut self, delete: bool) {
        let Some((l, _)) = self.backups_sel() else {
            return;
        };
        let what = format!(
            "{} of {}",
            l.mirror.repo.as_deref().unwrap_or("all repositories"),
            l.device
        );
        let mut args = vec!["mirror".to_string(), "remove".into(), l.slug.clone()];
        args.extend(l.mirror.repo.clone());
        let msg = if delete {
            args.push("--delete".into());
            format!(
                "Stop mirroring {what} and DELETE the copy in {}?",
                l.dir.display()
            )
        } else {
            format!(
                "Stop mirroring {what}? The copy stays in {}.",
                l.dir.display()
            )
        };
        self.ask_yes(
            if delete {
                "Delete mirror"
            } else {
                "Stop mirroring"
            },
            &msg,
            delete,
            move |app| app.devcmd_bg("mirror remove", args, done),
        );
    }
}

fn done(app: &mut App, r: Result<String, String>) {
    match r {
        Ok(out) => app.toast(Level::Success, super::form::summary(&out)),
        Err(e) => app.show_error(&e),
    }
    app.backups_reload();
}

pub fn open(app: &mut App) {
    app.backups_reload();
}

pub fn refresh(app: &mut App) {
    app.backups_reload();
}

pub fn detail(app: &mut App, _force: bool) {
    let mut lines = Vec::new();
    let field = |k: &str, v: String, c| {
        Line::from(vec![
            Span::styled(format!("{k:<10}"), th::subtle()),
            Span::styled(v, Style::new().fg(c)),
        ])
    };
    let mut title = "Backups".to_string();
    match app.backups_sel() {
        None => {
            lines.push(Line::styled("Nothing mirrored yet.", th::bold(TEXT)));
            lines.push(Line::raw(""));
            lines.push(Line::styled("a keeps backup copies of a paired device's repositories here – branches, tags, stashes and snapshots of uncommitted changes; the background service updates them every 15 minutes.", th::text()));
            lines.push(Line::styled(
                "p lets paired devices keep a copy of this device's repositories.",
                th::text(),
            ));
        }
        Some((l, None)) => {
            title = format!(
                "{} · {}",
                l.device,
                l.mirror.repo.as_deref().unwrap_or("all repositories")
            );
            lines.push(field("device", l.device.clone(), MAUVE));
            lines.push(field("folder", l.dir.display().to_string(), TEXT));
            lines.push(field("repos", l.repos.len().to_string(), TEXT));
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "⏎ update now · D stop mirroring (the copy stays) · X stop and delete the copy",
                th::subtle(),
            ));
        }
        Some((l, Some(r))) => {
            title = format!("{} · {}", r.repo, l.device);
            lines.push(field(
                "updated",
                r.when(),
                if r.error.is_some() { RED } else { GREEN },
            ));
            if let Some(e) = &r.error {
                lines.push(field("error", e.clone(), RED));
            }
            lines.push(field(
                "WIP",
                r.wip_at
                    .map(ui::ago)
                    .unwrap_or_else(|| "no snapshot of uncommitted changes".into()),
                if r.wip_at.is_some() { YELLOW } else { TEXT },
            ));
            if !r.wip.is_empty() {
                lines.push(field(
                    "",
                    r.wip.trim_start_matches(", ").to_string(),
                    OVERLAY,
                ));
            }
            lines.push(field(
                "mirror",
                l.dir.join(&r.repo).display().to_string(),
                TEXT,
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled("r restores a working repository: all branches as local branches, tags, the device's remotes and stash entries – with --wip also the newest uncommitted changes.", th::subtle()));
        }
    }
    let key = format!("bk:{}:{title}", app.backups.pane.selected());
    app.detail = Detail {
        key,
        title,
        lines,
        height: app.detail.height,
        wrap: true,
        ..Default::default()
    };
}

pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('u') => {
            if app.backups.list.is_empty() {
                return app.toast(Level::Info, "Nothing mirrored – a adds a device");
            }
            app.run_devcmd(
                "update all mirrors".into(),
                vec!["mirror".into(), "update".into()],
                false,
            );
        }
        KeyCode::Enter => {
            let Some((l, _)) = app.backups_sel() else {
                return;
            };
            let mut args = vec!["mirror".to_string(), "add".into(), l.slug.clone()];
            args.extend(
                l.mirror
                    .repo
                    .clone()
                    .map(|r| r.trim_end_matches(".git").to_string()),
            );
            // `add` of an existing mirror updates just that one.
            app.run_devcmd(format!("update mirror of {}", l.device), args, false);
        }
        KeyCode::Char('r') => app.backups_restore(),
        KeyCode::Char('a') => {
            let items = app.device_items(&[]);
            if items.is_empty() {
                return app.toast(Level::Info, "Pair a device first (Devices tab, p)");
            }
            app.ask_pick("Mirror the repositories of …", items, |app, dev| {
                app.open_form(
                    Form::new(&["mirror", "add"]).map(|f| f.set("device", &dev).focus("repo")),
                )
            });
        }
        KeyCode::Char('p') => {
            app.open_form(Form::new(&["mirror", "push"]).map(|f| f.set("all", "1")))
        }
        KeyCode::Char('D') => app.backups_remove(false),
        KeyCode::Char('X') => app.backups_remove(true),
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let mut h = vec![
        hint("u", "update all", KeyCode::Char('u')),
        hint("⏎", "update this", KeyCode::Enter),
    ];
    if matches!(app.backups_row(), Some(Row::Repo(..))) {
        h.push(hint("r", "restore", KeyCode::Char('r')));
    }
    h.extend([
        hint("a", "add", KeyCode::Char('a')),
        hint("p", "back up this device", KeyCode::Char('p')),
        hint("D", "stop", KeyCode::Char('D')),
        hint("X", "delete copy", KeyCode::Char('X')),
    ]);
    h
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 55);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .backups
        .rows
        .iter()
        .map(|r| match *r {
            Row::Mirror(i) => {
                let l = &app.backups.list[i];
                ListItem::new(Line::from(vec![
                    Span::styled(l.device.clone(), th::bold(MAUVE)),
                    Span::styled(
                        format!(
                            "  {}",
                            l.mirror.repo.as_deref().unwrap_or("all repositories")
                        ),
                        th::subtle(),
                    ),
                ]))
            }
            Row::Repo(i, j) => {
                let r = &app.backups.list[i].repos[j];
                let state = if r.error.is_some() {
                    th::State::Err
                } else {
                    th::State::Ok
                };
                let mut spans = vec![
                    Span::raw("  "),
                    state.span(),
                    Span::styled(format!("{:<28}", ui::truncate(&r.repo, 28)), th::text()),
                    Span::styled(format!(" {}", r.when()), th::subtle()),
                ];
                if let Some(t) = r.wip_at {
                    spans.push(Span::styled(
                        format!("  WIP {}", ui::ago(t)),
                        Style::new().fg(TEAL),
                    ));
                }
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let n: usize = app.backups.list.iter().map(|l| l.repos.len()).sum();
    let block = ui::pane_block(
        ui::title_line("Mirrors", Some(format!("{n} repos")), focused),
        focused,
    );
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Backups),
        list_area,
        block,
        items,
        focused,
        "Nothing mirrored – a mirrors the repositories of a paired device",
    );
    ui::draw_detail(f, app, detail_area);
}
