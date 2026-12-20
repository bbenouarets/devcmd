//! Docker tool: containers, images, volumes, networks, compose projects and
//! the engines themselves (disk usage, prune) – of this device and of every
//! engine connected with `devcmd docker connect`, with the same actions.
//!
//! Sections switch with `1`–`6` (or `<`/`>`); each has its own keymap mode
//! (`docker`, `docker_images`, `docker_volumes`, `docker_networks`,
//! `docker_compose`, `docker_system`) and detail views (`v`). Lists refresh
//! while the tool is visible; container stats (`docker stats --no-stream`)
//! are polled only while the Containers section is shown. Quick actions run
//! in the background, long ones (pull, push, build, compose up, file copies,
//! volume backups) as Run entries, destructive ones ask first.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{ListItem, Paragraph};

use super::*;
use crate::build::sh_quote;
use crate::dockerm::{self as dm, Eng, Prune};
use crate::tui::devtabs::Container;
use crate::tui::editor::Editor;
use crate::tui::theme::{
    self as th, ACCENT, GREEN, MAUVE, OVERLAY, PEACH, RED, SUBTLE, TEAL, TEXT, YELLOW,
};
use crate::tui::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Containers,
    Images,
    Volumes,
    Networks,
    Compose,
    System,
}

pub const SECTIONS: [Section; 6] = [
    Section::Containers,
    Section::Images,
    Section::Volumes,
    Section::Networks,
    Section::Compose,
    Section::System,
];

impl Section {
    pub fn index(self) -> usize {
        SECTIONS.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn title(self) -> &'static str {
        [
            "Containers",
            "Images",
            "Volumes",
            "Networks",
            "Compose",
            "System",
        ][self.index()]
    }

    /// Keymap mode while the section is shown.
    pub fn mode(self) -> &'static str {
        [
            "docker",
            "docker_images",
            "docker_volumes",
            "docker_networks",
            "docker_compose",
            "docker_system",
        ][self.index()]
    }

    /// Detail views, cycled with `v`.
    fn views(self) -> &'static [&'static str] {
        match self {
            Section::Containers => &["logs", "stats", "info", "top", "json"],
            Section::Images => &["info", "history", "json"],
            Section::Volumes => &["info", "files", "json"],
            Section::Networks => &["info", "json"],
            Section::Compose => &["status", "logs", "config"],
            Section::System => &["usage", "info"],
        }
    }

    /// How often the list refreshes while it is shown.
    fn every(self) -> Duration {
        match self {
            Section::Containers | Section::Compose => Duration::from_secs(5),
            Section::System => Duration::from_secs(30),
            _ => Duration::from_secs(15),
        }
    }
}

/// A compose project of one engine, from its containers' labels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Project {
    pub eng: Eng,
    pub name: String,
    pub files: Vec<String>,
    pub dir: String,
    pub services: Vec<Service>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Service {
    pub name: String,
    pub containers: Vec<Container>,
}

impl Project {
    fn containers(&self) -> impl Iterator<Item = &Container> {
        self.services.iter().flat_map(|s| s.containers.iter())
    }

    /// The compose files, if they are on this device (`up`, `pull`, `build`, `config` need them).
    pub fn local_files(&self) -> Option<Vec<String>> {
        (self.eng.is_local()
            && !self.files.is_empty()
            && self.files.iter().all(|f| std::path::Path::new(f).is_file()))
        .then(|| self.files.clone())
    }

    /// `compose -p <name> [-f …] args…`.
    fn args(&self, files: bool, args: &[&str]) -> Vec<String> {
        let mut a = vec!["compose".to_string(), "-p".into(), self.name.clone()];
        if files {
            for f in &self.files {
                a.extend(["-f".to_string(), f.clone()]);
            }
        }
        a.extend(args.iter().map(|s| s.to_string()));
        a
    }

    fn dir(&self) -> Option<PathBuf> {
        let d = PathBuf::from(&self.dir);
        (self.eng.is_local() && d.is_dir()).then_some(d)
    }
}

/// Groups containers into compose projects (per engine) and services.
pub fn projects(list: &[Container]) -> Vec<Project> {
    let mut out: Vec<Project> = Vec::new();
    for c in list.iter().filter(|c| !c.project.is_empty()) {
        let i = match out
            .iter()
            .position(|p| p.name == c.project && p.eng.name == c.device)
        {
            Some(i) => i,
            None => {
                let files = c
                    .compose_files
                    .split(',')
                    .filter(|f| !f.is_empty())
                    .map(String::from)
                    .collect();
                out.push(Project {
                    eng: c.eng(),
                    name: c.project.clone(),
                    files,
                    dir: c.compose_dir.clone(),
                    services: Vec::new(),
                });
                out.len() - 1
            }
        };
        let p = &mut out[i];
        let name = if c.service.is_empty() {
            c.name.clone()
        } else {
            c.service.clone()
        };
        match p.services.iter_mut().find(|s| s.name == name) {
            Some(s) => s.containers.push(c.clone()),
            None => p.services.push(Service {
                name,
                containers: vec![c.clone()],
            }),
        }
    }
    for p in &mut out {
        p.services.sort_by(|a, b| a.name.cmp(&b.name));
    }
    out.sort_by(|a, b| {
        a.eng
            .slug
            .is_some()
            .cmp(&b.eng.slug.is_some())
            .then(a.eng.name.cmp(&b.eng.name))
            .then(a.name.cmp(&b.name))
    });
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CRow {
    Project(usize),
    Service(usize, usize),
}

pub fn compose_rows(ps: &[Project]) -> Vec<CRow> {
    let mut rows = Vec::new();
    for (i, p) in ps.iter().enumerate() {
        rows.push(CRow::Project(i));
        rows.extend((0..p.services.len()).map(|j| CRow::Service(i, j)));
    }
    rows
}

/// Stats history of a running container.
#[derive(Debug, Default)]
pub struct Hist {
    pub cpu: VecDeque<f64>,
    pub mem: VecDeque<f64>,
    /// Network bytes per second (rx + tx).
    pub net: VecDeque<f64>,
    pub last: dm::Stat,
    prev: Option<Instant>,
}

const HIST: usize = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Log lines (sticks to the end).
    Log,
    /// "# heading" and "key\tvalue" lines.
    Facts,
    Plain,
}

/// What the detail pane shows, before the filter.
struct Raw {
    key: String,
    title: String,
    kind: Kind,
    text: Result<String, String>,
    loading: bool,
}

/// A compose file open in the editor.
pub struct ComposeEdit {
    pub path: PathBuf,
    pub editor: Editor,
    pub saved: String,
}

impl ComposeEdit {
    pub fn dirty(&self) -> bool {
        self.editor.text() != self.saved
    }
}

enum Loaded {
    Containers(Vec<Container>),
    Images(Vec<dm::Image>),
    Volumes(Vec<dm::Volume>),
    Networks(Vec<dm::Network>),
    System(Vec<dm::System>),
}

#[derive(Default)]
pub struct DockerState {
    pub section: Section,
    pub panes: [Pane; 6],
    pub containers: Vec<Container>,
    pub images: Vec<dm::Image>,
    pub volumes: Vec<dm::Volume>,
    pub networks: Vec<dm::Network>,
    pub projects: Vec<Project>,
    pub rows: Vec<CRow>,
    pub systems: Vec<dm::System>,
    pub errors: [Vec<String>; 6],
    loading: [bool; 6],
    loaded: [Option<Instant>; 6],
    /// Detail view per section (index into `Section::views`).
    pub view: [usize; 6],
    /// Stats per container key (`device/id`).
    pub stats: HashMap<String, Hist>,
    stats_busy: bool,
    stats_at: Option<Instant>,
    /// Logs do not refresh by themselves.
    pub paused: bool,
    pub timestamps: bool,
    /// `docker logs --since` (empty: the last 500 lines).
    pub since: String,
    pub filter: String,
    pub filtering: bool,
    raw: Option<Raw>,
    detail_busy: bool,
    detail_at: Option<Instant>,
    pub edit: Option<ComposeEdit>,
    /// Detail key of the volume whose files were asked for (`f`).
    files_of: Option<String>,
}

fn ckey(c: &Container) -> String {
    format!("{}/{}", c.device, c.id)
}

impl DockerState {
    pub fn pane(&mut self) -> &mut Pane {
        &mut self.panes[self.section.index()]
    }

    fn sel(&self) -> usize {
        self.panes[self.section.index()].selected()
    }

    fn view_name(&self) -> &'static str {
        let v = self.section.views();
        v[self.view[self.section.index()] % v.len()]
    }

    pub fn container(&self) -> Option<&Container> {
        self.containers
            .get(self.sel())
            .filter(|_| self.section == Section::Containers)
    }

    fn image(&self) -> Option<&dm::Image> {
        self.images
            .get(self.sel())
            .filter(|_| self.section == Section::Images)
    }

    fn volume(&self) -> Option<&dm::Volume> {
        self.volumes
            .get(self.sel())
            .filter(|_| self.section == Section::Volumes)
    }

    fn network(&self) -> Option<&dm::Network> {
        self.networks
            .get(self.sel())
            .filter(|_| self.section == Section::Networks)
    }

    /// The selected project and, on a service row, the service.
    fn compose(&self) -> Option<(&Project, Option<&Service>)> {
        match *self
            .rows
            .get(self.sel())
            .filter(|_| self.section == Section::Compose)?
        {
            CRow::Project(i) => Some((self.projects.get(i)?, None)),
            CRow::Service(i, j) => {
                let p = self.projects.get(i)?;
                Some((p, p.services.get(j)))
            }
        }
    }

    fn system(&self) -> Option<&dm::System> {
        self.systems
            .get(self.sel())
            .filter(|_| self.section == Section::System)
    }

    /// The engine of the selected row.
    fn eng(&self) -> Option<Eng> {
        match self.section {
            Section::Containers => self.container().map(|c| c.eng()),
            Section::Images => self.image().map(|i| i.eng.clone()),
            Section::Volumes => self.volume().map(|v| v.eng.clone()),
            Section::Networks => self.network().map(|n| n.eng.clone()),
            Section::Compose => self.compose().map(|(p, _)| p.eng.clone()),
            Section::System => self.system().map(|s| s.eng.clone()),
        }
    }

    fn len(&self, s: Section) -> usize {
        match s {
            Section::Containers => self.containers.len(),
            Section::Images => self.images.len(),
            Section::Volumes => self.volumes.len(),
            Section::Networks => self.networks.len(),
            Section::Compose => self.rows.len(),
            Section::System => self.systems.len(),
        }
    }

    /// Identity of row `i` of section `s`, to keep the selection across reloads.
    fn row_key(&self, s: Section, i: usize) -> Option<String> {
        match s {
            Section::Containers => self.containers.get(i).map(ckey),
            Section::Images => self
                .images
                .get(i)
                .map(|x| format!("{}/{}", x.eng.name, x.id)),
            Section::Volumes => self
                .volumes
                .get(i)
                .map(|x| format!("{}/{}", x.eng.name, x.name)),
            Section::Networks => self
                .networks
                .get(i)
                .map(|x| format!("{}/{}", x.eng.name, x.id)),
            Section::Compose => self.rows.get(i).and_then(|r| match *r {
                CRow::Project(p) => self
                    .projects
                    .get(p)
                    .map(|p| format!("{}/{}", p.eng.name, p.name)),
                CRow::Service(p, j) => self.projects.get(p).map(|p| {
                    format!(
                        "{}/{}/{}",
                        p.eng.name,
                        p.name,
                        p.services
                            .get(j)
                            .map(|s| s.name.as_str())
                            .unwrap_or_default()
                    )
                }),
            }),
            Section::System => self.systems.get(i).map(|x| x.eng.name.clone()),
        }
    }

    fn follow(&self) -> bool {
        !self.paused
    }
}

// ---------------------------------------------------------------- loading

fn load(app: &mut App, sec: Section, quiet: bool) {
    let i = sec.index();
    if app.docker.loading[i] || cfg!(test) {
        return;
    }
    app.docker.loading[i] = true;
    app.docker.loaded[i] = Some(Instant::now());
    let cfg = app.cfg.clone();
    let job = move || {
        let engines = Eng::all(&cfg);
        let (data, errors) = if !devtabs::docker_installed() {
            (
                Loaded::Containers(Vec::new()),
                vec!["Docker CLI not installed".to_string()],
            )
        } else {
            match sec {
                Section::Containers | Section::Compose => {
                    let (c, e) = devtabs::containers(&cfg);
                    (Loaded::Containers(c), e)
                }
                Section::Images => {
                    let (v, e) = dm::per_engine(&engines, dm::images);
                    (Loaded::Images(v), e)
                }
                Section::Volumes => {
                    let (v, e) = dm::per_engine(&engines, dm::volumes);
                    (Loaded::Volumes(v), e)
                }
                Section::Networks => {
                    let (v, e) = dm::per_engine(&engines, dm::networks);
                    (Loaded::Networks(v), e)
                }
                Section::System => {
                    let (v, e) = dm::per_engine(&engines, dm::system);
                    (Loaded::System(v), e)
                }
            }
        };
        JobResult::Tool(Box::new(move |app: &mut App| {
            on_loaded(app, sec, data, errors)
        }))
    };
    if quiet {
        app.spawn_quiet("docker", job)
    } else {
        app.spawn("docker", job)
    }
}

fn on_loaded(app: &mut App, sec: Section, data: Loaded, errors: Vec<String>) {
    let d = &mut app.docker;
    d.loading[sec.index()] = false;
    // Keep the selection on the same object in every section the data feeds.
    let targets: &[Section] = match data {
        Loaded::Containers(_) => &[Section::Containers, Section::Compose],
        _ => std::slice::from_ref(&SECTIONS[sec.index()]),
    };
    let keys: Vec<Option<String>> = targets
        .iter()
        .map(|s| d.row_key(*s, d.panes[s.index()].selected()))
        .collect();
    match data {
        Loaded::Containers(c) => {
            d.containers = c;
            d.projects = projects(&d.containers);
            d.rows = compose_rows(&d.projects);
            d.errors[Section::Containers.index()] = errors.clone();
            d.errors[Section::Compose.index()] = errors;
            d.loaded[Section::Containers.index()] = Some(Instant::now());
            d.loaded[Section::Compose.index()] = Some(Instant::now());
            let live: std::collections::HashSet<String> = d
                .containers
                .iter()
                .filter(|c| c.running())
                .map(ckey)
                .collect();
            d.stats.retain(|k, _| live.contains(k));
        }
        Loaded::Images(v) => (d.images, d.errors[1]) = (v, errors),
        Loaded::Volumes(v) => (d.volumes, d.errors[2]) = (v, errors),
        Loaded::Networks(v) => (d.networks, d.errors[3]) = (v, errors),
        Loaded::System(v) => (d.systems, d.errors[5]) = (v, errors),
    }
    for (s, key) in targets.iter().zip(keys) {
        let n = d.len(*s);
        d.panes[s.index()].set_len(n);
        if let Some(i) = key.and_then(|k| (0..n).find(|i| d.row_key(*s, *i).as_deref() == Some(&k)))
        {
            d.panes[s.index()].select(i);
        }
    }
    if app.tab == Tab::Docker && targets.contains(&app.docker.section) {
        detail(app, false);
    }
}

fn poll_stats(app: &mut App) {
    if cfg!(test) {
        return;
    }
    let mut engines: Vec<Eng> = Vec::new();
    for c in app.docker.containers.iter().filter(|c| c.running()) {
        let e = c.eng();
        if !engines.contains(&e) {
            engines.push(e);
        }
    }
    app.docker.stats_busy = true;
    app.spawn_quiet("docker stats", move || {
        let (list, _) = dm::per_engine(&engines, |e| {
            dm::stats(e).map(|v| v.into_iter().map(|s| (e.name.clone(), s)).collect())
        });
        JobResult::Tool(Box::new(move |app: &mut App| on_stats(app, list)))
    });
}

fn on_stats(app: &mut App, list: Vec<(String, dm::Stat)>) {
    let now = Instant::now();
    let d = &mut app.docker;
    d.stats_busy = false;
    d.stats_at = Some(now);
    add_stats(&mut d.stats, list, now);
    if app.tab == Tab::Docker
        && app.docker.section == Section::Containers
        && app.docker.view_name() == "stats"
    {
        detail(app, true);
    }
}

fn add_stats(stats: &mut HashMap<String, Hist>, list: Vec<(String, dm::Stat)>, now: Instant) {
    for (dev, s) in list {
        let h = stats.entry(format!("{dev}/{}", s.id)).or_default();
        let rate = match h.prev {
            Some(t) => {
                (s.net_rx + s.net_tx).saturating_sub(h.last.net_rx + h.last.net_tx) as f64
                    / now.duration_since(t).as_secs_f64().max(0.1)
            }
            None => 0.0,
        };
        for (q, v) in [
            (&mut h.cpu, s.cpu),
            (&mut h.mem, s.mem_pct),
            (&mut h.net, rate),
        ] {
            q.push_back(v);
            if q.len() > HIST {
                q.pop_front();
            }
        }
        h.prev = Some(now);
        h.last = s;
    }
}

/// Called from `App::tick`: refreshes the shown section, polls stats and follows logs.
pub(super) fn tick(app: &mut App) -> bool {
    if app.tab != Tab::Docker || app.modal.is_some() || app.docker.edit.is_some() {
        return false;
    }
    let sec = app.docker.section;
    let i = sec.index();
    if !app.docker.loading[i] && app.docker.loaded[i].is_none_or(|t| t.elapsed() >= sec.every()) {
        load(app, sec, true);
    }
    let d = &app.docker;
    if sec == Section::Containers
        && !d.stats_busy
        && d.stats_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        && d.containers.iter().any(|c| c.running())
    {
        poll_stats(app);
    }
    let d = &app.docker;
    if d.view_name() == "logs"
        && d.follow()
        && !d.detail_busy
        && d.detail_at
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
    {
        detail(app, true);
    }
    false
}

/// Everything changed (an action ran): reload the shown section and the detail.
fn reload(app: &mut App) {
    app.docker.loaded = [None; 6];
    let sec = app.docker.section;
    load(app, sec, true);
    if sec != Section::Containers && sec != Section::Compose {
        load(app, Section::Containers, true);
    }
    detail(app, true);
}

pub fn open(app: &mut App) {
    let sec = app.docker.section;
    if app.docker.loaded[sec.index()].is_none() {
        load(app, sec, false);
    }
    if app.docker.loaded[0].is_none() {
        load(app, Section::Containers, true);
    }
    detail(app, true);
}

pub fn refresh(app: &mut App) {
    app.docker.loaded = [None; 6];
    let sec = app.docker.section;
    load(app, sec, false);
    detail(app, true);
}

fn switch(app: &mut App, sec: Section) {
    if app.docker.section == sec {
        return;
    }
    app.docker.section = sec;
    app.focus = Focus::List;
    app.docker.raw = None;
    if app.docker.loaded[sec.index()].is_none_or(|t| t.elapsed() >= sec.every()) {
        load(app, sec, false);
    }
    detail(app, true);
}

// ---------------------------------------------------------------- detail

/// Fills the detail in the background (`f` runs docker); keeps the old text
/// while it reloads the same key.
fn fetch(
    app: &mut App,
    key: String,
    title: String,
    kind: Kind,
    force: bool,
    f: impl FnOnce() -> Result<String, String> + Send + 'static,
) {
    let same = app.docker.raw.as_ref().is_some_and(|r| r.key == key);
    if same && !force {
        return show(app);
    }
    if !same {
        app.docker.raw = Some(Raw {
            key: key.clone(),
            title: title.clone(),
            kind,
            text: Ok(String::new()),
            loading: true,
        });
        show(app);
    }
    if cfg!(test) {
        return;
    }
    app.docker.detail_busy = true;
    app.docker.detail_at = Some(Instant::now());
    app.spawn_quiet("docker detail", move || {
        let text = f();
        JobResult::Tool(Box::new(move |app: &mut App| {
            app.docker.detail_busy = false;
            app.docker.detail_at = Some(Instant::now());
            if app.docker.raw.as_ref().is_some_and(|r| r.key == key) {
                app.docker.raw = Some(Raw {
                    key,
                    title,
                    kind,
                    text,
                    loading: false,
                });
                if app.tab == Tab::Docker {
                    show(app);
                }
            }
        }))
    });
}

/// A detail computed from what is loaded already.
fn set(app: &mut App, key: String, title: String, kind: Kind, text: Result<String, String>) {
    app.docker.raw = Some(Raw {
        key,
        title,
        kind,
        text,
        loading: false,
    });
    show(app);
}

fn style_line(l: &str, kind: Kind) -> Line<'static> {
    if kind == Kind::Facts {
        if let Some(h) = l.strip_prefix("# ") {
            return Line::styled(h.to_string(), th::bold(MAUVE));
        }
        if let Some((k, v)) = l.split_once('\t') {
            let w = if k.chars().count() < 16 {
                16
            } else {
                k.chars().count() + 2
            };
            return Line::from(vec![
                Span::styled(format!("{k:<w$}"), th::subtle()),
                Span::styled(v.to_string(), th::text()),
            ]);
        }
    }
    Line::raw(l.to_string())
}

/// Rebuilds the detail pane from `raw` and the filter.
fn show(app: &mut App) {
    let height = app.detail.height;
    let Some(r) = &app.docker.raw else {
        app.detail = Detail {
            title: app.docker.section.title().into(),
            height,
            ..Default::default()
        };
        return;
    };
    let needle = app.docker.filter.to_lowercase();
    let lines: Vec<Line<'static>> = match &r.text {
        _ if r.loading => vec![Line::styled("loading…", th::subtle())],
        Err(e) => e
            .lines()
            .map(|l| Line::styled(l.to_string(), th::bold(RED)))
            .collect(),
        Ok(t) if t.trim().is_empty() => vec![Line::styled("(nothing)", th::subtle())],
        Ok(t) => t
            .lines()
            .filter(|l| needle.is_empty() || l.to_lowercase().contains(&needle))
            .map(|l| style_line(l, r.kind))
            .collect(),
    };
    let same = app.detail.key == r.key;
    let at_end = !same || app.detail.scroll + height.max(1) >= app.detail.lines.len();
    let mut title = r.title.clone();
    if app.docker.filtering || !app.docker.filter.is_empty() {
        title.push_str(&format!(
            " · /{}{}",
            app.docker.filter,
            if app.docker.filtering { "▏" } else { "" }
        ));
    }
    if r.kind == Kind::Log && app.docker.paused {
        title.push_str(" · paused");
    }
    let (key, kind) = (r.key.clone(), r.kind);
    let scroll = if same { app.detail.scroll } else { 0 };
    app.detail = Detail {
        key,
        title,
        lines,
        scroll,
        height,
        ..Default::default()
    };
    app.detail.scroll_by(if kind == Kind::Log && at_end {
        isize::MAX / 2
    } else {
        0
    });
}

/// Container logs, stdout and stderr merged in time order.
fn container_logs(eng: &Eng, id: &str, since: &str, timestamps: bool) -> Result<String, String> {
    let mut args = vec!["logs", "--tail", "500", "--timestamps"];
    if !since.is_empty() {
        args.extend(["--since", since]);
    }
    args.extend(["--", id]);
    let mut cmd = eng.docker();
    cmd.args(&args);
    let (out, err) = dm::output_both(cmd, Duration::from_secs(20))?;
    let mut lines: Vec<&str> = out.lines().chain(err.lines()).collect();
    lines.sort_by(|a, b| a.split(' ').next().cmp(&b.split(' ').next()));
    Ok(lines
        .into_iter()
        .map(|l| {
            let l = if timestamps {
                l
            } else {
                l.split_once(' ').map(|(_, r)| r).unwrap_or(l)
            };
            crate::util::strip_ansi(l).replace('\t', "    ")
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn run(eng: &Eng, args: &[&str], secs: u64) -> Result<String, String> {
    eng.run(args, secs)
}

/// Loads the detail pane for the selection.
pub fn detail(app: &mut App, force: bool) {
    let d = &app.docker;
    let view = d.view_name();
    let (ts, since) = (d.timestamps, d.since.clone());
    match d.section {
        Section::Containers => {
            let Some(c) = d.container().cloned() else {
                let msg = if d.errors[0].is_empty() {
                    Ok(String::new())
                } else {
                    Err("see the errors above".to_string())
                };
                return set(app, "none".into(), "Containers".into(), Kind::Plain, msg);
            };
            let key = format!("c:{}:{view}:{ts}:{since}", ckey(&c));
            let title = format!("{} · {} · {}", cap(view), c.name, c.device);
            let (eng, id) = (c.eng(), c.id.clone());
            match view {
                "logs" => fetch(app, key, title, Kind::Log, force, move || {
                    container_logs(&eng, &id, &since, ts)
                }),
                "stats" => {
                    let text = stats_text(app.docker.stats.get(&ckey(&c)), &c);
                    set(app, key, title, Kind::Facts, Ok(text))
                }
                "info" => fetch(app, key, title, Kind::Facts, force, move || {
                    run(&eng, &["inspect", &id], 15).map(|o| dm::container_facts(&o))
                }),
                "top" if !c.running() => set(
                    app,
                    key,
                    title,
                    Kind::Plain,
                    Err(format!("{} is not running", c.name)),
                ),
                "top" => fetch(app, key, title, Kind::Plain, force, move || {
                    run(
                        &eng,
                        &["top", &id, "-o", "pid,user,pcpu,pmem,etime,args"],
                        15,
                    )
                    .or_else(|_| run(&eng, &["top", &id], 15))
                    .map(|o| dm::realign(&o))
                }),
                _ => fetch(app, key, title, Kind::Plain, force, move || {
                    run(&eng, &["inspect", &id], 15).map(|o| dm::masked_json(&o))
                }),
            }
        }
        Section::Images => {
            let Some(img) = d.image().cloned() else {
                return set(
                    app,
                    "none".into(),
                    "Images".into(),
                    Kind::Plain,
                    Ok(String::new()),
                );
            };
            let key = format!("i:{}/{}:{view}", img.eng.name, img.id);
            let title = format!("{} · {} · {}", cap(view), img.name(), img.eng.name);
            let (eng, id) = (img.eng.clone(), img.id.clone());
            let users: Vec<String> = d
                .containers
                .iter()
                .filter(|c| {
                    c.device == img.eng.name
                        && (c.image == img.name()
                            || c.image == img.id
                            || (img.tag == "latest" && c.image == img.repo))
                })
                .map(|c| format!("{}\t{}", c.name, c.status))
                .collect();
            match view {
                "info" => fetch(app, key, title, Kind::Facts, force, move || {
                    run(&eng, &["image", "inspect", &id], 15).map(|o| {
                        let mut t = dm::image_facts(&o);
                        t.push_str("# used by\n");
                        t.push_str(&if users.is_empty() {
                            "–\tno container\n".to_string()
                        } else {
                            users.join("\n")
                        });
                        t
                    })
                }),
                "history" => fetch(app, key, title, Kind::Plain, force, move || {
                    run(
                        &eng,
                        &["image", "history", "--format", "{{json .}}", &id],
                        15,
                    )
                    .map(|o| dm::history_table(&o))
                }),
                _ => fetch(app, key, title, Kind::Plain, force, move || {
                    run(&eng, &["image", "inspect", &id], 15).map(|o| dm::masked_json(&o))
                }),
            }
        }
        Section::Volumes => {
            let Some(v) = d.volume().cloned() else {
                return set(
                    app,
                    "none".into(),
                    "Volumes".into(),
                    Kind::Plain,
                    Ok(String::new()),
                );
            };
            let key = format!("v:{}/{}:{view}", v.eng.name, v.name);
            let title = format!("{} · {} · {}", cap(view), v.name, v.eng.name);
            let eng = v.eng.clone();
            match view {
                "info" => fetch(app, key, title, Kind::Facts, force, move || {
                    let users = run(
                        &eng,
                        &[
                            "ps",
                            "-a",
                            "--filter",
                            &format!("volume={}", v.name),
                            "--format",
                            "{{.Names}}\t{{.Status}}",
                        ],
                        15,
                    )?;
                    let mut t = String::new();
                    for (k, x) in [
                        ("name", v.name.clone()),
                        ("driver", v.driver.clone()),
                        ("size", v.size.clone()),
                        ("mountpoint", v.mountpoint.clone()),
                        ("labels", v.labels.clone()),
                    ] {
                        if !x.is_empty() {
                            t.push_str(&format!("{k}\t{x}\n"));
                        }
                    }
                    t.push_str("# used by\n");
                    t.push_str(if users.trim().is_empty() {
                        "–\tno container\n"
                    } else {
                        &users
                    });
                    t.push_str("# actions\nb\tbackup to a tar.gz on this device\nB\trestore a tar.gz into it\n");
                    Ok(t)
                }),
                // Listing starts a helper container: only on request.
                "files" if app.docker.files_of.as_deref() != Some(&key) => set(
                    app,
                    key,
                    title,
                    Kind::Plain,
                    Ok(format!(
                        "f lists the files of {} (two levels, with sizes) in a short-lived {} helper container.",
                        v.name,
                        dm::HELPER
                    )),
                ),
                "files" => fetch(app, key, title, Kind::Plain, force, move || {
                    let args = dm::files_args(&v.name);
                    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    run(&eng, &refs, 60)
                }),
                _ => fetch(app, key, title, Kind::Plain, force, move || {
                    run(&eng, &["volume", "inspect", &v.name], 15).map(|o| dm::masked_json(&o))
                }),
            }
        }
        Section::Networks => {
            let Some(n) = d.network().cloned() else {
                return set(
                    app,
                    "none".into(),
                    "Networks".into(),
                    Kind::Plain,
                    Ok(String::new()),
                );
            };
            let key = format!("n:{}/{}:{view}", n.eng.name, n.id);
            let title = format!("{} · {} · {}", cap(view), n.name, n.eng.name);
            if view == "info" {
                let mut t = String::new();
                for (k, x) in [
                    ("name", n.name.clone()),
                    ("id", n.id.clone()),
                    ("driver", n.driver.clone()),
                    ("scope", n.scope.clone()),
                    ("subnet", n.subnet.clone()),
                    ("gateway", n.gateway.clone()),
                    (
                        "internal",
                        if n.internal {
                            "yes".into()
                        } else {
                            String::new()
                        },
                    ),
                ] {
                    if !x.is_empty() {
                        t.push_str(&format!("{k}\t{x}\n"));
                    }
                }
                t.push_str("# containers\n");
                for (c, ip) in &n.containers {
                    t.push_str(&format!("{c}\t{ip}\n"));
                }
                if n.containers.is_empty() {
                    t.push_str("–\tnone connected\n");
                }
                return set(app, key, title, Kind::Facts, Ok(t));
            }
            let (eng, id) = (n.eng.clone(), n.id.clone());
            fetch(app, key, title, Kind::Plain, force, move || {
                run(&eng, &["network", "inspect", &id], 15).map(|o| dm::masked_json(&o))
            })
        }
        Section::Compose => {
            let Some((p, svc)) = d.compose().map(|(p, s)| (p.clone(), s.cloned())) else {
                return set(app, "none".into(), "Compose".into(), Kind::Plain, Ok("No compose projects.\n\nProjects of other devices' engines: devcmd docker connect <device>,\nthen devcmd compose --on <device> up -d in the project.".into()));
            };
            let sname = svc.as_ref().map(|s| s.name.clone());
            let key = format!(
                "p:{}/{}/{}:{view}:{ts}",
                p.eng.name,
                p.name,
                sname.clone().unwrap_or_default()
            );
            let title = format!(
                "{} · {}{} · {}",
                cap(view),
                p.name,
                sname.as_ref().map(|s| format!("/{s}")).unwrap_or_default(),
                p.eng.name
            );
            match view {
                "status" => set(
                    app,
                    key,
                    title,
                    Kind::Facts,
                    Ok(compose_status(&p, svc.as_ref())),
                ),
                "logs" => {
                    let mut args = p.args(false, &["logs", "--tail", "300", "--no-color"]);
                    if ts {
                        args.push("--timestamps".into());
                    }
                    args.extend(sname);
                    let eng = p.eng.clone();
                    fetch(app, key, title, Kind::Log, force, move || {
                        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        run(&eng, &refs, 30)
                    })
                }
                _ => match p.local_files() {
                    None => set(
                        app,
                        key,
                        title,
                        Kind::Plain,
                        Err(format!(
                            "The compose files of {} are not on this device:\n{}",
                            p.name,
                            p.files.join("\n")
                        )),
                    ),
                    Some(_) => {
                        let mut cmd = p.eng.docker();
                        cmd.args(p.args(true, &["config"]));
                        if let Some(dir) = p.dir() {
                            cmd.current_dir(dir);
                        }
                        fetch(app, key, title, Kind::Plain, force, move || {
                            dm::output_timeout(cmd, Duration::from_secs(20))
                        })
                    }
                },
            }
        }
        Section::System => {
            let Some(s) = d.system().cloned() else {
                return set(
                    app,
                    "none".into(),
                    "System".into(),
                    Kind::Plain,
                    Ok(String::new()),
                );
            };
            let key = format!("s:{}:{view}", s.eng.name);
            let title = format!("{} · {}", cap(view), s.eng.name);
            let mut t = String::new();
            if view == "usage" {
                t.push_str(&format!(
                    "# {:<14} {:>6} {:>7} {:>10}  {}\n",
                    "type", "total", "active", "size", "reclaimable"
                ));
                for r in &s.df {
                    t.push_str(&format!(
                        "{}\t{:>6} {:>7} {:>10}  {}\n",
                        r.kind, r.total, r.active, r.size, r.reclaimable
                    ));
                }
                t.push_str("# prune (X)\n");
                for w in [
                    Prune::Containers,
                    Prune::Images,
                    Prune::Networks,
                    Prune::Volumes,
                    Prune::Cache,
                ] {
                    t.push_str(&format!("{:?}\t{}\n", w, w.describe(false)).to_lowercase());
                }
            } else {
                for (k, v) in &s.info {
                    t.push_str(&format!("{k}\t{v}\n"));
                }
            }
            set(app, key, title, Kind::Facts, Ok(t))
        }
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn stats_text(h: Option<&Hist>, c: &Container) -> String {
    if !c.running() {
        return format!("–\t{} is not running", c.name);
    }
    let Some(h) = h else {
        return "–\twaiting for the first sample (every 2 s while this section is shown)".into();
    };
    let hb = crate::sysinfo::human_bytes;
    let s = &h.last;
    let v = |q: &VecDeque<f64>| q.iter().cloned().collect::<Vec<_>>();
    let cpu_max = h.cpu.iter().cloned().fold(100.0, f64::max);
    let mut t = String::new();
    t.push_str(&format!(
        "cpu\t{:>6.1}%  {}\n",
        s.cpu,
        dm::sparkline(&v(&h.cpu), 60, Some(cpu_max))
    ));
    t.push_str(&format!(
        "memory\t{:>6.1}%  {}\n",
        s.mem_pct,
        dm::sparkline(
            &v(&h.mem),
            60,
            Some(100f64.min(h.mem.iter().cloned().fold(1.0, f64::max) * 1.2))
        )
    ));
    t.push_str(&format!("\t{} of {}\n", hb(s.mem), hb(s.mem_limit)));
    let rate = h.net.back().copied().unwrap_or(0.0);
    t.push_str(&format!(
        "network\t{:>7}/s  {}\n",
        hb(rate as u64),
        dm::sparkline(&v(&h.net), 60, None)
    ));
    t.push_str(&format!(
        "\treceived {} · sent {}\n",
        hb(s.net_rx),
        hb(s.net_tx)
    ));
    t.push_str(&format!(
        "block i/o\tread {} · written {}\n",
        hb(s.blk_read),
        hb(s.blk_write)
    ));
    t.push_str(&format!("processes\t{}\n", s.pids));
    t
}

fn compose_status(p: &Project, svc: Option<&Service>) -> String {
    let mut t = String::new();
    let running = p.containers().filter(|c| c.running()).count();
    t.push_str(&format!("project\t{}\n", p.name));
    t.push_str(&format!("engine\t{}\n", p.eng.name));
    t.push_str(&format!(
        "running\t{running} of {}\n",
        p.containers().count()
    ));
    t.push_str(&format!("directory\t{}\n", p.dir));
    t.push_str(&format!(
        "files\t{}{}\n",
        p.files.join(", "),
        if p.local_files().is_some() {
            ""
        } else {
            "  (not on this device)"
        }
    ));
    for s in p
        .services
        .iter()
        .filter(|s| svc.is_none_or(|x| x.name == s.name))
    {
        t.push_str(&format!("# {}\n", s.name));
        for c in &s.containers {
            let ports = dm::published_ports(&c.ports)
                .iter()
                .map(|(h, cp)| format!(":{h}→{cp}"))
                .collect::<Vec<_>>()
                .join(" ");
            t.push_str(&format!(
                "{}\t{} · {}{}\n",
                c.name,
                c.status,
                c.image,
                if ports.is_empty() {
                    String::new()
                } else {
                    format!(" · {ports}")
                }
            ));
        }
    }
    t
}

/// The selection for init.lua (`devcmd.api.current()`).
pub fn selected(app: &App) -> Option<(&'static str, String)> {
    let d = &app.docker;
    match d.section {
        Section::Containers => d.container().map(|c| ("container", c.name.clone())),
        Section::Images => d.image().map(|i| ("image", i.name())),
        Section::Volumes => d.volume().map(|v| ("volume", v.name.clone())),
        Section::Networks => d.network().map(|n| ("network", n.name.clone())),
        Section::Compose => d.compose().map(|(p, _)| ("project", p.name.clone())),
        Section::System => d.system().map(|s| ("engine", s.eng.name.clone())),
    }
}

// ---------------------------------------------------------------- actions

/// `cmd` in the background; toast `ok`, then reload.
fn bg_cmd(app: &mut App, cmd: std::process::Command, ok: String, secs: u64) {
    app.spawn("docker", move || {
        let r = dm::output_timeout(cmd, Duration::from_secs(secs));
        JobResult::Tool(Box::new(move |app: &mut App| {
            match r {
                Ok(_) => app.toast(Level::Success, ok),
                Err(e) => app.show_error(&e),
            }
            reload(app);
        }))
    });
}

/// `docker args…` on `eng` in the background.
fn bg(app: &mut App, eng: &Eng, args: &[&str], ok: String, secs: u64) {
    let mut cmd = eng.docker();
    cmd.args(args);
    bg_cmd(app, cmd, ok, secs);
}

/// `docker args…` on `eng` as a Run entry (long commands, live output).
fn run_entry(app: &mut App, title: String, eng: &Eng, args: &[String], dir: Option<PathBuf>) {
    let line = format!(
        "{} {}",
        eng.shell(),
        args.iter()
            .map(|a| sh_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let dir = dir.unwrap_or_else(|| app.run_dir());
    match Proc::shell(title, &dir, &line) {
        Ok(p) => app.push_proc(p),
        Err(e) => app.toast(Level::Error, e),
    }
}

/// `docker args…` in the terminal (shells, attach).
fn terminal(app: &mut App, eng: &Eng, args: &[&str]) {
    app.pending = Some(Effect::Command {
        dir: app.cwd.clone(),
        args: eng.argv(args),
        refresh: false,
    });
}

/// `--on <slug>` for devcmd commands on the engine's device.
fn on_args(eng: &Eng) -> Vec<String> {
    eng.slug
        .iter()
        .flat_map(|s| ["--on".to_string(), s.clone()])
        .collect()
}

fn local_eng(app: &App) -> Eng {
    Eng::all(&app.cfg).remove(0)
}

fn open_port(app: &mut App, c: &Container, port: u16) {
    let url = match &c.slug {
        None => format!("http://localhost:{port}"),
        Some(slug) => {
            let local = match app.forwards.get(&(slug.clone(), port)) {
                Some(f) => f.local,
                None => match crate::tunnel::Forwarding::start(slug, port, port) {
                    Ok(f) => {
                        let local = f.local;
                        app.forwards.insert((slug.clone(), port), f);
                        app.toast(
                            Level::Success,
                            format!("localhost:{local} → {} port {port}", c.device),
                        );
                        local
                    }
                    Err(e) => return app.toast(Level::Error, format!("{e:#}")),
                },
            };
            format!("http://localhost:{local}")
        }
    };
    if let Err(e) = devtabs::open_url(&url) {
        app.toast(Level::Error, e);
    }
}

fn prune(app: &mut App, eng: Eng, what: Prune, unused: bool) {
    let args = dm::prune_args(what, unused, &[]);
    let msg = format!("Remove {} on {}?", what.describe(unused), eng.name);
    app.ask_yes("Prune", &msg, true, move |app| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        bg(
            app,
            &eng,
            &refs,
            format!("Pruned {}", what.describe(unused)),
            900,
        );
    });
}

fn pick_prune(app: &mut App, eng: Eng, choices: &[(Prune, bool)]) {
    let items = choices
        .iter()
        .enumerate()
        .map(|(i, (w, u))| PickItem::new(cap(w.describe(*u)), "", i.to_string()))
        .collect();
    let choices = choices.to_vec();
    app.ask_pick(&format!("Prune on {}", eng.name), items, move |app, v| {
        if let Some((w, u)) = v.parse::<usize>().ok().and_then(|i| choices.get(i)) {
            prune(app, eng, *w, *u);
        }
    });
}

fn split_words(s: &str) -> Vec<String> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

fn container_key(app: &mut App, key: KeyEvent) {
    let code = key.code;
    if let KeyCode::Char('F' | 'T' | 'S') = code {
        return log_options(app, code);
    }
    let Some(c) = app.docker.container().cloned() else {
        if code == KeyCode::Char('X') {
            let eng = local_eng(app);
            prune(app, eng, Prune::Containers, false);
        }
        return;
    };
    let eng = c.eng();
    let id = c.id.clone();
    let name = c.name.clone();
    match code {
        KeyCode::Char('s') if c.running() => {
            bg(app, &eng, &["stop", &id], format!("Stopped {name}"), 90)
        }
        KeyCode::Char('s') => bg(app, &eng, &["start", &id], format!("Started {name}"), 90),
        KeyCode::Char('r') => bg(
            app,
            &eng,
            &["restart", &id],
            format!("Restarted {name}"),
            90,
        ),
        KeyCode::Char('p') if c.state == "paused" => {
            bg(app, &eng, &["unpause", &id], format!("Unpaused {name}"), 30)
        }
        KeyCode::Char('p') if c.running() => {
            bg(app, &eng, &["pause", &id], format!("Paused {name}"), 30)
        }
        KeyCode::Char('x') if c.running() || c.state == "paused" => {
            let items = [
                ("SIGKILL", "stop at once"),
                ("SIGTERM", "ask to stop"),
                ("SIGINT", "like ctrl-c"),
                ("SIGHUP", "often: reload the configuration"),
                ("SIGUSR1", ""),
                ("SIGQUIT", ""),
            ]
            .iter()
            .map(|(s, d)| PickItem::new(*s, *d, *s))
            .collect();
            app.ask_pick(
                &format!("Send a signal to {name}"),
                items,
                move |app, sig| {
                    app.ask_yes(
                        "Kill",
                        &format!("Send {sig} to {name} on {}?", eng.name),
                        sig == "SIGKILL",
                        move |app| {
                            bg(
                                app,
                                &eng,
                                &["kill", "-s", &sig, &id],
                                format!("Sent {sig} to {name}"),
                                30,
                            )
                        },
                    );
                },
            );
        }
        KeyCode::Char('e') if c.running() => {
            let items = vec![
                PickItem::new("bash, else sh", "", "auto"),
                PickItem::new("sh", "", "sh"),
                PickItem::new("bash", "", "bash"),
                PickItem::new("zsh", "", "zsh"),
                PickItem::new("ash", "busybox / alpine", "ash"),
                PickItem::new("as root", "bash, else sh, as user 0", "root"),
                PickItem::new("one command …", "its output as a Run entry", "cmd"),
            ];
            app.ask_pick(&format!("Shell in {name}"), items, move |app, v| {
                const AUTO: &str = "command -v bash >/dev/null && exec bash || exec sh";
                match v.as_str() {
                    "auto" => terminal(app, &eng, &["exec", "-it", &id, "sh", "-c", AUTO]),
                    "root" => terminal(
                        app,
                        &eng,
                        &["exec", "-it", "-u", "0", &id, "sh", "-c", AUTO],
                    ),
                    "cmd" => app.ask_text(
                        &format!("Command in {name}"),
                        "runs with sh -c",
                        "",
                        move |app, cmd| {
                            if !cmd.is_empty() {
                                run_entry(
                                    app,
                                    format!("{name}: {cmd}"),
                                    &eng,
                                    &["exec".into(), id, "sh".into(), "-c".into(), cmd],
                                    None,
                                );
                            }
                        },
                    ),
                    sh => terminal(app, &eng, &["exec", "-it", &id, sh]),
                }
            });
        }
        KeyCode::Char('a') if c.running() => {
            let script = format!(
                "echo 'Attached to {name} – ctrl-p ctrl-q or ctrl-c detaches'; exec {} attach --sig-proxy=false {}",
                eng.shell(),
                sh_quote(&id)
            );
            app.pending = Some(Effect::Command {
                dir: app.cwd.clone(),
                args: vec!["sh".into(), "-c".into(), script],
                refresh: false,
            });
        }
        KeyCode::Char('x' | 'e' | 'a' | 'p') => {
            app.toast(Level::Info, format!("{name} is not running – s starts it"))
        }
        KeyCode::Char('n') => app.ask_text(
            &format!("Rename {name}"),
            "new name",
            &name.clone(),
            move |app, new| {
                if !new.is_empty() && new != name {
                    bg(
                        app,
                        &eng,
                        &["rename", &id, &new],
                        format!("Renamed to {new}"),
                        30,
                    );
                }
            },
        ),
        KeyCode::Char('o') => {
            let ports = dm::published_ports(&c.ports);
            match ports.len() {
                0 => app.toast(Level::Info, format!("{name} publishes no ports")),
                1 => open_port(app, &c, ports[0].0),
                _ => {
                    let items = ports
                        .iter()
                        .map(|(h, cp)| {
                            PickItem::new(
                                format!("localhost:{h}"),
                                format!(
                                    "→ {cp}{}",
                                    if c.slug.is_some() {
                                        " (forwarded from the device)"
                                    } else {
                                        ""
                                    }
                                ),
                                h.to_string(),
                            )
                        })
                        .collect();
                    app.ask_pick(&format!("Open a port of {name}"), items, move |app, v| {
                        if let Ok(p) = v.parse() {
                            open_port(app, &c, p);
                        }
                    });
                }
            }
        }
        KeyCode::Char('c') => {
            let items = vec![
                PickItem::new(
                    "From the container to this device",
                    "docker cp <container>:<path> <here>",
                    "out",
                ),
                PickItem::new(
                    "From this device into the container",
                    "docker cp <here> <container>:<path>",
                    "in",
                ),
            ];
            let cwd = app.cwd.clone();
            app.ask_pick(&format!("Copy files – {name}"), items, move |app, dir| {
                app.ask_text(
                    &format!("Path in {name}"),
                    "absolute path of a file or folder",
                    "/",
                    move |app, inner| {
                        if inner.is_empty() {
                            return;
                        }
                        let base = inner
                            .trim_end_matches('/')
                            .rsplit('/')
                            .next()
                            .filter(|b| !b.is_empty())
                            .unwrap_or("copy")
                            .to_string();
                        let default = if dir == "out" {
                            cwd.join(&base)
                        } else {
                            cwd.clone()
                        };
                        app.ask_text(
                            "Path on this device",
                            if dir == "out" {
                                "target"
                            } else {
                                "file or folder to copy"
                            },
                            &default.to_string_lossy(),
                            move |app, here| {
                                if here.is_empty() {
                                    return;
                                }
                                let here = crate::util::expand_tilde(&here);
                                let theirs = format!("{id}:{inner}");
                                let args = if dir == "out" {
                                    ["cp".to_string(), theirs, here]
                                } else {
                                    ["cp".to_string(), here, theirs]
                                };
                                run_entry(app, format!("copy files · {name}"), &eng, &args, None);
                            },
                        );
                    },
                );
            });
        }
        KeyCode::Char('u') => {
            let items = [
                ("no", "never restart"),
                ("on-failure", "after a non-zero exit"),
                ("unless-stopped", "always, unless stopped by hand"),
                (
                    "always",
                    "always, also after a manual stop once the engine restarts",
                ),
            ]
            .iter()
            .map(|(v, d)| PickItem::new(*v, *d, *v))
            .collect();
            app.ask_pick(
                &format!("Restart policy of {name}"),
                items,
                move |app, v| {
                    bg(
                        app,
                        &eng,
                        &["update", &format!("--restart={v}"), &id],
                        format!("{name}: restart {v}"),
                        30,
                    )
                },
            );
        }
        KeyCode::Char('C') => {
            let suggestion = format!("{}:snapshot", crate::util::slug(&name).to_lowercase());
            app.ask_text(
                &format!("Commit {name} to an image"),
                "repository:tag",
                &suggestion,
                move |app, image| {
                    if !image.is_empty() {
                        bg(
                            app,
                            &eng,
                            &["commit", &id, &image],
                            format!("Committed {name} as {image}"),
                            600,
                        );
                    }
                },
            );
        }
        KeyCode::Char('L') => run_entry(
            app,
            format!("logs {name}"),
            &eng,
            &[
                "logs".into(),
                "-f".into(),
                "--tail".into(),
                "200".into(),
                id,
            ],
            None,
        ),
        KeyCode::Char('D') => {
            let msg = format!(
                "{} {name} ({}) on {}? Its data outside volumes is lost.",
                if c.running() {
                    "Stop and remove"
                } else {
                    "Remove"
                },
                c.image,
                eng.name
            );
            app.ask_yes("Remove container", &msg, true, move |app| {
                bg(app, &eng, &["rm", "-f", &id], format!("Removed {name}"), 90)
            });
        }
        KeyCode::Char('X') => prune(app, eng, Prune::Containers, false),
        KeyCode::Char('y') => {
            copy_to_clipboard(&id);
            app.toast(Level::Info, "Container id copied");
        }
        _ => {}
    }
}

/// F (follow), T (timestamps), S (since) of the log views.
fn log_options(app: &mut App, code: KeyCode) {
    match code {
        KeyCode::Char('F') => {
            app.docker.paused = !app.docker.paused;
            app.toast(
                Level::Info,
                if app.docker.paused {
                    "Logs paused"
                } else {
                    "Following the logs"
                },
            );
            show(app);
        }
        KeyCode::Char('T') => {
            app.docker.timestamps = !app.docker.timestamps;
            detail(app, true);
        }
        _ => {
            let since = app.docker.since.clone();
            app.ask_text(
                "Logs since",
                "10m, 2h, 2025-06-01T10:00 … (empty: the last 500 lines)",
                &since,
                |app, s| {
                    app.docker.since = s;
                    detail(app, true);
                },
            );
        }
    }
}

fn image_key(app: &mut App, key: KeyEvent) {
    let img = app.docker.image().cloned();
    let eng = app.docker.eng().unwrap_or_else(|| local_eng(app));
    match key.code {
        KeyCode::Char('p') => {
            let default = img
                .as_ref()
                .filter(|i| !i.dangling())
                .map(|i| i.name())
                .unwrap_or_default();
            app.ask_text(
                &format!("Pull an image on {}", eng.name),
                "name[:tag]",
                &default,
                move |app, name| {
                    if !name.is_empty() {
                        run_entry(
                            app,
                            format!("pull {name}"),
                            &eng,
                            &["pull".into(), name],
                            None,
                        );
                    }
                },
            );
        }
        KeyCode::Char('X') => {
            pick_prune(app, eng, &[(Prune::Images, false), (Prune::Images, true)])
        }
        _ => {
            let Some(img) = img else { return };
            let name = img.name();
            match key.code {
                KeyCode::Char('r') => image_run(app, eng, name),
                KeyCode::Char('t') => app.ask_text(&format!("Tag {name}"), "new repository:tag", &name.clone(), move |app, tag| {
                    if !tag.is_empty() && tag != name {
                        bg(app, &eng, &["tag", &img.id, &tag], format!("Tagged {tag}"), 30);
                    }
                }),
                KeyCode::Char('P') if img.dangling() => app.toast(Level::Info, "Tag it first (t)"),
                KeyCode::Char('P') => app.ask_yes("Push", &format!("Push {name} from {} to its registry?", eng.name), false, move |app| run_entry(app, format!("push {name}"), &eng, &["push".into(), name], None)),
                KeyCode::Char('s') if img.dangling() => app.toast(Level::Info, "Tag it first (t)"),
                KeyCode::Char('s') => match eng.slug.clone() {
                    None => {
                        let items = app.device_items(&[]);
                        if items.is_empty() {
                            return app.toast(Level::Info, "Pair a device first (Devices tool)");
                        }
                        app.ask_pick(&format!("Send {name} to …"), items, move |app, dev| app.run_devcmd(format!("image push {name}"), vec!["image".into(), "push".into(), name, "--to".into(), dev], false));
                    }
                    Some(slug) => app.ask_yes("Copy image", &format!("Copy {name} from {} to this device (docker save | docker load, no registry)?", eng.name), false, move |app| {
                        app.run_devcmd(format!("image pull {name}"), vec!["image".into(), "pull".into(), name, "--from".into(), slug], false)
                    }),
                },
                KeyCode::Char('D') => {
                    let target = if img.dangling() { img.id.clone() } else { name.clone() };
                    let what = format!("{name} on {}", eng.name);
                    if img.containers > 0 {
                        let items = vec![PickItem::new("Remove", "fails while containers use it", ""), PickItem::new("Force remove", "untags it even if containers use it", "-f")];
                        app.ask_pick(&format!("Remove {what} (used by {} container(s))", img.containers), items, move |app, f| {
                            app.ask_yes("Remove image", &format!("Remove {what}?"), true, move |app| {
                                let mut args = vec!["rmi"];
                                if !f.is_empty() {
                                    args.push("-f");
                                }
                                args.push(&target);
                                bg(app, &eng, &args, format!("Removed {target}"), 120);
                            })
                        });
                    } else {
                        app.ask_yes("Remove image", &format!("Remove {what}?"), true, move |app| bg(app, &eng, &["rmi", &target], format!("Removed {target}"), 120));
                    }
                }
                KeyCode::Char('y') => {
                    copy_to_clipboard(&name);
                    app.toast(Level::Info, format!("Copied {name}"));
                }
                _ => {}
            }
        }
    }
}

/// `docker run -d` with a name, published ports and environment variables.
fn image_run(app: &mut App, eng: Eng, image: String) {
    let base = image
        .rsplit('/')
        .next()
        .unwrap_or(&image)
        .split(':')
        .next()
        .unwrap_or("app")
        .to_string();
    app.ask_text(
        &format!("Run {image} on {} – name", eng.name),
        "container name (empty: docker picks one)",
        &base,
        move |app, name| {
            app.ask_text(
                "Published ports",
                "e.g. 8080:80 5432 (empty: none)",
                "",
                move |app, ports| {
                    app.ask_text(
                        "Environment",
                        "e.g. KEY=value OTHER=1 (empty: none)",
                        "",
                        move |app, env| {
                            let mut args: Vec<String> = vec!["run".into(), "-d".into()];
                            if !name.is_empty() {
                                args.extend(["--name".into(), name.clone()]);
                            }
                            for p in split_words(&ports) {
                                args.extend([
                                    "-p".into(),
                                    if p.contains(':') {
                                        p
                                    } else {
                                        format!("{p}:{p}")
                                    },
                                ]);
                            }
                            for e in split_words(&env) {
                                args.extend(["-e".into(), e]);
                            }
                            args.push(image.clone());
                            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                            bg(
                                app,
                                &eng,
                                &refs,
                                format!("Started {}", if name.is_empty() { &image } else { &name }),
                                300,
                            );
                        },
                    );
                },
            );
        },
    );
}

fn volume_key(app: &mut App, key: KeyEvent) {
    let vol = app.docker.volume().cloned();
    let eng = app.docker.eng().unwrap_or_else(|| local_eng(app));
    match key.code {
        KeyCode::Char('a') => app.ask_text(
            &format!("New volume on {}", eng.name),
            "name",
            "",
            move |app, name| {
                if !name.is_empty() {
                    bg(
                        app,
                        &eng,
                        &["volume", "create", &name],
                        format!("Created volume {name}"),
                        30,
                    );
                }
            },
        ),
        KeyCode::Char('X') => {
            pick_prune(app, eng, &[(Prune::Volumes, false), (Prune::Volumes, true)])
        }
        _ => {
            let Some(v) = vol else { return };
            let name = v.name.clone();
            match key.code {
                KeyCode::Char('D') => {
                    let used = if v.links > 0 {
                        format!(
                            " It is used by {} container(s) – remove them first.",
                            v.links
                        )
                    } else {
                        String::new()
                    };
                    app.ask_yes(
                        "Remove volume",
                        &format!(
                            "Remove the volume {name} on {}? Its data is lost.{used}",
                            eng.name
                        ),
                        true,
                        move |app| {
                            bg(
                                app,
                                &eng,
                                &["volume", "rm", &name],
                                format!("Removed volume {name}"),
                                60,
                            )
                        },
                    );
                }
                KeyCode::Char('f') => {
                    app.docker.view[Section::Volumes.index()] = 1;
                    app.docker.files_of = Some(format!("v:{}/{}:files", eng.name, name));
                    detail(app, true);
                }
                KeyCode::Char('b') => {
                    let file = app.cwd.join(format!(
                        "{}-{}.tar.gz",
                        crate::util::slug(&name),
                        crate::util::local_datetime(now()).0
                    ));
                    app.ask_text(
                        &format!("Back up {name} from {}", eng.name),
                        "tar.gz on this device",
                        &file.to_string_lossy(),
                        move |app, path| {
                            if path.is_empty() {
                                return;
                            }
                            let mut args = vec![
                                "docker".to_string(),
                                "volume".into(),
                                "backup".into(),
                                name.clone(),
                                "-o".into(),
                                crate::util::expand_tilde(&path),
                            ];
                            args.extend(on_args(&eng));
                            app.run_devcmd(format!("backup volume {name}"), args, false);
                        },
                    );
                }
                KeyCode::Char('B') => {
                    app.ask_text(&format!("Restore into {name} on {}", eng.name), "tar.gz on this device (from b / devcmd docker volume backup)", "", move |app, path| {
                        if path.is_empty() {
                            return;
                        }
                        let path = crate::util::expand_tilde(&path);
                        if !std::path::Path::new(&path).is_file() {
                            return app.toast(Level::Error, format!("{path} does not exist"));
                        }
                        let items = vec![PickItem::new("Add to the volume", "files with the same name are overwritten", ""), PickItem::new("Replace the contents", "empties the volume first", "replace")];
                        app.ask_pick(&format!("Restore {path}"), items, move |app, mode| {
                            let what = if mode.is_empty() { "unpacks into" } else { "REPLACES the contents of" };
                            app.ask_yes("Restore volume", &format!("This {what} {name} on {} from {path}. Stop containers using it first.", eng.name), true, move |app| {
                                let mut args = vec!["docker".to_string(), "volume".into(), "restore".into(), name.clone(), path, "--yes".into()];
                                if !mode.is_empty() {
                                    args.push("--replace".into());
                                }
                                args.extend(on_args(&eng));
                                app.run_devcmd(format!("restore volume {name}"), args, false);
                            });
                        });
                    });
                }
                KeyCode::Char('y') => {
                    copy_to_clipboard(&name);
                    app.toast(Level::Info, format!("Copied {name}"));
                }
                _ => {}
            }
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn network_key(app: &mut App, key: KeyEvent) {
    let net = app.docker.network().cloned();
    let eng = app.docker.eng().unwrap_or_else(|| local_eng(app));
    match key.code {
        KeyCode::Char('a') => app.ask_text(
            &format!("New network on {}", eng.name),
            "name",
            "",
            move |app, name| {
                if name.is_empty() {
                    return;
                }
                let items = vec![
                    PickItem::new("bridge", "containers reach each other and the outside", ""),
                    PickItem::new("internal bridge", "no access to the outside", "--internal"),
                ];
                app.ask_pick(&format!("Network {name}"), items, move |app, flag| {
                    let mut args = vec!["network", "create"];
                    if !flag.is_empty() {
                        args.push(&flag);
                    }
                    args.push(&name);
                    bg(app, &eng, &args, format!("Created network {name}"), 30);
                });
            },
        ),
        KeyCode::Char('X') => prune(app, eng, Prune::Networks, false),
        _ => {
            let Some(n) = net else { return };
            let name = n.name.clone();
            match key.code {
                KeyCode::Char('D') if n.builtin() => {
                    app.toast(Level::Info, format!("{name} is built into Docker"))
                }
                KeyCode::Char('D') => app.ask_yes(
                    "Remove network",
                    &format!("Remove the network {name} on {}?", eng.name),
                    true,
                    move |app| {
                        bg(
                            app,
                            &eng,
                            &["network", "rm", &n.id],
                            format!("Removed network {name}"),
                            30,
                        )
                    },
                ),
                KeyCode::Char('c') => {
                    let items: Vec<PickItem> = app
                        .docker
                        .containers
                        .iter()
                        .filter(|c| {
                            c.device == eng.name && !n.containers.iter().any(|(x, _)| *x == c.name)
                        })
                        .map(|c| PickItem::new(c.name.clone(), c.status.clone(), c.name.clone()))
                        .collect();
                    if items.is_empty() {
                        return app.toast(Level::Info, "No other containers on this engine");
                    }
                    app.ask_pick(&format!("Connect to {name}"), items, move |app, c| {
                        bg(
                            app,
                            &eng,
                            &["network", "connect", &name, &c],
                            format!("Connected {c} to {name}"),
                            30,
                        )
                    });
                }
                KeyCode::Char('d') => {
                    let items: Vec<PickItem> = n
                        .containers
                        .iter()
                        .map(|(c, ip)| PickItem::new(c.clone(), ip.clone(), c.clone()))
                        .collect();
                    if items.is_empty() {
                        return app.toast(Level::Info, format!("Nothing is connected to {name}"));
                    }
                    app.ask_pick(&format!("Disconnect from {name}"), items, move |app, c| {
                        app.ask_yes(
                            "Disconnect",
                            &format!("Disconnect {c} from {name}?"),
                            true,
                            move |app| {
                                bg(
                                    app,
                                    &eng,
                                    &["network", "disconnect", &name, &c],
                                    format!("Disconnected {c}"),
                                    30,
                                )
                            },
                        );
                    });
                }
                KeyCode::Char('y') => {
                    copy_to_clipboard(&n.id);
                    app.toast(Level::Info, "Network id copied");
                }
                _ => {}
            }
        }
    }
}

fn compose_key(app: &mut App, key: KeyEvent) {
    if let KeyCode::Char('F' | 'T') = key.code {
        return log_options(app, key.code);
    }
    let Some((p, svc)) = app.docker.compose().map(|(p, s)| (p.clone(), s.cloned())) else {
        return;
    };
    let sname = svc.as_ref().map(|s| s.name.clone());
    let what = match &sname {
        Some(s) => format!("{}/{s}", p.name),
        None => p.name.clone(),
    };
    let scope: Vec<&Container> = p
        .containers()
        .filter(|c| {
            sname
                .as_ref()
                .is_none_or(|s| *s == c.service || *s == c.name)
        })
        .collect();
    let with = |args: &[&str]| {
        let mut a: Vec<&str> = args.to_vec();
        if let Some(s) = &sname {
            a.push(s);
        }
        a.iter().map(|s| s.to_string()).collect::<Vec<_>>()
    };
    let cmd = |files: bool, args: Vec<String>| {
        let mut c = p.eng.docker();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        c.args(p.args(files, &refs));
        if let Some(d) = p.dir() {
            c.current_dir(d);
        }
        c
    };
    let needs_files = |app: &mut App| {
        let ok = p.local_files().is_some();
        if !ok {
            app.toast(Level::Info, format!("The compose files of {} are not on this device – run devcmd compose --on <device> … in the project", p.name));
        }
        ok
    };
    match key.code {
        KeyCode::Char('s') if scope.iter().any(|c| c.running()) => bg_cmd(
            app,
            cmd(false, with(&["stop"])),
            format!("Stopped {what}"),
            300,
        ),
        KeyCode::Char('s') => bg_cmd(
            app,
            cmd(false, with(&["start"])),
            format!("Started {what}"),
            300,
        ),
        KeyCode::Char('r') => bg_cmd(
            app,
            cmd(false, with(&["restart"])),
            format!("Restarted {what}"),
            300,
        ),
        KeyCode::Char('u') if needs_files(app) => run_entry(
            app,
            format!("compose up {what}"),
            &p.eng,
            &p.args(
                true,
                &with(&["up", "-d"])
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            p.dir(),
        ),
        KeyCode::Char('p') if needs_files(app) => run_entry(
            app,
            format!("compose pull {what}"),
            &p.eng,
            &p.args(
                true,
                &with(&["pull"])
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            p.dir(),
        ),
        KeyCode::Char('b') if needs_files(app) => run_entry(
            app,
            format!("compose build {what}"),
            &p.eng,
            &p.args(
                true,
                &with(&["build"])
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            p.dir(),
        ),
        KeyCode::Char('L') => run_entry(
            app,
            format!("logs {what}"),
            &p.eng,
            &p.args(
                false,
                &with(&["logs", "-f", "--tail", "200"])
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            p.dir(),
        ),
        KeyCode::Char('D') => {
            let (msg, args) = match &sname {
                Some(s) => (
                    format!(
                        "Stop and remove the containers of {s} in {} on {}?",
                        p.name, p.eng.name
                    ),
                    vec!["rm".to_string(), "-s".into(), "-f".into(), s.clone()],
                ),
                None => (
                    format!(
                        "Stop and remove all containers and networks of {} on {}? Volumes are kept.",
                        p.name, p.eng.name
                    ),
                    vec!["down".to_string()],
                ),
            };
            let c = cmd(false, args);
            app.ask_yes("Compose down", &msg, true, move |app| {
                bg_cmd(app, c, format!("Took down {what}"), 300)
            });
        }
        KeyCode::Char('n') => {
            let Some(s) = sname else {
                return app.toast(Level::Info, "Select a service");
            };
            if !needs_files(app) {
                return;
            }
            let c = scope.len().to_string();
            let p = p.clone();
            app.ask_text(
                &format!("Scale {what}"),
                "number of containers",
                &c,
                move |app, n| {
                    if n.parse::<u32>().is_err() {
                        return app.toast(Level::Error, "Not a number");
                    }
                    let mut c = p.eng.docker();
                    c.args(p.args(
                        true,
                        &[
                            "up",
                            "-d",
                            "--no-recreate",
                            "--scale",
                            &format!("{s}={n}"),
                            &s,
                        ],
                    ));
                    if let Some(d) = p.dir() {
                        c.current_dir(d);
                    }
                    bg_cmd(app, c, format!("{s}: {n} container(s)"), 300);
                },
            );
        }
        KeyCode::Char('e') => {
            let Some(files) = p.local_files() else {
                needs_files(app);
                return;
            };
            if files.len() == 1 {
                return edit_file(app, PathBuf::from(&files[0]));
            }
            let items = files
                .iter()
                .map(|f| PickItem::new(f.clone(), "", f.clone()))
                .collect();
            app.ask_pick(
                &format!("Edit a compose file of {}", p.name),
                items,
                |app, f| edit_file(app, PathBuf::from(f)),
            );
        }
        KeyCode::Char('y') => {
            copy_to_clipboard(&p.name);
            app.toast(Level::Info, format!("Copied {}", p.name));
        }
        _ => {}
    }
}

fn edit_file(app: &mut App, path: PathBuf) {
    match std::fs::read_to_string(&path) {
        Ok(t) => {
            app.docker.edit = Some(ComposeEdit {
                path,
                editor: Editor::code(&t),
                saved: t,
            })
        }
        Err(e) => app.toast(Level::Error, format!("{}: {e}", path.display())),
    }
}

fn system_key(app: &mut App, key: KeyEvent) {
    if key.code != KeyCode::Char('X') {
        return;
    }
    let eng = app.docker.eng().unwrap_or_else(|| local_eng(app));
    let all = [
        (Prune::Containers, false),
        (Prune::Images, false),
        (Prune::Images, true),
        (Prune::Networks, false),
        (Prune::Volumes, false),
        (Prune::Cache, false),
        (Prune::All, false),
        (Prune::All, true),
    ];
    pick_prune(app, eng, &all);
}

pub fn key(app: &mut App, key: KeyEvent) {
    let views = app.docker.section.views().len();
    let i = app.docker.section.index();
    match key.code {
        KeyCode::Char(c @ '1'..='6') => return switch(app, SECTIONS[c as usize - '1' as usize]),
        KeyCode::Char('>') => return switch(app, SECTIONS[(i + 1) % 6]),
        KeyCode::Char('<') => return switch(app, SECTIONS[(i + 5) % 6]),
        KeyCode::Char('v') | KeyCode::Char('V') => {
            let step = if key.code == KeyCode::Char('v') {
                1
            } else {
                views - 1
            };
            app.docker.view[i] = (app.docker.view[i] + step) % views;
            return detail(app, true);
        }
        KeyCode::Enter => {
            app.focus = Focus::Detail;
            if app.docker.view_name() == "logs" {
                app.detail.scroll_by(isize::MAX / 2);
            }
            return;
        }
        KeyCode::Esc if !app.docker.filter.is_empty() => {
            app.docker.filter.clear();
            return show(app);
        }
        _ => {}
    }
    match app.docker.section {
        Section::Containers => container_key(app, key),
        Section::Images => image_key(app, key),
        Section::Volumes => volume_key(app, key),
        Section::Networks => network_key(app, key),
        Section::Compose => compose_key(app, key),
        Section::System => system_key(app, key),
    }
}

/// `ctrl+f`: filter the detail pane's lines.
pub fn start_filter(app: &mut App) {
    app.docker.filtering = true;
    show(app);
}

/// Typing into the filter, or the compose file editor.
pub fn capture(app: &mut App, key: KeyEvent) -> bool {
    if app.docker.filtering {
        match key.code {
            KeyCode::Esc => {
                app.docker.filtering = false;
                app.docker.filter.clear();
            }
            KeyCode::Enter | KeyCode::Down => app.docker.filtering = false,
            KeyCode::Backspace => {
                app.docker.filter.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.docker.filter.push(c)
            }
            _ => return true,
        }
        show(app);
        return true;
    }
    let Some(e) = app.docker.edit.as_mut() else {
        return false;
    };
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('s') if ctrl => {
            let text = e.editor.text();
            match std::fs::write(&e.path, &text) {
                Ok(()) => {
                    e.saved = text;
                    app.toast(Level::Success, "Saved – u applies it (compose up -d)");
                }
                Err(err) => app.toast(Level::Error, format!("Not saved: {err}")),
            }
        }
        KeyCode::Esc => {
            if e.dirty() {
                app.ask_yes(
                    "Discard changes",
                    "Close the file without saving your changes?",
                    true,
                    |app| app.docker.edit = None,
                );
            } else {
                app.docker.edit = None;
            }
        }
        _ => {
            e.editor.handle_key(key);
        }
    }
    true
}

pub fn hints(app: &App) -> Vec<Hint> {
    let d = &app.docker;
    let mut h = vec![
        hint("1-6", "sections", KeyCode::Char('>')),
        hint("v", "view", KeyCode::Char('v')),
    ];
    match d.section {
        Section::Containers => {
            let running = d.container().is_some_and(|c| c.running());
            let paused = d.container().is_some_and(|c| c.state == "paused");
            h.push(hint(
                "s",
                if running { "stop" } else { "start" },
                KeyCode::Char('s'),
            ));
            h.push(hint("r", "restart", KeyCode::Char('r')));
            if running || paused {
                h.extend([
                    hint("e", "shell", KeyCode::Char('e')),
                    hint(
                        "p",
                        if paused { "unpause" } else { "pause" },
                        KeyCode::Char('p'),
                    ),
                    hint("a", "attach", KeyCode::Char('a')),
                    hint("x", "kill", KeyCode::Char('x')),
                ]);
            }
            h.extend([
                hint("L", "follow logs", KeyCode::Char('L')),
                hint("o", "open port", KeyCode::Char('o')),
                hint("c", "copy files", KeyCode::Char('c')),
                hint("n", "rename", KeyCode::Char('n')),
                hint("u", "restart policy", KeyCode::Char('u')),
                hint("C", "commit", KeyCode::Char('C')),
                hint("D", "remove", KeyCode::Char('D')),
                hint("X", "prune", KeyCode::Char('X')),
                hint(
                    "F",
                    if d.paused { "follow" } else { "pause logs" },
                    KeyCode::Char('F'),
                ),
                hint("T", "timestamps", KeyCode::Char('T')),
                hint("S", "since", KeyCode::Char('S')),
                hint("y", "copy id", KeyCode::Char('y')),
            ]);
        }
        Section::Images => h.extend([
            hint("p", "pull", KeyCode::Char('p')),
            hint("r", "run", KeyCode::Char('r')),
            hint("t", "tag", KeyCode::Char('t')),
            hint("P", "push", KeyCode::Char('P')),
            hint("s", "send to device", KeyCode::Char('s')),
            hint("D", "remove", KeyCode::Char('D')),
            hint("X", "prune", KeyCode::Char('X')),
            hint("y", "copy name", KeyCode::Char('y')),
        ]),
        Section::Volumes => h.extend([
            hint("f", "list files", KeyCode::Char('f')),
            hint("b", "backup", KeyCode::Char('b')),
            hint("B", "restore", KeyCode::Char('B')),
            hint("a", "create", KeyCode::Char('a')),
            hint("D", "remove", KeyCode::Char('D')),
            hint("X", "prune", KeyCode::Char('X')),
            hint("y", "copy name", KeyCode::Char('y')),
        ]),
        Section::Networks => h.extend([
            hint("a", "create", KeyCode::Char('a')),
            hint("c", "connect", KeyCode::Char('c')),
            hint("d", "disconnect", KeyCode::Char('d')),
            hint("D", "remove", KeyCode::Char('D')),
            hint("X", "prune", KeyCode::Char('X')),
            hint("y", "copy id", KeyCode::Char('y')),
        ]),
        Section::Compose => {
            let running = d.compose().is_some_and(|(p, s)| {
                p.containers()
                    .filter(|c| s.is_none_or(|s| s.containers.contains(c)))
                    .any(|c| c.running())
            });
            h.extend([
                hint("u", "up", KeyCode::Char('u')),
                hint(
                    "s",
                    if running { "stop" } else { "start" },
                    KeyCode::Char('s'),
                ),
                hint("r", "restart", KeyCode::Char('r')),
                hint("D", "down", KeyCode::Char('D')),
                hint("L", "follow logs", KeyCode::Char('L')),
                hint("p", "pull", KeyCode::Char('p')),
                hint("b", "build", KeyCode::Char('b')),
                hint("n", "scale", KeyCode::Char('n')),
                hint("e", "edit file", KeyCode::Char('e')),
                hint(
                    "F",
                    if d.paused { "follow" } else { "pause logs" },
                    KeyCode::Char('F'),
                ),
                hint("T", "timestamps", KeyCode::Char('T')),
            ]);
        }
        Section::System => h.push(hint("X", "prune", KeyCode::Char('X'))),
    }
    h.push(ctrl_hint("^f", "filter detail", 'f'));
    h
}

// ---------------------------------------------------------------- drawing

/// A container's state as the shared [`th::State`].
fn container_state(c: &Container) -> th::State {
    match c.state.as_str() {
        "running" if c.status.contains("unhealthy") => th::State::Warn,
        "running" => th::State::Running,
        "paused" | "restarting" => th::State::Busy,
        "exited" | "dead" if !c.status.contains("(0)") => th::State::Err,
        "exited" => th::State::Stopped,
        _ => th::State::Off,
    }
}

fn state_icon(c: &Container) -> (&'static str, ratatui::style::Color) {
    let s = container_state(c);
    (s.glyph(), s.color())
}

fn dev_span(multi: bool, name: &str) -> Option<Span<'static>> {
    multi.then(|| {
        Span::styled(
            format!(
                "{:<12} ",
                ui::truncate(name.trim_end_matches(" (this device)"), 12)
            ),
            Style::new().fg(MAUVE),
        )
    })
}

fn draw_bar(f: &mut Frame, app: &mut App, area: Rect) {
    let mut spans = Vec::new();
    let mut x = area.x;
    for (i, s) in SECTIONS.iter().enumerate() {
        let label = format!(" {} {} ", i + 1, s.title());
        let w = label.chars().count() as u16;
        let style = if *s == app.docker.section {
            th::bold(ACCENT).add_modifier(Modifier::REVERSED)
        } else {
            th::subtle()
        };
        if x + w <= area.right() {
            app.hits.push((
                Rect::new(x, area.y, w, 1),
                Hit::Key(KeyCode::Char((b'1' + i as u8) as char), KeyModifiers::NONE),
            ));
        }
        x += w + 1;
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
    }
    let views = app.docker.section.views();
    let cur = app.docker.view_name();
    spans.push(Span::styled("  v ", Style::new().fg(OVERLAY)));
    for (i, v) in views.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("·", Style::new().fg(OVERLAY)));
        }
        spans.push(Span::styled(
            v.to_string(),
            if *v == cur {
                th::bold(TEAL)
            } else {
                th::subtle()
            },
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn container_line(
    c: &Container,
    multi: bool,
    projects: bool,
    stats: Option<&Hist>,
) -> ListItem<'static> {
    let (icon, color) = state_icon(c);
    let mut spans: Vec<Span<'static>> = dev_span(multi, &c.device).into_iter().collect();
    if projects {
        let p = if c.project.is_empty() {
            "–".to_string()
        } else {
            ui::truncate(&c.project, 14)
        };
        spans.push(Span::styled(format!("{p:<14} "), Style::new().fg(PEACH)));
    }
    spans.push(Span::styled(format!("{icon} "), th::bold(color)));
    spans.push(Span::styled(
        format!("{:<22}", ui::truncate(&c.name, 22)),
        th::bold(TEXT),
    ));
    if let Some(h) = stats.filter(|_| c.running()) {
        spans.push(Span::styled(
            format!(
                " {:>5.1}% {:>8}",
                h.last.cpu,
                crate::sysinfo::human_bytes(h.last.mem)
            ),
            Style::new().fg(YELLOW),
        ));
    }
    spans.push(Span::styled(
        format!(" {:<20}", ui::truncate(&c.image, 20)),
        Style::new().fg(ACCENT),
    ));
    let ports = dm::published_ports(&c.ports)
        .iter()
        .map(|(h, _)| format!(":{h}"))
        .collect::<Vec<_>>()
        .join(" ");
    if !ports.is_empty() {
        spans.push(Span::styled(format!(" {ports}"), Style::new().fg(TEAL)));
    }
    spans.push(Span::styled(format!("  {}", c.status), th::subtle()));
    ListItem::new(Line::from(spans))
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    if let Some(e) = app.docker.edit.as_mut() {
        let dirty = e.dirty();
        let (r, c) = e.editor.cursor();
        let title = Line::from(vec![
            Span::styled(format!(" {} ", e.path.display()), th::bold(PEACH)),
            Span::styled(if dirty { "● modified " } else { "" }, th::bold(YELLOW)),
        ]);
        let block = ui::pane_block(title, true).title_bottom(
            Line::styled(
                format!(" {}:{} · ^s save · esc close ", r + 1, c + 1),
                Style::new().fg(OVERLAY),
            )
            .right_aligned(),
        );
        let inner = block.inner(area);
        f.render_widget(block, area);
        e.editor.render(f, inner, app.modal.is_none());
        return;
    }
    let [bar, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(area);
    draw_bar(f, app, bar);
    let sec = app.docker.section;
    let errors = app.docker.errors[sec.index()].clone();
    let (top, rest) = ui::with_errors(body, &errors);
    if let Some(top) = top {
        f.render_widget(Paragraph::new(ui::error_lines(&errors)), top);
    }
    let (list_area, detail_area) = ui::split(rest, 55);
    let focused = app.focus == Focus::List;
    let d = &app.docker;
    let multi = !app.cfg.docker.connect.is_empty();
    let loading = d.loading[sec.index()] && d.len(sec) == 0;
    let (items, extra, empty): (Vec<ListItem<'static>>, String, &str) = match sec {
        Section::Containers => {
            let projects = d.containers.iter().any(|c| !c.project.is_empty());
            let items = d
                .containers
                .iter()
                .map(|c| container_line(c, multi, projects, d.stats.get(&ckey(c))))
                .collect();
            let running = d.containers.iter().filter(|c| c.running()).count();
            (
                items,
                format!("{running}/{} running", d.containers.len()),
                if multi {
                    "No containers"
                } else {
                    "No containers.\nOther devices' engines: devcmd docker connect <device>"
                },
            )
        }
        Section::Images => {
            let items = d
                .images
                .iter()
                .map(|i| {
                    let mut spans: Vec<Span<'static>> =
                        dev_span(multi, &i.eng.name).into_iter().collect();
                    let (mark, c) = if i.dangling() {
                        ("◌", SUBTLE)
                    } else if i.containers > 0 {
                        (th::State::Running.glyph(), GREEN)
                    } else {
                        (th::State::Off.glyph(), SUBTLE)
                    };
                    spans.push(Span::styled(format!("{mark} "), th::bold(c)));
                    spans.push(Span::styled(
                        format!("{:<34}", ui::truncate(&i.name(), 34)),
                        th::bold(if i.dangling() { SUBTLE } else { TEXT }),
                    ));
                    spans.push(Span::styled(
                        format!(" {:>8}", i.size),
                        Style::new().fg(YELLOW),
                    ));
                    let used = if i.containers > 0 {
                        format!("used by {}", i.containers)
                    } else {
                        String::new()
                    };
                    spans.push(Span::styled(format!("  {used:<10}"), Style::new().fg(TEAL)));
                    spans.push(Span::styled(format!(" {}", i.created), th::subtle()));
                    ListItem::new(Line::from(spans))
                })
                .collect();
            (items, format!("{} images", d.images.len()), "No images")
        }
        Section::Volumes => {
            let items = d
                .volumes
                .iter()
                .map(|v| {
                    let mut spans: Vec<Span<'static>> =
                        dev_span(multi, &v.eng.name).into_iter().collect();
                    let (mark, c) = if v.links > 0 {
                        (th::State::Running.glyph(), GREEN)
                    } else {
                        (th::State::Off.glyph(), SUBTLE)
                    };
                    spans.push(Span::styled(format!("{mark} "), th::bold(c)));
                    let name = if v.anonymous() {
                        format!("{}… (anonymous)", &v.name[..12.min(v.name.len())])
                    } else {
                        v.name.clone()
                    };
                    spans.push(Span::styled(
                        format!("{:<36}", ui::truncate(&name, 36)),
                        th::bold(if v.anonymous() { SUBTLE } else { TEXT }),
                    ));
                    spans.push(Span::styled(
                        format!(" {:>9}", v.size),
                        Style::new().fg(YELLOW),
                    ));
                    if v.links > 0 {
                        spans.push(Span::styled(
                            format!("  used by {}", v.links),
                            Style::new().fg(TEAL),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            (items, format!("{} volumes", d.volumes.len()), "No volumes")
        }
        Section::Networks => {
            let items = d
                .networks
                .iter()
                .map(|n| {
                    let mut spans: Vec<Span<'static>> =
                        dev_span(multi, &n.eng.name).into_iter().collect();
                    spans.push(Span::styled(
                        format!("{:<28}", ui::truncate(&n.name, 28)),
                        th::bold(if n.builtin() { SUBTLE } else { TEXT }),
                    ));
                    spans.push(Span::styled(
                        format!(" {:<8}", n.driver),
                        Style::new().fg(ACCENT),
                    ));
                    spans.push(Span::styled(format!(" {:<18}", n.subnet), th::subtle()));
                    if !n.containers.is_empty() {
                        spans.push(Span::styled(
                            format!(" {} connected", n.containers.len()),
                            Style::new().fg(TEAL),
                        ));
                    }
                    if n.internal {
                        spans.push(Span::styled(" internal", Style::new().fg(PEACH)));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            (
                items,
                format!("{} networks", d.networks.len()),
                "No networks",
            )
        }
        Section::Compose => {
            let items = d
                .rows
                .iter()
                .map(|r| match *r {
                    CRow::Project(i) => {
                        let p = &d.projects[i];
                        let (run, all) = (
                            p.containers().filter(|c| c.running()).count(),
                            p.containers().count(),
                        );
                        let mut spans: Vec<Span<'static>> =
                            dev_span(multi, &p.eng.name).into_iter().collect();
                        spans.push(Span::styled(
                            format!("▾ {:<26}", ui::truncate(&p.name, 26)),
                            th::bold(PEACH),
                        ));
                        spans.push(Span::styled(
                            format!(" {run}/{all} running"),
                            th::bold(if run == all {
                                GREEN
                            } else if run > 0 {
                                YELLOW
                            } else {
                                SUBTLE
                            }),
                        ));
                        if p.local_files().is_none() {
                            spans.push(Span::styled("  files elsewhere", th::subtle()));
                        }
                        ListItem::new(Line::from(spans))
                    }
                    CRow::Service(i, j) => {
                        let s = &d.projects[i].services[j];
                        let run = s.containers.iter().filter(|c| c.running()).count();
                        let (icon, color) = s
                            .containers
                            .first()
                            .map(state_icon)
                            .unwrap_or(th::State::Off.look());
                        let mut spans: Vec<Span<'static>> =
                            dev_span(multi, "").into_iter().collect();
                        spans.push(Span::styled(format!("   {icon} "), th::bold(color)));
                        spans.push(Span::styled(
                            format!("{:<22}", ui::truncate(&s.name, 22)),
                            th::bold(TEXT),
                        ));
                        spans.push(Span::styled(
                            format!(" {run}/{}", s.containers.len()),
                            th::subtle(),
                        ));
                        spans.push(Span::styled(
                            format!(
                                "  {}",
                                s.containers
                                    .first()
                                    .map(|c| c.image.clone())
                                    .unwrap_or_default()
                            ),
                            Style::new().fg(ACCENT),
                        ));
                        ListItem::new(Line::from(spans))
                    }
                })
                .collect();
            (
                items,
                format!("{} projects", d.projects.len()),
                "No compose projects",
            )
        }
        Section::System => {
            let items = d
                .systems
                .iter()
                .map(|s| {
                    let get = |k: &str| s.df.iter().find(|r| r.kind.contains(k));
                    let mut spans = vec![Span::styled(
                        format!("{:<28}", ui::truncate(&s.eng.name, 28)),
                        th::bold(MAUVE),
                    )];
                    for (k, label) in [
                        ("Images", "images"),
                        ("Containers", "containers"),
                        ("Volumes", "volumes"),
                        ("Build", "cache"),
                    ] {
                        if let Some(r) = get(k) {
                            spans.push(Span::styled(format!("  {label} ",), th::subtle()));
                            spans.push(Span::styled(r.size.clone(), Style::new().fg(YELLOW)));
                        }
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            (
                items,
                format!("{} engines", d.systems.len()),
                "No engine answered",
            )
        }
    };
    let extra = if loading {
        "loading…".to_string()
    } else {
        extra
    };
    let block = ui::pane_block(ui::title_line(sec.title(), Some(extra), focused), focused);
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Docker),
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

    pub fn ctr(dev: &str, name: &str, project: &str, service: &str, state: &str) -> Container {
        Container {
            device: dev.into(),
            id: format!("{name:0>12}").chars().take(12).collect(),
            name: name.into(),
            image: "nginx:1".into(),
            state: state.into(),
            status: if state == "running" {
                "Up 2 hours".into()
            } else {
                "Exited (0) 1 hour ago".into()
            },
            ports: "0.0.0.0:8080->80/tcp".into(),
            project: project.into(),
            service: service.into(),
            compose_files: if project.is_empty() {
                String::new()
            } else {
                "/nonexistent/compose.yaml".into()
            },
            ..Default::default()
        }
    }

    #[test]
    fn compose_grouping() {
        let list = vec![
            ctr("box", "web-1", "shop", "web", "running"),
            ctr("box", "web-2", "shop", "web", "exited"),
            ctr("box", "db-1", "shop", "db", "running"),
            ctr("box", "loose", "", "", "running"),
        ];
        let ps = projects(&list);
        assert_eq!(ps.len(), 1);
        assert_eq!(
            ps[0]
                .services
                .iter()
                .map(|s| (s.name.as_str(), s.containers.len()))
                .collect::<Vec<_>>(),
            [("db", 1), ("web", 2)]
        );
        assert_eq!(
            compose_rows(&ps),
            [CRow::Project(0), CRow::Service(0, 0), CRow::Service(0, 1)]
        );
        assert!(
            ps[0].local_files().is_none(),
            "files that do not exist here"
        );
        assert_eq!(
            ps[0].args(true, &["up", "-d"]),
            [
                "compose",
                "-p",
                "shop",
                "-f",
                "/nonexistent/compose.yaml",
                "up",
                "-d"
            ]
        );
        let st = compose_status(&ps[0], None);
        assert!(
            st.contains("running\t2 of 3")
                && st.contains("(not on this device)")
                && st.contains("# web"),
            "{st}"
        );
    }

    #[test]
    fn stats_history() {
        let mut m = HashMap::new();
        let t0 = Instant::now();
        let s = |cpu: f64, rx: u64| dm::Stat {
            id: "abc".into(),
            name: "web".into(),
            cpu,
            mem_pct: 10.0,
            net_rx: rx,
            ..Default::default()
        };
        add_stats(&mut m, vec![("box".into(), s(5.0, 1000))], t0);
        add_stats(
            &mut m,
            vec![("box".into(), s(50.0, 3000))],
            t0 + Duration::from_secs(2),
        );
        let h = &m["box/abc"];
        assert_eq!(h.cpu, [5.0, 50.0]);
        assert_eq!(h.net, [0.0, 1000.0]);
        let mut c = ctr("box", "web", "", "", "running");
        c.id = "abc".into();
        let t = stats_text(Some(h), &c);
        assert!(
            t.contains("cpu\t  50.0%") && t.contains("1000 B/s") && t.contains('█'),
            "{t}"
        );
        for _ in 0..200 {
            add_stats(&mut m, vec![("box".into(), s(1.0, 0))], t0);
        }
        assert_eq!(m["box/abc"].cpu.len(), HIST);
    }
}
