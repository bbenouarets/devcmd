//! Notification center: notices and job results of this session plus the
//! desktop notifications of devcmd (service, watch, schedules), newest first.

use std::time::{Duration, Instant};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::app::Level;
use super::theme;
use crate::config::unix_now;

const KEEP: usize = 300;

pub struct Note {
    /// Unix time.
    pub t: u64,
    pub level: Level,
    pub text: String,
    /// Desktop notification (service, watch …) rather than a notice of this session.
    pub desktop: bool,
}

pub struct Notes {
    pub items: Vec<Note>,
    pub unread: usize,
    /// Desktop notifications from this time on are already in `items`.
    since: u64,
    started: u64,
    last_poll: Instant,
}

impl Default for Notes {
    fn default() -> Self {
        let now = unix_now();
        Notes {
            items: Vec::new(),
            unread: 0,
            since: now,
            started: now,
            last_poll: Instant::now(),
        }
    }
}

impl Notes {
    pub fn push(&mut self, level: Level, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // Repeated notices (e.g. "Refreshed") are folded into the newest one.
        if let Some(last) = self.items.last_mut()
            && last.text == text
            && last.level == level
            && !last.desktop
        {
            last.t = unix_now();
            return;
        }
        self.items.push(Note {
            t: unix_now(),
            level,
            text: text.to_string(),
            desktop: false,
        });
        // Plain notices are seen as they appear; failures stay unread.
        if level == Level::Error {
            self.unread += 1;
        }
        self.trim();
    }

    fn trim(&mut self) {
        if self.items.len() > KEEP {
            let n = self.items.len() - KEEP;
            self.items.drain(..n);
        }
    }

    /// Picks up new desktop notifications (every 10 s). True if there were some.
    pub fn poll(&mut self) -> bool {
        if self.last_poll.elapsed() < Duration::from_secs(10) {
            return false;
        }
        self.load_desktop()
    }

    fn load_desktop(&mut self) -> bool {
        self.last_poll = Instant::now();
        let new: Vec<_> = crate::notify::logged(self.since)
            .into_iter()
            .filter(|e| e.t >= self.since)
            .collect();
        if new.is_empty() {
            return false;
        }
        self.since = new.iter().map(|e| e.t).max().unwrap_or(self.since) + 1;
        for e in new {
            let text = if e.body.is_empty() {
                e.title
            } else {
                format!("{}: {}", e.title, e.body)
            };
            self.items.push(Note {
                t: e.t,
                level: Level::Info,
                text,
                desktop: true,
            });
            self.unread += 1;
        }
        self.items.sort_by_key(|n| n.t);
        self.trim();
        true
    }

    /// Lines for the notification center; marks everything read. Also shows
    /// desktop notifications of the last day from before the TUI started.
    pub fn open(&mut self) -> Vec<Line<'static>> {
        self.load_desktop();
        let earlier: Vec<_> = crate::notify::logged(self.started.saturating_sub(86_400))
            .into_iter()
            .filter(|e| e.t < self.started)
            .collect();
        self.unread = 0;
        let mut lines = Vec::new();
        if self.items.is_empty() && earlier.is_empty() {
            lines.push(Line::styled("No notifications yet.", theme::subtle()));
            lines.push(Line::raw(""));
            lines.push(Line::styled("Notices, finished jobs, errors and desktop notifications of devcmd (low disk, load, sync, schedules) collect here.", theme::subtle()));
            return lines;
        }
        let now = unix_now();
        for n in self.items.iter().rev() {
            lines.push(line(now, n.t, n.level, n.desktop, &n.text));
        }
        if !earlier.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Before this session",
                theme::bold(theme::MAUVE),
            ));
            for e in earlier.iter().rev() {
                let text = if e.body.is_empty() {
                    e.title.clone()
                } else {
                    format!("{}: {}", e.title, e.body)
                };
                lines.push(line(now, e.t, Level::Info, true, &text));
            }
        }
        lines
    }
}

fn line(now: u64, t: u64, level: Level, desktop: bool, text: &str) -> Line<'static> {
    let (icon, color) = match level {
        _ if desktop => (theme::icon("\u{f108}", "◆", "#"), theme::PEACH),
        Level::Info => theme::State::Info.look(),
        Level::Success => theme::State::Ok.look(),
        Level::Error => theme::State::Err.look(),
    };
    Line::from(vec![
        Span::styled(
            format!("{:>8}  ", ago(now.saturating_sub(t))),
            theme::subtle(),
        ),
        Span::styled(format!("{icon} "), theme::bold(color)),
        Span::styled(text.replace('\n', " "), Style::new().fg(theme::TEXT)),
    ])
}

fn ago(secs: u64) -> String {
    match secs {
        0..=9 => "now".into(),
        10..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

impl super::app::App {
    /// Opens the notification center (`N`).
    pub fn open_notifications(&mut self) {
        let lines = self.notes.open();
        self.modal = Some(super::app::Modal::Output {
            title: "Notifications".into(),
            lines,
            scroll: 0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_folds_repeats_and_counts_errors() {
        let mut n = Notes::default();
        n.push(Level::Info, "Refreshed");
        n.push(Level::Info, "Refreshed");
        n.push(Level::Error, "push failed");
        n.push(Level::Success, "Pushed");
        n.push(Level::Info, "  ");
        assert_eq!(n.items.len(), 3);
        assert_eq!(n.unread, 1);
        for i in 0..400 {
            n.push(Level::Info, &format!("#{i}"));
        }
        assert_eq!(n.items.len(), KEEP);
        assert_eq!(ago(5), "now");
        assert_eq!(ago(125), "2m ago");
        assert_eq!(ago(7200), "2h ago");
    }
}
