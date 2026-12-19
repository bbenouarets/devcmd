//! Tool registry: every view of the TUI (and every picker that opens over it)
//! is a [`Tool`] with an id, title, key, icon and description.
//!
//! The toolbar shows the pinned tools (`[tui] toolbar`); `/` opens the
//! launcher with all of them, the command palette lists them too, and
//! `[tui.keys]` can bind a key to any tool by its id.
//!
//! Adding a tool (see docs/development.md):
//! 1. a variant in [`Tab`] (views only),
//! 2. a module with its state, `draw`, `key` and `hints` functions,
//! 3. one entry in [`TOOLS`] whose [`View`] points at them.

use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;

use super::app::{App, Hint, Pane, Tab, backups, commands, dotfiles, panels, t3};

/// Nerd Font and Unicode glyph of a tool (`[tui] icons`; ascii shows none).
#[derive(Debug, Clone, Copy)]
pub struct Icon {
    pub nerd: &'static str,
    pub unicode: &'static str,
}

/// How a view tool draws itself and handles input while it is active.
pub struct View {
    /// Draws the body area.
    pub draw: fn(&mut Frame, &mut App, Rect),
    /// Keys the global keys left over.
    pub key: fn(&mut App, KeyEvent),
    /// Footer hints (also offered by the command palette).
    pub hints: fn(&App) -> Vec<Hint>,
    /// The tool became active: load what it shows.
    pub open: fn(&mut App),
    /// Reload the detail pane (`force`: even if the selection did not change).
    pub detail: fn(&mut App, bool),
    /// The list that `j`/`k`, `g`/`G` and the mouse move (`ListId::Tool`).
    pub pane: Option<fn(&mut App) -> &mut Pane>,
    /// `R`; `None`: refresh the repository.
    pub refresh: Option<fn(&mut App)>,
    /// Keys before the global ones (typing modes, an open editor); returns
    /// whether it used the key.
    pub capture: Option<fn(&mut App, KeyEvent) -> bool>,
}

pub enum Kind {
    /// Shown in the body, switched to like a tab.
    View(Tab, View),
    /// Opens over the current view (pickers).
    Overlay(fn(&mut App)),
}

pub struct Tool {
    /// Name in `[tui] toolbar` and `[tui.keys]`.
    pub id: &'static str,
    pub title: &'static str,
    /// Direct key, if it has one.
    pub key: Option<char>,
    pub icon: Icon,
    /// One line for the launcher.
    pub description: &'static str,
    /// Only useful inside a git repository.
    pub needs_repo: bool,
    pub kind: Kind,
    /// Extra rows for the help overlay (`("", "")`: blank, `(heading, "")`: heading).
    pub help: &'static [(&'static str, &'static str)],
}

impl Tool {
    pub fn tab(&self) -> Option<Tab> {
        match self.kind {
            Kind::View(t, _) => Some(t),
            Kind::Overlay(_) => None,
        }
    }

    /// The icon for `[tui] icons`.
    pub fn glyph(&self) -> &'static str {
        super::theme::icon(self.icon.nerd, self.icon.unicode, "")
    }
}

/// The built-in tabs share one view that dispatches on `app.tab` in app.rs / ui.rs.
const BUILTIN: View = View {
    draw: super::ui::draw_builtin,
    key: App::builtin_key,
    hints: App::builtin_hints,
    open: App::builtin_open,
    detail: App::builtin_detail,
    pane: None,
    refresh: None,
    capture: None,
};

const fn icon(nerd: &'static str, unicode: &'static str) -> Icon {
    Icon { nerd, unicode }
}

/// Toolbar without `[tui] toolbar`.
pub const DEFAULT_TOOLBAR: [&str; 6] = ["status", "log", "branches", "devices", "run", "ports"];

/// All tools, in launcher order.
pub static TOOLS: &[Tool] = &[
    Tool {
        id: "status",
        title: "Status",
        key: Some('1'),
        icon: icon("\u{f1d3}", "±"),
        description: "Changed files and their diff: stage, commit, discard, stash, blame",
        needs_repo: true,
        kind: Kind::View(Tab::Status, BUILTIN),
        help: &[("X", ""), ("D", "discard everything"), ("", ""), ("Commit dialog", ""), ("ctrl+s", "commit"), ("alt+⏎", "commit"), ("ctrl+a", "toggle amend"), ("esc", "close (keeps draft)")],
    },
    Tool {
        id: "log",
        title: "Log",
        key: Some('2'),
        icon: icon("\u{f417}", "≡"),
        description: "Commit graph with details: search, rebase -i, cherry-pick, tags, reflog, pull requests",
        needs_repo: true,
        kind: Kind::View(Tab::Log, BUILTIN),
        help: &[],
    },
    Tool {
        id: "branches",
        title: "Branches",
        key: Some('3'),
        icon: icon("\u{f418}", "⎇"),
        description: "Local and remote branches: switch, create, merge, rebase, delete",
        needs_repo: true,
        kind: Kind::View(Tab::Branches, BUILTIN),
        help: &[("X", "force delete")],
    },
    Tool {
        id: "worktrees",
        title: "Worktrees",
        key: Some('4'),
        icon: icon("\u{f1bb}", "⧉"),
        description: "All worktrees with their status: open a shell, add, remove, prune",
        needs_repo: true,
        kind: Kind::View(Tab::Worktrees, BUILTIN),
        help: &[("X", "force remove"), ("", ""), ("exit", "leave shell → back here")],
    },
    Tool {
        id: "stash",
        title: "Stash",
        key: Some('5'),
        icon: icon("\u{f187}", "▤"),
        description: "Stashes and their contents: apply, pop, drop",
        needs_repo: true,
        kind: Kind::View(Tab::Stash, BUILTIN),
        help: &[],
    },
    Tool {
        id: "devices",
        title: "Devices",
        key: Some('6'),
        icon: icon("\u{f108}", "⌂"),
        description: "This and paired devices: pair, share, clone, hand off, send files, clipboard, shell",
        needs_repo: false,
        kind: Kind::View(Tab::Server, BUILTIN),
        help: &[("C", "shared clipboard on/off"), ("m / M", "mirror the device's repos / update mirrors"), ("⏎", "show repos / clone"), ("H", "hand off this repo to the device"), ("O", "pick up a handoff here"), ("", ""), ("Pairing", ""), ("p", "show a code here"), ("j", "enter a code from there"), ("u", "unpair")],
    },
    Tool {
        id: "sync",
        title: "Sync",
        key: Some('7'),
        icon: icon("\u{f021}", "⇅"),
        description: "Vaults and sync conflicts with word diff; scheduled jobs and mirrors",
        needs_repo: false,
        kind: Kind::View(Tab::Sync, BUILTIN),
        help: &[("v", "scheduled jobs and mirrors"), ("p", "pause/resume a job"), ("⏎", "merge in editor / run job now"), ("J/K", "scroll diff"), ("", ""), ("Versions", ""), ("current", "version in the vault now"), ("other", "version set aside"), ("both", "other saved next to the note")],
    },
    Tool {
        id: "docker",
        title: "Docker",
        key: Some('8'),
        icon: icon("\u{f308}", "◫"),
        description: "Containers here and on connected engines, compose projects, logs",
        needs_repo: false,
        kind: Kind::View(Tab::Docker, BUILTIN),
        help: &[("", ""), ("Engines", ""), ("local", "docker on this device"), ("remote", "devcmd docker connect <device>"), ("", ""), ("J/K", "scroll logs")],
    },
    Tool {
        id: "ports",
        title: "Ports",
        key: Some('9'),
        icon: icon("\u{f1e6}", "⇌"),
        description: "Development servers here and on paired devices: open, forward",
        needs_repo: false,
        kind: Kind::View(Tab::Ports, BUILTIN),
        help: &[("", ""), ("Remote ports", ""), ("⏎", "forward + open in browser"), ("f", "forward / stop forwarding"), ("", ""), ("share", "devcmd allow ports (there)")],
    },
    Tool {
        id: "run",
        title: "Run",
        key: Some('0'),
        icon: icon("\u{f04b}", "▶"),
        description: "Builds, tests, debug sessions, logs and dev servers on any device, with live output",
        needs_repo: false,
        kind: Kind::View(Tab::Run, BUILTIN),
        help: &[("⏎", "focus the output"), ("r", "run the same again"), ("u", "devcmd up (.devcmd.toml)"), ("v", "dev server on a device (live sync)"), ("o", "open its forwarded URL"), ("a", "project actions: hooks, env, stash, cache"), ("", ""), ("Debug", ""), ("d", "starts it there, writes .vscode/launch.json"), ("", "attach from VS Code: Run and Debug")],
    },
    Tool {
        id: "clean",
        title: "Clean",
        key: Some('-'),
        icon: icon("\u{f1f8}", "⌫"),
        description: "Build output and tool caches with sizes; storage: what fills the disk",
        needs_repo: false,
        kind: Kind::View(Tab::Clean, BUILTIN),
        help: &[("R", "scan again"), ("s", "storage: what fills the disk"), ("d", "storage of another device (read-only)"), ("", ""), ("Automatic", ""), ("A", "every 6 h, projects untouched for 30 days"), ("", "(or the age chosen with o)")],
    },
    Tool {
        id: "monitor",
        title: "Monitor",
        key: Some('!'),
        icon: icon("\u{f080}", "∿"),
        description: "CPU, memory and disk of every device, warnings and top processes",
        needs_repo: false,
        kind: Kind::View(Tab::Monitor, BUILTIN),
        help: &[("", ""), ("All devices", ""), ("first row", "warnings + top processes of every device"), ("", "refreshes every 10 s while open")],
    },
    Tool {
        id: "security",
        title: "Security",
        key: Some('@'),
        icon: icon("\u{f132}", "⚷"),
        description: "What paired devices may use here, time-limited shares, audit log",
        needs_repo: false,
        kind: Kind::View(Tab::Security, BUILTIN),
        help: &[("", ""), ("Audit log", ""), ("ctrl+f", "filter by text (⏎ keeps, esc clears)"), ("w", "only shell, docker, builds …"), ("a", "selected device / all devices")],
    },
    Tool {
        id: "repos",
        title: "Repos",
        key: Some('#'),
        icon: icon("\u{f07c}", "◈"),
        description: "Every repository below your project folders: status, fetch, pull",
        needs_repo: false,
        kind: Kind::View(Tab::Repos, BUILTIN),
        help: &[("", ""), ("Bulk", ""), ("f / p", "fetch / pull the marked repos (else all)"), ("", "pull skips repos with local changes")],
    },
    Tool {
        id: "themes",
        title: "Themes",
        key: None,
        icon: icon("\u{f1fc}", "◐"),
        description: "Colour scheme and style with live preview; ⏎ saves to [tui]",
        needs_repo: false,
        kind: Kind::Overlay(App::open_theme_picker),
        help: &[],
    },
    Tool {
        id: "dotfiles",
        title: "Dotfiles",
        key: None,
        icon: icon("\u{f013}", "⚙"),
        description: "Synced dotfiles: versions per OS/device, edit in the built-in editor, add, remove, sync, conflicts",
        needs_repo: false,
        kind: Kind::View(Tab::Dotfiles, View { draw: dotfiles::draw, key: dotfiles::key, hints: dotfiles::hints, open: dotfiles::open, detail: dotfiles::detail, pane: Some(|a| &mut a.dotfiles.pane), refresh: Some(dotfiles::refresh), capture: Some(dotfiles::capture) }),
        help: &[("e", "edit the file in home (the service sends it)"), ("E", "edit a version in the store"), ("v", "new version for this OS / this device"), ("a / D", "sync a path / stop syncing"), ("s", "sync now"), ("c/o/b", "conflict: keep synced / take other / both"), ("", ""), ("Editor", ""), ("ctrl+s", "save"), ("esc", "close")],
    },
    Tool {
        id: "t3",
        title: "T3 Code",
        key: None,
        icon: icon("\u{f0e7}", "✦"),
        description: "T3 Code threads here and on devices: move, pull, projects, link, doctor, restart, HTTPS proxy",
        needs_repo: false,
        kind: Kind::View(Tab::T3, View { draw: t3::draw, key: t3::key, hints: t3::hints, open: t3::open, detail: t3::detail, pane: Some(|a| &mut a.t3.pane), refresh: Some(t3::refresh), capture: None }),
        help: &[("m / M", "move the thread / its project to a device"), ("p / P", "pull from the device shown"), ("d", "threads of another device"), ("c", "doctor: checks with fixes (⏎ runs one)"), ("l", "link T3 Code with a device"), ("r", "restart T3 Code when idle"), ("x", "proxy: status, on, off, trust, CA")],
    },
    Tool {
        id: "backups",
        title: "Backups",
        key: None,
        icon: icon("\u{f0c7}", "⛁"),
        description: "Mirrors of other devices' repositories with WIP snapshots: update, restore, add, remove",
        needs_repo: false,
        kind: Kind::View(Tab::Backups, View { draw: backups::draw, key: backups::key, hints: backups::hints, open: backups::open, detail: backups::detail, pane: Some(|a| &mut a.backups.pane), refresh: Some(backups::refresh), capture: None }),
        help: &[("u / ⏎", "update all / this mirror"), ("r", "restore a working repository (folder, --wip)"), ("a", "mirror a device"), ("p", "let devices back up this one"), ("D / X", "stop mirroring / and delete the copy")],
    },
    Tool {
        id: "cache",
        title: "Build cache",
        key: None,
        icon: icon("\u{f1c0}", "◎"),
        description: "Shared build cache (sccache, Go, Gradle, Bazel): status, host here, use a device, clear",
        needs_repo: false,
        kind: Kind::View(Tab::Cache, View { draw: panels::cache_draw, key: panels::cache_key, hints: panels::cache_hints, open: panels::cache_open, detail: panels::cache_detail, pane: Some(|a| &mut a.panels.cache.pane), refresh: Some(panels::cache_refresh), capture: None }),
        help: &[],
    },
    Tool {
        id: "updates",
        title: "Updates",
        key: None,
        icon: icon("\u{f01b}", "↑"),
        description: "devcmd versions of every device; update here or all devices with the result table",
        needs_repo: false,
        kind: Kind::View(Tab::Updates, View { draw: panels::updates_draw, key: panels::updates_key, hints: panels::updates_hints, open: panels::updates_open, detail: panels::updates_detail, pane: Some(|a| &mut a.panels.updates.pane), refresh: Some(panels::updates_refresh), capture: None }),
        help: &[],
    },
    Tool {
        id: "commands",
        title: "Commands",
        key: None,
        icon: icon("\u{f120}", "$"),
        description: "Every devcmd command with its arguments as a form – runs in the Run tab (env, db, image, expose, bench …)",
        needs_repo: false,
        kind: Kind::View(Tab::Commands, View { draw: commands::draw, key: commands::key, hints: commands::hints, open: commands::open, detail: commands::detail, pane: Some(|a| &mut a.commands.pane), refresh: None, capture: Some(commands::capture) }),
        help: &[("⏎", "form: ␣ toggles a flag, ←/→ a choice, ⏎ on a device field picks one"), ("ctrl+s", "run (asks first)"), ("ctrl+t", "in the terminal instead of the Run tab"), ("f", "filter")],
    },
    Tool { id: "db", title: "Databases", key: None, icon: icon("\u{f1c0}", "▦"), description: "Dump, restore or copy database containers between devices (devcmd db)", needs_repo: false, kind: Kind::Overlay(commands::open_db), help: &[] },
    Tool { id: "image", title: "Docker images", key: None, icon: icon("\u{f308}", "▣"), description: "Copy Docker images to or from a device without a registry (devcmd image)", needs_repo: false, kind: Kind::Overlay(commands::open_image), help: &[] },
    Tool { id: "expose", title: "Expose", key: None, icon: icon("\u{f0ac}", "◉"), description: "Make a dev server reachable in the local network with a QR code (devcmd expose)", needs_repo: false, kind: Kind::Overlay(commands::open_expose), help: &[] },
    Tool { id: "devcontainer", title: "Dev container", key: None, icon: icon("\u{f1b2}", "▢"), description: "Run the project's dev container on another device: up, shell, sync, down", needs_repo: true, kind: Kind::Overlay(commands::open_devcontainer), help: &[] },
    Tool { id: "bench", title: "Benchmarks", key: None, icon: icon("\u{f0e4}", "◔"), description: "Benchmarks of the project on several devices, compared (devcmd bench)", needs_repo: true, kind: Kind::Overlay(commands::open_bench), help: &[] },
    Tool { id: "release", title: "Release builds", key: None, icon: icon("\u{f135}", "⇪"), description: "Optimised builds for every platform of the build devices into dist/ (devcmd release)", needs_repo: true, kind: Kind::Overlay(commands::open_release), help: &[] },
    Tool { id: "profile", title: "Profile", key: None, icon: icon("\u{f201}", "≋"), description: "Profile the project on another device and open the flamegraph (devcmd profile)", needs_repo: true, kind: Kind::Overlay(commands::open_profile), help: &[] },
    Tool { id: "schedule", title: "Schedule", key: None, icon: icon("\u{f017}", "◷"), description: "Add a devcmd command the service runs on a schedule (jobs: Sync tab, v)", needs_repo: false, kind: Kind::Overlay(commands::open_schedule), help: &[] },
];

/// The tool of a view.
pub fn of(tab: Tab) -> &'static Tool {
    TOOLS.iter().find(|t| t.tab() == Some(tab)).expect("every Tab is registered in TOOLS")
}

/// The view functions of a tab.
pub fn view(tab: Tab) -> &'static View {
    match &of(tab).kind {
        Kind::View(_, v) => v,
        Kind::Overlay(_) => unreachable!(),
    }
}

/// A tool by id or title (case-insensitive, `_` = `-`).
pub fn find(name: &str) -> Option<&'static Tool> {
    let n = name.trim().to_lowercase().replace('_', "-");
    TOOLS.iter().find(|t| t.id == n || t.title.to_lowercase() == n)
}

/// The tool a typed character opens – shift+2/3 also on a German layout (`"`, `§`).
pub fn for_key(c: char) -> Option<&'static Tool> {
    let c = match c {
        '"' => '@',
        '§' => '#',
        c => c,
    };
    TOOLS.iter().find(|t| t.key == Some(c))
}

/// All view tabs, in registry order.
pub fn tabs() -> impl Iterator<Item = Tab> {
    TOOLS.iter().filter_map(|t| t.tab())
}

/// Resolves `[tui] toolbar`; unknown names are reported.
pub fn toolbar(names: &[String]) -> (Vec<&'static str>, Vec<String>) {
    if names.is_empty() {
        return (DEFAULT_TOOLBAR.to_vec(), Vec::new());
    }
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for n in names {
        match find(n) {
            Some(t) if !out.contains(&t.id) => out.push(t.id),
            Some(_) => {}
            None => warnings.push(format!("[tui] toolbar: unknown tool \"{n}\" (tools: {})", TOOLS.iter().map(|t| t.id).collect::<Vec<_>>().join(", "))),
        }
    }
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_consistent() {
        let mut ids = std::collections::HashSet::new();
        let mut keys = std::collections::HashSet::new();
        for t in TOOLS {
            assert!(ids.insert(t.id), "duplicate id {}", t.id);
            if let Some(k) = t.key {
                assert!(keys.insert(k), "duplicate key {k}");
            }
            assert_eq!(ratatui::text::Span::raw(t.icon.unicode).width(), 1, "{}", t.id);
            if let Some(tab) = t.tab() {
                assert_eq!(of(tab).id, t.id);
            }
        }
        assert_eq!(for_key('§').unwrap().id, "repos");
        assert_eq!(find("Devices").unwrap().tab(), Some(Tab::Server));
        let (bar, warnings) = toolbar(&["log".into(), "Docker".into(), "nope".into(), "log".into()]);
        assert_eq!(bar, vec!["log", "docker"]);
        assert_eq!(warnings.len(), 1);
        assert_eq!(toolbar(&[]).0, DEFAULT_TOOLBAR.to_vec());
    }
}
