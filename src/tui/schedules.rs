//! Background jobs of the Sync tab (sub-view, `v`): scheduled devcmd commands
//! (`devcmd schedule`) and repository mirrors (`devcmd mirror`) – run now,
//! pause/resume, remove.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::config::{MirrorConfig, ScheduleConfig};
use crate::tui::ui;

#[derive(Default)]
pub struct JobsView {
    /// The Sync tab shows scheduled jobs and mirrors instead of conflicts.
    pub on: bool,
    pub pane: Pane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobRow {
    Schedule(usize),
    Mirror(usize),
}

/// Rows of the jobs list: scheduled jobs, then mirrors.
pub fn job_rows(cfg: &Config) -> Vec<JobRow> {
    (0..cfg.schedules.len())
        .map(JobRow::Schedule)
        .chain((0..cfg.mirrors.len()).map(JobRow::Mirror))
        .collect()
}

fn ago(ts: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match now.saturating_sub(ts) {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

fn when(s: &ScheduleConfig) -> String {
    format!(
        "every {}{}",
        crate::schedule::every_label(s.every),
        s.at.as_deref()
            .map(|a| format!(" at {a}"))
            .unwrap_or_default()
    )
}

impl App {
    fn mirror_name(&self, m: &MirrorConfig) -> String {
        self.cfg
            .peers
            .iter()
            .find(|p| p.id == m.device)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| m.device.clone())
    }

    fn selected_job(&self) -> Option<JobRow> {
        job_rows(&self.cfg)
            .get(self.scheduled.pane.selected())
            .copied()
    }

    pub(super) fn toggle_jobs(&mut self) {
        self.scheduled.on = !self.scheduled.on;
        self.focus = Focus::List;
        self.refresh_jobs();
    }

    /// Re-reads the config (jobs may be added on the command line meanwhile).
    pub(super) fn refresh_jobs(&mut self) {
        self.reload_config();
        let n = job_rows(&self.cfg).len();
        self.scheduled.pane.set_len(n);
        self.reload_detail(true);
    }

    pub(super) fn jobs_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('v') => return self.toggle_jobs(),
            KeyCode::Char('s') => return self.sync_now(),
            KeyCode::Char('u') => {
                if self.cfg.mirrors.is_empty() {
                    return self.toast(
                        Level::Info,
                        "Nothing mirrored – devcmd mirror add <device> [repo]",
                    );
                }
                return self.update_mirrors(None);
            }
            _ => {}
        }
        let Some(row) = self.selected_job() else {
            return;
        };
        match (key.code, row) {
            (KeyCode::Enter | KeyCode::Char('r'), JobRow::Schedule(i)) => {
                let s = self.cfg.schedules[i].clone();
                self.spawn(&format!("schedule {}", s.name), move || {
                    let code = crate::schedule::run_job(&s);
                    if code == 0 {
                        JobResult::Done {
                            msg: format!("{} done", s.name),
                            refresh: false,
                        }
                    } else {
                        JobResult::Failed(format!(
                            "{} failed (exit code {code}) – its output is in the detail pane",
                            s.name
                        ))
                    }
                });
            }
            (KeyCode::Enter | KeyCode::Char('r'), JobRow::Mirror(i)) => {
                let m = self.cfg.mirrors[i].clone();
                self.update_mirrors(Some(m));
            }
            (KeyCode::Char('p'), JobRow::Schedule(i)) => {
                let name = self.cfg.schedules[i].name.clone();
                let paused = !self.cfg.schedules[i].paused;
                let res = crate::schedule::set_paused(&mut self.cfg, &name, paused)
                    .and_then(|_| self.cfg.save());
                match res {
                    Ok(()) => self.toast(
                        Level::Success,
                        format!("{name} {}", if paused { "paused" } else { "resumed" }),
                    ),
                    Err(e) => self.toast(Level::Error, e.to_string()),
                }
            }
            (KeyCode::Char('p'), JobRow::Mirror(_)) => self.toast(
                Level::Info,
                "Mirrors cannot be paused – D stops mirroring (the copy stays)",
            ),
            (KeyCode::Char('D'), JobRow::Schedule(i)) => {
                let name = self.cfg.schedules[i].name.clone();
                self.confirm(
                    "Remove scheduled job",
                    &format!("Remove {name}? Its log stays."),
                    ConfirmAction::Extra(ExtraConfirm::RemoveSchedule(name)),
                    true,
                );
                return;
            }
            (KeyCode::Char('D'), JobRow::Mirror(i)) => {
                let m = self.cfg.mirrors[i].clone();
                let what = format!(
                    "{} of {}",
                    m.repo.as_deref().unwrap_or("all repositories"),
                    self.mirror_name(&m)
                );
                self.confirm(
                    "Stop mirroring",
                    &format!("Stop mirroring {what}? The copy stays on disk."),
                    ConfirmAction::Extra(ExtraConfirm::RemoveMirror(m)),
                    false,
                );
                return;
            }
            _ => {}
        }
        self.refresh_jobs();
    }

    /// Updates one mirror, or all of them, in the background.
    fn update_mirrors(&mut self, only: Option<MirrorConfig>) {
        let mut cfg = self.cfg.clone();
        if let Some(m) = only {
            cfg.mirrors = vec![m];
        }
        self.spawn("mirrors", move || {
            let errors = std::sync::Mutex::new(Vec::new());
            let (ok, failed, offline) =
                crate::mirror::update_all(&cfg, &|m| errors.lock().unwrap().push(m));
            let mut msg = format!("{ok} mirror(s) updated");
            if offline > 0 {
                msg.push_str(&format!(", {offline} device(s) offline"));
            }
            if failed > 0 {
                let errs = errors.into_inner().unwrap_or_default();
                return JobResult::Failed(format!("{msg}, {failed} failed\n{}", errs.join("\n")));
            }
            JobResult::Done {
                msg,
                refresh: false,
            }
        });
    }

    pub(super) fn remove_schedule(&mut self, name: &str) {
        self.reload_config();
        self.cfg.schedules.retain(|s| s.name != name);
        match self.cfg.save() {
            Ok(()) => self.toast(Level::Success, format!("Removed {name}")),
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
        self.refresh_jobs();
    }

    pub(super) fn remove_mirror(&mut self, m: &MirrorConfig) {
        self.reload_config();
        self.cfg.mirrors.retain(|x| x != m);
        match self.cfg.save() {
            Ok(()) => self.toast(Level::Success, "No longer mirrored – the copy stays"),
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
        self.refresh_jobs();
    }

    pub(super) fn load_jobs_detail(&mut self) {
        let label = |k: &str, v: String, c| {
            Line::from(vec![
                Span::styled(format!("{k:<10}"), theme::subtle()),
                Span::styled(v, Style::new().fg(c)),
            ])
        };
        let mut lines = Vec::new();
        let (key, title) = match self.selected_job() {
            None => {
                lines.push(Line::styled(
                    "No scheduled jobs and no mirrors.",
                    theme::subtle(),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    "devcmd schedule add nightly --every 1d --at 03:00 -- test --on mac",
                    theme::text(),
                ));
                lines.push(Line::styled(
                    "devcmd mirror add <device> [repo]",
                    theme::text(),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    "The background service runs them (devcmd service install).",
                    theme::subtle(),
                ));
                (String::new(), "Jobs".to_string())
            }
            Some(JobRow::Schedule(i)) => {
                let s = self.cfg.schedules[i].clone();
                let st = crate::schedule::load_state().remove(&s.name);
                lines.push(label(
                    "Command",
                    format!("devcmd {}", s.args.join(" ")),
                    theme::TEXT,
                ));
                lines.push(label("Folder", s.dir.display().to_string(), theme::SUBTLE));
                lines.push(label("When", when(&s), theme::TEXT));
                lines.push(label(
                    "State",
                    if s.paused {
                        "paused – p resumes".into()
                    } else {
                        "active – p pauses".into()
                    },
                    if s.paused {
                        theme::YELLOW
                    } else {
                        theme::GREEN
                    },
                ));
                match &st {
                    Some(r) => {
                        let (d, h) = util::local_datetime(r.last);
                        let ok = r.code == Some(0);
                        lines.push(label(
                            "Last run",
                            format!(
                                "{} {d} {h} · {} s · exit {}",
                                if ok { "✓" } else { "✗" },
                                r.secs,
                                r.code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
                            ),
                            if ok { theme::GREEN } else { theme::RED },
                        ));
                    }
                    None => lines.push(label("Last run", "never".into(), theme::SUBTLE)),
                }
                if let Some(log) = crate::schedule::last_log(&s.name) {
                    lines.push(Line::raw(""));
                    lines.extend(log.lines().map(super::output_line));
                }
                (
                    format!("schedule:{}", s.name),
                    format!("Scheduled · {}", s.name),
                )
            }
            Some(JobRow::Mirror(i)) => {
                let m = self.cfg.mirrors[i].clone();
                let name = self.mirror_name(&m);
                let slug = self
                    .cfg
                    .peers
                    .iter()
                    .find(|p| p.id == m.device)
                    .map(|p| p.slug.clone())
                    .unwrap_or_default();
                lines.push(label("Device", name.clone(), theme::TEXT));
                lines.push(label(
                    "What",
                    m.repo.clone().unwrap_or_else(|| "all repositories".into()),
                    theme::TEXT,
                ));
                lines.push(label(
                    "Copy in",
                    crate::mirror::mirror_dir(&self.cfg, &slug)
                        .display()
                        .to_string(),
                    theme::SUBTLE,
                ));
                lines.push(label(
                    "Updates",
                    "every 15 minutes by the service · r now".into(),
                    theme::SUBTLE,
                ));
                lines.push(Line::raw(""));
                let states = crate::mirror::repo_states(&self.cfg, &m);
                if states.is_empty() {
                    lines.push(Line::styled("Not updated yet.", theme::subtle()));
                }
                for (repo, ok, err) in states {
                    lines.push(match err {
                        Some(e) => Line::from(vec![
                            theme::State::Err.span(),
                            Span::styled(format!("{repo:<30} "), theme::text()),
                            Span::styled(e, Style::new().fg(theme::RED)),
                        ]),
                        None => Line::from(vec![
                            theme::State::Ok.span(),
                            Span::styled(format!("{repo:<30} "), theme::text()),
                            Span::styled(
                                if ok == 0 { "never".into() } else { ago(ok) },
                                theme::subtle(),
                            ),
                        ]),
                    });
                }
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    "Restore: git clone <copy>/<repo>",
                    theme::subtle(),
                ));
                (
                    format!("mirror:{}:{}", m.device, m.repo.clone().unwrap_or_default()),
                    format!("Mirror · {name}"),
                )
            }
        };
        let scroll = if self.detail.key == key {
            self.detail.scroll
        } else {
            0
        };
        self.detail = Detail {
            key,
            title,
            lines,
            scroll,
            height: self.detail.height,
            ..Default::default()
        };
        self.detail.scroll_by(0);
    }
}

pub(in crate::tui) fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 42);
    let focused = app.focus == Focus::List;
    let state = crate::schedule::load_state();
    let rows = job_rows(&app.cfg);
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| match *row {
            JobRow::Schedule(i) => {
                let s = &app.cfg.schedules[i];
                let st = match state.get(&s.name).map(|r| r.code) {
                    _ if s.paused => theme::State::Stopped,
                    Some(Some(0)) => theme::State::Ok,
                    Some(_) => theme::State::Err,
                    None => theme::State::Off,
                };
                ListItem::new(Line::from(vec![
                    st.span(),
                    Span::styled(
                        format!("{:<16} ", ui::truncate(&s.name, 16)),
                        theme::bold(theme::TEXT),
                    ),
                    Span::styled(format!("{:<18} ", when(s)), Style::new().fg(theme::ACCENT)),
                    Span::styled(format!("devcmd {}", s.args.join(" ")), theme::subtle()),
                ]))
            }
            JobRow::Mirror(i) => {
                let m = &app.cfg.mirrors[i];
                let states = crate::mirror::repo_states(&app.cfg, m);
                let failed = states.iter().filter(|s| s.2.is_some()).count();
                let last = states.iter().map(|s| s.1).max().unwrap_or(0);
                let st = if failed > 0 {
                    theme::State::Err
                } else if last > 0 {
                    theme::State::Ok
                } else {
                    theme::State::Off
                };
                ListItem::new(Line::from(vec![
                    st.span(),
                    Span::styled(
                        format!("{:<16} ", ui::truncate(&app.mirror_name(m), 16)),
                        theme::bold(theme::TEXT),
                    ),
                    Span::styled(format!("{:<18} ", "mirror"), Style::new().fg(theme::TEAL)),
                    Span::styled(
                        m.repo.clone().unwrap_or_else(|| "all repositories".into()),
                        theme::subtle(),
                    ),
                    Span::styled(
                        if last > 0 {
                            format!("  {}", ago(last))
                        } else {
                            String::new()
                        },
                        theme::subtle(),
                    ),
                ]))
            }
        })
        .collect();
    let extra = format!(
        "{} scheduled · {} mirrored",
        app.cfg.schedules.len(),
        app.cfg.mirrors.len()
    );
    let block = ui::pane_block(ui::title_line("Jobs", Some(extra), focused), focused);
    ui::render_list(
        f,
        app,
        ListId::Jobs,
        list_area,
        block,
        items,
        focused,
        "No scheduled jobs or mirrors – v shows the conflicts",
    );
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_labels() {
        let cfg = Config {
            schedules: vec![ScheduleConfig {
                name: "n".into(),
                every: 86_400,
                at: Some("03:00".into()),
                ..Default::default()
            }],
            mirrors: vec![MirrorConfig {
                device: "x".into(),
                repo: None,
            }],
            ..Default::default()
        };
        assert_eq!(job_rows(&cfg), vec![JobRow::Schedule(0), JobRow::Mirror(0)]);
        assert_eq!(when(&cfg.schedules[0]), "every 1d at 03:00");
    }
}
