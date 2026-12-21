//! Tasks tool: a task manager for builds, tests and dev servers of every
//! device (`devcmd tasks`) – load, workers, output, how it ended, stop.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::sysinfo::human_bytes;
use crate::tasks::{self as tk, Device, Kind, Status, Task};
use crate::tui::monitor::{share_color, spark};
use crate::tui::theme::{self as th, ACCENT, GREEN, MAUVE, OVERLAY, PEACH, RED, SUBTLE, TEAL, TEXT, YELLOW};
use crate::tui::ui;

/// How often the list is asked for while the tool is open.
const EVERY: Duration = Duration::from_secs(2);
/// Ended tasks shown per device (`a`: all).
const RECENT: usize = 5;

/// A row of the list: indices into `TasksState::devices` and its tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Device(usize),
    Task(usize, usize),
    /// `n` more ended ones (`a` shows them).
    More(usize, usize),
}

/// Device slug (None: here) and task id.
type TaskRef = (Option<String>, String);

#[derive(Default)]
pub struct TasksState {
    pub pane: Pane,
    pub devices: Vec<Device>,
    pub rows: Vec<Row>,
    pub loaded: bool,
    all: bool,
    loading: bool,
    last: Option<Instant>,
    /// Output of the selected task: (device, id), lines.
    log: Option<(TaskRef, Vec<String>)>,
}

impl TasksState {
    pub fn running(&self) -> usize {
        self.devices.iter().filter_map(|d| d.tasks.as_ref().ok()).flat_map(|t| &t.tasks).filter(|t| t.running()).count()
    }

    fn task(&self, r: Row) -> Option<(&Device, u32, &Task)> {
        let Row::Task(d, i) = r else { return None };
        let d = self.devices.get(d)?;
        let t = d.tasks.as_ref().ok()?;
        Some((d, t.cpus, t.tasks.get(i)?))
    }

    fn selected(&self) -> Option<Row> {
        self.rows.get(self.pane.selected()).copied()
    }

    /// What identifies a row across refreshes: device, task (its first pid and start).
    fn ident(&self, r: Row) -> (Option<String>, Option<(String, u64)>) {
        match r {
            Row::Device(d) | Row::More(d, _) => (self.devices.get(d).and_then(|d| d.slug.clone()), None),
            Row::Task(..) => self.task(r).map(|(d, _, t)| (d.slug.clone(), Some((t.id.split('-').next().unwrap_or_default().to_string(), t.started)))).unwrap_or_default(),
        }
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        for (d, dev) in self.devices.iter().enumerate() {
            self.rows.push(Row::Device(d));
            let Ok(t) = &dev.tasks else { continue };
            let mut ended = 0;
            for (i, x) in t.tasks.iter().enumerate() {
                if !x.running() {
                    ended += 1;
                    if ended > RECENT && !self.all {
                        continue;
                    }
                }
                self.rows.push(Row::Task(d, i));
            }
            if ended > RECENT && !self.all {
                self.rows.push(Row::More(d, ended - RECENT));
            }
        }
        self.pane.set_len(self.rows.len());
    }

    /// New data; the selection stays on its task, also when it just ended.
    fn apply(&mut self, devices: Vec<Device>) {
        let before = self.selected().map(|r| (self.ident(r), matches!(r, Row::More(..))));
        self.devices = devices;
        self.rebuild();
        if let Some((id, more)) = before
            && let Some(i) = self.rows.iter().position(|r| self.ident(*r) == id && matches!(r, Row::More(..)) == more)
        {
            self.pane.select(i);
        } else if !self.loaded
            && let Some(i) = self.rows.iter().position(|r| matches!(r, Row::Task(..)))
        {
            self.pane.select(i);
        }
        self.loaded = true;
    }
}

pub fn open(app: &mut App) {
    refresh(app);
}

pub fn refresh(app: &mut App) {
    if app.tasks.loading {
        return;
    }
    app.tasks.loading = true;
    app.tasks.last = Some(Instant::now());
    let want = app.tasks.selected().and_then(|r| app.tasks.task(r)).filter(|(_, _, t)| t.own).map(|(d, _, t)| (d.slug.clone(), t.id.clone()));
    app.spawn_quiet("tasks", move || {
        let devices = tk::collect(None).unwrap_or_default();
        let log = want.map(|w| {
            let lines = match tk::log(w.0.as_deref(), &w.1) {
                Ok(t) => t.lines().map(String::from).collect(),
                Err(_) => Vec::new(),
            };
            (w, lines)
        });
        JobResult::Tool(Box::new(move |app: &mut App| {
            app.tasks.loading = false;
            // A task that ended meanwhile has a new id: keep the output shown so far.
            if log.as_ref().is_some_and(|(_, l)| !l.is_empty()) {
                app.tasks.log = log;
            }
            app.tasks.apply(devices);
            if app.tab == Tab::Tasks {
                app.reload_detail(true);
            }
        }))
    });
}

/// Asks again while the tool is shown.
pub fn tick(app: &mut App) {
    if app.tab == Tab::Tasks && app.modal.is_none() && app.tasks.last.is_none_or(|t| t.elapsed() > EVERY) {
        refresh(app);
    }
}

pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('x') => {
            let Some((dev, slug, t)) = app.tasks.selected().and_then(|r| app.tasks.task(r)).map(|(d, _, t)| (d.name.clone(), d.slug.clone(), t.clone())) else {
                return app.toast(Level::Info, "Select a running task");
            };
            if !t.running() {
                return app.toast(Level::Info, format!("{} is not running any more", t.title));
            }
            let msg = format!("Stop {} ({}) on {dev}? It runs for {} with {} process(es).", t.title, t.project, tk::duration(t.secs), t.procs);
            app.ask_yes("Stop task", &msg, true, move |app| {
                app.spawn("stop task", move || {
                    let r = tk::stop(slug.as_deref(), &t.id);
                    JobResult::Tool(Box::new(move |app: &mut App| {
                        match r {
                            Ok(m) => app.toast(Level::Success, m),
                            Err(e) => app.show_error(&format!("{e:#}")),
                        }
                        refresh(app);
                    }))
                })
            });
        }
        KeyCode::Char('a') => {
            let keep = app.tasks.selected().map(|r| app.tasks.ident(r));
            app.tasks.all = !app.tasks.all;
            app.tasks.rebuild();
            if let Some(i) = keep.and_then(|k| app.tasks.rows.iter().position(|r| app.tasks.ident(*r) == k)) {
                app.tasks.pane.select(i);
            }
            app.reload_detail(true);
        }
        KeyCode::Char('%') => {
            app.monitor.machine = !app.monitor.machine;
            app.reload_detail(true);
        }
        KeyCode::Enter => match app.tasks.selected() {
            Some(Row::More(..)) => self::key(app, KeyEvent::from(KeyCode::Char('a'))),
            _ => app.focus = Focus::Detail,
        },
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    vec![
        hint("⏎", "details", KeyCode::Enter),
        hint("x", "stop", KeyCode::Char('x')),
        hint("a", if app.tasks.all { "fewer ended" } else { "all ended" }, KeyCode::Char('a')),
        hint("%", if app.monitor.machine { "CPU per core" } else { "CPU of device" }, KeyCode::Char('%')),
        hint("R", "refresh", KeyCode::Char('R')),
    ]
}

fn status(t: &Task) -> (th::State, String) {
    match t.status {
        Status::Running => (th::State::Busy, "running".into()),
        Status::Ok => (th::State::Ok, "ok".into()),
        Status::Failed => (th::State::Err, t.code.map(|c| format!("failed (exit {c})")).unwrap_or_else(|| "failed".into())),
        Status::Stopped => (th::State::Stopped, "stopped".into()),
        Status::Ended => (th::State::Off, "ended".into()),
    }
}

fn kind_color(k: Kind) -> ratatui::style::Color {
    match k {
        Kind::Build => ACCENT,
        Kind::Test => MAUVE,
        Kind::Bench => PEACH,
        Kind::Check => TEAL,
        Kind::Run => GREEN,
        _ => SUBTLE,
    }
}

fn ago(t: &Task) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{} ago", tk::duration(now.saturating_sub(t.started + t.secs)))
}

/// CPU per core (`180 %` = 1.8 cores) or as a share of the device.
fn cpu_text(per_core: f64, cpus: u32, machine: bool) -> String {
    if machine { format!("{:.0} % of the device", per_core / cpus.max(1) as f64) } else { format!("{per_core:.0} % ({:.1} cores)", per_core / 100.0) }
}

pub fn detail(app: &mut App, _force: bool) {
    let field = |k: &str, v: String, c| Line::from(vec![Span::styled(format!("{k:<11}"), th::subtle()), Span::styled(v, Style::new().fg(c))]);
    let machine = app.monitor.machine;
    let mut lines = Vec::new();
    let mut title = "Tasks".to_string();
    let mut key = "tk:".to_string();
    match app.tasks.selected() {
        None => lines.push(Line::styled("Asking all devices …", th::subtle())),
        Some(Row::Device(i) | Row::More(i, _)) => {
            let d = &app.tasks.devices[i];
            title = d.name.clone();
            key = format!("tk:d{i}");
            match &d.tasks {
                Err(e) => lines.push(field("error", e.clone(), if e == "offline" { SUBTLE } else { RED })),
                Ok(t) => {
                    let run: Vec<&Task> = t.tasks.iter().filter(|t| t.running()).collect();
                    let cpu: f64 = run.iter().map(|t| t.cpu).sum();
                    lines.push(field("running", run.len().to_string(), TEXT));
                    lines.push(field("CPU", format!("{:.0} % of {} cores – {:.0} % by these tasks", t.cpu.unwrap_or(0.0) * 100.0, t.cpus, cpu / t.cpus.max(1) as f64), TEXT));
                    lines.push(field("memory", format!("{} of {} by these tasks", human_bytes(run.iter().map(|t| t.rss).sum()), human_bytes(t.mem_total)), TEXT));
                    let ended: Vec<&Task> = t.tasks.iter().filter(|t| !t.running()).collect();
                    let n = |s: Status| ended.iter().filter(|t| t.status == s).count();
                    lines.push(field("ended", format!("{} ok · {} failed · {} stopped · {} without a known result", n(Status::Ok), n(Status::Failed), n(Status::Stopped), n(Status::Ended)), TEXT));
                }
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled("Builds, tests, linters, installs and dev servers are recognised by their command – started by devcmd, in a terminal, by an IDE or an agent. The load counts everything a task started.", th::subtle()));
            lines.push(Line::raw(""));
            lines.push(Line::styled("The exit code and output are known for jobs devcmd runs (devcmd build, test, remote, dev); others show as ended.", th::subtle()));
        }
        Some(r @ Row::Task(..)) => {
            if let Some((d, cpus, t)) = app.tasks.task(r) {
                title = format!("{} · {}", t.title, if t.project.is_empty() { &d.name } else { &t.project });
                key = format!("tk:{:?}", app.tasks.ident(r));
                let (glyph, text) = status(t);
                lines.push(Line::from(vec![glyph.span(), Span::styled(text, th::bold(glyph.color())), Span::styled(format!("  {} · {}{}", t.kind.name(), tk::duration(t.secs), if t.running() { String::new() } else { format!(" · {}", ago(t)) }), th::subtle())]));
                lines.push(Line::raw(""));
                let cpu: Vec<f64> = t.cpu_history.iter().map(|v| *v as f64 / 100.0 / cpus.max(1) as f64).collect();
                let top = t.rss_history.iter().copied().max().unwrap_or(1).max(1) as f64;
                let mem: Vec<f64> = t.rss_history.iter().map(|v| *v as f64 / top).collect();
                let peak = |v: String| Span::styled(format!("  peak {v}"), th::subtle());
                if t.running() {
                    lines.push(Line::from(vec![Span::styled(format!("{:<11}", "CPU"), th::subtle()), Span::styled(cpu_text(t.cpu, cpus, machine), th::bold(share_color(t.share(cpus)))), peak(cpu_text(t.cpu_peak, cpus, machine))]));
                } else {
                    lines.push(field("CPU", format!("peak {}", cpu_text(t.cpu_peak, cpus, machine)), TEXT));
                }
                lines.push(Line::from(vec![Span::raw(" ".repeat(11)), Span::styled(spark(&cpu, 60), Style::new().fg(ACCENT))]));
                if t.running() {
                    lines.push(Line::from(vec![Span::styled(format!("{:<11}", "memory"), th::subtle()), Span::styled(human_bytes(t.rss), th::bold(TEAL)), peak(human_bytes(t.rss_peak))]));
                } else {
                    lines.push(field("memory", format!("peak {}", human_bytes(t.rss_peak)), TEXT));
                }
                lines.push(Line::from(vec![Span::raw(" ".repeat(11)), Span::styled(spark(&mem, 60), Style::new().fg(TEAL))]));
                lines.push(field("CPU time", format!("{} · {:.1} cores on average", tk::duration(t.cpu_secs as u64), t.cores()), TEXT));
                lines.push(Line::raw(""));
                lines.push(field("command", t.command.clone(), TEXT));
                lines.push(field("folder", t.dir.clone(), TEXT));
                lines.push(field("started by", if t.from.is_empty() { "unknown".into() } else { t.from.clone() }, TEXT));
                lines.push(field("device", d.name.clone(), TEXT));
                if !t.workers.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(format!("Processes ({})", t.procs), th::bold(MAUVE)));
                    lines.push(Line::styled(format!("{:>7} {:>9} {:>8}  name", if machine { "CPU all" } else { "CPU" }, "memory", "pid"), th::subtle()));
                    for w in &t.workers {
                        let v = if machine { w.cpu / cpus.max(1) as f64 } else { w.cpu };
                        lines.push(Line::from(vec![Span::styled(format!("{v:>6.1}% "), Style::new().fg(if w.cpu >= 50.0 { YELLOW } else { TEXT })), Span::styled(format!("{:>9} ", human_bytes(w.rss)), Style::new().fg(TEAL)), Span::styled(format!("{:>8}  ", w.pid), th::subtle()), Span::styled(w.name.clone(), th::text())]));
                    }
                }
                let pid = |id: &str| id.split('-').next().unwrap_or_default().to_string();
                if t.own {
                    lines.push(Line::raw(""));
                    lines.push(Line::styled("Output", th::bold(MAUVE)));
                    match &app.tasks.log {
                        Some(((slug, id), log)) if *slug == d.slug && pid(id) == pid(&t.id) => lines.extend(log[log.len().saturating_sub(300)..].iter().map(|l| Line::styled(l.clone(), th::text()))),
                        _ if !t.last_line.is_empty() => lines.push(Line::styled(t.last_line.clone(), th::text())),
                        _ => lines.push(Line::styled("nothing yet", th::subtle())),
                    }
                }
            }
        }
    }
    let scroll = if app.detail.key == key { app.detail.scroll } else { 0 };
    app.detail = Detail { key, title, lines, scroll, height: app.detail.height, wrap: true, rows: app.detail.rows, ..Default::default() };
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 55);
    let focused = app.focus == Focus::List;
    let wide = list_area.width >= 74;
    let items: Vec<ListItem> = app
        .tasks
        .rows
        .iter()
        .map(|r| match *r {
            Row::Device(i) => {
                let d = &app.tasks.devices[i];
                let info = match &d.tasks {
                    Err(e) => Span::styled(format!("  {}", ui::truncate(e, 60)), Style::new().fg(if e == "offline" { OVERLAY } else { PEACH })),
                    Ok(t) => {
                        let n = t.tasks.iter().filter(|t| t.running()).count();
                        Span::styled(if n == 0 { "  nothing running".to_string() } else { format!("  {n} running · CPU {:.0} %", t.cpu.unwrap_or(0.0) * 100.0) }, th::subtle())
                    }
                };
                ListItem::new(Line::from(vec![Span::styled(d.name.clone(), th::bold(MAUVE)), info]))
            }
            Row::More(_, n) => ListItem::new(Line::styled(format!("    {n} more ended (a)"), th::subtle())),
            Row::Task(..) => {
                let Some((_, cpus, t)) = app.tasks.task(*r) else { return ListItem::new("") };
                let (glyph, text) = status(t);
                let mut s = vec![Span::raw("  "), glyph.span(), Span::styled(th::fit(&t.title, 20), if t.running() { Style::new().fg(kind_color(t.kind)) } else { th::subtle() }), Span::raw(" ")];
                if wide {
                    s.push(Span::styled(th::fit(&t.project, 16), if t.running() { th::text() } else { th::subtle() }));
                    s.push(Span::raw(" "));
                }
                if t.running() {
                    let v = t.share(cpus);
                    let bar = (v * 8.0).round() as usize;
                    s.push(Span::styled(format!("{}{}", "█".repeat(bar), "░".repeat(8 - bar)), Style::new().fg(share_color(v))));
                    s.push(Span::styled(format!("{:>4.0} % ", v * 100.0), th::bold(share_color(v))));
                    s.push(Span::styled(format!("{:>8} ", human_bytes(t.rss)), Style::new().fg(TEAL)));
                    s.push(Span::styled(tk::duration(t.secs), th::subtle()));
                } else {
                    s.push(Span::styled(text, Style::new().fg(glyph.color())));
                    s.push(Span::styled(format!(" · {} · {}", tk::duration(t.secs), ago(t)), th::subtle()));
                }
                ListItem::new(Line::from(s))
            }
        })
        .collect();
    let extra = app.tasks.loaded.then(|| format!("{} running", app.tasks.running()));
    let block = ui::pane_block(ui::title_line("Tasks", extra, focused), focused);
    ui::render_list(f, app, ListId::Tool(Tab::Tasks), list_area, block, items, focused, "Asking all devices …");
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::tasks::Tasks;

    fn device(list: &[(&str, Status, u64)]) -> Vec<Device> {
        let tasks = list.iter().map(|(id, status, started)| Task { id: id.to_string(), status: *status, started: *started, ..Default::default() }).collect();
        vec![Device { name: "a".into(), slug: None, tasks: Ok(Tasks { cpus: 4, tasks, ..Default::default() }) }, Device { name: "b".into(), slug: Some("b".into()), tasks: Err("offline".into()) }]
    }

    #[test]
    fn selection_follows_its_task() {
        use Status::*;
        let mut s = TasksState::default();
        s.apply(device(&[("10", Running, 1), ("20", Running, 2)]));
        assert_eq!(s.selected(), Some(Row::Task(0, 0)), "the first task, not the device");
        s.pane.select(2);
        // 10 ended, 20 is the first now; then 20 ends (new id, same pid and start).
        s.apply(device(&[("20", Running, 2), ("10-1", Ended, 1)]));
        assert_eq!(s.selected(), Some(Row::Task(0, 0)));
        s.apply(device(&[("30", Running, 9), ("20-2", Failed, 2), ("10-1", Ended, 1)]));
        assert_eq!(s.selected(), Some(Row::Task(0, 1)));
        assert_eq!((s.running(), s.rows.last()), (1, Some(&Row::Device(1))));
        // Many ended ones are folded.
        let many: Vec<(String, Status, u64)> = (0..9).map(|i| (format!("{i}-1"), Ok, i)).collect();
        let many: Vec<(&str, Status, u64)> = many.iter().map(|(a, b, c)| (a.as_str(), *b, *c)).collect();
        s.apply(device(&many));
        assert!(s.rows.contains(&Row::More(0, 4)));
        s.all = true;
        s.rebuild();
        assert_eq!(s.rows.len(), 11);
    }

    /// Data for a rendered frame (src/tui/mod.rs).
    pub fn sample(app: &mut App) {
        let run = Task { id: "42".into(), kind: Kind::Test, title: "cargo test".into(), command: "cargo test --all".into(), project: "shop".into(), dir: "/p/shop".into(), from: "devcmd".into(), own: true, status: Status::Running, started: 5, secs: 65, cpu: 200.0, cpu_peak: 390.0, cpu_secs: 130.0, rss: 1 << 30, rss_peak: 2 << 30, procs: 2, cpu_history: vec![100.0, 390.0, 200.0], rss_history: vec![1 << 29, 1 << 30], workers: vec![crate::tasks::Worker { pid: 43, name: "rustc serde".into(), cpu: 99.0, rss: 1 << 29 }], ..Default::default() };
        let failed = Task { id: "7-1".into(), title: "next build".into(), status: Status::Failed, code: Some(2), ..Default::default() };
        let mut d = device(&[]);
        d[0].tasks = Ok(Tasks { device: "a".into(), cpus: 4, mem_total: 8 << 30, cpu: Some(0.6), tasks: vec![run, failed] });
        app.tasks.loading = true; // no real request
        app.tasks.log = Some(((None, "42".into()), vec!["running 3 tests".into()]));
        app.tasks.apply(d);
    }
}
