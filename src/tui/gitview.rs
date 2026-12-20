//! The Git tool (lazygit-style): side panels for files, branches, commits,
//! stash and worktrees, and a main pane with the diff, commit details or the
//! worktree of the selected entry.
//!
//! Each panel is one of the former git views (`Tab::Status`, `Tab::Log` …), so
//! `app.tab` names the focused panel and its keymap mode (`status`, `log` …)
//! keeps its action names. `<Tab>` / `<S-Tab>` and `1`–`5` switch panels
//! (mode `git`), `0` focuses the main pane. Overlays (line staging, rebase,
//! conflicts, reflog, tags, history, pull requests) open from their panel.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};

use super::*;
use crate::tui::theme::{
    self as th, ACCENT, GREEN, MAUVE, OVERLAY, PEACH, RED, TEAL, TEXT, YELLOW,
};
use crate::tui::tools::{PANELS, panel};
use crate::tui::{highlight, ui};

/// Git tool state beyond the panels' lists.
pub struct GitState {
    /// The panel the tool opens on (the last one used).
    pub last: Tab,
    /// Commits panel: start of a cherry-pick range (`v`).
    pub mark: Option<String>,
}

impl Default for GitState {
    fn default() -> Self {
        GitState {
            last: Tab::Status,
            mark: None,
        }
    }
}

/// Whether `tab` is a panel of the Git tool.
pub fn is_panel(tab: Tab) -> bool {
    panel(tab).is_some()
}

/// The tool (or a panel) became active.
pub fn open(app: &mut App) {
    app.git.last = app.tab;
    app.builtin_open();
}

/// Keys of the Git tool: panel switching, the everyday actions added here,
/// then the panel's own keys.
pub fn key(app: &mut App, key: KeyEvent) {
    if panel_key(app, key) || extra_key(app, key) {
        return;
    }
    app.builtin_key(key)
}

/// `<Tab>`, `<S-Tab>`, `1`–`5`, `0`; true if used.
pub fn panel_key(app: &mut App, key: KeyEvent) -> bool {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    let i = PANELS.iter().position(|p| p.2 == app.tab).unwrap_or(0);
    let n = PANELS.len();
    let to = match key.code {
        KeyCode::Tab => (i + 1) % n,
        KeyCode::BackTab => (i + n - 1) % n,
        KeyCode::Char(c @ '1'..='5') => c as usize - '1' as usize,
        KeyCode::Char('0') => {
            app.focus = Focus::Detail;
            return true;
        }
        _ => return false,
    };
    switch(app, PANELS[to].2);
    true
}

/// Focuses a panel (the list, not the main pane).
pub fn switch(app: &mut App, tab: Tab) {
    if app.tab == tab {
        app.focus = Focus::List;
        return;
    }
    app.set_tab(tab);
}

/// Folds or unfolds a panel (`<C-w>c`, the chevron of its title): a folded
/// panel shows only its title until it is focused. Folding the focused panel
/// moves on to the next open one.
pub fn fold(app: &mut App, tab: Tab) {
    let Some((mode, title)) = panel(tab) else {
        return;
    };
    let on = app.layout.toggle_fold("git", mode);
    if on && app.tab == tab {
        let i = PANELS.iter().position(|p| p.2 == tab).unwrap_or(0);
        let next = (1..PANELS.len())
            .map(|k| PANELS[(i + k) % PANELS.len()])
            .find(|p| !app.layout.prefs("git").folded.iter().any(|f| f == p.0));
        if let Some(p) = next {
            switch(app, p.2);
        }
    }
    let key = app
        .action_keys("win.fold")
        .unwrap_or_else(|| "<C-w>c".into());
    app.toast(
        Level::Info,
        if on {
            format!("{title} folded – {key} on it unfolds")
        } else {
            format!("{title} unfolded")
        },
    );
}

/// The next (`1`) or previous (`-1`) panel (`<C-w>j` / `<C-w>k`).
pub fn cycle(app: &mut App, by: isize) {
    let n = PANELS.len() as isize;
    let i = PANELS.iter().position(|p| p.2 == app.tab).unwrap_or(0) as isize;
    switch(app, PANELS[((i + by) % n + n) as usize % n as usize].2);
}

/// The panel of a list (mouse).
pub fn panel_of(id: ListId) -> Option<Tab> {
    Some(match id {
        ListId::Status => Tab::Status,
        ListId::Branches => Tab::Branches,
        ListId::Log => Tab::Log,
        ListId::Stash => Tab::Stash,
        ListId::Worktrees => Tab::Worktrees,
        _ => return None,
    })
}

// ---------------------------------------------------------------- everyday actions

/// Actions of the panels that are not in their former tools.
fn extra_key(app: &mut App, key: KeyEvent) -> bool {
    let Some(repo) = app.repo.clone() else {
        return false;
    };
    let none = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match (app.tab, key.code) {
        (_, _) if !none => return false,
        (Tab::Status | Tab::Branches, KeyCode::Char('F')) => app.force_push(),
        (Tab::Status, KeyCode::Char('U')) => {
            if !repo.join(".gitmodules").exists() {
                app.toast(
                    Level::Info,
                    "No submodules (.gitmodules) in this repository",
                );
            } else {
                app.spawn_git("submodules", "Submodules updated", |r| {
                    git::run_verbose(r, &["submodule", "update", "--init", "--recursive"])
                });
            }
        }
        (Tab::Log, KeyCode::Char('A')) => app.open_commit(true),
        (Tab::Log, KeyCode::Char('x')) => {
            let Some(h) = app.selected_commit() else {
                return true;
            };
            if !app
                .status
                .files
                .iter()
                .any(|f| f.section == Section::Staged)
            {
                app.toast(
                    Level::Info,
                    "Nothing staged – stage the fix in Files first (1)",
                );
                return true;
            }
            let res = git::run_verbose(&repo, &["commit", "--no-verify", "--fixup", &h]);
            app.report(res, &format!("fixup! commit for {}", short(&h)));
        }
        (Tab::Log, KeyCode::Char('X')) => {
            let Some(h) = app.selected_commit() else {
                return true;
            };
            let base = if git::run(
                &repo,
                &["rev-parse", "--verify", "--quiet", &format!("{h}^")],
            )
            .is_ok()
            {
                format!("{h}^")
            } else {
                "--root".into()
            };
            app.ask_yes(
                "Autosquash",
                &format!(
                    "Squash the fixup! commits above {} into their targets (rebase --autosquash)?",
                    short(&h)
                ),
                false,
                move |app| {
                    let res = git::run_verbose(
                        &repo,
                        &[
                            "-c",
                            "sequence.editor=true",
                            "rebase",
                            "-i",
                            "--autosquash",
                            "--autostash",
                            &base,
                        ],
                    );
                    app.after_git_op(res, "Fixups squashed");
                },
            );
        }
        (Tab::Log, KeyCode::Char('v')) => {
            let Some(h) = app.selected_commit() else {
                return true;
            };
            if app.git.mark.as_deref() == Some(h.as_str()) {
                app.git.mark = None;
                app.toast(Level::Info, "Range mark cleared");
            } else {
                app.toast(
                    Level::Info,
                    format!(
                        "Range from {} – select the other end, then C cherry-picks the range",
                        short(&h)
                    ),
                );
                app.git.mark = Some(h);
            }
        }
        (Tab::Log, KeyCode::Esc) if app.git.mark.is_some() && app.gx.log_filter.is_empty() => {
            app.git.mark = None
        }
        (Tab::Log, KeyCode::Char('C')) if app.git.mark.is_some() => {
            let (Some(a), Some(b)) = (app.git.mark.clone(), app.selected_commit()) else {
                return true;
            };
            let older_first =
                |x: &str, y: &str| git::run(&repo, &["merge-base", "--is-ancestor", x, y]).is_ok();
            let (from, to) = if older_first(&a, &b) {
                (a, b)
            } else if older_first(&b, &a) {
                (b, a)
            } else {
                app.toast(
                    Level::Error,
                    "The two commits are not on one line of history",
                );
                return true;
            };
            let n = git::run(&repo, &["rev-list", "--count", &format!("{from}^..{to}")])
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "?".into());
            let branch = app.status.branch.clone();
            app.ask_yes(
                "Cherry-pick range",
                &format!(
                    "Apply {n} commits {}…{} on top of {branch}?",
                    short(&from),
                    short(&to)
                ),
                false,
                move |app| {
                    app.git.mark = None;
                    let res = git::run_verbose(&repo, &["cherry-pick", &format!("{from}^..{to}")]);
                    app.after_git_op(res, &format!("Cherry-picked {n} commits"));
                },
            );
        }
        (Tab::Log, KeyCode::Char('B')) => app.bisect_menu(),
        (Tab::Branches, KeyCode::Char('D' | 'X'))
            if app.selected_branch().is_some_and(|b| b.remote) =>
        {
            let b = app.selected_branch().cloned().unwrap();
            let Some((remote, name)) = b
                .name
                .split_once('/')
                .map(|(r, n)| (r.to_string(), n.to_string()))
            else {
                return true;
            };
            app.ask_yes(
                "Delete remote branch",
                &format!("Delete {name} on {remote}? (git push {remote} --delete {name})"),
                true,
                move |app| {
                    let res = git::run_verbose(&repo, &["push", &remote, "--delete", &name]);
                    app.report(res, &format!("Deleted {name} on {remote}"));
                },
            );
        }
        (Tab::Branches, KeyCode::Char('e')) => {
            let Some(b) = app.selected_branch().cloned() else {
                return true;
            };
            let (remote, old) = match b.name.split_once('/') {
                Some((r, n)) if b.remote => (Some(r.to_string()), n.to_string()),
                _ => (None, b.name.clone()),
            };
            let what = remote
                .as_ref()
                .map(|r| format!("on {r}"))
                .unwrap_or_else(|| "local".into());
            let (hint, value) = (format!("New name for {old} ({what})"), old.clone());
            app.ask_text("Rename branch", &hint, &value, move |app, new| {
                if new.is_empty() || new == old {
                    return;
                }
                let res = match &remote {
                    None => git::run_verbose(&repo, &["branch", "-m", &old, &new]),
                    Some(r) => git::run_verbose(
                        &repo,
                        &["push", r, &format!("{r}/{old}:refs/heads/{new}")],
                    )
                    .and_then(|_| git::run_verbose(&repo, &["push", r, "--delete", &old])),
                };
                app.report(res, &format!("Renamed {old} to {new}"));
            });
        }
        (Tab::Branches, KeyCode::Char('u')) => {
            let Some(b) = app.selected_branch().cloned().filter(|b| !b.remote) else {
                app.toast(Level::Info, "Select a local branch");
                return true;
            };
            let items: Vec<PickItem> = app
                .branches
                .iter()
                .filter(|r| r.remote)
                .map(|r| {
                    PickItem::new(
                        r.name.clone(),
                        if r.name.ends_with(&format!("/{}", b.name)) {
                            "same name"
                        } else {
                            ""
                        },
                        r.name.clone(),
                    )
                })
                .collect();
            if items.is_empty() {
                app.toast(Level::Info, "No remote branches – push first (P)");
                return true;
            }
            app.ask_pick(&format!("Upstream of {}", b.name), items, move |app, up| {
                let res = git::run_verbose(
                    &repo,
                    &["branch", &format!("--set-upstream-to={up}"), &b.name],
                );
                app.report(res, &format!("{} tracks {up}", b.name));
            });
        }
        (Tab::Branches, KeyCode::Char('t')) => crate::tui::gitx::open_tags(app, "HEAD".into()),
        _ => return false,
    }
    true
}

fn short(h: &str) -> &str {
    &h[..h.len().min(8)]
}

impl App {
    /// `git push --force-with-lease`, after asking.
    pub(in crate::tui) fn force_push(&mut self) {
        if self.repo.is_none() {
            return self.toast(Level::Info, "Not inside a git repository");
        }
        let branch = self.status.branch.clone();
        self.ask_yes("Force push", &format!("Overwrite {branch} on the remote with your history? (push --force-with-lease: refused if the remote has commits you have not fetched)"), true, |app| {
            app.spawn_git("push", "Force-pushed", |r| git::run_verbose(r, &["push", "--force-with-lease"]))
        });
    }

    /// Result of a history-rewriting operation; stops on conflicts open the conflict view.
    fn after_git_op(&mut self, res: anyhow::Result<String>, ok: &str) {
        match res {
            Ok(_) => self.toast(Level::Success, ok),
            Err(e) => self.show_error(&e.to_string()),
        }
        self.after_change();
        crate::tui::gitx::show_conflicts(self);
    }

    /// `B` in Commits: bisect start / good / bad / reset.
    fn bisect_menu(&mut self) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let Some(h) = self.selected_commit() else {
            return;
        };
        let active = git::run(&repo, &["rev-parse", "--absolute-git-dir"])
            .map(|d| std::path::Path::new(d.trim()).join("BISECT_LOG").exists())
            .unwrap_or(false);
        let s = short(&h).to_string();
        let mut items = Vec::new();
        if active {
            items.push(PickItem::new(
                format!("good: {s} works"),
                "git bisect good",
                "good",
            ));
            items.push(PickItem::new(
                format!("bad: {s} is broken"),
                "git bisect bad",
                "bad",
            ));
            items.push(PickItem::new("skip this commit", "git bisect skip", "skip"));
            items.push(PickItem::new(
                "reset: end bisecting",
                "git bisect reset",
                "reset",
            ));
        } else {
            items.push(PickItem::new(
                format!("start: HEAD is bad, {s} is good"),
                "git bisect start HEAD <commit>",
                "start",
            ));
        }
        self.ask_pick(
            if active {
                "Bisect"
            } else {
                "Bisect: find the commit that broke something"
            },
            items,
            move |app, what| {
                let res = match what.as_str() {
                    "start" => git::run_verbose(&repo, &["bisect", "start", "HEAD", &h]),
                    "reset" => git::run_verbose(&repo, &["bisect", "reset"]),
                    w => git::run_verbose(&repo, &["bisect", w, &h]),
                };
                match res {
                    // git says which commit to test next (or the first bad one).
                    Ok(out) => {
                        let line = out
                            .lines()
                            .rev()
                            .find(|l| {
                                l.starts_with('[')
                                    || l.contains("first bad commit")
                                    || l.starts_with("Bisecting")
                            })
                            .or(out.lines().last())
                            .unwrap_or("")
                            .to_string();
                        app.toast(
                            Level::Success,
                            if line.is_empty() {
                                format!("bisect {what}")
                            } else {
                                line
                            },
                        );
                    }
                    Err(e) => app.show_error(&e.to_string()),
                }
                app.after_change();
            },
        );
    }
}

// ---------------------------------------------------------------- drawing

/// The list items, title extra and empty text of a panel.
fn items(app: &App, tab: Tab) -> (Vec<ListItem<'static>>, String, &'static str) {
    match tab {
        Tab::Status => {
            let items = app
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
                        ListItem::new(Line::from(vec![
                            Span::styled(section.title().to_uppercase(), th::bold(color)),
                            Span::styled(format!("  {n}"), Style::new().fg(OVERLAY)),
                        ]))
                    }
                    StatusRow::Spacer => ListItem::new(Line::raw("")),
                    StatusRow::File(i) => {
                        let file = &app.status.files[*i];
                        let mut spans = vec![Span::styled(
                            format!("{} ", file.code),
                            th::bold(th::status_color(file.code)),
                        )];
                        if let Some(orig) = &file.orig_path {
                            spans.push(Span::styled(format!("{orig} → "), th::subtle()));
                        }
                        spans.extend(path_spans(&file.path));
                        ListItem::new(Line::from(spans))
                    }
                })
                .collect();
            let st = &app.status;
            let staged = st
                .files
                .iter()
                .filter(|f| f.section == Section::Staged)
                .count();
            let mut head = st.branch.clone();
            if st.ahead > 0 {
                head.push_str(&format!(" ↑{}", st.ahead));
            }
            if st.behind > 0 {
                head.push_str(&format!(" ↓{}", st.behind));
            }
            (
                items,
                format!("{head} · {} files · {staged} staged", st.files.len()),
                "✓ Working tree clean",
            )
        }
        Tab::Log => {
            // Virtualised: the rows are built in `log_rows` for the visible window.
            let items = Vec::new();
            let mut extra = if app.log_all {
                "all branches".to_string()
            } else {
                app.status.branch.clone()
            };
            if !app.gx.log_filter.is_empty() {
                extra = format!("{extra} · /{}", app.gx.log_filter);
            }
            if app.git.mark.is_some() {
                extra.push_str(" · range marked");
            }
            (items, extra, "No commits yet")
        }
        Tab::Branches => {
            let mut items = Vec::new();
            for b in &app.branches {
                let mut spans = Vec::new();
                if b.current {
                    spans.push(Span::styled("● ", th::bold(GREEN)));
                    spans.push(Span::styled(b.name.clone(), th::bold(GREEN)));
                } else if b.remote {
                    spans.push(Span::styled("  ", th::subtle()));
                    spans.push(Span::styled(b.name.clone(), Style::new().fg(MAUVE)));
                } else {
                    spans.push(Span::raw("  "));
                    spans.push(Span::styled(b.name.clone(), th::text()));
                }
                if !b.track.is_empty() {
                    let t = b
                        .track
                        .trim_matches(['[', ']'])
                        .replace("ahead ", "↑")
                        .replace("behind ", "↓")
                        .replace(", ", " ");
                    spans.push(Span::styled(
                        format!(" {t}"),
                        Style::new().fg(if t == "gone" { RED } else { YELLOW }),
                    ));
                }
                if b.worktree.is_some() && !b.current {
                    spans.push(Span::styled(" ⌂ worktree", Style::new().fg(TEAL)));
                }
                spans.push(Span::styled(format!("  {}", b.date), th::subtle()));
                spans.push(Span::styled(
                    format!("  {}", b.subject),
                    Style::new().fg(OVERLAY),
                ));
                items.push(ListItem::new(Line::from(spans)));
            }
            let local = app.branches.iter().filter(|b| !b.remote).count();
            (
                items,
                format!("{local} local · {} remote", app.branches.len() - local),
                "No branches yet",
            )
        }
        Tab::Worktrees => {
            let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string());
            let items = app
                .worktrees
                .iter()
                .map(|w| {
                    let branch = w.branch.clone().unwrap_or_else(|| {
                        if w.bare {
                            "(bare)".into()
                        } else {
                            format!("detached @ {}", w.head)
                        }
                    });
                    let path = match &home {
                        Some(h) if w.path.starts_with(h.as_str()) => {
                            format!("~{}", &w.path[h.len()..])
                        }
                        _ => w.path.clone(),
                    };
                    let current = app
                        .repo
                        .as_ref()
                        .is_some_and(|r| r.to_string_lossy() == w.path);
                    let mut spans = vec![
                        Span::styled(if current { "● " } else { "  " }, th::bold(GREEN)),
                        Span::styled(
                            format!("{branch:<20}"),
                            if current {
                                th::bold(GREEN)
                            } else {
                                th::bold(TEXT)
                            },
                        ),
                        Span::styled(format!(" {} ", w.head), Style::new().fg(YELLOW)),
                        Span::styled(path, th::subtle()),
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
            (items, app.worktrees.len().to_string(), "No worktrees")
        }
        _ => {
            let items = app
                .stashes
                .iter()
                .map(|s| {
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("{}  ", s.reference), Style::new().fg(YELLOW)),
                        Span::styled(s.message.clone(), th::text()),
                        Span::styled(format!("  {}", s.date), th::subtle()),
                    ]))
                })
                .collect();
            (
                items,
                app.stashes.len().to_string(),
                "No stashes – n stashes your changes",
            )
        }
    }
}

pub(in crate::tui) fn path_spans(path: &str) -> Vec<Span<'static>> {
    match path.rsplit_once('/') {
        Some((dir, name)) => vec![
            Span::styled(format!("{dir}/"), th::subtle()),
            Span::styled(name.to_string(), th::text()),
        ],
        None => vec![Span::styled(path.to_string(), th::text())],
    }
}

fn list_len(app: &App, tab: Tab) -> usize {
    match tab {
        Tab::Status => app.status_rows.len(),
        Tab::Branches => app.branches.len(),
        Tab::Log => app.log.len(),
        Tab::Stash => app.stashes.len(),
        _ => app.worktrees.len(),
    }
}

/// Rows of the commit log in `window`, `width` columns wide: graph, hash,
/// refs and subject on the left, author and age aligned on the right.
fn log_rows(app: &App, window: std::ops::Range<usize>, width: usize) -> Vec<ListItem<'static>> {
    app.log[window]
        .iter()
        .map(|l| {
            let mut spans = highlight::graph_spans(&l.graph);
            if let Some(c) = &l.commit {
                let marked = app
                    .git
                    .mark
                    .as_deref()
                    .is_some_and(|m| m.starts_with(&c.hash) || c.hash.starts_with(m));
                spans.push(Span::styled(
                    format!("{} ", c.hash),
                    if marked {
                        th::pill(PEACH)
                    } else {
                        Style::new().fg(YELLOW)
                    },
                ));
                if !c.refs.is_empty() {
                    for r in c.refs.split(", ") {
                        spans.extend(highlight::ref_chip(r));
                        spans.push(Span::raw(" "));
                    }
                }
                let used: usize = spans.iter().map(|s| s.width()).sum();
                let meta = format!(
                    "{} · {}",
                    th::fit(&c.author, 12).trim_end(),
                    short_age(&c.date)
                );
                let meta_w = th::width(&meta);
                // The subject fills the row; the meta column shows when it fits.
                if width >= used + meta_w + 12 {
                    let room = width - used - meta_w - 2;
                    spans.push(Span::styled(th::fit(&c.subject, room), th::text()));
                    spans.push(Span::styled(format!("  {meta}"), th::subtle()));
                } else {
                    spans.push(Span::styled(c.subject.clone(), th::text()));
                }
            }
            ListItem::new(Line::from(spans))
        })
        .collect()
}

/// `3 hours ago` → `3h`, `6 years ago` → `6y`: compact relative ages.
pub(crate) fn short_age(s: &str) -> String {
    let mut it = s.split_whitespace();
    let (Some(n), Some(unit)) = (it.next(), it.next()) else {
        return s.to_string();
    };
    if n.parse::<u64>().is_err() {
        return s.to_string();
    }
    let u = match unit.trim_end_matches(',') {
        "second" | "seconds" => "s",
        "minute" | "minutes" => "m",
        "hour" | "hours" => "h",
        "day" | "days" => "d",
        "week" | "weeks" => "w",
        "month" | "months" => "mo",
        "year" | "years" => "y",
        _ => return s.to_string(),
    };
    format!("{n}{u}")
}

/// Draws a panel's list; the log only builds its visible rows.
#[allow(clippy::too_many_arguments)]
fn panel_list(
    f: &mut Frame,
    app: &mut App,
    tab: Tab,
    area: Rect,
    block: ratatui::widgets::Block<'static>,
    items: Vec<ListItem<'static>>,
    focused: bool,
    empty: &str,
) {
    if tab != Tab::Log {
        return ui::render_list(f, app, list_id(tab), area, block, items, focused, empty);
    }
    let inner = block.inner(area);
    let window = ui::list_window(app, ListId::Log, inner.height, app.log.len());
    // Minus the selection marker and the scrollbar.
    let rows = log_rows(
        app,
        window.clone(),
        (inner.width as usize).saturating_sub(3),
    );
    ui::render_window(
        f,
        app,
        ListId::Log,
        area,
        block,
        rows,
        window,
        focused,
        empty,
    );
}

fn list_id(tab: Tab) -> ListId {
    match tab {
        Tab::Status => ListId::Status,
        Tab::Branches => ListId::Branches,
        Tab::Log => ListId::Log,
        Tab::Stash => ListId::Stash,
        _ => ListId::Worktrees,
    }
}

/// Heights of the stacked panels in `h` rows: the focused one takes the rest.
pub fn heights(
    h: u16,
    chrome: u16,
    lens: &[usize; 5],
    focused: usize,
    folded: &[bool; 5],
) -> [u16; 5] {
    const CAP: [u16; 5] = [8, 6, 8, 4, 4];
    let mut out = [0u16; 5];
    for (i, len) in lens.iter().enumerate() {
        out[i] = if folded[i] && i != focused {
            1
        } else {
            (*len as u16 + chrome).clamp(chrome + 1, CAP[i] + chrome)
        };
    }
    let want_focus = chrome + 4;
    let others = |o: &[u16; 5]| {
        o.iter()
            .enumerate()
            .filter(|(i, _)| *i != focused)
            .map(|(_, v)| *v)
            .sum::<u16>()
    };
    // Too little room: shrink the others to one row, then to their title.
    for floor in [chrome + 1, chrome.max(1)] {
        if h >= others(&out) + want_focus {
            break;
        }
        for (i, v) in out.iter_mut().enumerate() {
            if i != focused && !folded[i] {
                *v = (*v).min(floor);
            }
        }
    }
    out[focused] = h.saturating_sub(others(&out)).max(1);
    out
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let focus = PANELS.iter().position(|p| p.2 == app.tab).unwrap_or(0);
    // Commits need room for the graph; the layout adds the focus and the user's size.
    let pct = if app.tab == Tab::Log { 52 } else { 36 };
    let Some((left, right)) = crate::tui::layout::columns(area, pct) else {
        return draw_narrow(f, app, area, focus);
    };
    if left.is_empty() {
        return ui::draw_detail(f, app, right);
    }
    let probe = ui::pane_block("", false).inner(Rect::new(0, 0, 20, 20));
    let chrome = 20 - probe.height;
    let lens: [usize; 5] = std::array::from_fn(|i| list_len(app, PANELS[i].2));
    let folded: [bool; 5] = std::array::from_fn(|i| crate::tui::layout::folded(PANELS[i].0));
    let hs = heights(left.height, chrome, &lens, focus, &folded);
    let areas = Layout::vertical(hs.map(Constraint::Length)).split(left);
    for (i, (_, title, tab)) in PANELS.iter().enumerate() {
        draw_panel(f, app, areas[i], i, title, *tab, folded[i]);
    }
    if !right.is_empty() {
        ui::draw_detail(f, app, right);
    }
}

fn draw_panel(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    i: usize,
    title: &str,
    tab: Tab,
    folded: bool,
) {
    if area.height == 0 {
        return;
    }
    let active = app.tab == tab;
    let focused = active && app.focus == Focus::List;
    let (items, extra, empty) = items(app, tab);
    let chevron = if folded {
        th::icon("\u{f105}", "▸", "+")
    } else {
        th::icon("\u{f107}", "▾", "-")
    };
    let line = Line::from(vec![
        Span::styled(
            format!("{chevron} "),
            Style::new().fg(if folded { th::SUBTLE } else { OVERLAY }),
        ),
        Span::styled(
            format!(" {} ", i + 1),
            if active {
                th::pill(ACCENT)
            } else {
                Style::new().fg(OVERLAY)
            },
        ),
        Span::styled(
            format!(" {title} "),
            if folded && !active {
                Style::new().fg(th::SUBTLE).add_modifier(Modifier::ITALIC)
            } else {
                th::title(active)
            },
        ),
    ]);
    let right = Line::from(Span::styled(
        format!(" {extra} "),
        Style::new().fg(if active { th::SUBTLE } else { OVERLAY }),
    ));
    let block = ui::pane_block(
        ui::Title {
            left: line,
            right: Some(right),
        }
        .fit(area.width),
        focused || active,
    );
    // The title switches to the panel (also when the list is empty), its chevron folds it.
    app.hits.push((
        Rect::new(area.x, area.y, area.width, 1),
        Hit::Key(KeyCode::Char((b'1' + i as u8) as char), KeyModifiers::NONE),
    ));
    app.hits.push((
        Rect::new(area.x + 1, area.y, 2, 1).intersection(area),
        Hit::Fold(tab),
    ));
    if area.height <= 2 && block.inner(area).height == 0 {
        f.render_widget(block, area);
        return;
    }
    panel_list(f, app, tab, area, block, items, focused, empty);
}

/// Narrow terminals: a panel strip, the focused panel and the main pane below.
fn draw_narrow(f: &mut Frame, app: &mut App, area: Rect, focus: usize) {
    let [strip, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    let mut spans = Vec::new();
    let mut x = strip.x;
    for (i, (_, title, _)) in PANELS.iter().enumerate() {
        let text = format!(" {} {title} ", i + 1);
        let w = text.chars().count() as u16;
        let style = if i == focus {
            th::pill(ACCENT)
        } else {
            Style::new().fg(OVERLAY)
        };
        spans.push(Span::styled(text, style));
        spans.push(Span::raw(" "));
        app.hits.push((
            Rect::new(x, strip.y, w, 1),
            Hit::Key(KeyCode::Char((b'1' + i as u8) as char), KeyModifiers::NONE),
        ));
        x += w + 1;
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().add_modifier(Modifier::BOLD)),
        strip,
    );
    let (list, detail) = ui::split(rest, 40);
    let (_, title, tab) = PANELS[focus];
    let focused = app.focus == Focus::List;
    let (items, extra, empty) = items(app, tab);
    let block = ui::pane_block(ui::title_line(title, Some(extra), focused), focused);
    if !list.is_empty() {
        panel_list(f, app, tab, list, block, items, focused, empty);
    }
    if !detail.is_empty() {
        ui::draw_detail(f, app, detail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_ages() {
        assert_eq!(short_age("3 hours ago"), "3h");
        assert_eq!(short_age("2 years, 3 months ago"), "2y");
        assert_eq!(short_age("11 months ago"), "11mo");
        assert_eq!(short_age("in the future"), "in the future");
    }

    /// The log builds only its visible rows; scrolling, the selection and
    /// clicks (the pane's offset) behave like a full list.
    #[test]
    fn virtual_log_window() {
        let dir = std::env::temp_dir().join(format!("devcmd-vlog-{}", std::process::id()));
        let mut app = App::new(dir);
        app.log = (0..5000)
            .map(|i| crate::git::LogLine {
                graph: "* ".into(),
                commit: Some(crate::git::CommitSummary {
                    hash: format!("{i:07x}"),
                    author: "a".into(),
                    date: "now".into(),
                    refs: String::new(),
                    subject: format!("commit {i}"),
                }),
            })
            .collect();
        app.log_pane.set_len(app.log.len());
        app.log_pane.select(4321);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
        term.draw(|f| {
            let block = ui::pane_block("", true);
            let area = f.area();
            panel_list(f, &mut app, Tab::Log, area, block, Vec::new(), true, "");
        })
        .unwrap();
        let screen: String = term
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("▌ ● 00010e1 commit 4321"), "{screen}");
        let off = app.log_pane.state.offset();
        assert!(off <= 4321 && 4321 < off + 10 && off > 4000, "{off}");
        // Moving up past the window scrolls it with two rows of padding.
        app.log_pane.select(off);
        assert_eq!(
            ui::list_window(&mut app, ListId::Log, 10, 5000).start,
            off - 2
        );
        app.log_pane.select(0);
        assert_eq!(ui::list_window(&mut app, ListId::Log, 10, 5000), 0..10);
        app.log_pane.select(4999);
        assert_eq!(ui::list_window(&mut app, ListId::Log, 10, 5000), 4990..5000);
    }

    #[test]
    fn panel_heights() {
        // Plenty of room: the others get their content (capped), the focused panel the rest.
        let open = [false; 5];
        let h = heights(40, 2, &[3, 2, 100, 0, 1], 2, &open);
        assert_eq!(h, [5, 4, 40 - 5 - 4 - 3 - 3, 3, 3]);
        // Little room: the others shrink to one row, then to their frame.
        let h = heights(20, 2, &[10, 10, 10, 10, 10], 0, &open);
        assert_eq!(h, [8, 3, 3, 3, 3]);
        let h = heights(12, 2, &[10, 10, 10, 10, 10], 4, &open);
        assert_eq!(h, [2, 2, 2, 2, 4]);
        assert_eq!(h.iter().sum::<u16>(), 12);
        // Folded panels keep their title row; the focused one shows even when folded.
        let h = heights(
            40,
            2,
            &[3, 2, 100, 5, 1],
            2,
            &[false, false, true, true, true],
        );
        assert_eq!(h, [5, 4, 40 - 5 - 4 - 1 - 1, 1, 1]);
    }
}
