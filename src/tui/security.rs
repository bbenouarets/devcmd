//! Security tab: what each paired device may use here (shares, also the
//! time-limited ones with the time left), revoke or extend them, and the
//! audit log of what the devices actually used.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::app::{App, Detail, Focus, Hint, Level, ListId, Pane, ctrl_hint, hint};
use super::theme::{self, *};
use super::ui;
use crate::config::{Config, ShareKind, unix_now};

/// Kinds the audit log knows, for the `w` filter.
const WHAT: [&str; 10] = [
    "",
    "shell",
    "docker",
    "builds",
    "ports",
    "logs",
    "files",
    "clipboard",
    "browse",
    "env",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// A group header: a paired device (id, name, slug) or all devices (None).
    Device(Option<(String, String, String)>),
    Share {
        kind: ShareKind,
        /// (id, name, slug); None: granted to all paired devices.
        peer: Option<(String, String, String)>,
        /// Unix time when it ends.
        until: Option<u64>,
        /// Shared with all devices (listed under a device too).
        via_all: bool,
    },
}

#[derive(Default)]
pub struct SecurityState {
    pub pane: Pane,
    pub rows: Vec<Row>,
    pub audit: Vec<crate::audit::Entry>,
    /// Text filter of the audit log, typed after `ctrl+f`.
    pub filter: String,
    pub filtering: bool,
    /// Index into WHAT.
    pub what: usize,
    /// Audit log of all devices instead of the selected one.
    pub all: bool,
}

/// The share rows: shares with all devices first, then per paired device.
pub fn rows(cfg: &Config) -> Vec<Row> {
    let mut out = Vec::new();
    let all_kinds: Vec<ShareKind> = ShareKind::ALL
        .into_iter()
        .filter(|k| matches!(cfg.share(*k), (true, d) if d.is_empty()))
        .collect();
    let until = |k: ShareKind, peer: &str| {
        cfg.timed_shares(k)
            .iter()
            .find(|t| t.peer == peer)
            .map(|t| t.until)
    };
    out.push(Row::Device(None));
    for k in &all_kinds {
        out.push(Row::Share {
            kind: *k,
            peer: None,
            until: until(*k, ""),
            via_all: false,
        });
    }
    for p in &cfg.peers {
        let who = Some((p.id.clone(), p.name.clone(), p.slug.clone()));
        out.push(Row::Device(who.clone()));
        for k in ShareKind::ALL {
            let (on, devices) = cfg.share(k);
            if !on {
                continue;
            }
            let via_all = devices.is_empty();
            if via_all || devices.contains(&p.id) {
                out.push(Row::Share {
                    kind: k,
                    peer: who.clone(),
                    until: if via_all {
                        until(k, "")
                    } else {
                        until(k, &p.id)
                    },
                    via_all,
                });
            }
        }
    }
    out
}

/// "42m left", "3h 10m left", "2d left".
pub fn left(until: u64, now: u64) -> String {
    let d = until.saturating_sub(now);
    match d {
        0..60 => "ends now".into(),
        60..3600 => format!("{}m left", d / 60),
        3600..86400 => format!("{}h {}m left", d / 3600, d % 3600 / 60),
        _ => format!("{}d {}h left", d / 86400, d % 86400 / 3600),
    }
}

/// Audit entries (newest first) for a device id (None: all), kind and text.
pub fn filter_audit<'a>(
    list: &'a [crate::audit::Entry],
    peer: Option<&str>,
    what: &str,
    text: &str,
) -> Vec<&'a crate::audit::Entry> {
    let text = text.to_lowercase();
    list.iter()
        .rev()
        .filter(|e| peer.is_none_or(|p| e.peer == p))
        .filter(|e| what.is_empty() || e.what.eq_ignore_ascii_case(what))
        .filter(|e| {
            text.is_empty()
                || format!("{} {} {}", e.device, e.what, e.detail)
                    .to_lowercase()
                    .contains(&text)
        })
        .collect()
}

impl App {
    pub(super) fn security_reload(&mut self) {
        let cfg = Config::load().unwrap_or_default();
        let sel = self
            .security
            .rows
            .get(self.security.pane.selected())
            .cloned();
        self.security.rows = rows(&cfg);
        self.security.audit = crate::audit::read();
        self.security.pane.set_len(self.security.rows.len());
        if let Some(i) = sel.and_then(|s| self.security.rows.iter().position(|r| *r == s)) {
            self.security.pane.select(i);
        } else if self.security.pane.selected() == 0 && self.security.rows.len() > 1 {
            self.security.pane.select(1);
        }
    }

    /// The device the selection belongs to (its header or one of its shares).
    fn security_peer(&self) -> Option<(String, String, String)> {
        let sel = self.security.pane.selected();
        self.security.rows[..(sel + 1).min(self.security.rows.len())]
            .iter()
            .rev()
            .find_map(|r| match r {
                Row::Device(d) => Some(d.clone()),
                _ => None,
            })?
    }

    pub(super) fn security_detail(&mut self) {
        let peer = if self.security.all {
            None
        } else {
            self.security_peer()
        };
        let what = WHAT[self.security.what];
        let list = filter_audit(
            &self.security.audit,
            peer.as_ref().map(|p| p.0.as_str()),
            what,
            &self.security.filter,
        );
        let mut lines = Vec::new();
        if list.is_empty() {
            lines.push(Line::styled(
                if self.security.audit.is_empty() { "Nothing recorded yet – paired devices that use the shell, Docker, builds, ports, logs, files or the clipboard here show up here." } else { "No entries match." },
                subtle(),
            ));
        }
        for e in list.iter().take(500) {
            let (d, h) = crate::util::local_datetime(e.t);
            let color = match e.what.as_str() {
                "shell" => RED,
                "docker" | "builds" => PEACH,
                "files" | "browse" | "env" => YELLOW,
                _ => TEAL,
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{d} {h}  "), subtle()),
                Span::styled(
                    format!("{:<12} ", ui::truncate(&e.device, 12)),
                    Style::new().fg(ACCENT),
                ),
                Span::styled(format!("{:<9} ", e.what), bold(color)),
                Span::styled(e.detail.clone(), theme::text()),
            ]));
        }
        let mut title = format!(
            "Audit log · {}",
            peer.as_ref().map(|p| p.1.as_str()).unwrap_or("all devices")
        );
        if !what.is_empty() {
            title.push_str(&format!(" · {what}"));
        }
        if !self.security.filter.is_empty() || self.security.filtering {
            title.push_str(&format!(
                " · /{}{}",
                self.security.filter,
                if self.security.filtering { "▏" } else { "" }
            ));
        }
        title.push_str(&format!(" · {}", list.len()));
        let key = format!("security:{title}");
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

    /// Typing the audit filter after `/`. Returns true if the key was used.
    pub(super) fn security_filter_key(&mut self, key: KeyEvent) -> bool {
        if !self.security.filtering {
            return false;
        }
        match key.code {
            KeyCode::Esc => {
                self.security.filtering = false;
                self.security.filter.clear();
            }
            KeyCode::Enter => self.security.filtering = false,
            KeyCode::Backspace => {
                self.security.filter.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.security.filter.push(c)
            }
            _ => return false,
        }
        self.security_detail();
        true
    }

    fn selected_share(&self) -> Option<Row> {
        match self.security.rows.get(self.security.pane.selected())? {
            r @ Row::Share { .. } => Some(r.clone()),
            _ => None,
        }
    }

    fn security_command(&mut self, args: Vec<String>, ok: String) {
        let out = std::process::Command::new(crate::util::self_exe())
            .args(&args)
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => self.toast(Level::Success, ok),
            Ok(o) => {
                let err = crate::util::strip_ansi(&String::from_utf8_lossy(&o.stderr));
                self.toast(
                    Level::Error,
                    err.trim().trim_start_matches("error:").trim().to_string(),
                );
            }
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
        self.security_reload();
        self.security_detail();
    }

    pub(super) fn security_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('w') => {
                self.security.what = (self.security.what + 1) % WHAT.len();
                self.security_detail();
            }
            KeyCode::Char('a') => {
                self.security.all = !self.security.all;
                self.security_detail();
            }
            KeyCode::Char('r') => {
                self.security_reload();
                self.security_detail();
            }
            KeyCode::Enter => self.focus = Focus::Detail,
            KeyCode::Char('x') | KeyCode::Char('D') => {
                let Some(Row::Share { kind, peer, .. }) = self.selected_share() else {
                    return self.toast(Level::Info, "Select a share to revoke");
                };
                let mut args = vec!["deny".to_string(), kind.name().to_string()];
                let who = match &peer {
                    Some((_, name, slug)) => {
                        args.extend(["--for".to_string(), slug.clone()]);
                        name.clone()
                    }
                    None => "all devices".to_string(),
                };
                self.security_command(args, format!("{} no longer shared with {who}", kind.name()));
            }
            KeyCode::Char('+') | KeyCode::Char('e') => {
                let Some(Row::Share {
                    kind,
                    peer,
                    until,
                    via_all,
                }) = self.selected_share()
                else {
                    return self.toast(Level::Info, "Select a time-limited share to extend");
                };
                let Some(until) = until else {
                    return self.toast(
                        Level::Info,
                        format!("{} is shared without a time limit", kind.name()),
                    );
                };
                let now = unix_now();
                let secs = until.max(now) - now + 3600;
                let mut args = vec!["allow".to_string(), kind.name().to_string()];
                if let (Some((_, _, slug)), false) = (&peer, via_all) {
                    args.extend(["--for".to_string(), slug.clone()]);
                }
                args.extend(["--for-time".to_string(), format!("{secs}s")]);
                self.security_command(args, format!("{} extended by one hour", kind.name()));
            }
            _ => {}
        }
    }

    pub(super) fn security_hints(&self) -> Vec<Hint> {
        vec![
            hint("x", "revoke", KeyCode::Char('x')),
            hint("+", "extend 1h", KeyCode::Char('+')),
            ctrl_hint("^f", "filter log", 'f'),
            hint(
                "w",
                if self.security.what == 0 {
                    "all kinds"
                } else {
                    WHAT[self.security.what]
                },
                KeyCode::Char('w'),
            ),
            hint(
                "a",
                if self.security.all {
                    "all devices"
                } else {
                    "this device"
                },
                KeyCode::Char('a'),
            ),
            hint("r", "reload", KeyCode::Char('r')),
        ]
    }
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 42);
    let focused = app.focus == Focus::List;
    let now = unix_now();
    let items: Vec<ListItem> = app
        .security
        .rows
        .iter()
        .map(|r| match r {
            Row::Device(None) => ListItem::new(Line::styled("All paired devices", bold(MAUVE))),
            Row::Device(Some((_, name, _))) => {
                ListItem::new(Line::styled(name.clone(), bold(MAUVE)))
            }
            Row::Share {
                kind,
                until,
                via_all,
                ..
            } => {
                let mut spans = vec![
                    Span::styled("  ● ", bold(if until.is_some() { YELLOW } else { GREEN })),
                    Span::styled(format!("{:<10}", kind.name()), theme::text()),
                ];
                if let Some(u) = until {
                    spans.push(Span::styled(format!("⏱ {}", left(*u, now)), bold(YELLOW)));
                } else {
                    spans.push(Span::styled("no time limit", subtle()));
                }
                if *via_all {
                    spans.push(Span::styled("  (all devices)", Style::new().fg(OVERLAY)));
                }
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let n = app
        .security
        .rows
        .iter()
        .filter(|r| matches!(r, Row::Share { peer: None, .. }))
        .count();
    let block = ui::pane_block(
        ui::title_line("Shares", Some(format!("{n} with all devices")), focused),
        focused,
    );
    ui::render_list(
        f,
        app,
        ListId::Shares,
        list_area,
        block,
        items,
        focused,
        "Nothing shared – paired devices can't use this device",
    );
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Entry;
    use crate::config::{Peer, TimedShare};

    #[test]
    fn share_rows() {
        let mut c = Config::default();
        c.peers.push(Peer {
            id: "a".into(),
            name: "Mac".into(),
            slug: "mac".into(),
            ..Default::default()
        });
        c.peers.push(Peer {
            id: "b".into(),
            name: "PC".into(),
            slug: "pc".into(),
            ..Default::default()
        });
        for k in ShareKind::ALL {
            c.set_share(k, false, &[]);
        }
        c.set_share(ShareKind::Docker, true, &[]);
        c.set_share(ShareKind::Shell, true, &["a".to_string()]);
        c.timed.push(TimedShare {
            what: "shell".into(),
            peer: "a".into(),
            until: 500,
            before: None,
        });
        let r = rows(&c);
        assert_eq!(r[0], Row::Device(None));
        assert!(matches!(
            &r[1],
            Row::Share {
                kind: ShareKind::Docker,
                peer: None,
                until: None,
                ..
            }
        ));
        let mac: Vec<&Row> = r
            .iter()
            .filter(|x| matches!(x, Row::Share { peer: Some((id, ..)), .. } if id == "a"))
            .collect();
        assert_eq!(mac.len(), 2);
        assert!(mac.iter().any(|x| matches!(
            x,
            Row::Share {
                kind: ShareKind::Shell,
                until: Some(500),
                via_all: false,
                ..
            }
        )));
        assert!(mac.iter().any(|x| matches!(
            x,
            Row::Share {
                kind: ShareKind::Docker,
                via_all: true,
                ..
            }
        )));
        let pc = r
            .iter()
            .filter(|x| matches!(x, Row::Share { peer: Some((id, ..)), .. } if id == "b"))
            .count();
        assert_eq!(pc, 1);
    }

    #[test]
    fn audit_filter_and_time_left() {
        let e = |t, peer: &str, what: &str, detail: &str| Entry {
            t,
            device: peer.to_uppercase(),
            peer: peer.into(),
            what: what.into(),
            detail: detail.into(),
        };
        let list = vec![
            e(1, "a", "shell", "zsh"),
            e(2, "b", "docker", "ps"),
            e(3, "a", "ports", "3000"),
        ];
        assert_eq!(
            filter_audit(&list, None, "", "")
                .iter()
                .map(|e| e.t)
                .collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(filter_audit(&list, Some("a"), "", "").len(), 2);
        assert_eq!(filter_audit(&list, None, "docker", "").len(), 1);
        assert_eq!(filter_audit(&list, None, "", "300").len(), 1);
        assert_eq!(left(100 + 42 * 60, 100), "42m left");
        assert_eq!(left(3600 * 3 + 600, 0), "3h 10m left");
        assert_eq!(left(5, 10), "ends now");
    }
}
