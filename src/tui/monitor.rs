//! Monitor tab: CPU and memory of every device over the last hour, their
//! warnings and the processes that use the most CPU – `devcmd dashboard` and
//! `devcmd top` for all devices at once.
//!
//! Also the glue between `App` and the Monitor, Security and Repos tabs.

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::app::{App, Detail, Focus, Hint, ListId, Pane, Tab, hint};
use super::theme::{self, *};
use super::ui;
use crate::dashboard::Overview;
use crate::sysinfo::human_bytes;
use crate::top::{Process, Top};

/// Refresh interval while the tab is open.
const EVERY: Duration = Duration::from_secs(10);
/// Processes fetched per device.
const PROCESSES: usize = 15;

pub struct DeviceLoad {
    pub name: String,
    /// None: this device.
    pub slug: Option<String>,
    pub overview: Overview,
    pub top: Result<Top, String>,
}

impl DeviceLoad {
    pub fn online(&self) -> bool {
        self.overview.error.as_deref() != Some("offline")
    }
}

#[derive(Default)]
pub struct MonitorState {
    pub pane: Pane,
    pub devices: Vec<DeviceLoad>,
    pub loaded: bool,
    rx: Option<Receiver<Vec<DeviceLoad>>>,
    last: Option<Instant>,
}

/// Overview and top processes of this device and every paired device.
fn collect() -> Vec<DeviceLoad> {
    let cfg = crate::config::Config::load().unwrap_or_default();
    let all = crate::dashboard::collect();
    let slugs: Vec<Option<String>> = std::iter::once(None).chain(cfg.peers.iter().map(|p| Some(p.slug.clone()))).collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = all
            .into_iter()
            .zip(slugs)
            .map(|(o, slug)| {
                s.spawn(move || {
                    let offline = o.error.as_deref() == Some("offline");
                    let top = match &slug {
                        None => Ok(crate::top::local(PROCESSES)),
                        Some(_) if offline => Err("offline".to_string()),
                        Some(sl) => crate::top::fetch(Some(sl), PROCESSES).map_err(|e| e.to_string()),
                    };
                    DeviceLoad { name: o.name.clone(), slug, overview: o, top }
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

/// Text sparkline of `values` (0–1), at most `width` characters (maximum per bucket).
pub fn spark(values: &[f64], width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() || width == 0 {
        return String::new();
    }
    let per = values.len().div_ceil(width);
    values
        .chunks(per)
        .map(|c| {
            let v = c.iter().copied().fold(0.0, f64::max).clamp(0.0, 1.0);
            BARS[((v * 7.0).round() as usize).min(7)]
        })
        .collect()
}

fn share_color(v: f64) -> ratatui::style::Color {
    if v > 0.85 {
        RED
    } else if v > 0.6 {
        PEACH
    } else {
        GREEN
    }
}

fn warn_color(kind: &str) -> ratatui::style::Color {
    match kind {
        "disk" | "thermal" => RED,
        _ => PEACH,
    }
}

fn process_line(p: &Process, device: Option<&str>) -> Line<'static> {
    let cpu_color = if p.cpu >= 100.0 { RED } else if p.cpu >= 30.0 { PEACH } else { TEXT };
    let mut spans = vec![
        Span::styled(format!("{:>6.1}% ", p.cpu), bold(cpu_color)),
        Span::styled(format!("{:>9} ", human_bytes(p.rss)), Style::new().fg(TEAL)),
        Span::styled(format!("{:>7} ", p.pid), subtle()),
    ];
    if let Some(d) = device {
        spans.push(Span::styled(format!("{:<12} ", ui::truncate(d, 12)), Style::new().fg(ACCENT)));
    }
    spans.push(Span::styled(format!("{:<10} ", ui::truncate(&p.user, 10)), subtle()));
    spans.push(Span::styled(p.command.clone(), theme::text()));
    Line::from(spans)
}

impl App {
    fn monitor_load(&mut self) {
        if self.monitor.rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(collect());
        });
        self.monitor.rx = Some(rx);
        self.monitor.last = Some(Instant::now());
    }

    fn monitor_tick(&mut self) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.monitor.rx
            && let Ok(list) = rx.try_recv()
        {
            self.monitor.rx = None;
            self.monitor.devices = list;
            self.monitor.loaded = true;
            self.monitor.pane.set_len(self.monitor.devices.len() + 1);
            if self.tab == Tab::Monitor {
                self.monitor_detail();
            }
            dirty = true;
        }
        if self.tab == Tab::Monitor && self.modal.is_none() && self.monitor.last.is_none_or(|t| t.elapsed() > EVERY) {
            self.monitor_load();
        }
        dirty
    }

    pub(super) fn monitor_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('r') => {
                self.monitor_load();
                self.toast(super::app::Level::Info, "Refreshing …");
            }
            KeyCode::Enter => self.focus = Focus::Detail,
            _ => {}
        }
    }

    fn monitor_detail(&mut self) {
        let sel = self.monitor.pane.selected();
        let mut lines = Vec::new();
        let title;
        if !self.monitor.loaded {
            title = "Monitor".to_string();
            lines.push(Line::styled("Asking all devices …", subtle()));
        } else if sel == 0 {
            title = "All devices".to_string();
            let warnings: Vec<(String, crate::health::Warning)> = self.monitor.devices.iter().flat_map(|d| d.overview.warnings.iter().map(|w| (d.name.clone(), w.clone()))).collect();
            lines.push(Line::styled("Warnings", bold(MAUVE)));
            if warnings.is_empty() {
                lines.push(Line::styled("  none – all devices are fine", Style::new().fg(GREEN)));
            }
            for (name, w) in warnings {
                lines.push(Line::from(vec![Span::styled("  ▲ ", bold(warn_color(&w.kind))), Span::styled(format!("{name}: "), bold(TEXT)), Span::styled(w.message.clone(), theme::text())]));
                lines.push(Line::styled(format!("      {}", w.hint), subtle()));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled("Top processes of all devices", bold(MAUVE)));
            let mut all: Vec<(&str, &Process)> = self.monitor.devices.iter().filter_map(|d| d.top.as_ref().ok().map(|t| (d.name.as_str(), t))).flat_map(|(n, t)| t.processes.iter().map(move |p| (n, p))).collect();
            all.sort_by(|a, b| b.1.cpu.total_cmp(&a.1.cpu));
            lines.push(Line::styled(format!("{:>7} {:>9} {:>7} {:<12} {:<10} command", "CPU", "memory", "pid", "device", "user"), subtle()));
            for (name, p) in all.into_iter().take(30) {
                lines.push(process_line(p, Some(name)));
            }
            let failed: Vec<String> = self.monitor.devices.iter().filter_map(|d| d.top.as_ref().err().map(|e| format!("{}: {e}", d.name))).collect();
            if !failed.is_empty() {
                lines.push(Line::raw(""));
                for f in failed {
                    lines.push(Line::styled(f, subtle()));
                }
            }
        } else if let Some(d) = self.monitor.devices.get(sel - 1) {
            title = format!("{} · {}", d.name, if d.slug.is_none() { "this device" } else { d.overview.platform.as_str() });
            device_lines(d, &mut lines);
        } else {
            title = "Monitor".to_string();
        }
        let scroll = if self.detail.key == format!("monitor:{sel}") { self.detail.scroll } else { 0 };
        self.detail = Detail { key: format!("monitor:{sel}"), title, lines, scroll, height: self.detail.height, ..Default::default() };
        self.detail.scroll_by(0);
    }
}

fn device_lines(d: &DeviceLoad, lines: &mut Vec<Line<'static>>) {
    let o = &d.overview;
    if let Some(e) = &o.error {
        lines.push(Line::styled(e.clone(), bold(if d.online() { PEACH } else { SUBTLE })));
        lines.push(Line::raw(""));
    }
    if let Some(st) = &o.stats {
        let cpu = st.cpu_share();
        let mem = if st.mem_total > 0 { 1.0 - st.mem_available as f64 / st.mem_total as f64 } else { 0.0 };
        let disk = if st.disk_total > 0 { 1.0 - st.disk_free as f64 / st.disk_total as f64 } else { 0.0 };
        let row = |label: &str, v: f64, extra: String| {
            Line::from(vec![
                Span::styled(format!("{label:<8}"), subtle()),
                Span::styled(format!("{:>4.0} % ", v * 100.0), bold(share_color(v))),
                Span::styled(format!("{}{} ", "█".repeat((v * 20.0).round() as usize), "░".repeat(20 - (v * 20.0).round().min(20.0) as usize)), Style::new().fg(share_color(v))),
                Span::styled(extra, subtle()),
            ])
        };
        lines.push(row("CPU", cpu, format!("load {:.2} · {} cores{}", st.load, st.cpus, if st.throttled { " · throttled" } else { "" })));
        lines.push(row("Memory", mem, format!("{} of {} free", human_bytes(st.mem_available), human_bytes(st.mem_total))));
        lines.push(row("Disk", disk, format!("{} of {} free", human_bytes(st.disk_free), human_bytes(st.disk_total))));
        let mut more = vec![format!("up {}h", st.uptime / 3600)];
        if let Some(b) = st.battery {
            more.push(format!("battery {b} %{}", if st.on_battery { " (on battery)" } else { "" }));
        }
        if st.jobs > 0 {
            more.push(format!("{} remote job{}", st.jobs, if st.jobs == 1 { "" } else { "s" }));
        }
        lines.push(Line::styled(format!("{:<8}{}", "", more.join(" · ")), subtle()));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("Last hour", bold(MAUVE)));
    if o.history.is_empty() {
        lines.push(Line::styled("  no history – the background service samples once a minute", subtle()));
    } else {
        let cpu: Vec<f64> = o.history.iter().map(|s| s.cpu as f64).collect();
        let mem: Vec<f64> = o.history.iter().map(|s| s.mem as f64).collect();
        let avg = cpu.iter().sum::<f64>() / cpu.len() as f64;
        let max = cpu.iter().copied().fold(0.0, f64::max);
        lines.push(Line::from(vec![Span::styled(format!("{:<8}", "CPU"), subtle()), Span::styled(spark(&cpu, 60), Style::new().fg(ACCENT)), Span::styled(format!("  avg {:.0} % · max {:.0} %", avg * 100.0, max * 100.0), subtle())]));
        lines.push(Line::from(vec![Span::styled(format!("{:<8}", "Memory"), subtle()), Span::styled(spark(&mem, 60), Style::new().fg(TEAL))]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("Warnings", bold(MAUVE)));
    if o.warnings.is_empty() {
        lines.push(Line::styled("  none", Style::new().fg(GREEN)));
    }
    for w in &o.warnings {
        lines.push(Line::from(vec![Span::styled("  ▲ ", bold(warn_color(&w.kind))), Span::styled(w.message.clone(), theme::text())]));
        lines.push(Line::styled(format!("      {}", w.hint), subtle()));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("Top processes", bold(MAUVE)));
    match &d.top {
        Ok(t) => {
            lines.push(Line::styled(format!("{:>7} {:>9} {:>7} {:<10} command", "CPU", "memory", "pid", "user"), subtle()));
            for p in &t.processes {
                lines.push(process_line(p, None));
            }
        }
        Err(e) => lines.push(Line::styled(format!("  {e}"), subtle())),
    }
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 45);
    let focused = app.focus == Focus::List;
    let mut items = Vec::new();
    if app.monitor.loaded {
        let n = app.monitor.devices.iter().filter(|d| d.online()).count();
        let warn: usize = app.monitor.devices.iter().map(|d| d.overview.warnings.len()).sum();
        items.push(ListItem::new(Line::from(vec![
            Span::styled("◆ ", bold(ACCENT)),
            Span::styled(format!("{:<16}", "All devices"), bold(TEXT)),
            Span::styled(format!("{n} online"), subtle()),
            if warn > 0 { Span::styled(format!("  ▲ {warn}"), bold(PEACH)) } else { Span::raw("") },
        ])));
        for d in &app.monitor.devices {
            let mut spans = vec![Span::styled(if d.online() { "● " } else { "○ " }, bold(if d.online() { GREEN } else { SUBTLE })), Span::styled(format!("{:<16}", ui::truncate(&d.name, 16)), theme::text())];
            if let Some(st) = &d.overview.stats {
                let v = st.cpu_share();
                spans.push(Span::styled(format!("{:>4.0} % ", v * 100.0), bold(share_color(v))));
                let cpu: Vec<f64> = d.overview.history.iter().map(|s| s.cpu as f64).collect();
                spans.push(Span::styled(format!("{:<20}", spark(&cpu, 20)), Style::new().fg(ACCENT)));
            } else if !d.online() {
                spans.push(Span::styled("offline", subtle()));
            }
            if !d.overview.warnings.is_empty() {
                spans.push(Span::styled(format!(" ▲ {}", d.overview.warnings.len()), bold(PEACH)));
            }
            items.push(ListItem::new(Line::from(spans)));
        }
    }
    let extra = app.monitor.rx.as_ref().map(|_| "updating …".to_string());
    let block = ui::pane_block(ui::title_line("Devices", extra, focused), focused);
    ui::render_list(f, app, ListId::Monitor, list_area, block, items, focused, "Asking all devices …");
    ui::draw_detail(f, app, detail_area);
}

// ---------------------------------------------------------------- glue for the three tabs

impl App {
    /// The Monitor, Security or Repos tab was opened (or `R`).
    pub(super) fn open_extra_tab(&mut self, tab: Tab) {
        match tab {
            Tab::Monitor => self.monitor_load(),
            Tab::Security => self.security_reload(),
            Tab::Repos => self.repos_scan(),
            _ => {}
        }
        self.load_extra_detail();
    }

    pub(super) fn load_extra_detail(&mut self) {
        match self.tab {
            Tab::Monitor => self.monitor_detail(),
            Tab::Security => self.security_detail(),
            Tab::Repos => self.repos_detail(),
            _ => {}
        }
    }

    pub(super) fn tick_extra_tabs(&mut self) -> bool {
        let a = self.monitor_tick();
        let b = self.repos_tick();
        a || b
    }

    /// Keys these tabs take before the global keys (typing a filter).
    pub(super) fn extra_key_first(&mut self, key: KeyEvent) -> bool {
        self.tab == Tab::Security && self.security_filter_key(key)
    }

    pub(super) fn extra_hints(&self) -> Vec<Hint> {
        match self.tab {
            Tab::Monitor => vec![hint("⏎", "details", KeyCode::Enter), hint("r", "refresh", KeyCode::Char('r'))],
            Tab::Security => self.security_hints(),
            Tab::Repos => self.repos_hints(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spark_scales() {
        assert_eq!(spark(&[0.0, 0.5, 1.0], 10), "▁▅█");
        assert_eq!(spark(&[0.0, 1.0, 0.0, 0.2], 2), "█▂");
        assert_eq!(spark(&[], 5), "");
    }
}
