//! Run tab extras: `devcmd dev` (remote dev server with live sync, `v`) and the
//! project actions menu (`a`): pre-push hooks, .env sync, stash to another
//! device, build cache. Every action runs as an entry of the Run tab, so its
//! output stays visible.

use std::sync::{Arc, Mutex};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::*;

/// Whether an action needs a device, and how it is passed.
#[derive(Clone, Copy)]
enum DeviceArg {
    None,
    /// `--flag <device>`, a device must be chosen.
    Required(&'static str),
    /// `--flag <device>`, or the first entry (`label`) to leave it out.
    Optional(&'static str, &'static str),
}

struct ProjectAction {
    id: &'static str,
    label: &'static str,
    detail: &'static str,
    args: &'static [&'static str],
    device: DeviceArg,
}

const ACTIONS: &[ProjectAction] = &[
    ProjectAction {
        id: "hooks-status",
        label: "Hooks: status",
        detail: "pre-push hook and its last result",
        args: &["hooks", "status"],
        device: DeviceArg::None,
    },
    ProjectAction {
        id: "hooks-install",
        label: "Hooks: install",
        detail: "run the tests on another device before every push",
        args: &["hooks", "install"],
        device: DeviceArg::Optional("--on", "auto: the least busy device"),
    },
    ProjectAction {
        id: "hooks-uninstall",
        label: "Hooks: remove",
        detail: "remove devcmd's part of the pre-push hook",
        args: &["hooks", "uninstall"],
        device: DeviceArg::None,
    },
    ProjectAction {
        id: "env-status",
        label: "Env: status",
        detail: "which .env files are synced, with whom and when",
        args: &["env", "status"],
        device: DeviceArg::None,
    },
    ProjectAction {
        id: "env-sync",
        label: "Env: keep in sync",
        detail: "sync the .env files with the same project there (encrypted)",
        args: &["env", "sync", "on"],
        device: DeviceArg::Optional("--with", "all paired devices"),
    },
    ProjectAction {
        id: "env-push",
        label: "Env: send once",
        detail: "send the .env files to a device (its versions are kept)",
        args: &["env", "push"],
        device: DeviceArg::Required("--to"),
    },
    ProjectAction {
        id: "env-pull",
        label: "Env: fetch once",
        detail: "fetch the .env files from a device (yours are kept)",
        args: &["env", "pull"],
        device: DeviceArg::Required("--from"),
    },
    ProjectAction {
        id: "stash-to",
        label: "Stash: park on device",
        detail: "uncommitted changes as a stash entry there",
        args: &["stash"],
        device: DeviceArg::Required("--to"),
    },
    ProjectAction {
        id: "stash-from",
        label: "Stash: fetch from device",
        detail: "the newest changes parked there",
        args: &["stash"],
        device: DeviceArg::Required("--from"),
    },
    ProjectAction {
        id: "cache-status",
        label: "Cache: status",
        detail: "shared build cache: host, hits, size",
        args: &["cache", "status"],
        device: DeviceArg::None,
    },
];

fn action(id: &str) -> Option<&'static ProjectAction> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// devcmd arguments for action `id` with `device` (slug; "" = none).
fn action_args(a: &ProjectAction, device: &str) -> Vec<String> {
    let mut args: Vec<String> = a.args.iter().map(|s| s.to_string()).collect();
    match a.device {
        DeviceArg::Required(flag) | DeviceArg::Optional(flag, _) if !device.is_empty() => {
            args.extend([flag.to_string(), device.to_string()])
        }
        _ => {}
    }
    args
}

impl App {
    /// The project actions menu.
    pub(super) fn open_project_actions(&mut self) {
        let items = ACTIONS
            .iter()
            .map(|a| PickItem::new(a.label, a.detail, a.id))
            .collect();
        let title = format!("{} – project actions", self.repo_name);
        self.modal = Some(Modal::Pick {
            title,
            items,
            selected: 0,
            action: PickAction::Extra(ExtraPick::Project),
        });
    }

    pub(super) fn project_action_chosen(&mut self, id: &str) {
        let Some(a) = action(id) else { return };
        let mut items = Vec::new();
        match a.device {
            DeviceArg::None => return self.start_project_action(id, ""),
            DeviceArg::Optional(_, first) => items.push(PickItem::new(first, "", "")),
            DeviceArg::Required(_) => {}
        }
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                if p.addr.is_empty() { "offline?" } else { "" },
                p.slug.clone(),
            ));
        }
        if items.is_empty() {
            return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
        }
        self.modal = Some(Modal::Pick {
            title: format!("{} – on …", a.label),
            items,
            selected: 0,
            action: PickAction::Extra(ExtraPick::ProjectDevice {
                action: id.to_string(),
            }),
        });
    }

    pub(super) fn start_project_action(&mut self, id: &str, device: &str) {
        let Some(a) = action(id) else { return };
        let on = if device.is_empty() {
            String::new()
        } else {
            format!(
                " · {}",
                self.cfg
                    .peer(device)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| device.to_string())
            )
        };
        self.add_proc(
            ProcKind::Task,
            format!("{}{on}", a.label),
            &action_args(a, device),
        );
    }

    /// Device picker for `devcmd dev`.
    pub(super) fn pick_dev_device(&mut self) {
        let mut items = vec![PickItem::new(
            "default",
            ".devcmd.toml device, or the only build device",
            "",
        )];
        items.push(PickItem::new("auto", "the least busy device", "auto"));
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                if p.addr.is_empty() { "offline?" } else { "" },
                p.slug.clone(),
            ));
        }
        if self.cfg.peers.is_empty() {
            return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
        }
        self.modal = Some(Modal::Pick {
            title: format!("dev server of {} on …", self.repo_name),
            items,
            selected: 0,
            action: PickAction::Extra(ExtraPick::Dev),
        });
    }

    pub(super) fn start_dev(&mut self, device: &str) {
        let mut args = vec!["dev".to_string()];
        if !device.is_empty() {
            args.extend(["--on".to_string(), device.to_string()]);
        }
        let on = match device {
            "" => "default".to_string(),
            "auto" => "auto".to_string(),
            d => self
                .cfg
                .peer(d)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| d.to_string()),
        };
        self.add_proc(ProcKind::Dev, format!("{} · {on}", self.repo_name), &args);
    }

    /// Dev servers the background service keeps (also those it resumed) as
    /// entries of the Run tab: `x` stops one, quitting only detaches.
    pub(super) fn attach_dev_sessions(&mut self) {
        // Tests never attach to this machine's real sessions.
        if cfg!(test) || !crate::devsession::service_alive(false) {
            return;
        }
        for s in crate::devsession::list() {
            let args = vec!["dev".to_string(), "attach".to_string(), s.id.clone()];
            let name = s
                .dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Ok(p) = Proc::start(
                ProcKind::Dev,
                format!("{name} · {} · {}", s.device_name, s.id),
                &s.dir,
                &args,
            ) {
                self.procs.push(p);
            }
        }
        self.proc_pane.set_len(self.procs.len());
    }

    /// Opens the first forwarded URL of the selected dev server.
    pub(super) fn open_dev_url(&mut self) {
        let Some(p) = self.procs.get(self.proc_pane.selected()) else {
            return;
        };
        let urls = dev_state(&p.lines).urls;
        match urls.first() {
            Some(u) => {
                if let Err(e) = devtabs::open_url(u) {
                    self.toast(Level::Error, e);
                }
            }
            None => self.toast(Level::Info, "No port forwarded yet"),
        }
    }
}

/// What a `devcmd dev` run reported so far.
#[derive(Debug, Default, PartialEq)]
pub struct DevState {
    /// http://localhost:… of the forwarded ports.
    pub urls: Vec<String>,
    pub reloads: usize,
    /// The last "↻ file → device (n ms)".
    pub last_reload: Option<String>,
}

pub fn parse_dev(lines: &[String]) -> DevState {
    let mut s = DevState::default();
    for l in lines {
        let t = l.trim();
        if let Some(rest) = t
            .strip_prefix("● ")
            .and_then(|r| r.split_whitespace().next())
            && rest.starts_with("http://localhost:")
            && !s.urls.iter().any(|u| u == rest)
        {
            s.urls.push(rest.to_string());
        } else if let Some(r) = t.strip_prefix("↻ ") {
            s.reloads += 1;
            s.last_reload = Some(r.to_string());
        }
    }
    s
}

fn dev_state(lines: &Arc<Mutex<Vec<String>>>) -> DevState {
    lines.lock().map(|l| parse_dev(&l)).unwrap_or_default()
}

/// Lines above the output of a dev server: its URLs and the last reload.
pub fn dev_header(lines: &Arc<Mutex<Vec<String>>>) -> Vec<Line<'static>> {
    let s = dev_state(lines);
    let mut out = Vec::new();
    if s.urls.is_empty() {
        out.push(Line::styled(
            "waiting for the dev server to open a port …",
            theme::subtle(),
        ));
    }
    for u in &s.urls {
        out.push(Line::from(vec![
            Span::styled("● ", theme::bold(theme::GREEN)),
            Span::styled(u.clone(), theme::bold(theme::ACCENT)),
            Span::styled("  o opens it", theme::subtle()),
        ]));
    }
    let reload = match &s.last_reload {
        Some(r) => format!("{} change(s) synced · last: {r}", s.reloads),
        None => "edits here reach the device right away".into(),
    };
    out.push(Line::styled(reload, Style::new().fg(theme::TEAL)));
    out.push(Line::styled("─".repeat(40), Style::new().fg(theme::BORDER)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_output() {
        let lines: Vec<String> = [
            "$ devcmd dev --on linux",
            "▶ dev server on linux (Linux) – changes here reach it right away, Ctrl-C stops it",
            "● http://localhost:3000 → linux port 3000",
            "  ↻ src/app.tsx → linux (4 ms)",
            "  ↻ src/b.ts → linux (3 ms)",
            "● http://localhost:3000 → linux port 3000",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let s = parse_dev(&lines);
        assert_eq!(s.urls, vec!["http://localhost:3000"]);
        assert_eq!(s.reloads, 2);
        assert_eq!(s.last_reload.as_deref(), Some("src/b.ts → linux (3 ms)"));
    }

    #[test]
    fn actions_args() {
        let a = action("env-push").unwrap();
        assert_eq!(action_args(a, "mac"), vec!["env", "push", "--to", "mac"]);
        let a = action("hooks-install").unwrap();
        assert_eq!(action_args(a, ""), vec!["hooks", "install"]);
        assert!(ACTIONS.iter().all(|a| !a.args.is_empty()));
    }
}
