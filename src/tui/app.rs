//! Application state, input handling and actions of the TUI.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::ListState;

use super::devtabs::{self, PortRow, Proc, ProcKind};
use super::editor::Editor;
use super::highlight;
use super::theme;
use crate::config::Config;
use crate::config::VaultConfig;
use crate::discovery::Discovered;
use crate::git::{self, Branch, FileChange, LogLine, Section, Stash, Status, Worktree};
use crate::server::{self, Logger, RepoInfo, ServerHandle, ServerOptions};
use crate::sync::conflicts::{self, Choice, Conflict};
use crate::sync::{self as vsync, SyncState};
use crate::util;

#[path = "extras.rs"]
mod extras;
#[path = "projectactions.rs"]
mod projectactions;
#[path = "schedules.rs"]
pub(super) mod schedules;
#[path = "storage.rs"]
pub(super) mod storage;
// Tools with their own `tools::View` (registered in tools.rs).
#[path = "backups.rs"]
pub(super) mod backups;
#[path = "commands.rs"]
pub(super) mod commands;
#[path = "docker.rs"]
pub(super) mod docker;
#[path = "dotfiles.rs"]
pub(super) mod dotfiles;
#[path = "form.rs"]
pub(super) mod form;
#[path = "panels.rs"]
pub(super) mod panels;
#[path = "t3.rs"]
pub(super) mod t3;
// The Git tool (panels) and the start screen.
#[path = "gitview.rs"]
pub(super) mod gitview;
#[path = "plugins.rs"]
pub(super) mod plugins;
#[path = "sidebar.rs"]
pub(super) mod sidebar;
#[path = "skillsview.rs"]
pub(super) mod skillsview;
#[path = "start.rs"]
pub(super) mod start;
#[path = "t3chat.rs"]
pub(super) mod t3chat;
// Keymap engine glue and init.lua.
#[path = "input.rs"]
mod input;
#[path = "lua.rs"]
pub(super) mod lua;
use extras::{ExtraConfirm, ExtraJob, ExtraPick};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Status,
    Log,
    Branches,
    Worktrees,
    Stash,
    Server,
    Sync,
    Docker,
    Ports,
    Run,
    Clean,
    Monitor,
    Security,
    Repos,
    Dotfiles,
    T3,
    T3Chat,
    Backups,
    Skills,
    Cache,
    Updates,
    Commands,
    /// The start screen.
    Start,
    Plugins,
    /// A tool registered in init.lua (`devcmd.tool.register`), by index.
    Lua(u8),
}

/// The views of the TUI; title, key, icon and the rest are registered in
/// tools.rs (`tools::TOOLS`).
impl Tab {
    pub fn tool(self) -> &'static super::tools::Tool {
        super::tools::of(self)
    }
    pub fn title(self) -> &'static str {
        self.tool().title
    }
    /// Views that only make sense inside a git repository.
    pub fn needs_repo(self) -> bool {
        self.tool().needs_repo
    }
    /// The title, with the panel for the Git tool (`Git Commits`).
    pub fn label(self) -> String {
        match super::tools::panel(self) {
            Some((_, p)) => format!("Git {p}"),
            None => self.title().to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListId {
    Status,
    Log,
    Branches,
    Worktrees,
    Stash,
    Servers,
    Repos,
    Conflicts,
    Ports,
    Procs,
    Clean,
    Monitor,
    Shares,
    RepoList,
    Storage,
    Jobs,
    /// The list of a registered tool (`View::pane`).
    Tool(Tab),
}

/// A clickable screen region, rebuilt on every frame.
#[derive(Debug, Clone, Copy)]
pub enum Hit {
    Tab(Tab),
    /// A toolbar entry, by tool id.
    Tool(&'static str),
    /// A row of the tool launcher.
    Launcher(usize),
    /// A row of the theme picker.
    Picker(usize),
    List(ListId),
    Detail,
    Key(KeyCode, KeyModifiers),
    Editor,
    /// A row of the start screen.
    Start(usize),
    /// The list (false) or detail (true) in the pane strip of narrow terminals.
    Pane(bool),
    /// A group of the sidebar (folds it).
    Group(usize),
    /// Runs an action (`win.sidebar` …).
    Action(&'static str),
    /// Folds or unfolds a Git panel.
    Fold(Tab),
    /// The line between list and detail (drag to resize).
    Divider,
    /// The right edge of the sidebar (drag to resize).
    Edge,
}

/// What the mouse is dragging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drag {
    Split(super::layout::Divider),
    Sidebar,
}

#[derive(Debug, Default)]
pub struct Pane {
    pub state: ListState,
    pub len: usize,
}

impl Pane {
    pub fn selected(&self) -> usize {
        self.state
            .selected()
            .unwrap_or(0)
            .min(self.len.saturating_sub(1))
    }
    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        if len == 0 {
            self.state.select(None);
        } else {
            self.state
                .select(Some(self.state.selected().unwrap_or(0).min(len - 1)));
        }
    }
    pub fn select(&mut self, i: usize) {
        if self.len > 0 {
            self.state.select(Some(i.min(self.len - 1)));
        }
    }
    pub fn move_by(&mut self, delta: isize) {
        if self.len > 0 {
            let i = (self.selected() as isize + delta).clamp(0, self.len as isize - 1);
            self.state.select(Some(i as usize));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusRow {
    Header(Section, usize),
    File(usize),
    /// Blank row between sections.
    Spacer,
}

#[derive(Default)]
pub struct Detail {
    pub key: String,
    pub title: String,
    pub lines: Vec<Line<'static>>,
    pub scroll: usize,
    pub height: usize,
    /// Wrap long lines (prose); `rows` then holds the rendered row count.
    pub wrap: bool,
    pub rows: usize,
    /// Added/removed line counts shown in the pane title.
    pub stats: Option<highlight::DiffStats>,
}

impl Detail {
    pub fn scroll_by(&mut self, delta: isize) {
        let total = if self.wrap {
            self.rows.max(self.lines.len())
        } else {
            self.lines.len()
        };
        let max = total.saturating_sub(self.height.max(1));
        self.scroll = (self.scroll as isize + delta).clamp(0, max as isize) as usize;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    pub name: String,
    pub url: String,
    pub local: bool,
    pub auth: bool,
    pub has_token: bool,
    /// Paired device: its slug for `devcmd://` URLs.
    pub slug: Option<String>,
    /// Device id (paired or nearby devices).
    pub id: String,
    /// Seen in the network recently.
    pub online: bool,
}

impl ServerEntry {
    pub fn paired(&self) -> bool {
        self.slug.is_some()
    }
}

/// What a registered tool does with a prompt's text or a picked value.
pub type WithText = Box<dyn FnOnce(&mut App, String)>;

pub enum InputAction {
    NewBranch,
    BranchAt(String),
    WorktreeBranch,
    WorktreePath {
        branch: String,
    },
    StashSave,
    Login {
        url: String,
    },
    PairCode,
    Share {
        url: String,
    },
    ClonePath {
        url: String,
    },
    SendFiles {
        to: String,
    },
    CleanPath,
    GitX(super::gitx::Ask),
    /// A registered tool's own prompt.
    Tool(WithText),
}

pub enum ConfirmAction {
    Discard(FileChange),
    DiscardAll,
    DeleteBranch {
        name: String,
        force: bool,
    },
    Merge(String),
    Rebase(String),
    RemoveWorktree {
        path: String,
        force: bool,
    },
    PruneWorktrees,
    DropStash(String),
    PopStash(String),
    CheckoutCommit(String),
    TakeOther(Box<(VaultConfig, Conflict)>),
    Revert(String),
    GitInit,
    Unpair {
        id: String,
        name: String,
    },
    CleanDelete(Vec<crate::clean::Entry>),
    /// Storage view, scheduled jobs and mirrors (extras.rs).
    Extra(ExtraConfirm),
    GitX(super::gitx::Act),
    /// A registered tool's own confirmation.
    Tool(Box<dyn FnOnce(&mut App)>),
}

pub enum Modal {
    Input {
        title: String,
        editor: Editor,
        action: InputAction,
        hint: String,
    },
    Confirm {
        title: String,
        message: String,
        action: ConfirmAction,
        danger: bool,
    },
    Commit {
        editor: Editor,
        amend: bool,
    },
    Output {
        title: String,
        lines: Vec<Line<'static>>,
        scroll: usize,
    },
    /// This device shows a pairing code and waits for the other device.
    Pairing {
        code: String,
        known: Vec<String>,
    },
    /// Choose from a list (devices, log sources, shares).
    Pick {
        title: String,
        items: Vec<PickItem>,
        selected: usize,
        action: PickAction,
    },
}

pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub value: String,
    /// Switches (shares): current state.
    pub on: Option<bool>,
}

impl PickItem {
    fn new(label: impl Into<String>, detail: impl Into<String>, value: impl Into<String>) -> Self {
        PickItem {
            label: label.into(),
            detail: detail.into(),
            value: value.into(),
            on: None,
        }
    }
}

pub enum PickAction {
    /// Device for a build/test/debug run ("" = default, "all").
    Run(ProcKind),
    /// Device whose logs to read ("" = this device).
    LogDevice,
    LogSource {
        slug: Option<String>,
        device: String,
    },
    /// Shares of this device for one paired device.
    Shares { peer_id: String },
    /// A folder of another device (`path` relative to its home directory).
    Browse {
        slug: String,
        device: String,
        path: String,
    },
    /// Storage device, project actions, dev server (extras.rs).
    Extra(ExtraPick),
    /// A registered tool's own choice (gets the item's value).
    Tool(WithText),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Error,
}

pub struct Toast {
    pub text: String,
    pub level: Level,
    pub until: Instant,
}

/// Work that needs the real terminal (TUI is suspended meanwhile).
pub enum Effect {
    Shell(PathBuf),
    Command {
        dir: PathBuf,
        args: Vec<String>,
        refresh: bool,
    },
    MergeConflict(Box<(VaultConfig, Conflict)>),
}

/// Repositories, load and load history of a device.
pub type RemoteListing = (
    Vec<RepoInfo>,
    Option<crate::sysinfo::Stats>,
    Vec<crate::health::Sample>,
);

pub enum JobResult {
    Done {
        msg: String,
        refresh: bool,
    },
    Failed(String),
    Discovered(Vec<Discovered>),
    RemoteRepos {
        url: String,
        result: Result<RemoteListing, String>,
    },
    Paired(Result<String, String>),
    Ports(Vec<PortRow>, Vec<String>),
    CleanScan(Vec<crate::clean::Entry>),
    CleanDone {
        freed: u64,
        errors: Vec<String>,
    },
    LogSources {
        slug: Option<String>,
        device: String,
        result: Result<Vec<(String, String)>, String>,
    },
    /// A folder of another device for the file browser.
    Listing {
        slug: String,
        device: String,
        result: Result<crate::browse::Listing, String>,
    },
    /// Storage view (extras.rs).
    Extra(ExtraJob),
    /// Background results of the git overlays.
    GitX(super::gitx::Loaded),
    /// A registered tool's background result.
    Tool(Box<dyn FnOnce(&mut App) + Send>),
    /// Git lists read in the background (`App::lazy_git`).
    GitLists(Box<GitLists>),
}

/// Git lists read by a background worker; `None`: not asked for. Results of
/// an older request never replace those of a newer one (`gen`).
#[derive(Default)]
pub struct GitLists {
    generation: u64,
    repo: PathBuf,
    status: Option<Result<Status, String>>,
    log: Option<Result<Vec<LogLine>, String>>,
    branches: Option<Result<Vec<Branch>, String>>,
    worktrees: Option<Result<Vec<Worktree>, String>>,
    stashes: Option<Result<Vec<Stash>, String>>,
}

fn err_text<T>(r: Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

impl GitLists {
    /// Reads the lists of `tabs` (git panels) in `repo`.
    fn load(generation: u64, repo: PathBuf, tabs: &[Tab], log_all: bool, filter: &str) -> Self {
        let mut out = GitLists {
            generation,
            ..Default::default()
        };
        for t in tabs {
            match t {
                Tab::Status => out.status = Some(err_text(git::status(&repo))),
                Tab::Log => out.log = Some(err_text(super::gitx::load_log(&repo, log_all, filter))),
                Tab::Branches => out.branches = Some(err_text(git::branches(&repo))),
                Tab::Worktrees => out.worktrees = Some(err_text(git::worktrees(&repo))),
                Tab::Stash => out.stashes = Some(err_text(git::stashes(&repo))),
                _ => {}
            }
        }
        out.repo = repo;
        out
    }
}

pub struct Hint {
    pub key: &'static str,
    pub label: &'static str,
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

pub(super) const fn hint(key: &'static str, label: &'static str, code: KeyCode) -> Hint {
    Hint {
        key,
        label,
        code,
        mods: KeyModifiers::NONE,
    }
}

/// Reason, devices and the word diff of a vault conflict (Sync tab, Dotfiles tool).
pub(super) fn conflict_lines(v: &VaultConfig, c: &Conflict) -> Vec<Line<'static>> {
    let current = v.path.join(&c.path);
    let current = if current.exists() {
        current
    } else {
        c.record_dir.join("current")
    };
    let other = c.record_dir.join("other");
    let (date, time) = util::local_datetime(c.created);
    let mut lines = vec![
        Line::from(vec![
            Span::styled("reason   ", theme::subtle()),
            Span::styled(c.reason.clone(), theme::bold(theme::PEACH)),
        ]),
        Line::from(vec![
            Span::styled("when     ", theme::subtle()),
            Span::styled(format!("{date} {time}"), theme::text()),
        ]),
        Line::from(vec![
            Span::styled("current  ", theme::subtle()),
            Span::styled(format!("─ {}", c.current_device), theme::bold(theme::RED)),
            Span::styled("  (in the vault now)", theme::subtle()),
        ]),
        Line::from(vec![
            Span::styled("other    ", theme::subtle()),
            Span::styled(format!("+ {}", c.other_device), theme::bold(theme::GREEN)),
        ]),
        Line::raw(""),
    ];
    let text = |p: &Path| {
        std::fs::read(p)
            .map(|b| !b.contains(&0) && std::str::from_utf8(&b).is_ok())
            .unwrap_or(false)
    };
    if text(&current) && text(&other) {
        let out = std::process::Command::new("git")
            .args([
                "diff",
                "--no-index",
                "--no-color",
                "--no-ext-diff",
                "--word-diff=plain",
            ])
            .arg("--")
            .arg(&current)
            .arg(&other)
            .output();
        match out {
            Ok(o) => {
                let body = String::from_utf8_lossy(&o.stdout);
                let body: Vec<&str> = body.lines().skip_while(|l| !l.starts_with("@@")).collect();
                lines.extend(highlight::word_diff(&body.join("\n")));
            }
            Err(e) => lines.push(Line::styled(e.to_string(), theme::bold(theme::RED))),
        }
    } else {
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        lines.push(Line::styled(
            format!(
                "Binary file – current {} bytes, other {} bytes",
                size(&current),
                size(&other)
            ),
            theme::text(),
        ));
        lines.push(Line::styled(
            "Choose a version or keep both.",
            theme::subtle(),
        ));
    }
    lines
}

/// A hint for a key with ctrl (`^f`).
pub(super) const fn ctrl_hint(key: &'static str, label: &'static str, c: char) -> Hint {
    Hint {
        key,
        label,
        code: KeyCode::Char(c),
        mods: KeyModifiers::CONTROL,
    }
}

pub struct App {
    pub cwd: PathBuf,
    pub repo: Option<PathBuf>,
    pub repo_name: String,
    pub cfg: Config,
    pub tab: Tab,
    pub focus: Focus,

    pub status: Status,
    pub status_rows: Vec<StatusRow>,
    pub status_pane: Pane,
    pub log: Vec<LogLine>,
    pub log_all: bool,
    pub log_pane: Pane,
    pub branches: Vec<Branch>,
    pub branch_pane: Pane,
    pub worktrees: Vec<Worktree>,
    pub wt_pane: Pane,
    pub stashes: Vec<Stash>,
    pub stash_pane: Pane,
    pub detail: Detail,
    detail_due: Option<Instant>,

    pub server: Option<ServerHandle>,
    /// This machine's server port answers although the TUI does not run it
    /// (usually the sync service with `--serve`).
    pub server_external: bool,
    pub server_log: Arc<Mutex<VecDeque<String>>>,
    server_log_len: usize,
    pub servers: Vec<ServerEntry>,
    discovered: Vec<Discovered>,
    pub server_pane: Pane,
    pub remote_repos: Vec<RepoInfo>,
    /// Load, memory and disk of the selected device.
    pub remote_stats: Option<crate::sysinfo::Stats>,
    /// Load of the last hour of the selected device.
    pub remote_history: Vec<crate::health::Sample>,
    pub remote_repos_url: Option<String>,
    pub remote_error: Option<String>,
    pub repo_pane: Pane,
    pub show_token: bool,

    pub vaults: Vec<(VaultConfig, SyncState)>,
    pub conflicts: Vec<(VaultConfig, Conflict)>,
    pub conflict_pane: Pane,
    last_sync_refresh: Instant,

    /// Docker tool (docker.rs).
    pub docker: docker::DockerState,
    pub ports: Vec<PortRow>,
    pub port_errors: Vec<String>,
    /// Show every listening port, not only development servers.
    pub ports_all: bool,
    pub port_pane: Pane,
    /// Forwardings of remote ports, keyed by (device slug, remote port).
    pub forwards: std::collections::HashMap<(String, u16), crate::tunnel::Forwarding>,
    last_dev_refresh: Option<Instant>,
    dev_loading: Vec<Tab>,

    /// Builds, tests, debug sessions and logs started in the Run tab.
    pub procs: Vec<Proc>,
    pub proc_pane: Pane,
    /// (proc index, lines, finished) shown in the detail pane.
    proc_shown: (usize, usize, bool),
    pub clean_entries: Vec<crate::clean::Entry>,
    pub clean_pane: Pane,
    pub clean_marked: std::collections::HashSet<String>,
    /// Only build output of projects untouched for this many days.
    pub clean_min_age: u64,
    pub clean_caches: bool,
    pub clean_roots: Vec<PathBuf>,
    pub clean_scanned: bool,
    /// Monitor, Security and Repos tabs (src/tui/monitor.rs, security.rs, repos.rs).
    pub monitor: super::monitor::MonitorState,
    pub security: super::security::SecurityState,
    pub repo_list: super::repos::RepoListState,
    /// Clean tab: what fills the disk (`s`).
    pub storage: storage::StorageView,
    /// Sync tab: scheduled jobs and mirrors (`v`).
    pub scheduled: schedules::JobsView,
    /// Tools with their own views: Dotfiles, T3 Code, Backups, Build cache,
    /// Updates, Commands; `form` is the command form over any of them.
    pub dotfiles: dotfiles::DotState,
    pub t3: t3::T3State,
    /// T3 chat: T3 Code's threads and a conversation (t3chat.rs).
    pub t3chat: t3chat::ChatState,
    pub backups: backups::BackupsState,
    pub skills: skillsview::SkillsState,
    pub plugins: plugins::PluginsState,
    pub panels: panels::PanelsState,
    pub commands: commands::CommandsState,
    pub form: Option<Box<form::Form>>,
    /// The Git tool beyond its panels, and the start screen.
    pub git: gitview::GitState,
    pub start: start::StartState,
    /// The next load shows the spinner (user asked for it).
    dev_forced: bool,

    pub modal: Option<Modal>,
    /// Command palette (`:` / ctrl+p), see palette.rs.
    pub palette: Option<super::palette::Palette>,
    /// Tool launcher (`/`), see launcher.rs.
    pub launcher: Option<super::launcher::Launcher>,
    /// Theme and style picker, see picker.rs.
    pub picker: Option<super::picker::Picker>,
    /// Pinned tools (`[tui] toolbar`), by id.
    pub toolbar: Vec<&'static str>,
    /// The last opened tool that is not pinned: shown at the end of the toolbar.
    pub transient: Option<&'static str>,
    /// Tool ids, most recently used first (launcher order).
    pub recent: Vec<&'static str>,
    /// Pane for tools without a list.
    scratch_pane: Pane,
    /// Where `[tui]` changes are saved (tests: a temporary file); None: the config file.
    pub tui_config_path: Option<PathBuf>,
    /// Notification center (`N`), see notes.rs.
    pub notes: super::notes::Notes,
    /// Mappings in effect (built-in, `[tui.keys]`, init.lua), see keymap.rs.
    pub keys: std::rc::Rc<super::keymap::Keymaps>,
    /// Keys of a pending sequence, since when, and whether which-key shows.
    pub seq: Vec<super::keymap::Key>,
    pub seq_since: Instant,
    pub whichkey_shown: bool,
    /// `timeoutlen`: an ambiguous sequence runs its shorter mapping after this.
    pub timeoutlen: Duration,
    /// The which-key popup shows after this.
    pub whichkey_delay: Duration,
    /// init.lua (lua.rs): the Lua state, its directory (None: `--clean`),
    /// the options, mappings and tools it set, the custom tool's view.
    pub lua: Option<lua::Runtime>,
    pub lua_dir: Option<PathBuf>,
    pub lua_opts: std::collections::BTreeMap<String, lua::OptVal>,
    pub lua_maps: Vec<lua::MapOp>,
    pub lua_tools: Vec<lua::LuaTool>,
    pub lua_view: lua::LuaView,
    lua_depth: usize,
    /// Git overlays (hunk staging, rebase, conflicts, …) and log search.
    pub gx: super::gitx::State,
    pub help: bool,
    pub toast: Option<Toast>,
    pub jobs: Vec<String>,
    tx: Sender<(String, JobResult)>,
    rx: Receiver<(String, JobResult)>,
    pub spinner: usize,

    pub hits: Vec<(Rect, Hit)>,
    pub list_areas: Vec<(ListId, Rect)>,
    pub editor_area: Rect,
    last_click: Option<(Instant, u16, u16)>,
    last_refresh: Instant,
    commit_draft: String,
    pub pending: Option<Effect>,
    pub quit: bool,
    /// Read git lists in the background instead of on the UI thread (the
    /// interactive TUI; tests read them synchronously).
    pub lazy_git: bool,
    /// Generation of the last git list request, the generation each list
    /// (status, log, branches, worktrees, stash) was last read at, and the
    /// requests still running.
    git_gen: u64,
    git_applied: [u64; 5],
    git_running: usize,
    /// Window layout: options, per-tool sizes, zen (layout.rs).
    pub layout: super::layout::State,
    pub sidebar: sidebar::Nav,
    /// The divider of the last frame and what the mouse drags.
    pub divider: Option<super::layout::Divider>,
    pub drag: Option<Drag>,
}

impl App {
    /// Reads every git list before it returns (tests).
    #[cfg(test)]
    pub fn new(cwd: PathBuf) -> Self {
        Self::with_git(cwd, false)
    }

    /// The interactive TUI: only the status (for the title bar) is read before
    /// the first frame, the other git lists arrive from a background worker.
    pub fn new_lazy(cwd: PathBuf) -> Self {
        Self::with_git(cwd, true)
    }

    fn with_git(cwd: PathBuf, lazy_git: bool) -> Self {
        let (tx, rx) = channel();
        let repo = git::repo_root(&cwd).ok();
        let repo_name = repo
            .as_ref()
            .and_then(|r| r.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| {
                cwd.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let mut app = Self {
            cwd,
            tab: if repo.is_some() {
                Tab::Status
            } else {
                Tab::Server
            },
            repo,
            repo_name,
            cfg: Config::load().unwrap_or_default(),
            focus: Focus::List,
            status: Status::default(),
            status_rows: Vec::new(),
            status_pane: Pane::default(),
            log: Vec::new(),
            log_all: false,
            log_pane: Pane::default(),
            branches: Vec::new(),
            branch_pane: Pane::default(),
            worktrees: Vec::new(),
            wt_pane: Pane::default(),
            stashes: Vec::new(),
            stash_pane: Pane::default(),
            detail: Detail::default(),
            detail_due: None,
            server: None,
            server_external: false,
            server_log: Arc::new(Mutex::new(VecDeque::new())),
            server_log_len: 0,
            servers: Vec::new(),
            discovered: Vec::new(),
            server_pane: Pane::default(),
            remote_repos: Vec::new(),
            remote_stats: None,
            remote_history: Vec::new(),
            remote_repos_url: None,
            remote_error: None,
            repo_pane: Pane::default(),
            show_token: false,
            vaults: Vec::new(),
            conflicts: Vec::new(),
            conflict_pane: Pane::default(),
            last_sync_refresh: Instant::now(),
            docker: Default::default(),
            ports: Vec::new(),
            port_errors: Vec::new(),
            ports_all: false,
            port_pane: Pane::default(),
            forwards: std::collections::HashMap::new(),
            last_dev_refresh: None,
            dev_loading: Vec::new(),
            procs: Vec::new(),
            proc_pane: Pane::default(),
            proc_shown: (usize::MAX, 0, false),
            clean_entries: Vec::new(),
            clean_pane: Pane::default(),
            clean_marked: std::collections::HashSet::new(),
            clean_min_age: 0,
            clean_caches: false,
            clean_roots: Vec::new(),
            clean_scanned: false,
            monitor: Default::default(),
            security: Default::default(),
            repo_list: Default::default(),
            storage: Default::default(),
            scheduled: Default::default(),
            dotfiles: Default::default(),
            t3: Default::default(),
            t3chat: Default::default(),
            backups: Default::default(),
            skills: Default::default(),
            plugins: Default::default(),
            panels: Default::default(),
            commands: Default::default(),
            form: None,
            git: Default::default(),
            start: Default::default(),
            dev_forced: false,
            modal: None,
            palette: None,
            launcher: None,
            picker: None,
            toolbar: super::tools::DEFAULT_TOOLBAR.to_vec(),
            transient: None,
            recent: Vec::new(),
            scratch_pane: Pane::default(),
            tui_config_path: None,
            notes: Default::default(),
            keys: Default::default(),
            seq: Vec::new(),
            seq_since: Instant::now(),
            whichkey_shown: false,
            timeoutlen: Duration::from_millis(1000),
            whichkey_delay: Duration::from_millis(300),
            lua: None,
            lua_dir: None,
            lua_opts: Default::default(),
            lua_maps: Vec::new(),
            lua_tools: Vec::new(),
            lua_view: Default::default(),
            lua_depth: 0,
            gx: Default::default(),
            help: false,
            toast: None,
            jobs: Vec::new(),
            tx,
            rx,
            spinner: 0,
            hits: Vec::new(),
            list_areas: Vec::new(),
            editor_area: Rect::default(),
            last_click: None,
            last_refresh: Instant::now(),
            commit_draft: String::new(),
            pending: None,
            quit: false,
            lazy_git,
            git_gen: 0,
            git_applied: [0; 5],
            git_running: 0,
            layout: Default::default(),
            sidebar: Default::default(),
            divider: None,
            drag: None,
        };
        app.apply_tui_config();
        app.refresh_all();
        app.probe_local_server();
        app.rebuild_servers();
        app.scan_network();
        app.attach_dev_sessions();
        app
    }

    // ------------------------------------------------------------ refresh

    pub fn refresh_all(&mut self) {
        self.refresh_sync(false);
        self.refresh_status();
        if self.repo.is_some() && self.lazy_git {
            self.spawn_git_lists(&[Tab::Log, Tab::Branches, Tab::Worktrees, Tab::Stash]);
        } else if self.repo.is_some() {
            self.refresh_tab_data(Tab::Log);
            self.refresh_tab_data(Tab::Branches);
            self.refresh_tab_data(Tab::Worktrees);
            self.refresh_tab_data(Tab::Stash);
        }
        self.reload_detail(true);
    }

    fn refresh_status(&mut self) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.git_gen += 1;
        self.git_applied[0] = self.git_gen;
        let res = git::status(&repo);
        self.apply_status(res.map_err(|e| e.to_string()));
    }

    /// Shows a newly read status, keeping the selected file.
    fn apply_status(&mut self, res: Result<Status, String>) {
        match res {
            Ok(st) => {
                // Keep the selection on the same file if possible.
                let prev = self.selected_file().map(|f| (f.path.clone(), f.section));
                self.status = st;
                self.rebuild_status_rows();
                if let Some((path, section)) = prev
                    && let Some(i) = self.status_rows.iter().position(|r| matches!(r, StatusRow::File(i) if self.status.files[*i].path == path && self.status.files[*i].section == section)) {
                        self.status_pane.select(i);
                    }
                self.fix_status_selection(1);
            }
            Err(e) => self.toast(Level::Error, e),
        }
        self.last_refresh = Instant::now();
    }

    /// Reads the lists of `tabs` in the background ([`GitLists`]).
    fn spawn_git_lists(&mut self, tabs: &[Tab]) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.git_gen += 1;
        self.git_running += 1;
        let (generation, tabs, all, filter) = (
            self.git_gen,
            tabs.to_vec(),
            self.log_all,
            self.gx.log_filter.clone(),
        );
        self.spawn_quiet("git lists", move || {
            JobResult::GitLists(Box::new(GitLists::load(
                generation, repo, &tabs, all, &filter,
            )))
        });
    }

    /// Applies lists from the worker unless newer ones are shown already.
    fn apply_git_lists(&mut self, l: GitLists) {
        self.git_running = self.git_running.saturating_sub(1);
        if self.repo.as_ref() != Some(&l.repo) {
            return;
        }
        let fresh = |applied: &mut u64| {
            let ok = l.generation >= *applied;
            if ok {
                *applied = l.generation;
            }
            ok
        };
        let mut errors = Vec::new();
        let mut shown = false;
        if let Some(r) = l.status
            && fresh(&mut self.git_applied[0])
        {
            let before = (
                files_signature(&self.status),
                self.status.branch.clone(),
                self.status.ahead,
                self.status.behind,
            );
            self.apply_status(r);
            shown |= before
                != (
                    files_signature(&self.status),
                    self.status.branch.clone(),
                    self.status.ahead,
                    self.status.behind,
                );
            if self.tab == Tab::Status {
                self.reload_detail(true);
            }
        }
        macro_rules! list {
            ($field:expr, $i:expr, $target:ident, $pane:ident, $tab:expr) => {
                if let Some(r) = $field
                    && fresh(&mut self.git_applied[$i])
                {
                    match r {
                        Ok(v) => {
                            self.$target = v;
                            self.$pane.set_len(self.$target.len());
                            shown |= self.tab == $tab;
                        }
                        Err(e) => errors.push(e),
                    }
                }
            };
        }
        list!(l.log, 1, log, log_pane, Tab::Log);
        list!(l.branches, 2, branches, branch_pane, Tab::Branches);
        list!(l.worktrees, 3, worktrees, wt_pane, Tab::Worktrees);
        list!(l.stashes, 4, stashes, stash_pane, Tab::Stash);
        if shown
            && matches!(
                self.tab,
                Tab::Log | Tab::Branches | Tab::Worktrees | Tab::Stash
            )
        {
            self.reload_detail(false);
        }
        if let Some(e) = errors.into_iter().next() {
            self.toast(Level::Error, e);
        }
    }

    /// Re-reads vaults and open conflicts. Returns true if something changed.
    pub fn refresh_sync(&mut self, announce: bool) -> bool {
        self.last_sync_refresh = Instant::now();
        let vaults = Config::load().map(|c| c.vaults).unwrap_or_default();
        let mut conflicts = Vec::new();
        let mut states = Vec::new();
        for v in vaults {
            conflicts.extend(conflicts::list(&v.path).into_iter().map(|c| (v.clone(), c)));
            states.push((v.clone(), vsync::load_state(&v.path)));
        }
        let ids =
            |l: &[(VaultConfig, Conflict)]| l.iter().map(|(_, c)| c.id.clone()).collect::<Vec<_>>();
        let new: Vec<String> = conflicts
            .iter()
            .filter(|(_, c)| !self.conflicts.iter().any(|(_, o)| o.id == c.id))
            .map(|(_, c)| c.path.clone())
            .collect();
        let changed = ids(&conflicts) != ids(&self.conflicts)
            || states
                .iter()
                .map(|(_, s)| (s.last_sync, s.last_error.clone()))
                .ne(self
                    .vaults
                    .iter()
                    .map(|(_, s)| (s.last_sync, s.last_error.clone())));
        if announce && !new.is_empty() {
            let key = self
                .action_keys("tool.open:sync")
                .unwrap_or_else(|| "/ Sync".into());
            self.toast(
                Level::Error,
                format!("Sync conflict: {} – {key} opens Sync", new.join(", ")),
            );
        }
        let prev = self
            .conflicts
            .get(self.conflict_pane.selected())
            .map(|(_, c)| c.id.clone());
        self.conflicts = conflicts;
        self.vaults = states;
        self.conflict_pane.set_len(self.conflicts.len());
        if let Some(i) = prev.and_then(|id| self.conflicts.iter().position(|(_, c)| c.id == id)) {
            self.conflict_pane.select(i);
        }
        if changed && self.tab == Tab::Sync {
            self.reload_detail(false);
        }
        changed
    }

    fn selected_conflict(&self) -> Option<(VaultConfig, Conflict)> {
        self.conflicts.get(self.conflict_pane.selected()).cloned()
    }

    fn load_conflict_detail(&mut self, force: bool) {
        let Some((v, c)) = self.selected_conflict() else {
            self.detail = Detail {
                title: "Conflict".into(),
                height: self.detail.height,
                ..Detail::default()
            };
            return;
        };
        if self.detail.key == c.id && !force {
            return;
        }
        let lines = conflict_lines(&v, &c);
        let scroll = if self.detail.key == c.id {
            self.detail.scroll
        } else {
            0
        };
        self.detail = Detail {
            key: c.id.clone(),
            title: format!("{} · {}", c.path, v.name),
            lines,
            scroll,
            height: self.detail.height,
            wrap: true,
            rows: 0,
            stats: None,
        };
    }

    fn resolve_selected(&mut self, choice: Choice) {
        let Some((v, c)) = self.selected_conflict() else {
            return;
        };
        if choice == Choice::Other {
            let msg = format!(
                "Replace {} with the version from {}?\n(The current version stays in the history.)",
                c.path, c.other_device
            );
            self.confirm(
                "Take other version",
                &msg,
                ConfirmAction::TakeOther(Box::new((v, c))),
                false,
            );
            return;
        }
        self.spawn_resolve(v, c, choice, None);
    }

    pub fn spawn_resolve(
        &mut self,
        v: VaultConfig,
        c: Conflict,
        choice: Choice,
        merged: Option<Vec<u8>>,
    ) {
        let device = self.cfg.device_name();
        self.spawn("resolve", move || {
            match conflicts::apply(&v, &c, choice, merged, &device) {
                Ok(msg) => JobResult::Done {
                    msg: format!("{}: {msg}", c.path),
                    refresh: true,
                },
                Err(e) => JobResult::Failed(e.to_string()),
            }
        });
    }

    fn sync_now(&mut self) {
        let Ok(cfg) = Config::load() else { return };
        if cfg.vaults.is_empty() {
            return self.toast(
                Level::Info,
                "No vaults yet – add one with: devcmd vault add <path>",
            );
        }
        let device = cfg.device_name();
        self.spawn("sync", move || {
            let mut msgs = Vec::new();
            for v in &cfg.vaults {
                match vsync::sync_once(v, &device, Duration::from_secs(30)) {
                    Ok(o) => msgs.push(format!(
                        "{}: {}",
                        v.name,
                        o.summary().unwrap_or_else(|| "up to date".into())
                    )),
                    Err(e) => return JobResult::Failed(format!("{}: {e}", v.name)),
                }
            }
            JobResult::Done {
                msg: msgs.join(" · "),
                refresh: true,
            }
        });
    }

    fn sync_key(&mut self, key: KeyEvent) {
        if self.scheduled.on {
            return self.jobs_key(key);
        }
        match key.code {
            KeyCode::Char('v') => self.toggle_jobs(),
            KeyCode::Char('c') => self.resolve_selected(Choice::Current),
            KeyCode::Char('o') => self.resolve_selected(Choice::Other),
            KeyCode::Char('b') => self.resolve_selected(Choice::Both),
            KeyCode::Char('e') | KeyCode::Enter => {
                if let Some(vc) = self.selected_conflict() {
                    let p = vc.0.path.join(&vc.1.path);
                    let text = std::fs::read(&p).map(|b| !b.contains(&0)).unwrap_or(true);
                    if !text {
                        return self.toast(Level::Info, "Binary file – choose c, o or b");
                    }
                    self.pending = Some(Effect::MergeConflict(Box::new(vc)));
                }
            }
            KeyCode::Char('s') => self.sync_now(),
            _ => {}
        }
    }

    fn rebuild_status_rows(&mut self) {
        let mut rows = Vec::new();
        let mut last = None;
        for (i, f) in self.status.files.iter().enumerate() {
            if last != Some(f.section) {
                if last.is_some() {
                    rows.push(StatusRow::Spacer);
                }
                let count = self
                    .status
                    .files
                    .iter()
                    .filter(|x| x.section == f.section)
                    .count();
                rows.push(StatusRow::Header(f.section, count));
                last = Some(f.section);
            }
            rows.push(StatusRow::File(i));
        }
        self.status_rows = rows;
        self.status_pane.set_len(self.status_rows.len());
    }

    /// Moves the status selection off section headers.
    fn fix_status_selection(&mut self, dir: isize) {
        let len = self.status_rows.len();
        if len == 0 {
            return;
        }
        let mut i = self.status_pane.selected() as isize;
        while (0..len as isize).contains(&i)
            && !matches!(self.status_rows[i as usize], StatusRow::File(_))
        {
            i += dir;
        }
        if !(0..len as isize).contains(&i) {
            // Nothing in that direction: search the other way.
            i = self.status_pane.selected() as isize;
            while (0..len as isize).contains(&i)
                && !matches!(self.status_rows[i as usize], StatusRow::File(_))
            {
                i -= dir;
            }
        }
        self.status_pane
            .select(i.clamp(0, len as isize - 1) as usize);
    }

    fn refresh_tab_data(&mut self, tab: Tab) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        if self.lazy_git && matches!(tab, Tab::Log | Tab::Branches | Tab::Worktrees | Tab::Stash) {
            return self.spawn_git_lists(&[tab]);
        }
        // Read here: newer than whatever a worker still brings.
        if let Some(i) = [
            Tab::Status,
            Tab::Log,
            Tab::Branches,
            Tab::Worktrees,
            Tab::Stash,
        ]
        .iter()
        .position(|t| *t == tab)
        {
            self.git_gen += 1;
            self.git_applied[i] = self.git_gen;
        }
        let res: Result<()> = (|| {
            match tab {
                Tab::Status => self.refresh_status(),
                Tab::Log => {
                    self.log = super::gitx::load_log(&repo, self.log_all, &self.gx.log_filter)?;
                    self.log_pane.set_len(self.log.len());
                }
                Tab::Branches => {
                    self.branches = git::branches(&repo)?;
                    self.branch_pane.set_len(self.branches.len());
                }
                Tab::Worktrees => {
                    self.worktrees = git::worktrees(&repo)?;
                    self.wt_pane.set_len(self.worktrees.len());
                }
                Tab::Stash => {
                    self.stashes = git::stashes(&repo)?;
                    self.stash_pane.set_len(self.stashes.len());
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(e) = res {
            self.toast(Level::Error, e.to_string());
        }
    }

    /// Re-reads everything that a git operation may have changed.
    pub fn after_change(&mut self) {
        self.refresh_all();
        super::gitx::refresh(self);
    }

    pub fn selected_file(&self) -> Option<&FileChange> {
        match self.status_rows.get(self.status_pane.selected())? {
            StatusRow::File(i) => self.status.files.get(*i),
            _ => None,
        }
    }

    fn selected_commit(&self) -> Option<String> {
        self.log
            .get(self.log_pane.selected())?
            .commit
            .as_ref()
            .map(|c| c.hash.clone())
    }

    fn selected_branch(&self) -> Option<&Branch> {
        self.branches.get(self.branch_pane.selected())
    }

    fn selected_worktree(&self) -> Option<&Worktree> {
        self.worktrees.get(self.wt_pane.selected())
    }

    fn selected_stash(&self) -> Option<&Stash> {
        self.stashes.get(self.stash_pane.selected())
    }

    fn schedule_detail(&mut self) {
        self.detail_due = Some(Instant::now() + Duration::from_millis(60));
    }

    /// Loads the right-hand pane for the current selection.
    pub fn reload_detail(&mut self, force: bool) {
        self.detail_due = None;
        (super::tools::view(self.tab).detail)(self, force)
    }

    /// `reload_detail` of the built-in tabs.
    pub(super) fn builtin_detail(&mut self, force: bool) {
        if self.tab == Tab::Sync && self.scheduled.on {
            return self.load_jobs_detail();
        }
        if self.tab == Tab::Clean && self.storage.on {
            return self.load_storage_detail();
        }
        if self.tab == Tab::Sync {
            return self.load_conflict_detail(force);
        }
        if self.tab == Tab::Ports {
            return self.load_port_detail();
        }
        if self.tab == Tab::Run {
            return self.load_proc_detail(force);
        }
        if self.tab == Tab::Clean {
            return self.load_clean_detail();
        }
        if matches!(self.tab, Tab::Monitor | Tab::Security | Tab::Repos) {
            return self.load_extra_detail();
        }
        let Some(repo) = self.repo.clone() else {
            self.detail = Detail::default();
            return;
        };
        let (key, title, content): (String, String, Result<String>) = match self.tab {
            Tab::Status => match self.selected_file().cloned() {
                Some(f) => (
                    format!("{}{:?}", f.path, f.section),
                    format!("{} · {}", f.path, f.section.title()),
                    git::file_diff(&repo, &f),
                ),
                None => ("".into(), "Diff".into(), Ok(String::new())),
            },
            Tab::Log => match self.selected_commit() {
                Some(h) => (
                    h.clone(),
                    format!("Commit {}", &h[..h.len().min(10)]),
                    Ok(String::new()),
                ),
                None => ("".into(), "Commit".into(), Ok(String::new())),
            },
            Tab::Branches => match self.selected_branch() {
                Some(b) => {
                    let name = b.name.clone();
                    (
                        name.clone(),
                        format!("History of {name}"),
                        git::run(
                            &repo,
                            &[
                                "log",
                                "--no-color",
                                "--graph",
                                "-n",
                                "200",
                                "--format=%h %s  (%ar, %an)",
                                &name,
                                "--",
                            ],
                        ),
                    )
                }
                None => ("".into(), "History".into(), Ok(String::new())),
            },
            Tab::Worktrees => match self.selected_worktree() {
                Some(w) if !w.bare && !w.prunable => (
                    w.path.clone(),
                    format!(
                        "Worktree · {}",
                        w.branch.clone().unwrap_or_else(|| w.head.clone())
                    ),
                    Ok(String::new()),
                ),
                Some(w) => (
                    w.path.clone(),
                    "Worktree".into(),
                    Ok(if w.prunable {
                        "missing on disk – press p to prune".into()
                    } else {
                        "bare repository".into()
                    }),
                ),
                None => ("".into(), "Worktree".into(), Ok(String::new())),
            },
            Tab::Stash => match self.selected_stash() {
                Some(s) => {
                    let r = s.reference.clone();
                    let content = git::run(
                        &repo,
                        &[
                            "stash",
                            "show",
                            "--no-color",
                            "-p",
                            "--include-untracked",
                            &r,
                        ],
                    )
                    .or_else(|_| git::run(&repo, &["stash", "show", "--no-color", "-p", &r]));
                    (r.clone(), format!("Stash {r}"), content)
                }
                None => ("".into(), "Stash".into(), Ok(String::new())),
            },
            _ => return,
        };
        let same = key == self.detail.key;
        if same && !force {
            return;
        }
        let scroll = if same { self.detail.scroll } else { 0 };
        let (lines, stats) = match content {
            Ok(text) => match self.tab {
                Tab::Log => match commit_view(&repo, &key) {
                    Ok((l, st)) => (l, Some(st)),
                    Err(e) => (
                        vec![Line::styled(
                            e.to_string(),
                            super::theme::bold(super::theme::RED),
                        )],
                        None,
                    ),
                },
                Tab::Status | Tab::Stash => {
                    let (l, st) = highlight::diff_view(&text, self.tab == Tab::Stash);
                    (l, Some(st))
                }
                Tab::Worktrees if text.is_empty() => match worktree_view(Path::new(&key)) {
                    Ok(l) => (l, None),
                    Err(e) => (
                        vec![Line::styled(
                            e.to_string(),
                            super::theme::bold(super::theme::RED),
                        )],
                        None,
                    ),
                },
                _ => (highlight::diff(&text), None),
            },
            Err(e) => (
                vec![Line::styled(
                    e.to_string(),
                    super::theme::bold(super::theme::RED),
                )],
                None,
            ),
        };
        let stats = stats.filter(|s| s.added + s.removed > 0);
        self.detail = Detail {
            key,
            title,
            lines,
            scroll,
            height: self.detail.height,
            wrap: false,
            rows: 0,
            stats,
        };
        self.detail.scroll_by(0);
    }

    // ------------------------------------------------------------ server

    pub fn server_running(&self) -> bool {
        self.server.is_some() || self.server_external
    }

    /// Checks whether something (the sync service) already serves on our port.
    /// Returns true if the state changed.
    pub fn probe_local_server(&mut self) -> bool {
        let before = self.server_external;
        self.server_external = self.server.is_none() && {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], self.cfg.server.port));
            std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
        };
        before != self.server_external
    }

    /// Every installation serves: if the background service does not run,
    /// the TUI serves while it is open.
    pub fn ensure_server(&mut self) {
        if self.server.is_some() || self.probe_local_server() || self.server_external {
            return;
        }
        let token = match self
            .cfg
            .ensure_device_id()
            .and_then(|_| self.cfg.ensure_token())
        {
            Ok(t) => t,
            Err(e) => return self.toast(Level::Error, e.to_string()),
        };
        let opts = ServerOptions {
            root: self.cfg.repo_root(),
            bind: std::net::Ipv4Addr::UNSPECIFIED.into(),
            port: self.cfg.server.port,
            token: Some(token),
            read_only: false,
            name: self.cfg.device_name(),
            announce: true,
            log_fetches: true,
            peers: true,
            device_id: self.cfg.device.id.clone(),
            tls: true,
        };
        match server::start(opts, Logger::Buffer(self.server_log.clone())) {
            Ok(h) => {
                let url = h.urls().into_iter().next().unwrap_or_default();
                Logger::Buffer(self.server_log.clone()).log(format!(
                    "serving on {url} while the TUI is open (background service not running)"
                ));
                self.server = Some(h);
            }
            Err(e) => self.toast(Level::Error, format!("server: {e:#}")),
        }
        self.rebuild_servers();
    }

    fn reload_config(&mut self) {
        if let Ok(c) = crate::config::Config::load() {
            self.cfg = c;
        }
    }

    fn rebuild_servers(&mut self) {
        let prev = self
            .servers
            .get(self.server_pane.selected())
            .map(|s| s.url.clone());
        let mut list = Vec::new();
        let my_id = self.cfg.device.id.clone().unwrap_or_default();
        list.push(ServerEntry {
            name: self.cfg.device_name(),
            url: self.cfg.self_url(),
            local: true,
            auth: true,
            has_token: true,
            slug: None,
            id: my_id.clone(),
            online: self.server_running(),
        });
        // Paired devices first, always listed (online or not).
        for p in &self.cfg.peers {
            let online = self
                .discovered
                .iter()
                .any(|d| d.id == p.id || format!("{}:{}", d.addr, d.port) == p.addr);
            list.push(ServerEntry {
                name: p.name.clone(),
                url: format!("http://{}", p.addr),
                local: false,
                auth: true,
                has_token: true,
                slug: Some(p.slug.clone()),
                id: p.id.clone(),
                online,
            });
        }
        let own_port = self.cfg.server.port.to_string();
        let is_own = |url: &str| {
            util::host_port(url)
                .and_then(|hp| {
                    hp.rsplit_once(':')
                        .map(|(h, p)| util::is_local_host(h) && p == own_port)
                })
                .unwrap_or(false)
        };
        for d in &self.discovered {
            let url = d.url();
            // Our own server, announced back to us (possibly under a renamed mDNS name).
            if is_own(&url)
                || (!d.id.is_empty() && d.id == my_id)
                || list
                    .iter()
                    .any(|s| (!d.id.is_empty() && s.id == d.id) || s.url == url)
            {
                continue;
            }
            let has_token = util::host_port(&url)
                .and_then(|hp| self.cfg.token_for(&hp))
                .is_some();
            list.push(ServerEntry {
                name: d.name.clone(),
                url,
                local: false,
                auth: d.auth,
                has_token,
                slug: None,
                id: d.id.clone(),
                online: true,
            });
        }
        for (hp, k) in &self.cfg.servers {
            let url = format!("http://{hp}");
            if !list.iter().any(|s| s.url == url) {
                list.push(ServerEntry {
                    name: k.name.clone().unwrap_or_else(|| hp.clone()),
                    url,
                    local: false,
                    auth: true,
                    has_token: true,
                    slug: None,
                    id: String::new(),
                    online: false,
                });
            }
        }
        self.servers = list;
        self.server_pane.set_len(self.servers.len());
        if let Some(url) = prev
            && let Some(i) = self.servers.iter().position(|s| s.url == url)
        {
            self.server_pane.select(i);
        }
    }

    pub fn selected_server(&self) -> Option<&ServerEntry> {
        self.servers.get(self.server_pane.selected())
    }

    fn scan_network(&mut self) {
        if self.jobs.iter().any(|j| j == "scan") {
            return;
        }
        self.spawn("scan", || {
            match crate::discovery::discover(Duration::from_millis(1500)) {
                Ok(found) => JobResult::Discovered(found),
                Err(e) => JobResult::Failed(format!("network scan failed: {e}")),
            }
        });
    }

    /// `devcmd handoff <device>` for the open repository.
    fn handoff_selected(&mut self) {
        let Some(s) = self.selected_server().filter(|s| s.paired()).cloned() else {
            return self.toast(
                Level::Error,
                "Select a paired device to hand the repository off to",
            );
        };
        if self.repo.is_none() {
            return self.toast(
                Level::Error,
                "Open devcmd inside a git repository to hand it off",
            );
        }
        let slug = s.slug.unwrap_or_default();
        self.toast(Level::Info, format!("Handing off to {} …", s.name));
        self.spawn_git("handoff", "Handed off", move |dir| {
            run_self(dir, &["handoff", &slug])
        });
    }

    /// `devcmd pickup` in the open repository (or list what is waiting).
    fn pickup_here(&mut self) {
        if self.repo.is_none() {
            return self.toast(
                Level::Error,
                "Open devcmd inside the repository to pick up a handoff (or run devcmd pickup)",
            );
        }
        self.toast(Level::Info, "Picking up …");
        self.spawn_git("pickup", "Picked up", |dir| run_self(dir, &["pickup"]));
    }

    fn load_repos_for_selection(&mut self) {
        let Some(s) = self.selected_server().cloned() else {
            return;
        };
        if s.local {
            self.remote_repos = server::list_repos(&self.cfg.repo_root());
            self.remote_stats = Some(crate::sysinfo::stats());
            self.remote_history = crate::health::history();
            self.remote_repos_url = Some(s.url);
            self.remote_error = None;
            self.repo_pane.set_len(self.remote_repos.len());
            return;
        }
        let ep = crate::peers::endpoint_for_url(&self.cfg, &s.url);
        let url = s.url.clone();
        self.remote_repos_url = Some(url.clone());
        self.remote_repos.clear();
        self.remote_stats = None;
        self.remote_history.clear();
        self.repo_pane.set_len(0);
        self.remote_error = None;
        self.spawn("repos", move || {
            let result = match ep {
                Some(ep) => server::fetch_info(&ep)
                    .map(|i| (i.repos, i.stats, i.history))
                    .map_err(|e| format!("{e:#}")),
                None => Err(format!("invalid address {url}")),
            };
            JobResult::RemoteRepos { url, result }
        });
    }

    // ------------------------------------------------------------ jobs & toasts

    pub fn spawn(&mut self, label: &str, f: impl FnOnce() -> JobResult + Send + 'static) {
        let tx = self.tx.clone();
        let label = label.to_string();
        self.jobs.push(label.clone());
        std::thread::spawn(move || {
            let r = f();
            let _ = tx.send((label, r));
        });
    }

    /// Like `spawn`, without the spinner in the header (periodic refreshes).
    fn spawn_quiet(&mut self, label: &str, f: impl FnOnce() -> JobResult + Send + 'static) {
        let tx = self.tx.clone();
        let label = label.to_string();
        std::thread::spawn(move || {
            let r = f();
            let _ = tx.send((label, r));
        });
    }

    fn spawn_git(
        &mut self,
        label: &str,
        ok: &'static str,
        f: impl FnOnce(&Path) -> Result<String> + Send + 'static,
    ) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.spawn(label, move || match f(&repo) {
            Ok(out) => JobResult::Done {
                msg: last_line(&out)
                    .map(|l| format!("{ok} – {l}"))
                    .unwrap_or_else(|| ok.to_string()),
                refresh: true,
            },
            Err(e) => JobResult::Failed(e.to_string()),
        });
    }

    pub fn toast(&mut self, level: Level, text: impl Into<String>) {
        let secs = if level == Level::Error { 8 } else { 4 };
        let text = text.into();
        self.notes.push(level, &text);
        self.toast = Some(Toast {
            text,
            level,
            until: Instant::now() + Duration::from_secs(secs),
        });
    }

    fn report(&mut self, res: Result<String>, ok: &str) {
        match res {
            Ok(_) => {
                self.toast(Level::Success, ok.to_string());
                self.after_change();
            }
            Err(e) => {
                self.show_error(&e.to_string());
                self.after_change();
            }
        }
    }

    fn show_error(&mut self, text: &str) {
        if text.lines().count() > 2 {
            self.notes.push(
                Level::Error,
                text.lines().find(|l| !l.trim().is_empty()).unwrap_or(text),
            );
            self.modal = Some(Modal::Output {
                title: "git output".into(),
                lines: text.lines().map(|l| Line::raw(l.to_string())).collect(),
                scroll: 0,
            });
        } else {
            self.toast(Level::Error, text.replace('\n', " "));
        }
    }

    /// Called regularly from the event loop. Returns true if a redraw is needed.
    pub fn tick(&mut self) -> bool {
        let mut dirty = self.notes.poll();
        dirty |= self.keys_tick(Instant::now());
        dirty |= self.announce_runs();
        while let Ok((label, result)) = self.rx.try_recv() {
            match &result {
                JobResult::Done { msg, .. } => self.fire(
                    "JobDone",
                    &label,
                    vec![
                        ("label", label.clone()),
                        ("ok", "true".into()),
                        ("message", msg.clone()),
                    ],
                ),
                JobResult::Failed(e) => self.fire(
                    "JobDone",
                    &label,
                    vec![
                        ("label", label.clone()),
                        ("ok", "false".into()),
                        ("message", e.clone()),
                    ],
                ),
                _ => {}
            }
            if let Some(i) = self.jobs.iter().position(|j| *j == label) {
                self.jobs.remove(i);
            }
            dirty = true;
            match result {
                JobResult::Done { msg, refresh } => {
                    self.toast(Level::Success, msg);
                    if refresh {
                        self.after_change();
                    }
                }
                JobResult::Failed(e) => self.show_error(&e),
                JobResult::Discovered(found) => {
                    self.discovered = found;
                    // Follow paired devices to their current address.
                    self.reload_config();
                    if crate::peers::apply_discovered(&mut self.cfg, &self.discovered) {
                        let _ = self.cfg.save();
                        let _ = crate::peers::write_gitconfig(&self.cfg);
                    }
                    self.rebuild_servers();
                }
                JobResult::Paired(res) => {
                    self.reload_config();
                    match res {
                        Ok(name) => self.toast(Level::Success, format!("Paired with {name}")),
                        Err(e) => self.toast(Level::Error, e),
                    }
                    self.rebuild_servers();
                    self.scan_network();
                }
                JobResult::Ports(rows, errors) => {
                    self.dev_loading.retain(|t| *t != Tab::Ports);
                    let sel = self.selected_port().map(|r| (r.device, r.l.port));
                    self.ports = rows;
                    self.ports.sort_by(|a, b| {
                        a.slug
                            .is_some()
                            .cmp(&b.slug.is_some())
                            .then(a.device.cmp(&b.device))
                            .then(a.l.port.cmp(&b.l.port))
                    });
                    self.port_errors = errors;
                    // Forwardings of ports that disappeared end.
                    let ports = &self.ports;
                    self.forwards.retain(|(slug, port), _| {
                        ports
                            .iter()
                            .any(|r| r.slug.as_ref() == Some(slug) && r.l.port == *port)
                    });
                    let n = self.visible_ports().len();
                    self.port_pane.set_len(n);
                    if let Some(i) = sel.and_then(|(d, p)| {
                        self.visible_ports()
                            .iter()
                            .position(|r| r.device == d && r.l.port == p)
                    }) {
                        self.port_pane.select(i);
                    }
                    if self.tab == Tab::Ports {
                        self.reload_detail(true);
                    }
                }
                JobResult::CleanScan(list) => {
                    self.clean_entries = list;
                    self.clean_scanned = true;
                    let keep: std::collections::HashSet<String> =
                        self.clean_entries.iter().map(|e| e.label.clone()).collect();
                    self.clean_marked.retain(|l| keep.contains(l));
                    self.clean_pane.set_len(self.visible_clean().len());
                    if self.tab == Tab::Clean {
                        self.reload_detail(true);
                    }
                }
                JobResult::CleanDone { freed, errors } => {
                    if errors.is_empty() {
                        self.toast(
                            Level::Success,
                            format!("{} freed", crate::sysinfo::human_bytes(freed)),
                        );
                    } else {
                        self.show_error(&format!(
                            "{} freed, but:\n{}",
                            crate::sysinfo::human_bytes(freed),
                            errors.join("\n")
                        ));
                    }
                    self.scan_clean();
                }
                JobResult::LogSources {
                    slug,
                    device,
                    result,
                } => match result {
                    Ok(list) => {
                        let items = list
                            .into_iter()
                            .map(|(label, value)| PickItem::new(label, "", value))
                            .collect();
                        self.modal = Some(Modal::Pick {
                            title: format!("Logs on {device}"),
                            items,
                            selected: 0,
                            action: PickAction::LogSource { slug, device },
                        });
                    }
                    Err(e) => self.toast(Level::Error, e),
                },
                JobResult::Extra(job) => self.extra_job(job),
                JobResult::Listing {
                    slug,
                    device,
                    result,
                } => match result {
                    Ok(l) => self.show_listing(slug, device, l),
                    Err(e) => self.toast(Level::Error, e),
                },
                JobResult::GitX(l) => super::gitx::on_loaded(self, l),
                JobResult::Tool(f) => f(self),
                JobResult::GitLists(l) => self.apply_git_lists(*l),
                JobResult::RemoteRepos { url, result } => {
                    if self.remote_repos_url.as_deref() == Some(&url) {
                        match result {
                            Ok((r, stats, history)) => {
                                self.remote_repos = r;
                                self.remote_stats = stats;
                                self.remote_history = history;
                                self.remote_error = None;
                            }
                            Err(e) => self.remote_error = Some(e),
                        }
                        self.repo_pane.set_len(self.remote_repos.len());
                    }
                }
            }
        }
        dirty |= self.tick_extra_tabs();
        if !self.jobs.is_empty() {
            self.spinner = self.spinner.wrapping_add(1);
            dirty = true;
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|t| Instant::now() > t.until)
        {
            self.toast = None;
            dirty = true;
        }
        if matches!(self.modal, Some(Modal::Pairing { .. })) {
            // Redraw for the countdown; close once the other device paired.
            dirty = true;
            self.check_pairing();
        }
        if self.detail_due.is_some_and(|d| Instant::now() >= d) {
            self.reload_detail(false);
            dirty = true;
        }
        let log_len = self.server_log.lock().map(|l| l.len()).unwrap_or(0);
        if log_len != self.server_log_len {
            self.server_log_len = log_len;
            if self.tab == Tab::Server {
                // A push may have created a repository.
                if self.selected_server().is_some_and(|s| s.local) {
                    self.remote_repos = server::list_repos(&self.cfg.repo_root());
                    self.repo_pane.set_len(self.remote_repos.len());
                }
            }
            dirty = true;
        }
        if self.tab == Tab::Run {
            let shown = self.proc_state();
            if shown != self.proc_shown {
                self.load_proc_detail(false);
                dirty = true;
            }
            if self.procs.iter().any(|p| p.running()) {
                dirty = true;
            }
        }
        dirty |= docker::tick(self);
        if self.modal.is_none()
            && self.tab == Tab::Ports
            && self
                .last_dev_refresh
                .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            self.load_dev_tab(self.tab);
        }
        if self.modal.is_none() && self.last_sync_refresh.elapsed() > Duration::from_secs(3) {
            dirty |= self.refresh_sync(true);
            if self.tab == Tab::Server {
                dirty |= self.probe_local_server();
            }
        }
        // Periodic refresh so the view follows edits made elsewhere: every 3 s
        // in Git, every 10 s elsewhere (title bar, toolbar badge); in the
        // background in the interactive TUI.
        let every = Duration::from_secs(if self.tab.tool().id == "git" { 3 } else { 10 });
        if self.lazy_git
            && self.repo.is_some()
            && self.modal.is_none()
            && self.git_running == 0
            && self.last_refresh.elapsed() > every
        {
            self.last_refresh = Instant::now();
            self.spawn_git_lists(&[Tab::Status]);
        } else if !self.lazy_git
            && self.repo.is_some()
            && self.modal.is_none()
            && self.last_refresh.elapsed() > Duration::from_secs(3)
        {
            let before = files_signature(&self.status);
            let head = (
                self.status.branch.clone(),
                self.status.ahead,
                self.status.behind,
            );
            self.refresh_status();
            if files_signature(&self.status) != before
                || head
                    != (
                        self.status.branch.clone(),
                        self.status.ahead,
                        self.status.behind,
                    )
            {
                dirty = true;
            }
            if self.tab == Tab::Status {
                let old = self.detail.lines.len();
                self.reload_detail(true);
                dirty |= old != self.detail.lines.len();
            }
        }
        dirty
    }

    pub fn needs_fast_tick(&self) -> bool {
        !self.jobs.is_empty()
            || self.git_running > 0
            || self.detail_due.is_some()
            || !self.seq.is_empty()
            || self.t3chat.live()
            || (self.lua.is_some() && self.procs.iter().any(|p| !p.announced))
    }

    /// `RunFinished` for Run entries that ended since the last tick.
    fn announce_runs(&mut self) -> bool {
        let mut done = Vec::new();
        for p in self.procs.iter_mut().filter(|p| !p.announced) {
            if let Some(code) = p.exit.lock().ok().and_then(|e| *e) {
                p.announced = true;
                done.push((p.title.clone(), code));
            }
        }
        let any = !done.is_empty();
        for (title, code) in done {
            let ok = code == Some(0);
            self.fire(
                "RunFinished",
                &title,
                vec![
                    ("title", title.clone()),
                    ("ok", ok.to_string()),
                    (
                        "code",
                        code.map(|c| c.to_string())
                            .unwrap_or_else(|| "signal".into()),
                    ),
                ],
            );
        }
        any
    }

    // ------------------------------------------------------------ input

    /// A key as the built-in handlers know it (no keymap): overlays, global
    /// keys, then the tool. Mouse hints and tests use it; the terminal's keys
    /// go through `on_user_key` (input.rs).
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if self.palette.is_some() {
            self.palette_key(key);
            return;
        }
        if self.launcher.is_some() {
            return self.launcher_key(key);
        }
        if self.picker.is_some() {
            return self.picker_key(key);
        }
        if key.code == KeyCode::Char('c')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && self.modal.is_none()
        {
            self.quit = true;
            return;
        }
        if self.modal.is_some() {
            self.modal_key(key);
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if self.gx.view.is_some() {
            return super::gitx::on_key(self, key);
        }
        if self.extra_key_first(key) || self.tool_capture(key) {
            return;
        }
        if gitview::is_panel(self.tab) && self.repo.is_some() && gitview::panel_key(self, key) {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char(':') => return self.open_palette(),
            KeyCode::Char('p') if ctrl => return self.open_palette(),
            KeyCode::Char('/') if !ctrl => return self.open_launcher(),
            KeyCode::Char('f') if ctrl => return self.search_key(),
            KeyCode::Char('N') => return self.open_notifications(),
            _ => {}
        }
        if self.global_key(key) {
            return;
        }
        self.tool_raw(key)
    }

    /// Keys of the built-in tabs.
    pub(super) fn builtin_key(&mut self, key: KeyEvent) {
        match self.tab {
            Tab::Status => self.status_key(key),
            Tab::Log => self.log_key(key),
            Tab::Branches => self.branches_key(key),
            Tab::Worktrees => self.worktrees_key(key),
            Tab::Stash => self.stash_key(key),
            Tab::Server => self.server_key(key),
            Tab::Sync => self.sync_key(key),
            Tab::Ports => self.ports_key(key),
            Tab::Run => self.run_key(key),
            Tab::Clean => self.clean_key(key),
            Tab::Monitor => self.monitor_key(key),
            Tab::Security => self.security_key(key),
            Tab::Repos => self.repos_key(key),
            _ => {}
        }
    }

    /// `ctrl+f`: search or filter in the current view.
    fn search_key(&mut self) {
        match self.tab {
            Tab::Log if self.repo.is_some() => super::gitx::open_search(self),
            Tab::Docker => docker::start_filter(self),
            Tab::Security => {
                self.security.filtering = true;
                self.security_detail();
            }
            _ => self.toast(
                Level::Info,
                "Nothing to search here – ctrl+f searches the Log and the Security audit log",
            ),
        }
    }

    /// Opens a tool: switches to its view or opens its overlay.
    pub fn open_tool(&mut self, tool: &'static super::tools::Tool) {
        match &tool.kind {
            // Git opens on the panel used last.
            super::tools::Kind::View(tab, _) if gitview::is_panel(*tab) => {
                if !gitview::is_panel(self.tab) {
                    self.set_tab(self.git.last)
                }
            }
            super::tools::Kind::View(tab, _) => self.set_tab(*tab),
            super::tools::Kind::Overlay(open) => {
                self.touch_recent(tool.id);
                open(self);
                self.fire("ToolEnter", tool.id, vec![("tool", tool.id.to_string())]);
            }
        }
    }

    fn touch_recent(&mut self, id: &'static str) {
        self.recent.retain(|r| *r != id);
        self.recent.insert(0, id);
    }

    /// Toolbar entries: the pinned tools, then the temporary one.
    pub fn toolbar_tools(&self) -> Vec<&'static super::tools::Tool> {
        let mut out: Vec<_> = self
            .toolbar
            .iter()
            .filter_map(|id| super::tools::find(id))
            .collect();
        if let Some(t) = self.transient.and_then(super::tools::find) {
            out.push(t);
        }
        out
    }

    /// A window key (`<C-w>…`, layout.rs): focus, size, maximise, zen.
    pub(super) fn window(&mut self, w: super::layout::Win) {
        use super::layout::Win;
        let git = gitview::is_panel(self.tab);
        let stacked = super::layout::last_mode() == Some(super::layout::Mode::Stacked);
        match w {
            Win::Left => self.focus = Focus::List,
            Win::Right => self.focus = Focus::Detail,
            Win::Next => {
                self.focus = if self.focus == Focus::List {
                    Focus::Detail
                } else {
                    Focus::List
                }
            }
            Win::Down | Win::Up if git && self.focus == Focus::List => {
                gitview::cycle(self, if w == Win::Down { 1 } else { -1 })
            }
            Win::Down if stacked => self.focus = Focus::Detail,
            Win::Up if stacked => self.focus = Focus::List,
            Win::Down | Win::Up => {}
            Win::Sidebar | Win::SidebarCycle => {
                use super::layout::Sidebar;
                let cur = self.layout.sidebar_at(self.sidebar.width, false);
                let next = match (w, cur) {
                    (Win::Sidebar, Sidebar::Expanded) => Sidebar::Rail,
                    (Win::Sidebar, _) => Sidebar::Expanded,
                    (_, Sidebar::Expanded) => Sidebar::Rail,
                    (_, Sidebar::Rail) => Sidebar::Hidden,
                    _ => Sidebar::Expanded,
                };
                self.sidebar.focused = false;
                let msg = self.layout.set_sidebar(next);
                self.toast(Level::Info, msg);
            }
            Win::Explorer => sidebar::focus(self, !self.sidebar.focused),
            Win::Fold if git => gitview::fold(self, self.tab),
            Win::Fold => self.toast(
                Level::Info,
                "Only the Git panels fold – <C-w>o maximises a pane",
            ),
            Win::Aside => {
                let msg = self.layout.toggle_aside(self.sidebar.width);
                self.toast(Level::Info, msg);
            }
            _ => {
                let tool = self.tab.tool().id;
                let Some(default) = super::layout::last_split().or((w == Win::Zen).then_some(50))
                else {
                    return self.toast(Level::Info, format!("{} has one pane", self.tab.title()));
                };
                let msg = super::layout::resize(
                    &mut self.layout,
                    tool,
                    default,
                    self.focus == Focus::Detail,
                    w,
                );
                self.toast(Level::Info, msg);
            }
        }
    }

    pub(super) fn set_tab(&mut self, tab: Tab) {
        let id = tab.tool().id;
        self.touch_recent(id);
        if !self.toolbar.contains(&id) {
            self.transient = Some(id);
        }
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.focus = Focus::List;
        (super::tools::view(tab).open)(self);
        // Git panels: `panel` is the former tool id (pattern "log" still matches).
        match super::tools::panel(tab) {
            Some((p, _)) => self.fire(
                "ToolEnter",
                p,
                vec![("tool", id.to_string()), ("panel", p.to_string())],
            ),
            None => self.fire("ToolEnter", id, vec![("tool", id.to_string())]),
        }
    }

    /// The built-in tabs became active.
    pub(super) fn builtin_open(&mut self) {
        let tab = self.tab;
        if tab == Tab::Sync {
            self.refresh_sync(false);
            self.reload_detail(true);
        } else if tab == Tab::Run {
            self.reload_detail(true);
        } else if tab == Tab::Clean {
            if !self.clean_scanned {
                self.scan_clean();
            }
            self.reload_detail(true);
        } else if tab == Tab::Ports {
            self.load_dev_tab(tab);
            self.reload_detail(true);
        } else if matches!(tab, Tab::Monitor | Tab::Security | Tab::Repos) {
            self.open_extra_tab(tab);
        } else if tab == Tab::Server {
            self.probe_local_server();
            self.rebuild_servers();
            self.load_repos_for_selection();
        } else {
            self.refresh_tab_data(tab);
            self.reload_detail(false);
        }
    }

    fn global_key(&mut self, key: KeyEvent) -> bool {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char(']') => self.cycle_toolbar(1),
            KeyCode::Char('[') => self.cycle_toolbar(-1),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = if self.focus == Focus::List {
                    Focus::Detail
                } else {
                    Focus::List
                }
            }
            KeyCode::Char('h') | KeyCode::Left if !shift => self.focus = Focus::List,
            KeyCode::Char('l') | KeyCode::Right if !shift => self.focus = Focus::Detail,
            KeyCode::Esc if self.focus == Focus::Detail => self.focus = Focus::List,
            KeyCode::Char('R') if super::tools::view(self.tab).refresh.is_some() => {
                if let Some(refresh) = super::tools::view(self.tab).refresh {
                    refresh(self)
                }
            }
            KeyCode::Char('R') if self.tab == Tab::Clean && self.storage.on => {
                self.load_space(self.storage.device.clone())
            }
            KeyCode::Char('R') if self.tab == Tab::Sync && self.scheduled.on => self.refresh_jobs(),
            KeyCode::Char('R') if self.tab == Tab::Clean => self.scan_clean(),
            KeyCode::Char('R') if matches!(self.tab, Tab::Monitor | Tab::Security | Tab::Repos) => {
                self.open_extra_tab(self.tab)
            }
            KeyCode::Char('R') if self.tab == Tab::Ports => {
                self.dev_forced = true;
                self.load_dev_tab(self.tab);
            }
            KeyCode::Char('R') => {
                self.after_change();
                self.toast(Level::Info, "Refreshed");
            }
            KeyCode::Char('f') if self.repo.is_some() && self.tab.needs_repo() => {
                self.spawn_git("fetch", "Fetched", |r| {
                    git::run_verbose(r, &["fetch", "--all", "--prune"])
                })
            }
            KeyCode::Char('p')
                if self.repo.is_some() && self.tab.needs_repo() && self.tab != Tab::Worktrees =>
            {
                self.spawn_git("pull", "Pulled", |r| {
                    git::run_verbose(r, &["pull", "--ff-only"])
                })
            }
            KeyCode::Char('P') if self.repo.is_some() && self.tab.needs_repo() => {
                self.spawn_git("push", "Pushed", git::push)
            }
            KeyCode::Char('J') => self.detail.scroll_by(1),
            KeyCode::Char('K') => self.detail.scroll_by(-1),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.detail.scroll_by(self.detail.height as isize / 2)
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.detail.scroll_by(-(self.detail.height as isize / 2))
            }
            _ => {
                if self.focus == Focus::Detail && self.tab != Tab::Server {
                    return self.detail_key(key);
                }
                return self.list_nav(key);
            }
        }
        true
    }

    /// `]` / `[`: next / previous view on the toolbar.
    fn cycle_toolbar(&mut self, delta: isize) {
        let tools: Vec<&'static super::tools::Tool> = self
            .toolbar_tools()
            .into_iter()
            .filter(|t| t.tab().is_some())
            .collect();
        if tools.is_empty() {
            return;
        }
        let n = tools.len() as isize;
        let next = match tools.iter().position(|t| t.id == self.tab.tool().id) {
            Some(i) => tools[((i as isize + delta) % n + n) as usize % tools.len()],
            None => tools[0],
        };
        self.open_tool(next);
    }

    fn detail_key(&mut self, key: KeyEvent) -> bool {
        let page = self.detail.height.max(2) as isize - 1;
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.detail.scroll_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.detail.scroll_by(-1),
            KeyCode::PageDown => self.detail.scroll_by(page),
            KeyCode::PageUp => self.detail.scroll_by(-page),
            KeyCode::Char('g') | KeyCode::Home => self.detail.scroll = 0,
            KeyCode::Char('G') | KeyCode::End => self.detail.scroll_by(isize::MAX / 2),
            _ => return false,
        }
        true
    }

    fn current_list(&self) -> ListId {
        match self.tab {
            Tab::Status => ListId::Status,
            Tab::Log => ListId::Log,
            Tab::Branches => ListId::Branches,
            Tab::Worktrees => ListId::Worktrees,
            Tab::Stash => ListId::Stash,
            Tab::Server if self.focus == Focus::Detail => ListId::Repos,
            Tab::Server => ListId::Servers,
            Tab::Sync if self.scheduled.on => ListId::Jobs,
            Tab::Sync => ListId::Conflicts,
            Tab::Ports => ListId::Ports,
            Tab::Run => ListId::Procs,
            Tab::Clean if self.storage.on => ListId::Storage,
            Tab::Clean => ListId::Clean,
            Tab::Monitor => ListId::Monitor,
            Tab::Security => ListId::Shares,
            Tab::Repos => ListId::RepoList,
            // Tools registered in tools.rs with their own `View`.
            #[allow(unreachable_patterns)]
            t => ListId::Tool(t),
        }
    }

    pub fn pane_mut(&mut self, id: ListId) -> &mut Pane {
        match id {
            ListId::Status => &mut self.status_pane,
            ListId::Log => &mut self.log_pane,
            ListId::Branches => &mut self.branch_pane,
            ListId::Worktrees => &mut self.wt_pane,
            ListId::Stash => &mut self.stash_pane,
            ListId::Servers => &mut self.server_pane,
            ListId::Repos => &mut self.repo_pane,
            ListId::Conflicts => &mut self.conflict_pane,
            ListId::Ports => &mut self.port_pane,
            ListId::Procs => &mut self.proc_pane,
            ListId::Clean => &mut self.clean_pane,
            ListId::Monitor => &mut self.monitor.pane,
            ListId::Shares => &mut self.security.pane,
            ListId::RepoList => &mut self.repo_list.pane,
            ListId::Storage => &mut self.storage.pane,
            ListId::Jobs => &mut self.scheduled.pane,
            ListId::Tool(Tab::Lua(_)) => &mut self.lua_view.pane,
            ListId::Tool(t) => match super::tools::view(t).pane {
                Some(pane) => pane(self),
                None => &mut self.scratch_pane,
            },
        }
    }

    fn list_nav(&mut self, key: KeyEvent) -> bool {
        let page = 10;
        let delta: isize = match key.code {
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::PageDown => page,
            KeyCode::PageUp => -page,
            KeyCode::Home | KeyCode::Char('g') => isize::MIN / 2,
            KeyCode::End | KeyCode::Char('G') => isize::MAX / 2,
            _ => return false,
        };
        self.move_selection(self.current_list(), delta);
        true
    }

    fn move_selection(&mut self, id: ListId, delta: isize) {
        self.pane_mut(id).move_by(delta);
        self.after_selection(id, delta.signum());
    }

    fn after_selection(&mut self, id: ListId, dir: isize) {
        match id {
            ListId::Status => self.fix_status_selection(if dir == 0 { 1 } else { dir }),
            ListId::Servers => {
                self.load_repos_for_selection();
                return;
            }
            ListId::Repos => return,
            _ => {}
        }
        self.schedule_detail();
    }

    // ------------------------------------------------------------ tab keys

    fn status_key(&mut self, key: KeyEvent) {
        if super::gitx::tab_key(self, key) {
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        match key.code {
            KeyCode::Char(' ') | KeyCode::Enter => {
                let Some(f) = self.selected_file().cloned() else {
                    return;
                };
                let res = match f.section {
                    Section::Staged => git::unstage(&repo, &[&f.path]),
                    _ => git::stage(&repo, &[&f.path]),
                };
                if let Err(e) = res {
                    self.show_error(&e.to_string());
                }
                // Stay at the same row so files can be staged in a row.
                let idx = self.status_pane.selected();
                self.refresh_status();
                self.status_pane.select(idx);
                self.fix_status_selection(1);
                self.reload_detail(true);
            }
            KeyCode::Char('a') => {
                let all_staged = self
                    .status
                    .files
                    .iter()
                    .all(|f| f.section == Section::Staged);
                let res = if all_staged {
                    git::unstage_all(&repo)
                } else {
                    git::stage_all(&repo)
                };
                self.report(
                    res.map(|_| String::new()),
                    if all_staged {
                        "Unstaged everything"
                    } else {
                        "Staged everything"
                    },
                );
            }
            KeyCode::Char('d') => {
                if let Some(f) = self.selected_file().cloned() {
                    let what = if f.section == Section::Untracked {
                        "Delete the untracked file"
                    } else {
                        "Discard all changes to"
                    };
                    self.confirm(
                        "Discard changes",
                        &format!("{what} {}?", f.path),
                        ConfirmAction::Discard(f),
                        true,
                    );
                }
            }
            KeyCode::Char('D') => self.confirm(
                "Discard everything",
                "Reset all tracked files and delete untracked files?",
                ConfirmAction::DiscardAll,
                true,
            ),
            KeyCode::Char('c') => self.open_commit(false),
            KeyCode::Char('A') => self.open_commit(true),
            KeyCode::Char('s') => self.input(
                "Stash changes",
                "Message (optional)",
                "",
                InputAction::StashSave,
            ),
            KeyCode::Char('e') => {
                if let Some(f) = self.selected_file() {
                    let editor = std::env::var("VISUAL")
                        .or_else(|_| std::env::var("EDITOR"))
                        .unwrap_or_else(|_| "vi".into());
                    self.pending = Some(Effect::Command {
                        dir: repo.clone(),
                        args: vec![editor, f.path.clone()],
                        refresh: true,
                    });
                }
            }
            _ => {}
        }
    }

    fn open_commit(&mut self, amend: bool) {
        let staged = self
            .status
            .files
            .iter()
            .any(|f| f.section == Section::Staged);
        if !staged && !amend {
            if self.status.files.is_empty() {
                return self.toast(Level::Info, "Nothing to commit");
            }
            self.toast(
                Level::Info,
                "Nothing staged – press a to stage everything or ⏎ for single files",
            );
            return;
        }
        let text = if amend && self.commit_draft.is_empty() {
            self.repo
                .as_ref()
                .and_then(|r| git::last_commit_message(r))
                .unwrap_or_default()
        } else {
            self.commit_draft.clone()
        };
        let editor =
            Editor::new(&text, true).with_placeholder("Summary line, blank line, details…");
        self.modal = Some(Modal::Commit { editor, amend });
    }

    fn log_key(&mut self, key: KeyEvent) {
        if super::gitx::tab_key(self, key) {
            return;
        }
        match key.code {
            KeyCode::Enter => self.focus = Focus::Detail,
            KeyCode::Char('a') => {
                self.log_all = !self.log_all;
                self.refresh_tab_data(Tab::Log);
                self.reload_detail(false);
                self.toast(
                    Level::Info,
                    if self.log_all {
                        "Showing all branches"
                    } else {
                        "Showing current branch"
                    },
                );
            }
            KeyCode::Char('b') => {
                if let Some(h) = self.selected_commit() {
                    self.input(
                        "New branch",
                        &format!("Branch name (starting at {h})"),
                        "",
                        InputAction::BranchAt(h),
                    );
                }
            }
            KeyCode::Char('c') => {
                if let Some(h) = self.selected_commit() {
                    self.confirm(
                        "Checkout commit",
                        &format!("Check out {h}? (detached HEAD)"),
                        ConfirmAction::CheckoutCommit(h),
                        false,
                    );
                }
            }
            KeyCode::Char('r') => {
                if let Some(h) = self.selected_commit() {
                    self.confirm(
                        "Revert commit",
                        &format!("Create a commit that reverts {h}?"),
                        ConfirmAction::Revert(h),
                        false,
                    );
                }
            }
            KeyCode::Char('y') => {
                if let Some(h) = self.selected_commit() {
                    copy_to_clipboard(&h);
                    self.toast(Level::Info, format!("Copied {h}"));
                }
            }
            _ => {}
        }
    }

    fn branches_key(&mut self, key: KeyEvent) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let b = self.selected_branch().cloned();
        match key.code {
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(b) = b {
                    if b.current {
                        return self.toast(Level::Info, format!("Already on {}", b.name));
                    }
                    let res = git::switch(&repo, &b);
                    self.report(res, &format!("Switched to {}", b.name));
                }
            }
            KeyCode::Char('n') => self.input(
                "New branch",
                "Branch name (from HEAD)",
                "",
                InputAction::NewBranch,
            ),
            KeyCode::Char('D') | KeyCode::Char('X') => {
                if let Some(b) = b.filter(|b| !b.remote && !b.current) {
                    let force = key.code == KeyCode::Char('X');
                    let msg = if force {
                        format!("Force delete {} (even if unmerged)?", b.name)
                    } else {
                        format!("Delete branch {}?", b.name)
                    };
                    self.confirm(
                        "Delete branch",
                        &msg,
                        ConfirmAction::DeleteBranch {
                            name: b.name,
                            force,
                        },
                        true,
                    );
                }
            }
            KeyCode::Char('m') => {
                if let Some(b) = b.filter(|b| !b.current) {
                    self.confirm(
                        "Merge",
                        &format!("Merge {} into {}?", b.name, self.status.branch),
                        ConfirmAction::Merge(b.name),
                        false,
                    );
                }
            }
            KeyCode::Char('r') => {
                if let Some(b) = b.filter(|b| !b.current) {
                    self.confirm(
                        "Rebase",
                        &format!("Rebase {} onto {}?", self.status.branch, b.name),
                        ConfirmAction::Rebase(b.name),
                        false,
                    );
                }
            }
            KeyCode::Char('w') => {
                if let Some(b) = b {
                    let local = if b.remote {
                        b.name
                            .split_once('/')
                            .map(|(_, n)| n.to_string())
                            .unwrap_or(b.name.clone())
                    } else {
                        b.name.clone()
                    };
                    if let Some(wt) = &b.worktree {
                        return self.toast(
                            Level::Info,
                            format!("{local} is already checked out in {wt}"),
                        );
                    }
                    let path = git::default_worktree_path(&repo, &local);
                    self.input(
                        "New worktree",
                        &format!("Path for worktree of {local}"),
                        &path.to_string_lossy(),
                        InputAction::WorktreePath { branch: local },
                    );
                }
            }
            _ => {}
        }
    }

    fn worktrees_key(&mut self, key: KeyEvent) {
        let w = self.selected_worktree().cloned();
        match key.code {
            KeyCode::Enter | KeyCode::Char('o') => {
                if let Some(w) = w.filter(|w| !w.prunable) {
                    self.pending = Some(Effect::Shell(PathBuf::from(w.path)));
                }
            }
            KeyCode::Char('n') => self.input(
                "New worktree",
                "Branch (existing or new)",
                "",
                InputAction::WorktreeBranch,
            ),
            KeyCode::Char('D') | KeyCode::Char('X') => {
                if let Some(w) = w.filter(|w| !w.main) {
                    let force = key.code == KeyCode::Char('X');
                    let msg = if force {
                        format!("Force remove {} (discarding local changes)?", w.path)
                    } else {
                        format!("Remove worktree {}?", w.path)
                    };
                    self.confirm(
                        "Remove worktree",
                        &msg,
                        ConfirmAction::RemoveWorktree {
                            path: w.path,
                            force,
                        },
                        true,
                    );
                }
            }
            KeyCode::Char('p') => self.confirm(
                "Prune worktrees",
                "Remove administrative data of worktrees missing on disk?",
                ConfirmAction::PruneWorktrees,
                false,
            ),
            KeyCode::Char('y') => {
                if let Some(w) = w {
                    copy_to_clipboard(&w.path);
                    self.toast(Level::Info, format!("Copied {}", w.path));
                }
            }
            _ => {}
        }
    }

    fn stash_key(&mut self, key: KeyEvent) {
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let s = self.selected_stash().cloned();
        match key.code {
            KeyCode::Enter | KeyCode::Char('a') => {
                if let Some(s) = s {
                    let res = git::run_verbose(&repo, &["stash", "apply", &s.reference]);
                    self.report(res, &format!("Applied {}", s.reference));
                }
            }
            KeyCode::Char('o') => {
                if let Some(s) = s {
                    self.confirm(
                        "Pop stash",
                        &format!("Apply and drop {}?", s.reference),
                        ConfirmAction::PopStash(s.reference),
                        false,
                    );
                }
            }
            KeyCode::Char('D') => {
                if let Some(s) = s {
                    self.confirm(
                        "Drop stash",
                        &format!("Delete {} ({})?", s.reference, s.message),
                        ConfirmAction::DropStash(s.reference),
                        true,
                    );
                }
            }
            KeyCode::Char('n') | KeyCode::Char('s') => self.input(
                "Stash changes",
                "Message (optional)",
                "",
                InputAction::StashSave,
            ),
            _ => {}
        }
    }

    fn server_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('p') => self.start_pairing(),
            KeyCode::Char('j') => self.input(
                "Enter pairing code",
                "Code shown on the other device (devcmd pair / p in its Devices tab)",
                "",
                InputAction::PairCode,
            ),
            KeyCode::Char('u') => {
                if let Some(s) = self.selected_server().filter(|s| s.paired()).cloned() {
                    self.confirm(
                        "Unpair device",
                        &format!(
                            "Remove the link to {}? Both devices forget each other.",
                            s.name
                        ),
                        ConfirmAction::Unpair {
                            id: s.id,
                            name: s.name,
                        },
                        true,
                    );
                }
            }
            KeyCode::Char('r') => {
                self.scan_network();
                self.load_repos_for_selection();
                self.toast(Level::Info, "Scanning network…");
            }
            KeyCode::Char('t') => self.show_token = !self.show_token,
            KeyCode::Char('y') => {
                if let Some(t) = self.cfg.server.token.clone() {
                    copy_to_clipboard(&t);
                    self.toast(Level::Info, "Token copied");
                }
            }
            KeyCode::Enter => {
                if self.focus == Focus::List {
                    self.load_repos_for_selection();
                    self.focus = Focus::Detail;
                } else {
                    self.clone_selected();
                }
            }
            KeyCode::Char('c') => self.clone_selected(),
            KeyCode::Char('H') => self.handoff_selected(),
            KeyCode::Char('O') => self.pickup_here(),
            KeyCode::Char('w') => self.device_command("wake", &["wake"], true),
            KeyCode::Char('s') => {
                if let Some(s) = self.selected_paired() {
                    self.input(
                        "Send files",
                        &format!("Files or folders for {} (space separated, ~ works)", s.name),
                        "",
                        InputAction::SendFiles {
                            to: s.slug.unwrap_or_default(),
                        },
                    );
                }
            }
            KeyCode::Char('b') => {
                if let Some(d) = self.selected_paired() {
                    self.browse(d.slug.unwrap_or_default(), d.name, String::new());
                }
            }
            KeyCode::Char('v' | 'V') => {
                let Some(d) = self.selected_paired() else {
                    return;
                };
                let (slug, name) = (d.slug.unwrap_or_default(), d.name);
                let to = key.code == KeyCode::Char('V');
                self.spawn("clipboard", move || match clip_transfer(&slug, to) {
                    Ok(what) if to => JobResult::Done {
                        msg: format!("Clipboard ({what}) copied to {name}"),
                        refresh: false,
                    },
                    Ok(what) => JobResult::Done {
                        msg: format!("Clipboard of {name} ({what}) copied here"),
                        refresh: false,
                    },
                    Err(e) => JobResult::Failed(e.to_string()),
                });
            }
            KeyCode::Char('C') => {
                self.reload_config();
                let on = !self.cfg.clipboard.sync;
                self.device_command(
                    "clipboard",
                    &["clip", "--sync", if on { "on" } else { "off" }],
                    false,
                );
            }
            KeyCode::Char('m') => self.device_command("mirror", &["mirror", "add"], true),
            KeyCode::Char('M') => self.device_command("mirror", &["mirror", "update"], false),
            KeyCode::Char('x') => {
                if let Some(s) = self.selected_paired() {
                    let exe = util::self_exe().to_string_lossy().to_string();
                    self.pending = Some(Effect::Command {
                        dir: self.cwd.clone(),
                        args: vec![
                            exe,
                            "shell".into(),
                            "--on".into(),
                            s.slug.unwrap_or_default(),
                        ],
                        refresh: false,
                    });
                }
            }
            KeyCode::Char('a') => {
                if let Some(s) = self.selected_paired() {
                    self.open_shares(&s.id, &s.name, 0);
                }
            }
            KeyCode::Char('L') => {
                if let Some(s) = self.selected_server().filter(|s| !s.local).cloned() {
                    self.input(
                        "Login",
                        &format!("Token for {}", s.name),
                        "",
                        InputAction::Login { url: s.url },
                    );
                }
            }
            KeyCode::Char('S') => {
                if self.repo.is_none() {
                    return self.toast(
                        Level::Error,
                        "Open devcmd inside a git repository to share it",
                    );
                }
                if let Some(s) = self.selected_server().cloned() {
                    if !s.local && !s.paired() {
                        return self.toast(
                            Level::Info,
                            format!(
                                "Pair with {} first (p here, or j to enter its code)",
                                s.name
                            ),
                        );
                    }
                    let name = format!("{}.git", util::slug(&self.repo_name));
                    self.input(
                        "Share repository",
                        &format!("Repository name on {}", s.name),
                        &name,
                        InputAction::Share {
                            url: device_base(&self.cfg, &s),
                        },
                    );
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ docker & ports

    /// Loads the ports in the background (quietly when periodic).
    fn load_dev_tab(&mut self, tab: Tab) {
        if self.dev_loading.contains(&tab) {
            return;
        }
        self.dev_loading.push(tab);
        let quiet = self
            .last_dev_refresh
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            && self.tab == tab
            && !self.dev_forced;
        self.dev_forced = false;
        self.last_dev_refresh = Some(Instant::now());
        let cfg = self.cfg.clone();
        let job = move || {
            let (p, e) = devtabs::ports(&cfg);
            JobResult::Ports(p, e)
        };
        if quiet {
            self.spawn_quiet("ports", job)
        } else {
            self.spawn("ports", job)
        }
    }

    /// Ports shown in the list: development servers, or all with `a`.
    pub fn visible_ports(&self) -> Vec<&PortRow> {
        self.ports
            .iter()
            .filter(|r| self.ports_all || r.l.dev)
            .collect()
    }

    fn selected_port(&self) -> Option<PortRow> {
        self.visible_ports()
            .get(self.port_pane.selected())
            .map(|r| (*r).clone())
    }

    /// Local port of an active forwarding of `row`.
    pub fn forwarded(&self, row: &PortRow) -> Option<u16> {
        let slug = row.slug.as_ref()?;
        self.forwards
            .get(&(slug.clone(), row.l.port))
            .map(|f| f.local)
    }

    fn load_port_detail(&mut self) {
        let Some(r) = self.selected_port() else {
            let msg = if self.ports_all {
                "No listening ports"
            } else {
                "No development servers – a shows all ports"
            };
            self.detail = Detail {
                title: "Port".into(),
                lines: vec![Line::styled(msg, theme::subtle())],
                height: self.detail.height,
                ..Default::default()
            };
            return;
        };
        let label = |k: &str, v: String, c| {
            Line::from(vec![
                Span::styled(format!("{k:<11}"), theme::subtle()),
                Span::styled(v, ratatui::style::Style::new().fg(c)),
            ])
        };
        let mut lines = vec![
            label("Device", r.device.clone(), theme::TEXT),
            label("Port", r.l.port.to_string(), theme::ACCENT),
            label("What", r.what(), theme::TEXT),
        ];
        if !r.l.process.is_empty() {
            lines.push(label(
                "Process",
                format!(
                    "{}{}",
                    r.l.process,
                    r.l.pid.map(|p| format!(" (pid {p})")).unwrap_or_default()
                ),
                theme::TEXT,
            ));
        }
        if let Some(d) = &r.l.dir {
            lines.push(label("Directory", d.clone(), theme::TEXT));
        }
        if let Some(c) = &r.l.container {
            lines.push(label("Container", c.clone(), theme::TEAL));
        }
        lines.push(label(
            "Bound to",
            if r.l.local_only {
                "localhost only".into()
            } else {
                "all interfaces".into()
            },
            theme::TEXT,
        ));
        lines.push(Line::raw(""));
        match (&r.slug, self.forwarded(&r)) {
            (None, _) => lines.push(label(
                "Open",
                format!("http://localhost:{}", r.l.port),
                theme::GREEN,
            )),
            (Some(_), Some(local)) => lines.push(label(
                "Forwarded",
                format!("http://localhost:{local}  (f stops)"),
                theme::GREEN,
            )),
            (Some(_), None) => lines.push(Line::styled(
                "⏎ forwards it to this device and opens it · f forwards only",
                theme::subtle(),
            )),
        }
        let key = format!("{}/{}", r.device, r.l.port);
        self.detail = Detail {
            key,
            title: format!("{} · {}", r.device, r.l.port),
            lines,
            height: self.detail.height,
            ..Default::default()
        };
    }

    // ------------------------------------------------------------ devices

    fn selected_paired(&mut self) -> Option<ServerEntry> {
        let s = self.selected_server().cloned();
        match s {
            Some(s) if s.paired() => Some(s),
            Some(s) if s.local => {
                self.toast(Level::Info, "Select another device");
                None
            }
            _ => {
                self.toast(Level::Info, "Select a paired device");
                None
            }
        }
    }

    /// `devcmd <args> [<device>]` in the background, for the selected device.
    fn device_command(&mut self, label: &str, args: &[&str], with_device: bool) {
        let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        if with_device {
            let Some(s) = self.selected_paired() else {
                return;
            };
            args.push(s.slug.unwrap_or_default());
        }
        let dir = self.cwd.clone();
        self.spawn(label, move || {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            match run_self(&dir, &refs) {
                Ok(msg) => JobResult::Done {
                    msg: if msg.is_empty() { "Done".into() } else { msg },
                    refresh: true,
                },
                Err(e) => JobResult::Failed(e.to_string()),
            }
        });
    }

    /// File browser: lists `path` (relative to the home directory) of `slug`.
    fn browse(&mut self, slug: String, device: String, path: String) {
        self.spawn("files", move || {
            let result = crate::browse::list(&slug, &path).map_err(|e| format!("{e:#}"));
            JobResult::Listing {
                slug,
                device,
                result,
            }
        });
    }

    fn show_listing(&mut self, slug: String, device: String, l: crate::browse::Listing) {
        let mut items = Vec::new();
        if !l.path.is_empty() {
            items.push(PickItem::new("..", "up", ".."));
        }
        for e in &l.entries {
            let label = if e.dir {
                format!("{}/", e.name)
            } else {
                e.name.clone()
            };
            let detail = if e.dir {
                if e.link { "→".into() } else { String::new() }
            } else {
                crate::sysinfo::human_bytes(e.size)
            };
            items.push(PickItem::new(
                label,
                detail,
                format!("{}:{}", if e.dir { "d" } else { "f" }, e.name),
            ));
        }
        if l.entries.is_empty() {
            items.push(PickItem::new("(empty)", "", ".."));
        }
        let title = format!("{device}: ~/{}", l.path);
        self.modal = Some(Modal::Pick {
            title,
            items,
            selected: 0,
            action: PickAction::Browse {
                slug,
                device,
                path: l.path,
            },
        });
    }

    /// Downloads a file or folder of `slug` into the download folder.
    fn fetch_remote(&mut self, slug: String, device: String, path: String) {
        let dest = crate::transfer::download_dir(&self.cfg);
        self.toast(Level::Info, format!("Fetching {path} from {device} …"));
        self.spawn("fetch", move || {
            match crate::browse::fetch_into(&slug, &path, &dest, &mut |_, _| {}) {
                Ok(saved) => JobResult::Done {
                    msg: format!(
                        "Fetched {} from {device} → {}",
                        path.rsplit('/').next().unwrap_or(&path),
                        saved
                            .first()
                            .cloned()
                            .unwrap_or_else(|| dest.display().to_string())
                    ),
                    refresh: false,
                },
                Err(e) => JobResult::Failed(format!("{e:#}")),
            }
        });
    }

    fn open_shares(&mut self, peer_id: &str, name: &str, selected: usize) {
        use crate::config::ShareKind as K;
        let notes = [
            (K::Builds, "build, test, run and remote commands here"),
            (K::Docker, "the Docker engine (equals root access)"),
            (K::Ports, "services on localhost here, debugging"),
            (K::Logs, "devcmd, container and service logs"),
            (K::Shell, "a shell as your user"),
            (K::Files, "send files into the download folder"),
            (K::Clipboard, "read and set the clipboard"),
            (K::Browse, "list and fetch files of the home directory"),
        ];
        let items = notes
            .iter()
            .map(|(k, note)| PickItem {
                label: k.name().to_string(),
                detail: note.to_string(),
                value: k.name().to_string(),
                on: Some(self.cfg.allows(*k, peer_id)),
            })
            .collect();
        self.modal = Some(Modal::Pick {
            title: format!("What {name} may use on this device"),
            items,
            selected,
            action: PickAction::Shares {
                peer_id: peer_id.to_string(),
            },
        });
    }

    fn pick_chosen(&mut self) {
        let Some(Modal::Pick {
            items,
            selected,
            action,
            title,
        }) = self.modal.take()
        else {
            return;
        };
        let Some(item) = items.get(selected) else {
            return;
        };
        let value = item.value.clone();
        match action {
            PickAction::Run(kind) => self.start_run(kind, &value),
            PickAction::Extra(a) => self.extra_pick(a, value),
            PickAction::Tool(f) => f(self, value),
            PickAction::LogDevice => {
                let (slug, device) = if value.is_empty() {
                    (None, self.cfg.device_name())
                } else {
                    (
                        Some(value.clone()),
                        self.cfg
                            .peer(&value)
                            .map(|p| p.name.clone())
                            .unwrap_or(value),
                    )
                };
                let cfg = self.cfg.clone();
                self.spawn("logs", move || {
                    let result = devtabs::log_sources(&cfg, slug.as_deref());
                    JobResult::LogSources {
                        slug,
                        device,
                        result,
                    }
                });
            }
            PickAction::LogSource { slug, device } => {
                let mut args = vec![
                    "logs".to_string(),
                    value.clone(),
                    "-f".into(),
                    "-n".into(),
                    "300".into(),
                ];
                if let Some(s) = &slug {
                    args.extend(["--on".to_string(), s.clone()]);
                }
                self.add_proc(
                    ProcKind::Logs,
                    format!("{} · {}", device, value.trim_start_matches("docker:")),
                    &args,
                );
            }
            PickAction::Browse { slug, device, path } => {
                // Keep browsing: the modal stays open while a download runs.
                let (keep_items, keep_action) = (
                    items
                        .iter()
                        .map(|i| PickItem {
                            label: i.label.clone(),
                            detail: i.detail.clone(),
                            value: i.value.clone(),
                            on: i.on,
                        })
                        .collect(),
                    PickAction::Browse {
                        slug: slug.clone(),
                        device: device.clone(),
                        path: path.clone(),
                    },
                );
                match value.split_once(':') {
                    _ if value == ".." => self.browse(slug, device, parent_path(&path)),
                    Some(("d", name)) => self.browse(slug, device, join_path(&path, name)),
                    Some((_, name)) => {
                        self.modal = Some(Modal::Pick {
                            title,
                            items: keep_items,
                            selected,
                            action: keep_action,
                        });
                        self.fetch_remote(slug, device, join_path(&path, name));
                    }
                    None => {}
                }
            }
            PickAction::Shares { peer_id } => {
                let Some(kind) = crate::config::ShareKind::ALL
                    .iter()
                    .copied()
                    .find(|k| k.name() == value)
                else {
                    return;
                };
                self.reload_config();
                let on = !self.cfg.allows(kind, &peer_id);
                let (all_on, devices) = self.cfg.share(kind);
                if !on && all_on && devices.is_empty() {
                    // Shared with every device: keep the others, drop this one.
                    let others: Vec<String> = self
                        .cfg
                        .peers
                        .iter()
                        .map(|p| p.id.clone())
                        .filter(|id| *id != peer_id)
                        .collect();
                    self.cfg.set_share(kind, false, &[]);
                    if !others.is_empty() {
                        self.cfg.set_share(kind, true, &others);
                    }
                } else {
                    self.cfg.set_share(kind, on, std::slice::from_ref(&peer_id));
                }
                if let Err(e) = self.cfg.save() {
                    self.toast(Level::Error, e.to_string());
                }
                let name = title
                    .trim_start_matches("What ")
                    .split(" may use")
                    .next()
                    .unwrap_or("")
                    .to_string();
                self.open_shares(&peer_id, &name, selected);
            }
        }
    }

    // ------------------------------------------------------------ run tab

    fn run_dir(&self) -> PathBuf {
        self.repo.clone().unwrap_or_else(|| self.cwd.clone())
    }

    fn add_proc(&mut self, kind: ProcKind, title: String, args: &[String]) {
        match Proc::start(kind, title, &self.run_dir(), args) {
            Ok(p) => self.push_proc(p),
            Err(e) => self.toast(Level::Error, e),
        }
    }

    /// Shows a started process as a Run entry.
    fn push_proc(&mut self, p: Proc) {
        self.procs.push(p);
        self.proc_pane.set_len(self.procs.len());
        self.proc_pane.select(self.procs.len() - 1);
        self.set_tab(Tab::Run);
        self.proc_shown = (usize::MAX, 0, false);
        self.reload_detail(true);
    }

    /// Device picker for build/test/debug.
    fn pick_run_device(&mut self, kind: ProcKind) {
        let mut items = Vec::new();
        if kind != ProcKind::Debug {
            items.push(PickItem::new(
                "default",
                "the only build device, or this one",
                "",
            ));
        }
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                if p.addr.is_empty() { "offline?" } else { "" },
                p.slug.clone(),
            ));
        }
        if kind != ProcKind::Debug {
            items.push(PickItem::new(
                "all",
                "this device and every build device at once",
                "all",
            ));
        }
        if items.is_empty() {
            return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
        }
        let what = self.repo_name.clone();
        self.modal = Some(Modal::Pick {
            title: format!("{} {what} on …", kind.label()),
            items,
            selected: 0,
            action: PickAction::Run(kind),
        });
    }

    fn start_run(&mut self, kind: ProcKind, device: &str) {
        let mut args = vec![kind.label().to_string()];
        if !device.is_empty() {
            args.extend(["--on".to_string(), device.to_string()]);
        }
        if kind == ProcKind::Debug {
            args.push("--vscode".into());
        }
        let on = if device.is_empty() {
            "default".to_string()
        } else {
            self.cfg
                .peer(device)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| device.to_string())
        };
        self.add_proc(kind, format!("{} · {on}", self.repo_name), &args);
    }

    /// `devcmd up` for the project's .devcmd.toml (x stops it and its forwards).
    fn start_up(&mut self) {
        let dir = self.run_dir();
        if crate::up::find(&dir).is_none() {
            self.toast(
                Level::Info,
                "No .devcmd.toml here – devcmd up --init writes one",
            );
            return;
        }
        self.add_proc(ProcKind::Up, self.repo_name.clone(), &["up".to_string()]);
    }

    fn pick_log_device(&mut self) {
        let mut items = vec![PickItem::new(
            format!("{} (this device)", self.cfg.device_name()),
            "",
            "",
        )];
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                "needs `devcmd allow logs` there",
                p.slug.clone(),
            ));
        }
        self.modal = Some(Modal::Pick {
            title: "Read logs on …".into(),
            items,
            selected: 0,
            action: PickAction::LogDevice,
        });
    }

    fn proc_state(&self) -> (usize, usize, bool) {
        let i = self.proc_pane.selected();
        match self.procs.get(i) {
            Some(p) => (i, p.len(), p.running()),
            None => (usize::MAX, 0, false),
        }
    }

    fn load_proc_detail(&mut self, force: bool) {
        let state = self.proc_state();
        if state == self.proc_shown && !force {
            return;
        }
        let new_proc = state.0 != self.proc_shown.0;
        self.proc_shown = state;
        let Some(p) = self.procs.get(state.0) else {
            let lines = vec![
                Line::styled("Nothing started yet.", theme::subtle()),
                Line::raw(""),
                Line::styled(
                    "b build · t test · d debug – on a device of your choice, or all",
                    theme::subtle(),
                ),
                Line::styled(
                    "L logs of the devcmd service, containers or services, here or there",
                    theme::subtle(),
                ),
                Line::styled(
                    "u devcmd up: the environment from .devcmd.toml (compose, ports, logs)",
                    theme::subtle(),
                ),
                Line::styled(
                    "v dev server on another device – edits sync live, ports are forwarded",
                    theme::subtle(),
                ),
                Line::styled(
                    "a project actions: pre-push hooks, .env sync, stash to a device, build cache",
                    theme::subtle(),
                ),
            ];
            self.detail = Detail {
                title: "Output".into(),
                lines,
                height: self.detail.height,
                ..Default::default()
            };
            return;
        };
        let at_end =
            new_proc || self.detail.scroll + self.detail.height + 1 >= self.detail.lines.len();
        let lines: Vec<Line<'static>> = p
            .lines
            .lock()
            .map(|l| l.iter().map(|t| output_line(t)).collect())
            .unwrap_or_default();
        let lines = if p.kind == ProcKind::Dev {
            projectactions::dev_header(&p.lines)
                .into_iter()
                .chain(lines)
                .collect()
        } else {
            lines
        };
        let title = format!("{} · {}", p.kind.label(), p.title);
        let scroll = if new_proc { 0 } else { self.detail.scroll };
        self.detail = Detail {
            key: format!("proc{}", state.0),
            title,
            lines,
            scroll,
            height: self.detail.height,
            ..Default::default()
        };
        self.detail
            .scroll_by(if at_end { isize::MAX / 2 } else { 0 });
    }

    fn run_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('b') => return self.pick_run_device(ProcKind::Build),
            KeyCode::Char('t') => return self.pick_run_device(ProcKind::Test),
            KeyCode::Char('d') => return self.pick_run_device(ProcKind::Debug),
            KeyCode::Char('L') => return self.pick_log_device(),
            KeyCode::Char('u') => return self.start_up(),
            KeyCode::Char('v') => return self.pick_dev_device(),
            KeyCode::Char('a') => return self.open_project_actions(),
            KeyCode::Char('o')
                if self
                    .procs
                    .get(self.proc_pane.selected())
                    .is_some_and(|p| p.kind == ProcKind::Dev) =>
            {
                return self.open_dev_url();
            }
            _ => {}
        }
        let i = self.proc_pane.selected();
        if i >= self.procs.len() {
            return;
        }
        match key.code {
            KeyCode::Char('x') => {
                self.procs[i].stop();
                self.toast(Level::Info, "Stopping … (x again kills it)");
            }
            KeyCode::Char('D') => {
                self.procs.remove(i);
                self.proc_pane.set_len(self.procs.len());
                self.proc_shown = (usize::MAX, 0, false);
                self.reload_detail(true);
            }
            KeyCode::Char('r') => {
                // Run the same again.
                let p = &self.procs[i];
                let (kind, title) = (p.kind, p.title.clone());
                let args: Vec<String> = p
                    .lines
                    .lock()
                    .ok()
                    .and_then(|l| l.first().cloned())
                    .map(|c| shell_words(c.trim_start_matches("$ devcmd ")))
                    .unwrap_or_default();
                if !args.is_empty() {
                    self.add_proc(kind, title, &args);
                }
            }
            KeyCode::Enter => {
                self.focus = Focus::Detail;
                self.detail.scroll_by(isize::MAX / 2);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ clean tab

    fn scan_clean(&mut self) {
        if self.clean_roots.is_empty() {
            self.clean_roots = devtabs::clean_roots(&self.cfg, &self.cwd);
        }
        let roots = self.clean_roots.clone();
        let caches = self.clean_caches;
        self.spawn("scanning", move || {
            JobResult::CleanScan(crate::clean::entries(&roots, caches))
        });
    }

    pub fn visible_clean(&self) -> Vec<&crate::clean::Entry> {
        self.clean_entries
            .iter()
            .filter(|e| e.age.is_none_or(|a| a >= self.clean_min_age))
            .collect()
    }

    fn load_clean_detail(&mut self) {
        use crate::sysinfo::human_bytes;
        let visible = self.visible_clean();
        let total: u64 = visible.iter().map(|e| e.size).sum();
        let marked: Vec<&&crate::clean::Entry> = visible
            .iter()
            .filter(|e| self.clean_marked.contains(&e.label))
            .collect();
        let marked_size: u64 = marked.iter().map(|e| e.size).sum();
        let label = |k: &str, v: String, c| {
            Line::from(vec![
                Span::styled(format!("{k:<13}"), theme::subtle()),
                Span::styled(v, ratatui::style::Style::new().fg(c)),
            ])
        };
        let stats = crate::sysinfo::stats();
        let mut lines = vec![label(
            "Disk free",
            if stats.disk_free > 0 {
                human_bytes(stats.disk_free)
            } else {
                "?".into()
            },
            if stats.disk_free > 0 && stats.disk_free < 10_000_000_000 {
                theme::RED
            } else {
                theme::GREEN
            },
        )];
        lines.push(label(
            "Found",
            format!("{} in {} folder(s)", human_bytes(total), visible.len()),
            theme::TEXT,
        ));
        if !marked.is_empty() {
            lines.push(label(
                "Marked",
                format!(
                    "{} in {} – D deletes",
                    human_bytes(marked_size),
                    marked.len()
                ),
                theme::PEACH,
            ));
        }
        lines.push(label(
            "Older than",
            if self.clean_min_age == 0 {
                "any age (o changes)".into()
            } else {
                format!("{} days (o changes)", self.clean_min_age)
            },
            theme::TEXT,
        ));
        lines.push(Line::raw(""));
        lines.push(Line::styled("Folders", theme::bold(theme::MAUVE)));
        for r in &self.clean_roots {
            lines.push(Line::raw(format!("  {}", r.display())));
        }
        lines.push(Line::raw(""));
        let c = &self.cfg.clean;
        if c.auto {
            lines.push(label(
                "Automatic",
                format!(
                    "on – projects untouched for {} days, every 6 hours",
                    c.older_than_days.unwrap_or(30)
                ),
                theme::GREEN,
            ));
            for p in &c.paths {
                lines.push(Line::raw(format!("  {}", p.display())));
            }
        } else {
            lines.push(label(
                "Automatic",
                "off – A turns it on for the folders above".into(),
                theme::SUBTLE,
            ));
        }
        if let Some(e) = self.visible_clean().get(self.clean_pane.selected()) {
            lines.push(Line::raw(""));
            lines.push(Line::styled("Selected", theme::bold(theme::MAUVE)));
            lines.push(label(
                "What",
                format!("{} · {}", e.kind, e.label),
                theme::TEXT,
            ));
            lines.push(label("Size", human_bytes(e.size), theme::TEXT));
            if let Some(a) = e.age {
                lines.push(label("Untouched", format!("{a} days"), theme::TEXT));
            }
            if let crate::clean::Clear::Dir(p) = &e.clear {
                lines.push(label("Path", p.display().to_string(), theme::SUBTLE));
            }
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "Everything listed is rebuilt or reinstalled when needed.",
            theme::subtle(),
        ));
        self.detail = Detail {
            title: "Disk".into(),
            lines,
            height: self.detail.height,
            ..Default::default()
        };
    }

    fn clean_key(&mut self, key: KeyEvent) {
        if self.storage.on {
            return self.storage_key(key);
        }
        match key.code {
            KeyCode::Char('s') => return self.toggle_storage(),
            KeyCode::Char('r') => return self.scan_clean(),
            KeyCode::Char('o') => {
                self.clean_min_age = match self.clean_min_age {
                    0 => 30,
                    30 => 90,
                    90 => 180,
                    _ => 0,
                };
                self.clean_pane.set_len(self.visible_clean().len());
            }
            KeyCode::Char('c') => {
                self.clean_caches = !self.clean_caches;
                return self.scan_clean();
            }
            KeyCode::Char('p') => {
                return self.input(
                    "Add folder",
                    "Folder with projects to scan",
                    "~/",
                    InputAction::CleanPath,
                );
            }
            KeyCode::Char('A') => {
                let roots: Vec<String> = self
                    .clean_roots
                    .iter()
                    .map(|r| r.display().to_string())
                    .collect();
                let days = if self.clean_min_age > 0 {
                    self.clean_min_age
                } else {
                    self.cfg.clean.older_than_days.unwrap_or(30) as u64
                };
                let on = !self.cfg.clean.auto;
                let dir = self.cwd.clone();
                self.spawn("clean", move || {
                    let mut last = Ok(String::new());
                    if on {
                        for r in &roots {
                            last = run_self(
                                &dir,
                                &[
                                    "clean",
                                    "--auto",
                                    "on",
                                    r,
                                    "--older-than",
                                    &days.to_string(),
                                ],
                            );
                            if last.is_err() {
                                break;
                            }
                        }
                    } else {
                        last = run_self(&dir, &["clean", "--auto", "off"]);
                    }
                    match last {
                        Ok(_) if on => JobResult::Done {
                            msg: format!("Automatic cleanup on ({days} days)"),
                            refresh: true,
                        },
                        Ok(_) => JobResult::Done {
                            msg: "Automatic cleanup off".into(),
                            refresh: true,
                        },
                        Err(e) => JobResult::Failed(e.to_string()),
                    }
                });
            }
            KeyCode::Char(' ') => {
                if let Some(label) = self
                    .visible_clean()
                    .get(self.clean_pane.selected())
                    .map(|e| e.label.clone())
                {
                    if !self.clean_marked.remove(&label) {
                        self.clean_marked.insert(label);
                    }
                    self.move_selection(ListId::Clean, 1);
                }
            }
            KeyCode::Char('a') => {
                let labels: Vec<String> = self
                    .visible_clean()
                    .iter()
                    .filter(|e| e.age.is_some())
                    .map(|e| e.label.clone())
                    .collect();
                if labels.iter().all(|l| self.clean_marked.contains(l)) {
                    self.clean_marked.clear();
                } else {
                    self.clean_marked.extend(labels);
                }
            }
            KeyCode::Char('D') => {
                let mut list: Vec<crate::clean::Entry> = self
                    .visible_clean()
                    .into_iter()
                    .filter(|e| self.clean_marked.contains(&e.label))
                    .cloned()
                    .collect();
                if list.is_empty() {
                    list.extend(
                        self.visible_clean()
                            .get(self.clean_pane.selected())
                            .map(|e| (*e).clone()),
                    );
                }
                if list.is_empty() {
                    return;
                }
                let size: u64 = list.iter().map(|e| e.size).sum();
                let what = if list.len() == 1 {
                    list[0].label.clone()
                } else {
                    format!("{} folders/caches", list.len())
                };
                self.confirm(
                    "Delete build output",
                    &format!(
                        "Delete {what} ({})? It is rebuilt or reinstalled when needed.",
                        crate::sysinfo::human_bytes(size)
                    ),
                    ConfirmAction::CleanDelete(list),
                    true,
                );
            }
            _ => {}
        }
        self.reload_detail(true);
    }

    /// URL of `row` on this device, forwarding remote ports first.
    fn port_url(&mut self, row: &PortRow, forward: bool) -> Option<String> {
        let Some(slug) = row.slug.clone() else {
            return Some(format!("http://localhost:{}", row.l.port));
        };
        if let Some(local) = self.forwarded(row) {
            return Some(format!("http://localhost:{local}"));
        }
        if !forward {
            return None;
        }
        match crate::tunnel::Forwarding::start(&slug, row.l.port, row.l.port) {
            Ok(f) => {
                let local = f.local;
                self.forwards.insert((slug, row.l.port), f);
                self.toast(
                    Level::Success,
                    format!("localhost:{local} → {} port {}", row.device, row.l.port),
                );
                Some(format!("http://localhost:{local}"))
            }
            Err(e) => {
                self.toast(Level::Error, format!("{e:#}"));
                None
            }
        }
    }

    fn ports_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('a') => {
                self.ports_all = !self.ports_all;
                self.port_pane.set_len(self.visible_ports().len());
                self.reload_detail(true);
                return;
            }
            KeyCode::Char('r') => {
                self.dev_forced = true;
                return self.load_dev_tab(Tab::Ports);
            }
            _ => {}
        }
        let Some(row) = self.selected_port() else {
            return;
        };
        match key.code {
            KeyCode::Enter | KeyCode::Char('o') => {
                if let Some(url) = self.port_url(&row, true)
                    && let Err(e) = devtabs::open_url(&url)
                {
                    self.toast(Level::Error, e);
                }
            }
            KeyCode::Char('f') => match &row.slug {
                None => self.toast(Level::Info, "Runs on this device – nothing to forward"),
                Some(slug) => {
                    if let Some(f) = self.forwards.remove(&(slug.clone(), row.l.port)) {
                        self.toast(
                            Level::Info,
                            format!("Stopped forwarding localhost:{}", f.local),
                        );
                    } else {
                        self.port_url(&row, true);
                    }
                }
            },
            KeyCode::Char('y') => match self.port_url(&row, false) {
                Some(url) => {
                    copy_to_clipboard(&url);
                    self.toast(Level::Info, format!("{url} copied"));
                }
                None => self.toast(Level::Info, "Not forwarded yet – f forwards it"),
            },
            _ => {}
        }
        self.reload_detail(true);
    }

    fn start_pairing(&mut self) {
        self.ensure_server();
        self.reload_config();
        match crate::peers::start_pairing() {
            Ok(code) => {
                let known = self.cfg.peers.iter().map(|p| p.id.clone()).collect();
                self.modal = Some(Modal::Pairing { code, known });
            }
            Err(e) => self.toast(Level::Error, e.to_string()),
        }
    }

    /// While the pairing code is shown: close the dialog once a device paired.
    fn check_pairing(&mut self) -> bool {
        let Some(Modal::Pairing { known, .. }) = &self.modal else {
            return false;
        };
        let Ok(cfg) = crate::config::Config::load() else {
            return false;
        };
        if let Some(p) = cfg.peers.iter().find(|p| !known.contains(&p.id)) {
            let name = p.name.clone();
            self.cfg = cfg;
            self.modal = None;
            self.toast(Level::Success, format!("Paired with {name}"));
            self.rebuild_servers();
            self.scan_network();
            return true;
        }
        if crate::peers::pairing_secs_left().is_none() {
            self.modal = None;
            self.toast(Level::Info, "Pairing code expired");
            return true;
        }
        false
    }

    fn clone_selected(&mut self) {
        let Some(base) = self.selected_server().map(|s| device_base(&self.cfg, s)) else {
            return;
        };
        let Some(r) = self.remote_repos.get(self.repo_pane.selected()).cloned() else {
            return;
        };
        let dir = self
            .repo
            .as_ref()
            .and_then(|r| r.parent())
            .unwrap_or(&self.cwd)
            .to_path_buf();
        let target = dir.join(
            r.name
                .trim_end_matches(".git")
                .rsplit('/')
                .next()
                .unwrap_or("repo"),
        );
        self.input(
            "Clone repository",
            &format!("Clone {} into", r.name),
            &target.to_string_lossy(),
            InputAction::ClonePath {
                url: format!("{base}/{}", r.name),
            },
        );
    }

    // ------------------------------------------------------------ modals

    fn input(&mut self, title: &str, hint: &str, value: &str, action: InputAction) {
        self.modal = Some(Modal::Input {
            title: title.into(),
            editor: Editor::new(value, false),
            action,
            hint: hint.into(),
        });
    }

    fn confirm(&mut self, title: &str, message: &str, action: ConfirmAction, danger: bool) {
        self.modal = Some(Modal::Confirm {
            title: title.into(),
            message: message.into(),
            action,
            danger,
        });
    }

    fn modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        match modal {
            Modal::Output { scroll, lines, .. } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    *scroll = (*scroll + 1).min(lines.len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                _ => self.modal = None,
            },
            Modal::Pick {
                items,
                selected,
                action: PickAction::Browse { slug, device, path },
                ..
            } if matches!(
                key.code,
                KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h' | 'd')
            ) =>
            {
                let (slug, device, path) = (slug.clone(), device.clone(), path.clone());
                let value = items
                    .get(*selected)
                    .map(|i| i.value.clone())
                    .unwrap_or_default();
                if key.code == KeyCode::Char('d') {
                    if let Some((_, name)) = value.split_once(':') {
                        self.fetch_remote(slug, device, join_path(&path, name));
                    }
                } else if !path.is_empty() {
                    self.browse(slug, device, parent_path(&path));
                }
            }
            Modal::Pick {
                items, selected, ..
            } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected = (*selected + 1).min(items.len().saturating_sub(1))
                }
                KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
                KeyCode::Home | KeyCode::Char('g') => *selected = 0,
                KeyCode::End | KeyCode::Char('G') => *selected = items.len().saturating_sub(1),
                KeyCode::Enter | KeyCode::Char(' ') => self.pick_chosen(),
                KeyCode::Esc | KeyCode::Char('q') => self.modal = None,
                _ => {}
            },
            Modal::Pairing { .. } => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    crate::peers::cancel_pairing();
                    self.modal = None;
                }
            }
            Modal::Confirm { .. } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    if let Some(Modal::Confirm { action, .. }) = self.modal.take() {
                        self.run_confirm(action);
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    self.modal = None
                }
                _ => {}
            },
            Modal::Input { editor, .. } => match key.code {
                KeyCode::Esc => self.modal = None,
                KeyCode::Enter => {
                    if let Some(Modal::Input { editor, action, .. }) = self.modal.take() {
                        self.run_input(action, editor.text().trim().to_string());
                    }
                }
                _ => {
                    editor.handle_key(key);
                }
            },
            Modal::Commit { editor, amend } => match key.code {
                KeyCode::Esc => {
                    self.commit_draft = editor.text();
                    if *amend
                        && self
                            .repo
                            .as_ref()
                            .and_then(|r| git::last_commit_message(r))
                            .as_deref()
                            == Some(self.commit_draft.as_str())
                    {
                        self.commit_draft.clear();
                    }
                    self.modal = None;
                }
                KeyCode::Char('s') if ctrl => self.submit_commit(),
                KeyCode::Enter if ctrl || key.modifiers.contains(KeyModifiers::ALT) => {
                    self.submit_commit()
                }
                KeyCode::Char('a') if ctrl => {
                    *amend = !*amend;
                    if *amend
                        && editor.is_empty()
                        && let Some(m) =
                            self.repo.as_ref().and_then(|r| git::last_commit_message(r))
                    {
                        editor.set_text(&m);
                    }
                }
                _ => {
                    editor.handle_key(key);
                }
            },
        }
    }

    fn submit_commit(&mut self) {
        let Some(Modal::Commit { editor, amend }) = &self.modal else {
            return;
        };
        if editor.is_empty() {
            return self.toast(Level::Error, "Commit message is empty");
        }
        let (msg, amend) = (editor.text(), *amend);
        let Some(repo) = self.repo.clone() else {
            return;
        };
        self.modal = None;
        if git::config_bool(&repo, "commit.gpgsign") {
            // Signing may need a pinentry prompt: run in the real terminal.
            let mut args = vec![
                "git".to_string(),
                "commit".into(),
                "--cleanup=strip".into(),
                "-m".into(),
                msg.clone(),
            ];
            if amend {
                args.push("--amend".into());
            }
            self.commit_draft.clear();
            self.pending = Some(Effect::Command {
                dir: repo,
                args,
                refresh: true,
            });
            return;
        }
        match git::commit(&repo, &msg, amend) {
            Ok(out) => {
                self.commit_draft.clear();
                let first = out.lines().next().unwrap_or("Committed").to_string();
                self.toast(Level::Success, first);
                self.after_change();
            }
            Err(e) => {
                self.commit_draft = msg;
                self.show_error(&e.to_string());
            }
        }
    }

    fn run_input(&mut self, action: InputAction, value: String) {
        let repo = self.repo.clone();
        match action {
            InputAction::GitX(a) => super::gitx::on_input(self, a, value),
            InputAction::Tool(f) => f(self, value),
            InputAction::SendFiles { .. } | InputAction::CleanPath if value.is_empty() => {}
            InputAction::SendFiles { to } => {
                let paths: Vec<String> = shell_words(&value)
                    .into_iter()
                    .map(|p| util::expand_tilde(&p))
                    .collect();
                let dir = self.cwd.clone();
                self.spawn("send", move || {
                    let mut args = vec!["send".to_string()];
                    args.extend(paths);
                    args.extend(["--to".to_string(), to]);
                    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    match run_self(&dir, &refs) {
                        Ok(msg) => JobResult::Done {
                            msg: if msg.is_empty() { "Sent".into() } else { msg },
                            refresh: false,
                        },
                        Err(e) => JobResult::Failed(e.to_string()),
                    }
                });
            }
            InputAction::CleanPath => {
                let p = PathBuf::from(util::expand_tilde(&value));
                if !p.is_dir() {
                    return self.toast(Level::Error, format!("{} is not a folder", p.display()));
                }
                let p = p.canonicalize().unwrap_or(p);
                if !self.clean_roots.contains(&p) {
                    self.clean_roots.push(p);
                }
                self.scan_clean();
            }
            InputAction::NewBranch | InputAction::BranchAt(_) if value.is_empty() => {}
            InputAction::NewBranch => {
                let Some(repo) = repo else { return };
                let res = git::run_verbose(&repo, &["switch", "-c", &value]);
                self.report(res, &format!("Created and switched to {value}"));
            }
            InputAction::BranchAt(rev) => {
                let Some(repo) = repo else { return };
                let res = git::run_verbose(&repo, &["branch", &value, &rev]);
                self.report(res, &format!("Created branch {value} at {rev}"));
            }
            InputAction::WorktreeBranch => {
                let Some(repo) = repo else { return };
                if value.is_empty() {
                    return;
                }
                let path = git::default_worktree_path(&repo, &value);
                self.input(
                    "New worktree",
                    &format!("Path for worktree of {value}"),
                    &path.to_string_lossy(),
                    InputAction::WorktreePath { branch: value },
                );
            }
            InputAction::WorktreePath { branch } => {
                let Some(repo) = repo else { return };
                if value.is_empty() {
                    return;
                }
                let res = git::add_worktree(&repo, &value, &branch);
                self.report(res, &format!("Worktree for {branch} created at {value}"));
                if self.tab != Tab::Worktrees {
                    self.set_tab(Tab::Worktrees);
                }
                if let Some(i) = self
                    .worktrees
                    .iter()
                    .position(|w| w.path == value || w.branch.as_deref() == Some(&branch))
                {
                    self.wt_pane.select(i);
                    self.reload_detail(false);
                }
            }
            InputAction::StashSave => {
                let Some(repo) = repo else { return };
                let mut args = vec!["stash", "push", "--include-untracked"];
                if !value.is_empty() {
                    args.extend(["-m", &value]);
                }
                let res = git::run_verbose(&repo, &args);
                self.report(res, "Changes stashed");
            }
            InputAction::Login { url } => {
                if value.is_empty() {
                    return;
                }
                let ep = crate::tls::Endpoint::plain(
                    util::host_port(&url).unwrap_or_default(),
                    Some(value.clone()),
                );
                match server::fetch_info(&ep) {
                    Ok(info) => {
                        if let Some(hp) = util::host_port(&url) {
                            self.cfg.servers.insert(
                                hp,
                                crate::config::KnownServer {
                                    token: value,
                                    name: Some(info.name.clone()),
                                },
                            );
                            if let Err(e) = self.cfg.save() {
                                return self.toast(Level::Error, e.to_string());
                            }
                        }
                        self.toast(Level::Success, format!("Logged in to {}", info.name));
                        self.rebuild_servers();
                        self.load_repos_for_selection();
                    }
                    Err(e) => self.toast(Level::Error, e.to_string()),
                }
            }
            InputAction::PairCode => {
                if value.is_empty() {
                    return;
                }
                self.ensure_server();
                self.spawn("pair", move || {
                    JobResult::Paired(
                        crate::peers::join(&value, None)
                            .map(|p| p.name)
                            .map_err(|e| e.to_string()),
                    )
                });
            }
            InputAction::Share { url } => {
                let name = if value.ends_with(".git") {
                    value
                } else {
                    format!("{value}.git")
                };
                if !util::valid_repo_name(&name) {
                    return self.toast(Level::Error, format!("Invalid repository name {name}"));
                }
                let remote_url = format!("{url}/{name}");
                let remote = match self.selected_server() {
                    Some(s) if s.local => "lan".to_string(),
                    Some(s) => s.slug.clone().unwrap_or_else(|| util::slug(&s.name)),
                    None => "lan".to_string(),
                };
                self.spawn_git("share", "Shared", move |r| {
                    git::share(r, &remote, &remote_url)
                        .map(|_| format!("remote '{remote}' → {remote_url}"))
                });
            }
            InputAction::ClonePath { url } => {
                if value.is_empty() {
                    return;
                }
                let target = PathBuf::from(&value);
                self.spawn("clone", move || match git::clone(&url, &target) {
                    Ok(_) => JobResult::Done {
                        msg: format!("Cloned into {}", target.display()),
                        refresh: false,
                    },
                    Err(e) => JobResult::Failed(e.to_string()),
                });
            }
        }
    }

    fn run_confirm(&mut self, action: ConfirmAction) {
        if let ConfirmAction::Tool(f) = action {
            return f(self);
        }
        if let ConfirmAction::Extra(a) = action {
            return self.extra_confirm(a);
        }
        if let ConfirmAction::GitX(a) = action {
            return super::gitx::on_confirm(self, a);
        }
        if let ConfirmAction::CleanDelete(list) = action {
            self.clean_marked.clear();
            self.spawn("clean", move || {
                let mut freed = 0;
                let mut errors = Vec::new();
                for e in &list {
                    match crate::clean::delete(e) {
                        Ok(n) => freed += n,
                        Err(err) => errors.push(format!("{err:#}")),
                    }
                }
                JobResult::CleanDone { freed, errors }
            });
            return;
        }
        if let ConfirmAction::Unpair { id, name } = &action {
            match crate::peers::unpair(id) {
                Ok(_) => self.toast(Level::Success, format!("{name} is no longer paired")),
                Err(e) => self.toast(Level::Error, e.to_string()),
            }
            self.reload_config();
            self.rebuild_servers();
            return;
        }
        if let ConfirmAction::TakeOther(vc) = action {
            let (v, c) = *vc;
            return self.spawn_resolve(v, c, Choice::Other, None);
        }
        if let ConfirmAction::GitInit = action {
            let res = git::run_verbose(&self.cwd, &["init"]);
            if res.is_ok() {
                self.repo = git::repo_root(&self.cwd).ok();
                self.tab = Tab::Status;
            }
            return self.report(res, "Initialised empty repository");
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        match action {
            ConfirmAction::Discard(f) => {
                let res = git::discard(&repo, &f).map(|_| String::new());
                self.report(res, &format!("Discarded {}", f.path));
            }
            ConfirmAction::DiscardAll => {
                let res = git::run_verbose(&repo, &["reset", "--hard", "-q"])
                    .and_then(|_| git::run_verbose(&repo, &["clean", "-fd", "-q"]));
                self.report(res, "Working tree reset");
            }
            ConfirmAction::DeleteBranch { name, force } => {
                let res =
                    git::run_verbose(&repo, &["branch", if force { "-D" } else { "-d" }, &name]);
                if res
                    .as_ref()
                    .is_err_and(|e| e.to_string().contains("not fully merged"))
                {
                    self.toast(
                        Level::Error,
                        format!("{name} is not fully merged – press X to force delete"),
                    );
                    return;
                }
                self.report(res, &format!("Deleted {name}"));
            }
            ConfirmAction::Merge(b) => {
                let res = git::run_verbose(&repo, &["merge", "--no-edit", &b]);
                self.report(res, &format!("Merged {b}"));
            }
            ConfirmAction::Rebase(b) => {
                let res = git::run_verbose(&repo, &["rebase", &b]);
                self.report(res, &format!("Rebased onto {b}"));
            }
            ConfirmAction::RemoveWorktree { path, force } => {
                let mut args = vec!["worktree", "remove"];
                if force {
                    args.push("--force");
                }
                args.push(&path);
                let res = git::run_verbose(&repo, &args);
                if res
                    .as_ref()
                    .is_err_and(|e| e.to_string().contains("--force"))
                {
                    self.toast(
                        Level::Error,
                        "Worktree has local changes – press X to force remove",
                    );
                    return;
                }
                self.report(res, "Worktree removed");
            }
            ConfirmAction::PruneWorktrees => {
                let res = git::run_verbose(&repo, &["worktree", "prune", "-v"]);
                self.report(res, "Pruned worktrees");
            }
            ConfirmAction::DropStash(r) => {
                let res = git::run_verbose(&repo, &["stash", "drop", &r]);
                self.report(res, &format!("Dropped {r}"));
            }
            ConfirmAction::PopStash(r) => {
                let res = git::run_verbose(&repo, &["stash", "pop", &r]);
                self.report(res, &format!("Popped {r}"));
            }
            ConfirmAction::CheckoutCommit(h) => {
                let res = git::run_verbose(&repo, &["switch", "--detach", &h]);
                self.report(res, &format!("HEAD is now at {h}"));
            }
            ConfirmAction::Revert(h) => {
                let res = git::run_verbose(&repo, &["revert", "--no-edit", &h]);
                self.report(res, &format!("Reverted {h}"));
            }
            ConfirmAction::GitInit
            | ConfirmAction::TakeOther(_)
            | ConfirmAction::Unpair { .. }
            | ConfirmAction::CleanDelete(_)
            | ConfirmAction::Extra(_)
            | ConfirmAction::GitX(_)
            | ConfirmAction::Tool(_) => unreachable!(),
        }
    }

    // ------------------------------------------------------------ mouse

    pub fn on_mouse(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(pos))
            .map(|(r, h)| (*r, *h));
        match m.kind {
            MouseEventKind::Down(MouseButton::Left)
                if self.modal.is_none()
                    && !self.help
                    && matches!(hit, Some((_, Hit::Divider | Hit::Edge))) =>
            {
                self.drag = match hit {
                    Some((_, Hit::Edge)) => Some(Drag::Sidebar),
                    _ => self.divider.map(Drag::Split),
                };
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag_to(m.column, m.row, false),
            MouseEventKind::Up(MouseButton::Left) if self.drag.is_some() => {
                self.drag_to(m.column, m.row, true);
                self.drag = None;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let double = self.last_click.is_some_and(|(t, x, y)| {
                    t.elapsed() < Duration::from_millis(400) && x == m.column && y == m.row
                });
                self.last_click = Some((Instant::now(), m.column, m.row));
                if self.help {
                    self.help = false;
                    return;
                }
                let Some((rect, hit)) = hit else {
                    // A click outside closes the launcher.
                    self.launcher = None;
                    return;
                };
                match hit {
                    Hit::Key(code, mods) => self.press_hint(code, mods),
                    Hit::Editor => match self.modal.as_mut() {
                        Some(Modal::Commit { editor, .. }) | Some(Modal::Input { editor, .. }) => {
                            editor.click(self.editor_area, m.column, m.row)
                        }
                        _ => {}
                    },
                    Hit::Launcher(i) => self.launcher_click(i),
                    Hit::Picker(i) => self.picker_click(i),
                    _ if self.modal.is_some() => {}
                    Hit::Tab(t) => self.set_tab(t),
                    Hit::Tool(id) => {
                        self.sidebar.focused = false;
                        if let Some(t) = super::tools::find(id) {
                            self.open_tool(t)
                        }
                    }
                    Hit::Group(i) => sidebar::toggle_group(self, i),
                    Hit::Action(a) => self.run_action(a),
                    Hit::Fold(tab) => gitview::fold(self, tab),
                    Hit::Divider | Hit::Edge => {}
                    Hit::Detail => self.focus = Focus::Detail,
                    Hit::Pane(detail) => {
                        self.focus = if detail { Focus::Detail } else { Focus::List }
                    }
                    Hit::Start(i) => start::click(self, i, double),
                    Hit::List(id) => {
                        // Another panel of the Git tool: focus it first.
                        if let Some(p) = gitview::panel_of(id)
                            .filter(|p| *p != self.tab && gitview::is_panel(self.tab))
                        {
                            gitview::switch(self, p);
                        }
                        let inner_y = rect.y;
                        let offset = self.pane_mut(id).state.offset();
                        let row = (m.row - inner_y) as usize + offset;
                        if row >= self.pane_mut(id).len {
                            return;
                        }
                        if id == ListId::Status
                            && !matches!(self.status_rows.get(row), Some(StatusRow::File(_)))
                        {
                            return;
                        }
                        self.focus = if id == ListId::Repos {
                            Focus::Detail
                        } else {
                            Focus::List
                        };
                        let changed = self.pane_mut(id).selected() != row;
                        self.pane_mut(id).select(row);
                        if changed {
                            self.after_selection(id, 0);
                        }
                        if double {
                            self.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let delta: isize = if m.kind == MouseEventKind::ScrollDown {
                    3
                } else {
                    -3
                };
                if self.launcher.is_some() || self.picker.is_some() {
                    return self.overlay_scroll(delta.signum());
                }
                match self.modal.as_mut() {
                    Some(Modal::Output { scroll, lines, .. }) => {
                        *scroll = (*scroll as isize + delta)
                            .clamp(0, lines.len().saturating_sub(1) as isize)
                            as usize;
                        return;
                    }
                    Some(_) => return,
                    None => {}
                }
                if self.gx.view.is_some() {
                    return super::gitx::scroll(self, delta);
                }
                match hit.map(|(_, h)| h) {
                    Some(Hit::Detail) => self.detail.scroll_by(delta),
                    Some(Hit::List(id)) => self.move_selection(id, delta.signum()),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Resizes what the mouse drags; `done`: keep it.
    fn drag_to(&mut self, x: u16, y: u16, done: bool) {
        match self.drag {
            Some(Drag::Split(d)) => {
                let tool = self.tab.tool().id;
                self.layout
                    .drag_ratio(tool, d.pct(x, y), self.focus == Focus::Detail, done);
            }
            Some(Drag::Sidebar) => self.layout.drag_sidebar(x + 1, done),
            None => {}
        }
    }

    // ------------------------------------------------------------ hints

    pub fn hints(&self) -> Vec<Hint> {
        if self.sidebar.focused && !self.key_chain().1 {
            return sidebar::hints();
        }
        if let Some(h) = super::gitx::hints(self) {
            return h;
        }
        if self.repo.is_none() && self.tab.needs_repo() {
            return vec![
                hint("i", "git init", KeyCode::Char('i')),
                hint("/", "tools", KeyCode::Char('/')),
            ];
        }
        let mut h = (super::tools::view(self.tab).hints)(self);
        h.extend(super::gitx::tab_hints(self));
        if self.tab.needs_repo() {
            h.extend([
                hint("f", "fetch", KeyCode::Char('f')),
                hint("P", "push", KeyCode::Char('P')),
            ]);
        }
        if gitview::is_panel(self.tab) {
            h.push(hint("tab", "panels", KeyCode::Tab));
        }
        h
    }

    /// Footer hints of the built-in tabs.
    pub(super) fn builtin_hints(&self) -> Vec<Hint> {
        match self.tab {
            Tab::Status => vec![
                hint("⏎", "stage/unstage", KeyCode::Enter),
                hint("a", "all", KeyCode::Char('a')),
                hint("c", "commit", KeyCode::Char('c')),
                hint("A", "amend", KeyCode::Char('A')),
                hint("d", "discard", KeyCode::Char('d')),
                hint("e", "edit", KeyCode::Char('e')),
                hint("s", "stash", KeyCode::Char('s')),
            ],
            Tab::Log => vec![
                hint("⏎", "details", KeyCode::Enter),
                hint(
                    "a",
                    if self.log_all {
                        "current branch"
                    } else {
                        "all branches"
                    },
                    KeyCode::Char('a'),
                ),
                hint("b", "branch here", KeyCode::Char('b')),
                hint("c", "checkout", KeyCode::Char('c')),
                hint("r", "revert", KeyCode::Char('r')),
                hint("y", "copy hash", KeyCode::Char('y')),
            ],
            Tab::Branches => vec![
                hint("⏎", "switch", KeyCode::Enter),
                hint("n", "new", KeyCode::Char('n')),
                hint("w", "worktree", KeyCode::Char('w')),
                hint("m", "merge", KeyCode::Char('m')),
                hint("r", "rebase", KeyCode::Char('r')),
                hint("D", "delete", KeyCode::Char('D')),
            ],
            Tab::Worktrees => vec![
                hint("⏎", "open shell", KeyCode::Enter),
                hint("n", "new", KeyCode::Char('n')),
                hint("D", "remove", KeyCode::Char('D')),
                hint("p", "prune", KeyCode::Char('p')),
                hint("y", "copy path", KeyCode::Char('y')),
            ],
            Tab::Stash => vec![
                hint("⏎", "apply", KeyCode::Enter),
                hint("o", "pop", KeyCode::Char('o')),
                hint("n", "new", KeyCode::Char('n')),
                hint("D", "drop", KeyCode::Char('D')),
            ],
            Tab::Sync if self.scheduled.on => vec![
                hint("⏎", "run now", KeyCode::Enter),
                hint("p", "pause/resume", KeyCode::Char('p')),
                hint("D", "remove", KeyCode::Char('D')),
                hint("u", "update mirrors", KeyCode::Char('u')),
                hint("v", "conflicts", KeyCode::Char('v')),
            ],
            Tab::Sync => vec![
                hint("c", "keep current", KeyCode::Char('c')),
                hint("o", "take other", KeyCode::Char('o')),
                hint("b", "keep both", KeyCode::Char('b')),
                hint("e", "merge in editor", KeyCode::Char('e')),
                hint("s", "sync now", KeyCode::Char('s')),
                hint("v", "jobs", KeyCode::Char('v')),
            ],
            Tab::Run => vec![
                hint("b", "build", KeyCode::Char('b')),
                hint("t", "test", KeyCode::Char('t')),
                hint("d", "debug", KeyCode::Char('d')),
                hint("L", "logs", KeyCode::Char('L')),
                hint("u", "up", KeyCode::Char('u')),
                hint("v", "dev server", KeyCode::Char('v')),
                hint("a", "actions", KeyCode::Char('a')),
                hint("x", "stop", KeyCode::Char('x')),
                hint("D", "remove", KeyCode::Char('D')),
            ],
            Tab::Clean if self.storage.on => vec![
                hint("␣", "mark", KeyCode::Char(' ')),
                hint("a", "mark all safe", KeyCode::Char('a')),
                hint("D", "free", KeyCode::Char('D')),
                hint("d", "device", KeyCode::Char('d')),
                hint("r", "measure", KeyCode::Char('r')),
                hint("s", "build output", KeyCode::Char('s')),
            ],
            Tab::Clean => vec![
                hint("s", "storage", KeyCode::Char('s')),
                hint("␣", "mark", KeyCode::Char(' ')),
                hint("a", "mark all", KeyCode::Char('a')),
                hint("D", "delete", KeyCode::Char('D')),
                hint("o", "older than", KeyCode::Char('o')),
                hint(
                    "c",
                    if self.clean_caches {
                        "hide caches"
                    } else {
                        "caches"
                    },
                    KeyCode::Char('c'),
                ),
                hint(
                    "A",
                    if self.cfg.clean.auto {
                        "auto off"
                    } else {
                        "auto on"
                    },
                    KeyCode::Char('A'),
                ),
                hint("p", "add folder", KeyCode::Char('p')),
            ],
            Tab::Ports => vec![
                hint("⏎", "open", KeyCode::Enter),
                hint("f", "forward", KeyCode::Char('f')),
                hint("y", "copy url", KeyCode::Char('y')),
                hint(
                    "a",
                    if self.ports_all {
                        "dev servers"
                    } else {
                        "all ports"
                    },
                    KeyCode::Char('a'),
                ),
                hint("r", "refresh", KeyCode::Char('r')),
            ],
            Tab::Monitor | Tab::Security | Tab::Repos => self.extra_hints(),
            Tab::Server => vec![
                hint("p", "pair device", KeyCode::Char('p')),
                hint("j", "enter code", KeyCode::Char('j')),
                hint("S", "share repo", KeyCode::Char('S')),
                hint("c", "clone", KeyCode::Char('c')),
                hint("H", "hand off", KeyCode::Char('H')),
                hint("O", "pick up", KeyCode::Char('O')),
                hint("s", "send files", KeyCode::Char('s')),
                hint("v/V", "clipboard ←/→", KeyCode::Char('v')),
                hint("b", "browse files", KeyCode::Char('b')),
                hint("x", "shell", KeyCode::Char('x')),
                hint("w", "wake", KeyCode::Char('w')),
                hint("a", "access", KeyCode::Char('a')),
                hint("u", "unpair", KeyCode::Char('u')),
                hint("r", "rescan", KeyCode::Char('r')),
            ],
            #[allow(unreachable_patterns)]
            _ => Vec::new(),
        }
    }
}

fn join_path(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

fn parent_path(p: &str) -> String {
    p.trim_end_matches('/')
        .rsplit_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_default()
}

/// Clipboard (text or an image) to or from the paired device `slug`; what moved.
fn clip_transfer(slug: &str, to: bool) -> Result<String> {
    use crate::transfer;
    let mut cfg = Config::load()?;
    let peer = transfer::pick_peer(&cfg, Some(slug))?;
    let clip = if to {
        let c = transfer::read_clip()?;
        if matches!(&c, transfer::Clip::Text(t) if t.is_empty()) {
            anyhow::bail!("the clipboard is empty");
        }
        transfer::send_clip(&mut cfg, &peer, &c)?;
        c
    } else {
        let c = transfer::fetch_clip(&mut cfg, &peer, true)?;
        transfer::write_clip(&c)?;
        c
    };
    Ok(clip.describe())
}

/// A line of command output, coloured by what it says.
fn output_line(t: &str) -> Line<'static> {
    let s = t.trim_start();
    let color = if s.starts_with('✓') || s.starts_with("ok") {
        theme::GREEN
    } else if s.starts_with('✗')
        || s.starts_with("error")
        || s.starts_with("FAIL")
        || s.contains("panicked")
    {
        theme::RED
    } else if s.starts_with('!') || s.starts_with("warning") {
        theme::YELLOW
    } else if s.starts_with('$') || s.starts_with('▶') || s.starts_with('●') || s.starts_with('■')
    {
        theme::ACCENT
    } else {
        theme::TEXT
    };
    Line::styled(t.to_string(), ratatui::style::Style::new().fg(color))
}

/// Splits "a 'b c' d" like a shell (quotes, backslashes).
fn shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    any = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Runs this devcmd binary in `dir`; output without colors.
fn run_self(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new(util::self_exe())
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()?;
    let strip = |b: &[u8]| util::strip_ansi(&String::from_utf8_lossy(b));
    if out.status.success() {
        // The first line says what happened ("✓ Handed off …").
        Ok(strip(&out.stdout)
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim_start_matches('✓')
            .trim()
            .to_string())
    } else {
        let err = strip(&out.stderr);
        Err(anyhow::anyhow!(
            "{}",
            err.trim().trim_start_matches("error:").trim()
        ))
    }
}

fn last_line(s: &str) -> Option<String> {
    s.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn files_signature(st: &Status) -> Vec<(String, Section, char)> {
    st.files
        .iter()
        .map(|f| (f.path.clone(), f.section, f.code))
        .collect()
}

/// Copies text via OSC 52 – works in most modern terminals, also over SSH.
pub(super) fn copy_to_clipboard(text: &str) {
    use base64::Engine;
    use std::io::Write;
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{b64}\x07");
    let _ = out.flush();
}

/// Commit card followed by the colourised stat + patch of `rev`.
fn commit_view(
    repo: &std::path::Path,
    rev: &str,
) -> Result<(Vec<Line<'static>>, highlight::DiffStats)> {
    let meta = git::run(
        repo,
        &[
            "log",
            "-1",
            "--no-color",
            "--date=format:%Y-%m-%d %H:%M",
            "--format=%H%x1f%an%x1f%ae%x1f%ar%x1f%ad%x1f%D%x1f%B",
            rev,
            "--",
        ],
    )?;
    let f: Vec<&str> = meta.splitn(7, '\x1f').collect();
    let get = |i: usize| f.get(i).copied().unwrap_or("").to_string();
    let card = highlight::CommitMeta {
        hash: get(0),
        author: get(1),
        email: get(2),
        relative: get(3),
        date: get(4),
        refs: get(5),
        message: get(6),
    };
    let mut lines = highlight::commit_card(&card);
    let patch = git::run(
        repo,
        &[
            "show",
            "--no-color",
            "--no-ext-diff",
            "--format=",
            "--patch",
            "--first-parent",
            "-m",
            rev,
            "--",
        ],
    )?;
    let (diff, stats) = highlight::diff_view(&patch, true);
    lines.extend(diff);
    Ok((lines, stats))
}

/// Path, pending changes and recent commits of a worktree.
fn worktree_view(dir: &Path) -> Result<Vec<Line<'static>>> {
    use super::theme::*;
    use ratatui::style::Style;
    let status = git::run(dir, &["status", "--porcelain=v1", "--untracked-files=all"])?;
    let log = git::run(
        dir,
        &["log", "--no-color", "-n", "30", "--format=%h%x1f%s%x1f%ar"],
    )
    .unwrap_or_default();
    let head = |t: &str, n: usize, c| {
        Line::from(vec![
            Span::styled(t.to_string(), bold(c)),
            Span::styled(format!("  {n}"), Style::new().fg(OVERLAY)),
        ])
    };
    let mut out = vec![
        Line::from(vec![
            Span::styled("path    ", subtle()),
            Span::styled(dir.display().to_string(), text()),
        ]),
        Line::raw(""),
    ];
    let changes: Vec<&str> = status.lines().filter(|l| l.len() > 3).collect();
    out.push(head("CHANGES", changes.len(), YELLOW));
    if changes.is_empty() {
        out.push(Line::styled("✓ working tree clean", Style::new().fg(GREEN)));
    }
    for l in changes {
        let (code, path) = l.split_at(2);
        let c = code.chars().find(|c| *c != ' ').unwrap_or(' ');
        out.push(Line::from(vec![
            Span::styled(format!("{code} "), bold(status_color(c))),
            Span::styled(path.trim_start().to_string(), text()),
        ]));
    }
    out.push(Line::raw(""));
    let commits: Vec<&str> = log.lines().collect();
    out.push(head("RECENT COMMITS", commits.len(), MAUVE));
    for l in commits {
        let f: Vec<&str> = l.splitn(3, '\x1f').collect();
        if let [h, subj, when] = f[..] {
            out.push(Line::from(vec![
                Span::styled(format!("{h} "), Style::new().fg(YELLOW)),
                Span::styled(subj.to_string(), text()),
                Span::styled(format!("  {when}"), subtle()),
            ]));
        }
    }
    Ok(out)
}

/// Where repositories of a device live, as remote base URL: stable
/// `devcmd://<slug>` for paired devices, loopback for this device.
fn device_base(cfg: &crate::config::Config, s: &ServerEntry) -> String {
    match &s.slug {
        Some(slug) => format!("{}{slug}", crate::peers::SCHEME),
        None if s.local => cfg.self_url(),
        None => s.url.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worker's lists are shown unless a newer read happened meanwhile.
    #[test]
    fn older_git_lists_never_win() {
        let dir = std::env::temp_dir().join(format!("devcmd-gen-{}", std::process::id()));
        let mut app = App::new(dir.clone());
        app.repo = Some(dir.clone());
        let branch = |name: &str| Branch {
            name: name.into(),
            ..Default::default()
        };
        let lists = |generation, name: &str| GitLists {
            generation,
            repo: dir.clone(),
            branches: Some(Ok(vec![branch(name)])),
            ..Default::default()
        };
        app.git_running = 2;
        app.git_gen = 7;
        app.apply_git_lists(lists(7, "new"));
        app.apply_git_lists(lists(5, "old"));
        assert_eq!(
            app.branches
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["new"]
        );
        assert_eq!(app.git_running, 0);
        // Another repository's lists are dropped.
        app.apply_git_lists(GitLists {
            generation: 9,
            repo: dir.join("x"),
            branches: Some(Ok(vec![])),
            ..Default::default()
        });
        assert_eq!(app.branches.len(), 1);
    }

    #[test]
    fn shell_words() {
        assert_eq!(
            super::shell_words(r#"a 'b c' "d e" f\ g ''"#),
            vec!["a", "b c", "d e", "f g", ""]
        );
        assert_eq!(
            super::shell_words("  build --on mac  "),
            vec!["build", "--on", "mac"]
        );
    }
}
