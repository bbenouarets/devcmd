//! T3 Code tool: threads here or on a paired device (`devcmd t3 list`), move
//! or pull a thread or a whole project (form with keep/full/env, confirmed),
//! link T3 Code with a device, the doctor's checks with their fixes runnable,
//! restart when idle and the HTTPS proxy.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::form::Form;
use super::*;
use crate::t3::ThreadInfo;
use crate::t3doctor::{Check, Level as CheckLevel};
use crate::tui::theme::{self as th, ACCENT, GREEN, MAUVE, OVERLAY, RED, TEAL, TEXT, YELLOW};
use crate::tui::ui;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Project(String),
    Thread(usize),
    Section(String),
    /// Section index, check index.
    Check(usize, usize),
}

#[derive(Default)]
pub struct T3State {
    pub pane: Pane,
    /// Device whose threads are shown (slug; "" = this device).
    pub on: String,
    pub threads: Vec<ThreadInfo>,
    /// The doctor's checks instead of the threads.
    pub doctor: bool,
    pub checks: Vec<(String, Vec<Check>)>,
    pub rows: Vec<Row>,
    pub error: Option<String>,
    pub loading: bool,
    loaded: bool,
}

/// Threads grouped by project (newest project first, as `threads()` orders them).
pub fn thread_rows(threads: &[ThreadInfo]) -> Vec<Row> {
    let mut projects: Vec<&str> = Vec::new();
    for t in threads {
        if !projects.contains(&t.project.as_str()) {
            projects.push(&t.project);
        }
    }
    let mut out = Vec::new();
    for p in projects {
        out.push(Row::Project(if p.is_empty() {
            "(no project)".into()
        } else {
            p.to_string()
        }));
        out.extend(
            threads
                .iter()
                .enumerate()
                .filter(|(_, t)| t.project == p)
                .map(|(i, _)| Row::Thread(i)),
        );
    }
    out
}

pub fn check_rows(checks: &[(String, Vec<Check>)]) -> Vec<Row> {
    let mut out = Vec::new();
    for (s, (title, cs)) in checks.iter().enumerate() {
        out.push(Row::Section(title.clone()));
        out.extend((0..cs.len()).map(|c| Row::Check(s, c)));
    }
    out
}

/// The devcmd arguments of a fix that runs on this device (`devcmd …`).
pub fn runnable_fix(fix: &str) -> Option<Vec<String>> {
    let rest = fix.trim().strip_prefix("devcmd ")?;
    let words = shell_words(rest);
    (!words.is_empty()).then_some(words)
}

impl App {
    fn t3_reload(&mut self) {
        self.t3.loading = true;
        self.t3.error = None;
        if self.t3.doctor {
            self.spawn("t3 doctor", || {
                let r = crate::t3doctor::gather(None).map_err(|e| format!("{e:#}"));
                JobResult::Tool(Box::new(move |app: &mut App| {
                    app.t3.loading = false;
                    match r {
                        Ok(c) => app.t3.checks = c,
                        Err(e) => app.t3.error = Some(e),
                    }
                    app.t3_rows();
                }))
            });
        } else {
            let on = self.t3.on.clone();
            self.spawn("t3 threads", move || {
                let r = crate::t3::list_threads(Some(&on)).map_err(|e| format!("{e:#}"));
                JobResult::Tool(Box::new(move |app: &mut App| {
                    if app.t3.on != on {
                        return;
                    }
                    app.t3.loading = false;
                    match r {
                        Ok(t) => app.t3.threads = t,
                        Err(e) => {
                            app.t3.threads.clear();
                            app.t3.error = Some(e);
                        }
                    }
                    app.t3_rows();
                }))
            });
        }
        self.t3_rows();
    }

    fn t3_rows(&mut self) {
        let sel = self.t3.rows.get(self.t3.pane.selected()).cloned();
        self.t3.rows = if self.t3.doctor {
            check_rows(&self.t3.checks)
        } else {
            thread_rows(&self.t3.threads)
        };
        self.t3.pane.set_len(self.t3.rows.len());
        match sel.and_then(|s| self.t3.rows.iter().position(|r| *r == s)) {
            Some(i) => self.t3.pane.select(i),
            None if matches!(
                self.t3.rows.first(),
                Some(Row::Project(_) | Row::Section(_))
            ) && self.t3.pane.selected() == 0 =>
            {
                self.t3.pane.select(1)
            }
            None => {}
        }
        if self.tab == Tab::T3 {
            self.reload_detail(true);
        }
    }

    fn t3_thread(&self) -> Option<&ThreadInfo> {
        match self.t3.rows.get(self.t3.pane.selected())? {
            Row::Thread(i) => self.t3.threads.get(*i),
            _ => None,
        }
    }

    fn t3_check(&self) -> Option<&Check> {
        match self.t3.rows.get(self.t3.pane.selected())? {
            Row::Check(s, c) => self.t3.checks.get(*s)?.1.get(*c),
            _ => None,
        }
    }

    /// Move (here) or pull (on a device) the selected thread or its project.
    fn t3_transfer(&mut self, project: bool) {
        let Some(t) = self.t3_thread().cloned() else {
            return self.toast(Level::Info, "Select a thread");
        };
        let what = if project { "project" } else { "thread" };
        if self.t3.on.is_empty() {
            let items = self.device_items(&[]);
            if items.is_empty() {
                return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
            }
            self.ask_pick(
                &format!("Move the {what} to …"),
                items,
                move |app, dev| {
                    let f = Form::new(&["t3", "move"]).map(|f| {
                        let f = f.set("to", &dev);
                        if project {
                            f.set("project", &t.project_root).focus("keep")
                        } else {
                            f.set("thread", &t.id).focus("keep")
                        }
                    });
                    app.open_form(f.map(Form::danger));
                },
            );
        } else {
            let from = self.t3.on.clone();
            let f = Form::new(&["t3", "pull"]).map(|f| {
                let f = f.set("from", &from);
                if project {
                    f.set("project", &t.project_root).focus("keep")
                } else {
                    f.set("thread", &t.id).focus("keep")
                }
            });
            self.open_form(f.map(Form::danger));
        }
    }

    fn t3_proxy(&mut self) {
        let items = vec![
            PickItem::new("Status", "the proxy's address and certificate", "status"),
            PickItem::new(
                "On …",
                "T3 Code over HTTPS for other devices (port, names)",
                "on",
            ),
            PickItem::new("Off", "stop the proxy", "off"),
            PickItem::new(
                "Trust a device's proxy …",
                "fetch its certificate authority over the paired connection",
                "trust",
            ),
            PickItem::new(
                "Certificate authority",
                "this device's CA for the proxy (PEM)",
                "ca",
            ),
        ];
        self.ask_pick("T3 Code proxy", items, |app, v| match v.as_str() {
            "status" => app.devcmd_bg("t3 proxy", vec!["t3".into(), "proxy".into()], show_output),
            "ca" => app.devcmd_bg(
                "t3 proxy ca",
                vec!["t3".into(), "proxy".into(), "ca".into()],
                show_output,
            ),
            "on" => app.open_form(Form::new(&["t3", "proxy", "on"])),
            "off" => app.ask_yes(
                "Stop the T3 Code proxy",
                "Other devices can no longer reach T3 Code here over HTTPS.",
                false,
                |app| {
                    app.devcmd_bg(
                        "t3 proxy off",
                        vec!["t3".into(), "proxy".into(), "off".into()],
                        done,
                    )
                },
            ),
            "trust" => {
                let items = app.device_items(&[]);
                app.ask_pick("Trust the proxy of …", items, |app, dev| {
                    app.devcmd_bg(
                        "t3 proxy trust",
                        vec!["t3".into(), "proxy".into(), "trust".into(), dev],
                        done,
                    )
                });
            }
            _ => {}
        });
    }
}

/// Shows a command's output in a window.
fn show_output(app: &mut App, r: Result<String, String>) {
    let (title, text) = match r {
        Ok(t) => ("Output", t),
        Err(e) => ("Failed", e),
    };
    app.modal = Some(Modal::Output {
        title: title.into(),
        lines: text.lines().map(super::panels::output_line).collect(),
        scroll: 0,
    });
}

fn done(app: &mut App, r: Result<String, String>) {
    match r {
        Ok(out) => app.toast(Level::Success, super::form::summary(&out)),
        Err(e) => app.show_error(&e),
    }
    if app.tab == Tab::T3 {
        app.t3_reload();
    }
}

pub fn open(app: &mut App) {
    if !app.t3.loaded {
        app.t3.loaded = true;
        app.t3_reload();
    } else {
        app.t3_rows();
    }
}

pub fn refresh(app: &mut App) {
    app.t3_reload();
}

pub fn detail(app: &mut App, _force: bool) {
    let mut lines = Vec::new();
    let mut title = "T3 Code".to_string();
    let field = |k: &str, v: String, c| {
        Line::from(vec![
            Span::styled(format!("{k:<10}"), th::subtle()),
            Span::styled(v, Style::new().fg(c)),
        ])
    };
    if let Some(e) = &app.t3.error {
        lines.extend(
            e.lines()
                .map(|l| Line::styled(l.to_string(), th::bold(RED))),
        );
        lines.push(Line::raw(""));
    }
    if let Some(t) = app.t3_thread().cloned() {
        title = t.title.clone();
        lines.push(field("id", t.id.clone(), TEXT));
        lines.push(field("project", t.project.clone(), MAUVE));
        lines.push(field("folder", t.cwd.clone(), TEXT));
        lines.push(field("agent", t.provider.clone(), TEXT));
        lines.push(field(
            "updated",
            t.updated.get(..16).unwrap_or(&t.updated).replace('T', " "),
            TEXT,
        ));
        lines.push(field(
            "state",
            if t.running {
                "an agent is working".into()
            } else {
                "idle".into()
            },
            if t.running { YELLOW } else { GREEN },
        ));
        lines.push(Line::raw(""));
        if app.t3.on.is_empty() {
            lines.push(Line::styled(
                "m move it to a device · M move its whole project",
                th::subtle(),
            ));
            lines.push(Line::styled(
                "By default the thread is archived here once it is there (keep: stays here too).",
                th::subtle(),
            ));
        } else {
            lines.push(Line::styled(
                "p pull it here · P pull its whole project",
                th::subtle(),
            ));
            lines.push(Line::styled(
                "By default it is archived there once it is here (keep: stays there too).",
                th::subtle(),
            ));
        }
    } else if let Some(c) = app.t3_check().cloned() {
        title = "Check".into();
        lines.push(Line::styled(c.text.clone(), th::bold(level_color(c.level))));
        if let Some(fix) = &c.fix {
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled("fix  ", th::subtle()),
                Span::styled(fix.clone(), th::bold(ACCENT)),
            ]));
            lines.push(Line::styled(
                if runnable_fix(fix).is_some() {
                    "⏎ runs it here (after asking)"
                } else {
                    "a step on another device or in T3 Code – not run from here"
                },
                th::subtle(),
            ));
        }
    } else if app.t3.doctor {
        let (w, f) = app
            .t3
            .checks
            .iter()
            .flat_map(|(_, c)| c)
            .fold((0, 0), |(w, f), c| match c.level {
                CheckLevel::Warn => (w + 1, f),
                CheckLevel::Fail => (w, f + 1),
                CheckLevel::Ok => (w, f),
            });
        lines.push(Line::styled(
            if app.t3.loading {
                "Checking every device …".to_string()
            } else if w + f == 0 {
                "Everything T3 Code needs across your devices is set up.".into()
            } else {
                format!("{f} problem(s), {w} warning(s) – select one for its fix")
            },
            th::text(),
        ));
    } else if app.t3.loading {
        lines.push(Line::styled("Reading threads …", th::subtle()));
    }
    let key = format!("t3:{}:{}", app.t3.pane.selected(), title);
    let scroll = if app.detail.key == key {
        app.detail.scroll
    } else {
        0
    };
    app.detail = Detail {
        key,
        title,
        lines,
        scroll,
        height: app.detail.height,
        wrap: true,
        ..Default::default()
    };
}

fn level_color(l: CheckLevel) -> ratatui::style::Color {
    match l {
        CheckLevel::Ok => GREEN,
        CheckLevel::Warn => YELLOW,
        CheckLevel::Fail => RED,
    }
}

pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Char('c') => {
            app.t3.doctor = !app.t3.doctor;
            app.t3.pane.select(0);
            app.t3_reload();
        }
        KeyCode::Char('d') => {
            let items = app.device_items(&[("This device", "threads in T3 Code here", "")]);
            app.ask_pick("Threads of …", items, |app, v| {
                app.t3.on = v;
                app.t3.doctor = false;
                app.t3.threads.clear();
                app.t3.pane.select(0);
                app.t3_reload();
            });
        }
        KeyCode::Char('m') if app.t3.on.is_empty() => app.t3_transfer(false),
        KeyCode::Char('M') if app.t3.on.is_empty() => app.t3_transfer(true),
        KeyCode::Char('p') if !app.t3.on.is_empty() => app.t3_transfer(false),
        KeyCode::Char('P') if !app.t3.on.is_empty() => app.t3_transfer(true),
        KeyCode::Char('m' | 'M') => app.toast(Level::Info, "These threads are on another device – p pulls one here"),
        KeyCode::Char('p' | 'P') => app.toast(Level::Info, "These threads are here – m moves one to a device"),
        KeyCode::Char('l') => {
            let items = app.device_items(&[]);
            if items.is_empty() {
                return app.toast(Level::Info, "Pair a device first (Devices tab, p)");
            }
            app.ask_pick("Link T3 Code with …", items, |app, dev| app.open_form(Form::new(&["t3", "link"]).map(|f| f.set("device", &dev).focus("access"))));
        }
        KeyCode::Char('r') => app.ask_yes("Restart T3 Code", "Restart T3 Code here once no agent is working (it loads trusted certificates only when it starts)?", false, |app| {
            app.devcmd_bg("t3 restart", vec!["t3".into(), "restart".into(), "--when-idle".into()], done)
        }),
        KeyCode::Char('x') => app.t3_proxy(),
        KeyCode::Enter if app.t3.doctor => {
            let Some(fix) = app.t3_check().and_then(|c| c.fix.clone()) else { return };
            match runnable_fix(&fix) {
                Some(args) => app.ask_yes("Run the fix", &format!("devcmd {}", super::form::shell_join(&args)), false, move |app| app.run_devcmd(fix, args, false)),
                None => app.toast(Level::Info, format!("Not run from here: {fix}")),
            }
        }
        KeyCode::Enter => match app.t3_thread().map(|t| t.id.clone()) {
            Some(id) => {
                let on = app.t3.on.clone();
                super::t3chat::start(app, Some(id), on)
            }
            None => app.focus = Focus::Detail,
        },
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let mut h = vec![hint(
        "c",
        if app.t3.doctor { "threads" } else { "doctor" },
        KeyCode::Char('c'),
    )];
    if app.t3.doctor {
        h.push(hint("⏎", "run fix", KeyCode::Enter));
    } else if app.t3.on.is_empty() {
        h.extend([
            hint("m", "move", KeyCode::Char('m')),
            hint("M", "move project", KeyCode::Char('M')),
        ]);
    } else {
        h.extend([
            hint("p", "pull", KeyCode::Char('p')),
            hint("P", "pull project", KeyCode::Char('P')),
        ]);
    }
    h.extend([
        hint("d", "device", KeyCode::Char('d')),
        hint("l", "link", KeyCode::Char('l')),
        hint("r", "restart idle", KeyCode::Char('r')),
        hint("x", "proxy", KeyCode::Char('x')),
    ]);
    h
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 50);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .t3
        .rows
        .iter()
        .map(|r| match r {
            Row::Project(p) | Row::Section(p) => {
                ListItem::new(Line::styled(p.clone(), th::bold(MAUVE)))
            }
            Row::Thread(i) => {
                let t = &app.t3.threads[*i];
                let mark = if t.running {
                    Span::styled("◐ ", th::bold(YELLOW))
                } else {
                    Span::raw("  ")
                };
                ListItem::new(Line::from(vec![
                    mark,
                    Span::styled(
                        format!("{} ", t.id.get(..8).unwrap_or(&t.id)),
                        Style::new().fg(OVERLAY),
                    ),
                    Span::styled(ui::truncate(&t.title, 60), th::text()),
                    Span::styled(
                        format!("  {}", t.updated.get(5..16).unwrap_or("").replace('T', " ")),
                        th::subtle(),
                    ),
                ]))
            }
            Row::Check(s, c) => {
                let ch = &app.t3.checks[*s].1[*c];
                let state = match ch.level {
                    CheckLevel::Ok => th::State::Ok,
                    CheckLevel::Warn => th::State::Warn,
                    CheckLevel::Fail => th::State::Err,
                };
                let mut spans = vec![
                    Span::raw("  "),
                    state.span(),
                    Span::styled(ch.text.clone(), th::text()),
                ];
                if ch.fix.as_deref().and_then(runnable_fix).is_some() {
                    spans.push(Span::styled("  ⏎ fix", Style::new().fg(TEAL)));
                }
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let what = if app.t3.doctor {
        "T3 doctor".to_string()
    } else {
        format!("Threads · {}", app.device_name(&app.t3.on.clone()))
    };
    let extra = if app.t3.loading {
        Some("…".to_string())
    } else if app.t3.doctor {
        None
    } else {
        Some(format!("{}", app.t3.threads.len()))
    };
    let block = ui::pane_block(ui::title_line(&what, extra, focused), focused);
    let empty = if app.t3.loading {
        "Asking …"
    } else if app.t3.error.is_some() {
        "Could not read them – see the right side"
    } else {
        "No T3 Code threads"
    };
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::T3),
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

    fn t(id: &str, project: &str) -> ThreadInfo {
        ThreadInfo {
            id: id.into(),
            title: format!("thread {id}"),
            project: project.into(),
            provider: "claude".into(),
            updated: "2026-12-19T10:00:00Z".into(),
            running: false,
            cwd: "/p".into(),
            project_id: project.into(),
            project_root: format!("/p/{project}"),
        }
    }

    #[test]
    fn rows_and_fixes() {
        let list = vec![t("a", "web"), t("b", "cli"), t("c", "web")];
        assert_eq!(
            thread_rows(&list),
            vec![
                Row::Project("web".into()),
                Row::Thread(0),
                Row::Thread(2),
                Row::Project("cli".into()),
                Row::Thread(1)
            ]
        );
        assert_eq!(
            runnable_fix("devcmd t3 proxy trust box"),
            Some(vec![
                "t3".into(),
                "proxy".into(),
                "trust".into(),
                "box".into()
            ])
        );
        assert_eq!(runnable_fix("on Box: devcmd allow t3"), None);
        assert_eq!(runnable_fix("quit and reopen T3 Code"), None);
        let checks = vec![(
            "Here".to_string(),
            vec![Check {
                level: CheckLevel::Ok,
                text: "ok".into(),
                fix: None,
            }],
        )];
        assert_eq!(
            check_rows(&checks),
            vec![Row::Section("Here".into()), Row::Check(0, 0)]
        );
    }
}
