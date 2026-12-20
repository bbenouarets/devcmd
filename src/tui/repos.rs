//! Repos tab: every git repository below the project folders at a glance –
//! branch, local changes, ahead/behind – with fetch and pull for many at once
//! and switching the TUI to another repository.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::app::{App, Detail, Focus, Hint, Level, ListId, Pane, Tab, hint};
use super::theme::{self, *};
use super::ui;
use crate::git;

/// Folders below a root that are searched for repositories.
const DEPTH: usize = 3;
/// Repositories fetched or pulled at the same time.
const PARALLEL: usize = 6;

#[derive(Debug, Clone, Default)]
pub struct RepoRow {
    pub path: PathBuf,
    pub name: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changed: usize,
    /// Unix time of the last commit.
    pub last_commit: Option<u64>,
    pub error: Option<String>,
}

enum Msg {
    Scanned(Vec<RepoRow>),
    /// A bulk fetch/pull finished: summary, failures.
    Done(String, Vec<String>),
}

#[derive(Default)]
pub struct RepoListState {
    pub pane: Pane,
    pub repos: Vec<RepoRow>,
    pub marked: std::collections::HashSet<PathBuf>,
    pub scanned: bool,
    /// What runs right now ("scanning", "fetching 12 repos" …).
    pub busy: Option<String>,
    rx: Option<Receiver<Msg>>,
    tx: Option<Sender<Msg>>,
}

/// Git repositories below `roots` (at most DEPTH folders deep; not inside other repositories).
pub fn find(roots: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if dir.join(".git").exists() {
            out.push(dir.to_path_buf());
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                !n.starts_with('.')
                    && !matches!(
                        n.as_str(),
                        "node_modules"
                            | "target"
                            | "build"
                            | "dist"
                            | "vendor"
                            | "Pods"
                            | "DerivedData"
                            | "venv"
                    )
            })
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            walk(&d, depth - 1, out);
        }
    }
    let mut out = Vec::new();
    for r in roots {
        walk(r, DEPTH, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn inspect(path: &Path) -> RepoRow {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut row = RepoRow {
        path: path.to_path_buf(),
        name,
        ..Default::default()
    };
    match git::status(path) {
        Ok(st) => {
            row.branch = st.branch;
            row.upstream = st.upstream;
            row.ahead = st.ahead;
            row.behind = st.behind;
            row.changed = st.files.len();
        }
        Err(e) => row.error = Some(e.to_string().lines().next().unwrap_or("").to_string()),
    }
    row.last_commit = git::run(path, &["log", "-1", "--format=%ct"])
        .ok()
        .and_then(|s| s.trim().parse().ok());
    row
}

/// Runs `f` for every path, PARALLEL at a time.
fn parallel<T: Send>(paths: &[PathBuf], f: impl Fn(&Path) -> T + Sync) -> Vec<T> {
    let mut out = Vec::new();
    for chunk in paths.chunks(PARALLEL) {
        let res: Vec<T> = std::thread::scope(|s| {
            let hs: Vec<_> = chunk.iter().map(|p| s.spawn(|| f(p))).collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        out.extend(res);
    }
    out
}

fn scan(roots: Vec<PathBuf>, extra: Option<PathBuf>) -> Vec<RepoRow> {
    let mut paths = find(&roots);
    paths.extend(extra);
    // One entry per repository, also when roots reach it through a symlink
    // (macOS: /var/folders → /private/var/folders).
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
    let mut rows = parallel(&paths, inspect);
    rows.sort_by(|a, b| b.last_commit.cmp(&a.last_commit).then(a.name.cmp(&b.name)));
    rows
}

impl App {
    fn repos_channel(&mut self) -> Sender<Msg> {
        if let Some(tx) = &self.repo_list.tx {
            return tx.clone();
        }
        let (tx, rx) = channel();
        self.repo_list.rx = Some(rx);
        self.repo_list.tx = Some(tx.clone());
        tx
    }

    pub(super) fn repos_scan(&mut self) {
        if self.repo_list.busy.is_some() {
            return;
        }
        let mut roots = super::devtabs::clean_roots(&self.cfg, &self.cwd);
        // The folder that holds the current repository, too.
        if let Some(parent) = self.repo.as_ref().and_then(|r| r.parent())
            && !roots.iter().any(|r| parent.starts_with(r))
        {
            roots.push(parent.to_path_buf());
        }
        let extra = self.repo.clone();
        let tx = self.repos_channel();
        self.repo_list.busy = Some("scanning".into());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Scanned(scan(roots, extra)));
        });
    }

    pub(super) fn repos_tick(&mut self) -> bool {
        let Some(rx) = &self.repo_list.rx else {
            return false;
        };
        let mut msgs = Vec::new();
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
        let dirty = !msgs.is_empty();
        for m in msgs {
            match m {
                Msg::Scanned(rows) => {
                    self.repo_list.busy = None;
                    let sel = self
                        .repo_list
                        .repos
                        .get(self.repo_list.pane.selected())
                        .map(|r| r.path.clone());
                    self.repo_list.repos = rows;
                    self.repo_list.scanned = true;
                    let keep: std::collections::HashSet<PathBuf> = self
                        .repo_list
                        .repos
                        .iter()
                        .map(|r| r.path.clone())
                        .collect();
                    self.repo_list.marked.retain(|p| keep.contains(p));
                    self.repo_list.pane.set_len(self.repo_list.repos.len());
                    if let Some(i) =
                        sel.and_then(|p| self.repo_list.repos.iter().position(|r| r.path == p))
                    {
                        self.repo_list.pane.select(i);
                    }
                    if self.tab == Tab::Repos {
                        self.repos_detail();
                    }
                }
                Msg::Done(summary, failed) => {
                    self.repo_list.busy = None;
                    if failed.is_empty() {
                        self.toast(Level::Success, summary);
                    } else {
                        self.modal = Some(super::app::Modal::Output {
                            title: summary,
                            lines: failed.into_iter().map(Line::raw).collect(),
                            scroll: 0,
                        });
                    }
                    self.repos_scan();
                }
            }
        }
        dirty
    }

    /// Marked repositories, else all.
    fn repos_targets(&self) -> Vec<&RepoRow> {
        let marked: Vec<&RepoRow> = self
            .repo_list
            .repos
            .iter()
            .filter(|r| self.repo_list.marked.contains(&r.path))
            .collect();
        if marked.is_empty() {
            self.repo_list.repos.iter().collect()
        } else {
            marked
        }
    }

    fn repos_bulk(&mut self, pull: bool) {
        if self.repo_list.busy.is_some() {
            return self.toast(Level::Info, "Still busy – wait a moment");
        }
        // Pull only what can fast-forward without touching local changes.
        let targets: Vec<PathBuf> = self
            .repos_targets()
            .into_iter()
            .filter(|r| !pull || (r.upstream.is_some() && r.changed == 0))
            .map(|r| r.path.clone())
            .collect();
        if targets.is_empty() {
            return self.toast(
                Level::Info,
                if pull {
                    "Nothing to pull – repos with local changes or without upstream are skipped"
                } else {
                    "No repositories"
                },
            );
        }
        let n = targets.len();
        let tx = self.repos_channel();
        self.repo_list.busy = Some(format!(
            "{} {n} repos",
            if pull { "pulling" } else { "fetching" }
        ));
        std::thread::spawn(move || {
            let res = parallel(&targets, |p| {
                let args: &[&str] = if pull {
                    &["pull", "--ff-only", "--quiet"]
                } else {
                    &["fetch", "--all", "--prune", "--quiet"]
                };
                git::run(p, args).map_err(|e| {
                    format!(
                        "{}: {}",
                        p.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        e.to_string().lines().next().unwrap_or("")
                    )
                })
            });
            let failed: Vec<String> = res.into_iter().filter_map(|r| r.err()).collect();
            let ok = n - failed.len();
            let verb = if pull { "Pulled" } else { "Fetched" };
            let summary = if failed.is_empty() {
                format!("{verb} {ok} repos")
            } else {
                format!("{verb} {ok} of {n} repos")
            };
            let _ = tx.send(Msg::Done(summary, failed));
        });
    }

    /// Makes `path` the TUI's repository (Status, Log, Branches … follow).
    pub(super) fn switch_repo(&mut self, path: PathBuf) {
        self.repo_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.cwd = path.clone();
        self.remember_repo(&path);
        self.repo = Some(path);
        self.status_pane = Pane::default();
        self.log_pane = Pane::default();
        self.branch_pane = Pane::default();
        self.wt_pane = Pane::default();
        self.stash_pane = Pane::default();
        self.detail = Detail {
            height: self.detail.height,
            ..Default::default()
        };
        self.refresh_all();
        self.tab = Tab::Status;
        self.focus = Focus::List;
        self.reload_detail(true);
        self.toast(Level::Success, format!("Switched to {}", self.repo_name));
        let (name, repo) = (self.repo_name.clone(), self.cwd.display().to_string());
        self.fire(
            "RepoChanged",
            &name.clone(),
            vec![("repo", repo), ("name", name)],
        );
    }

    pub(super) fn repos_key(&mut self, key: KeyEvent) {
        let sel = self
            .repo_list
            .repos
            .get(self.repo_list.pane.selected())
            .cloned();
        match key.code {
            KeyCode::Enter => {
                if let Some(r) = sel {
                    self.switch_repo(r.path);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(r) = sel {
                    if !self.repo_list.marked.remove(&r.path) {
                        self.repo_list.marked.insert(r.path);
                    }
                    self.repo_list.pane.move_by(1);
                    self.repos_detail();
                }
            }
            KeyCode::Char('a') => {
                if self.repo_list.marked.len() == self.repo_list.repos.len() {
                    self.repo_list.marked.clear();
                } else {
                    self.repo_list.marked = self
                        .repo_list
                        .repos
                        .iter()
                        .map(|r| r.path.clone())
                        .collect();
                }
            }
            KeyCode::Char('f') => self.repos_bulk(false),
            KeyCode::Char('p') => self.repos_bulk(true),
            KeyCode::Char('r') => self.repos_scan(),
            KeyCode::Char('y') => {
                if let Some(r) = sel {
                    super::app::copy_to_clipboard(&r.path.display().to_string());
                    self.toast(Level::Info, format!("Copied {}", r.path.display()));
                }
            }
            _ => {}
        }
    }

    pub(super) fn repos_detail(&mut self) {
        let Some(r) = self
            .repo_list
            .repos
            .get(self.repo_list.pane.selected())
            .cloned()
        else {
            let lines = vec![Line::styled(
                if self.repo_list.scanned {
                    "No repositories below the project folders ([clean] paths, else ~/Projects, ~/code …)"
                } else {
                    "Looking for repositories …"
                },
                subtle(),
            )];
            self.detail = Detail {
                key: "repos:".into(),
                title: "Repository".into(),
                lines,
                height: self.detail.height,
                ..Default::default()
            };
            return;
        };
        let key = format!("repos:{}", r.path.display());
        let mut lines = vec![Line::from(vec![Span::styled(
            r.path.display().to_string(),
            subtle(),
        )])];
        let mut head = vec![Span::styled(
            format!(
                " {}",
                if r.branch.is_empty() {
                    "…"
                } else {
                    &r.branch
                }
            ),
            bold(MAUVE),
        )];
        match &r.upstream {
            Some(u) => {
                head.push(Span::styled(format!("  → {u}"), subtle()));
                if r.ahead > 0 {
                    head.push(Span::styled(format!(" ↑{}", r.ahead), bold(GREEN)));
                }
                if r.behind > 0 {
                    head.push(Span::styled(format!(" ↓{}", r.behind), bold(RED)));
                }
            }
            None => head.push(Span::styled("  no upstream", subtle())),
        }
        lines.push(Line::from(head));
        if let Some(e) = &r.error {
            lines.push(Line::styled(e.clone(), bold(RED)));
        }
        lines.push(Line::raw(""));
        if let Ok(st) = git::status(&r.path) {
            lines.push(Line::styled(
                if st.files.is_empty() {
                    "No local changes".to_string()
                } else {
                    format!("{} changed files", st.files.len())
                },
                bold(if st.files.is_empty() { GREEN } else { YELLOW }),
            ));
            for fc in st.files.iter().take(30) {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {} ", fc.code), bold(status_color(fc.code))),
                    Span::styled(fc.path.clone(), theme::text()),
                ]));
            }
            if st.files.len() > 30 {
                lines.push(Line::styled(
                    format!("  … {} more", st.files.len() - 30),
                    subtle(),
                ));
            }
            lines.push(Line::raw(""));
        }
        lines.push(Line::styled("Recent commits", bold(MAUVE)));
        if let Ok(log) = git::run(
            &r.path,
            &["log", "--no-color", "-n", "15", "--format=%h\t%s\t%ar"],
        ) {
            for l in log.lines() {
                let mut it = l.splitn(3, '\t');
                let (h, s, when) = (
                    it.next().unwrap_or(""),
                    it.next().unwrap_or(""),
                    it.next().unwrap_or(""),
                );
                lines.push(Line::from(vec![
                    Span::styled(format!("  {h} "), Style::new().fg(YELLOW)),
                    Span::styled(s.to_string(), theme::text()),
                    Span::styled(format!("  {when}"), subtle()),
                ]));
            }
        }
        let scroll = if self.detail.key == key {
            self.detail.scroll
        } else {
            0
        };
        self.detail = Detail {
            key,
            title: r.name.clone(),
            lines,
            scroll,
            height: self.detail.height,
            ..Default::default()
        };
        self.detail.scroll_by(0);
    }

    pub(super) fn repos_hints(&self) -> Vec<Hint> {
        vec![
            hint("⏎", "switch to", KeyCode::Enter),
            hint("␣", "mark", KeyCode::Char(' ')),
            hint("a", "mark all", KeyCode::Char('a')),
            hint("f", "fetch", KeyCode::Char('f')),
            hint("p", "pull", KeyCode::Char('p')),
            hint("y", "copy path", KeyCode::Char('y')),
            hint("r", "rescan", KeyCode::Char('r')),
        ]
    }
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 55);
    let focused = app.focus == Focus::List;
    let current = app.repo.clone();
    let items: Vec<ListItem> = app
        .repo_list
        .repos
        .iter()
        .map(|r| {
            let marked = app.repo_list.marked.contains(&r.path);
            let mut spans = vec![
                if marked {
                    theme::State::Marked.span()
                } else {
                    Span::styled(
                        format!("{} ", theme::State::Off.glyph()),
                        Style::new().fg(OVERLAY),
                    )
                },
                Span::styled(
                    format!("{} ", theme::fit(&r.name, 22)),
                    if current.as_ref() == Some(&r.path) {
                        bold(ACCENT)
                    } else {
                        theme::text()
                    },
                ),
                Span::styled(
                    format!("{} ", theme::fit(&r.branch, 18)),
                    Style::new().fg(MAUVE),
                ),
            ];
            if r.error.is_some() {
                spans.push(Span::styled("error ", bold(RED)));
            }
            if r.changed > 0 {
                spans.push(Span::styled(format!("●{} ", r.changed), bold(YELLOW)));
            }
            if r.ahead > 0 {
                spans.push(Span::styled(format!("↑{} ", r.ahead), bold(GREEN)));
            }
            if r.behind > 0 {
                spans.push(Span::styled(format!("↓{} ", r.behind), bold(RED)));
            }
            if r.upstream.is_none() && r.error.is_none() {
                spans.push(Span::styled("local ", Style::new().fg(OVERLAY)));
            } else if r.changed == 0 && r.ahead == 0 && r.behind == 0 && r.error.is_none() {
                spans.push(Span::styled(
                    format!("{} ", theme::State::Ok.glyph()),
                    Style::new().fg(GREEN),
                ));
            }
            if let Some(t) = r.last_commit {
                spans.push(Span::styled(ui::ago(t), subtle()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let dirty = app.repo_list.repos.iter().filter(|r| r.changed > 0).count();
    let behind = app.repo_list.repos.iter().filter(|r| r.behind > 0).count();
    let extra = match &app.repo_list.busy {
        Some(b) => format!("{} · {b} …", app.repo_list.repos.len()),
        None => format!(
            "{} · {dirty} changed · {behind} behind",
            app.repo_list.repos.len()
        ),
    };
    let block = ui::pane_block(
        ui::title_line("Repositories", Some(extra), focused),
        focused,
    );
    let empty = if app.repo_list.scanned {
        "No repositories found"
    } else {
        "Looking for repositories …"
    };
    ui::render_list(
        f,
        app,
        ListId::RepoList,
        list_area,
        block,
        items,
        focused,
        empty,
    );
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nested_repos_but_not_inside_repos() {
        let tmp = std::env::temp_dir().join(format!("devcmd-repos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for d in [
            "a/.git",
            "group/b/.git",
            "group/c/sub/.git",
            "a/inner/.git",
            "node_modules/x/.git",
            "too/deep/for/it/.git",
        ] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        let found: Vec<String> = find(std::slice::from_ref(&tmp))
            .iter()
            .map(|p| p.strip_prefix(&tmp).unwrap().display().to_string())
            .collect();
        assert_eq!(found, vec!["a", "group/b", "group/c/sub"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The three tabs open, render (also on a narrow terminal) and the Repos tab switches repositories.
    #[test]
    fn tabs_render_and_switch() {
        use crate::tui::monitor::DeviceLoad;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::KeyModifiers;
        let tmp = std::env::temp_dir().join(format!("devcmd-repotab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let git = |dir: &Path, args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
        };
        for name in ["proj", "other"] {
            let d = tmp.join(name);
            std::fs::create_dir_all(&d).unwrap();
            git(&d, &["init", "-q", "-b", "main"]);
        }
        std::fs::write(tmp.join("other/new.txt"), "x").unwrap();
        let mut app = App::new(tmp.join("proj"));
        // Only the temporary folder, not the real project folders.
        app.cfg.clean.paths = vec![tmp.clone()];
        let press = |app: &mut App, c: char| {
            app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
        };
        app.run_action("tool.open:repos");
        assert_eq!(app.tab, Tab::Repos);
        let t = std::time::Instant::now();
        while !app.repo_list.scanned && t.elapsed() < std::time::Duration::from_secs(20) {
            app.tick();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(app.repo_list.repos.len(), 2);
        let other = app
            .repo_list
            .repos
            .iter()
            .position(|r| r.name == "other")
            .unwrap();
        assert_eq!(app.repo_list.repos[other].changed, 1);
        for (w, h) in [(140, 30), (72, 24)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| super::super::ui::draw(f, &mut app)).unwrap();
            let buf = term.backend().buffer();
            let text: String = (0..buf.area.height)
                .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
                .map(|(x, y)| buf[(x, y)].symbol().to_string())
                .collect();
            assert!(
                text.contains("Repositories") && text.contains("other"),
                "{w}x{h}"
            );
            // The toolbar shows the open, unpinned tool with its key.
            assert!(text.contains("R ") && text.contains("Repos"));
        }

        // Security tab with a filter typed after ctrl+f ('/' is typed, not the launcher).
        app.run_action("tool.open:security");
        assert_eq!(app.tab, Tab::Security);
        app.on_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        press(&mut app, 'q');
        press(&mut app, '/');
        assert_eq!(app.security.filter, "q/");
        assert!(app.launcher.is_none());
        assert!(!app.quit);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.security.filter.is_empty() && !app.security.filtering);
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|f| super::super::ui::draw(f, &mut app)).unwrap();

        // Monitor tab with data (without asking the real paired devices).
        app.tab = Tab::Monitor;
        let st = crate::sysinfo::Stats {
            cpu: Some(0.5),
            cpus: 8,
            mem_total: 16,
            mem_available: 8,
            disk_total: 10,
            disk_free: 5,
            ..Default::default()
        };
        let ov = crate::dashboard::Overview {
            name: "box".into(),
            stats: Some(st.clone()),
            history: vec![
                crate::health::Sample {
                    cpu: 0.3,
                    ..Default::default()
                };
                5
            ],
            ..Default::default()
        };
        let top = crate::top::Top {
            device: "box".into(),
            cpus: 8,
            stats: Some(st),
            processes: vec![crate::top::Process {
                pid: 1,
                cpu: 99.0,
                command: "cargo".into(),
                ..Default::default()
            }],
        };
        app.monitor.devices = vec![DeviceLoad {
            name: "box".into(),
            slug: None,
            overview: ov,
            top: Ok(top),
        }];
        app.monitor.loaded = true;
        app.monitor.pane.set_len(2);
        app.reload_detail(true);
        assert!(
            app.detail
                .lines
                .iter()
                .any(|l| l.to_string().contains("cargo"))
        );
        app.monitor.pane.select(1);
        app.reload_detail(true);
        assert!(
            app.detail
                .lines
                .iter()
                .any(|l| l.to_string().contains("Last hour"))
        );
        term.draw(|f| super::super::ui::draw(f, &mut app)).unwrap();

        // ⏎ in the Repos tab switches the TUI to that repository.
        app.run_action("tool.open:repos");
        app.repo_list.pane.select(other);
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        // Compared resolved: on macOS the temporary folder is also /private/var/….
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        assert_eq!(
            app.repo.as_deref().map(canon),
            Some(canon(&tmp.join("other")))
        );
        assert_eq!(app.tab, Tab::Status);
        assert_eq!(app.status.files.len(), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
