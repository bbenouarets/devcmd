//! Persistent configuration stored in `~/.config/devcmd/config.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 9420;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Identity of this installation.
    pub device: DeviceConfig,
    /// Settings for the git server every installation runs.
    pub server: ServerConfig,
    /// Settings of the vault sync.
    pub sync: SyncConfig,
    /// The background service.
    pub service: ServiceConfig,
    /// Remote builds for paired devices.
    pub build: BuildConfig,
    /// Docker: share this device's engine, use those of paired devices.
    pub docker: DockerConfig,
    /// Port forwarding to services of this device.
    pub ports: PortsConfig,
    /// Interactive shells for paired devices (`devcmd shell`).
    pub shell: ShellConfig,
    /// Files sent by paired devices (`devcmd send`).
    pub files: FilesConfig,
    /// Clipboard sharing (`devcmd clip`).
    pub clipboard: ClipboardConfig,
    /// Logs for paired devices (`devcmd logs`).
    pub logs: LogsConfig,
    pub browse: BrowseConfig,
    /// Automatic cleanup of build output (`devcmd clean`).
    pub clean: CleanConfig,
    /// Shared build cache between paired devices (`devcmd cache`).
    pub cache: CacheConfig,
    /// `.env` files of projects kept in sync with paired devices (`devcmd env`).
    pub env: EnvConfig,
    /// Dotfiles kept the same on paired devices (`devcmd dotfiles`).
    pub dotfiles: DotfilesConfig,
    /// Agent skills linked into git repositories, linked the same way on
    /// paired devices (`devcmd skills`).
    #[serde(skip_serializing_if = "SkillsConfig::is_default")]
    pub skills: SkillsConfig,
    /// T3 Code: threads moved here (`devcmd t3 move`) and its HTTPS proxy
    /// (`devcmd t3 proxy`).
    pub t3: T3Config,
    /// Look and keys of the terminal interface (`[tui]`).
    #[serde(skip_serializing_if = "TuiConfig::is_default")]
    pub tui: TuiConfig,
    /// `devcmd dev`: memory guard of dev servers (`[dev]`).
    #[serde(skip_serializing_if = "DevConfig::is_default")]
    pub dev: DevConfig,
    /// Devices linked with `devcmd pair`.
    #[serde(rename = "peer")]
    pub peers: Vec<Peer>,
    /// Tokens for servers added manually with `devcmd login`, keyed by `host:port`.
    pub servers: BTreeMap<String, KnownServer>,
    /// Synchronised folders (Obsidian vaults).
    #[serde(rename = "vault")]
    pub vaults: Vec<VaultConfig>,
    /// Repositories of paired devices kept as backup copies here.
    #[serde(rename = "mirror", skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<MirrorConfig>,
    /// Jobs the service runs on a schedule (`devcmd schedule add`).
    #[serde(rename = "schedule", skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<ScheduleConfig>,
    /// Devices locked out with `devcmd revoke` (also on all other devices).
    #[serde(rename = "revoked", skip_serializing_if = "Vec::is_empty")]
    pub revoked: Vec<Revoked>,
    /// Shares that end by themselves (`devcmd allow <what> --for-time 1h`).
    #[serde(rename = "timed", skip_serializing_if = "Vec::is_empty")]
    pub timed: Vec<TimedShare>,
}

/// A share granted for a limited time.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TimedShare {
    /// The share (`ShareKind::name`).
    pub what: String,
    /// Peer id; empty: all paired devices.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub peer: String,
    /// Unix time when it ends.
    pub until: u64,
    /// All-device grants: the devices it was limited to before (None: it was not shared).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Vec<String>>,
}

/// "30m", "1h", "2h30m", "1d", "1w" → seconds (at least one minute).
pub fn parse_for_time(s: &str) -> Result<u64> {
    let s = s.trim();
    let err = || anyhow::anyhow!("invalid time {s:?} – e.g. 30m, 1h, 2h30m, 1d");
    let mut total = 0u64;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: u64 = num.parse().map_err(|_| err())?;
        num.clear();
        total += n * match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 7 * 86_400,
            _ => return Err(err()),
        };
    }
    if !num.is_empty() {
        // A bare number means minutes.
        total += num.parse::<u64>().map_err(|_| err())? * 60;
    }
    if total < 60 {
        anyhow::bail!("at least one minute: {s:?}");
    }
    Ok(total)
}

/// "in 45 min", "in 2 h 5 min", "in 3 d".
pub fn remaining(secs: u64) -> String {
    match secs {
        0..60 => "in less than a minute".into(),
        60..3600 => format!("in {} min", secs / 60),
        3600..86_400 if (secs % 3600) / 60 == 0 => format!("in {} h", secs / 3600),
        3600..86_400 => format!("in {} h {} min", secs / 3600, (secs % 3600) / 60),
        _ => format!("in {} d {} h", secs / 86_400, (secs % 86_400) / 3600),
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Revoked {
    pub id: String,
    pub name: String,
    /// Its certificate fingerprint.
    pub fp: String,
    /// Unix time.
    pub at: u64,
    /// Paired devices that have not been told yet (retried by the service).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
}

/// `devcmd schedule add <name> --every 1d [--at 03:00] -- <devcmd args>`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScheduleConfig {
    pub name: String,
    /// devcmd arguments, e.g. ["test", "--on", "mac"].
    pub args: Vec<String>,
    /// Folder to run in (the project).
    pub dir: PathBuf,
    /// Interval in seconds.
    pub every: u64,
    /// Local time of day ("03:00") for daily and longer intervals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Kept, but not run by the service (`devcmd schedule pause`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

/// `devcmd mirror add <device> [repo]`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MirrorConfig {
    /// Peer id.
    pub device: String,
    /// One repository (`name.git` or `group/name.git`); none: all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    /// How often (seconds) the vaults are checked for local changes.
    pub check_secs: u64,
    /// Local changes are committed once the vault was quiet this long.
    pub quiet_secs: u64,
    /// How often (seconds) the server is asked for changes of other devices.
    pub fetch_secs: u64,
    /// Desktop notifications for conflicts that need a decision.
    pub notify: bool,
    /// Name of this device in the history (defaults to the host name).
    pub device: Option<String>,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            check_secs: 5,
            quiet_secs: 4,
            fetch_secs: 30,
            notify: true,
            device: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultConfig {
    pub name: String,
    pub path: PathBuf,
    /// Git URL on the devcmd server, e.g. `http://pc:9420/vaults/notes.git`.
    pub remote: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Directory that holds the bare repositories.
    pub root: Option<PathBuf>,
    pub port: u16,
    /// Shared secret clients must present (HTTP basic auth password).
    pub token: Option<String>,
    /// Name announced on the network (defaults to the host name).
    pub name: Option<String>,
    /// The background service runs this server (default). Every installation
    /// is server and client at the same time.
    pub serve: bool,
    /// Devices mirroring this one also get the local branches, stashes and
    /// uncommitted changes of the working copies (`devcmd mirror`). Default on.
    #[serde(skip_serializing_if = "is_true")]
    pub mirror_wip: bool,
}

fn is_true(b: &bool) -> bool {
    *b
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceConfig {
    /// Install the background service automatically on first use.
    pub auto: bool,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self { auto: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    /// Paired devices may build, test and run projects here
    /// (`devcmd builder on`). Off by default: it runs their code.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Delete build workspaces of other devices that were not used for this
    /// many days (default 14; 0: keep them).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_days: Option<u32>,
    /// Only projects with these names (the folder name of the repository on
    /// the requesting device); empty: all projects.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
}

impl BuildConfig {
    /// Is the build workspace key (`<name>-<hash>`) of an allowed project?
    pub fn allows_project(&self, key: &str) -> bool {
        if self.projects.is_empty() {
            return true;
        }
        let name = key.rsplit_once('-').map(|(n, _)| n).unwrap_or(key);
        self.projects
            .iter()
            .any(|p| crate::util::slug(p).eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerConfig {
    /// Paired devices may use this device's Docker engine (`devcmd allow docker`).
    /// Off by default: Docker access equals root access.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Paired devices whose Docker engine the service makes available locally
    /// (`devcmd docker connect <device>`).
    pub connect: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogsConfig {
    /// Paired devices may read the devcmd log, container and service logs here.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// This device keeps the shared build cache for all paired devices.
    pub host: bool,
    /// Size limit in GB (default 20).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gb: Option<u32>,
    /// The device whose cache builds here use (`devcmd cache use <device>`).
    #[serde(rename = "use", skip_serializing_if = "Option::is_none")]
    pub use_: Option<String>,
    /// Credential for build tools on this machine; opens only `/cache/` on loopback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanConfig {
    /// Delete build output of untouched projects in `paths` automatically.
    pub auto: bool,
    /// Folders with projects (`devcmd clean --auto on <path>`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathBuf>,
    /// Untouched for this many days (default 30).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub older_than_days: Option<u32>,
    /// Warn when less than this much disk space is free, in GB (default 10; 0: never).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn_free_gb: Option<u32>,
    /// Also clear tool caches when the disk runs low (`devcmd clean --auto on --caches`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub caches: bool,
}

/// `[dev]`: dev servers of `devcmd dev`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DevConfig {
    /// Restart a dev server whose processes use more memory (`3G`, `auto`,
    /// `off`). Unset: `auto` for Next.js (a quarter of the RAM, 2–8 GB), off otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit: Option<String>,
}

impl DevConfig {
    pub fn is_default(&self) -> bool {
        *self == DevConfig::default()
    }
}

/// `[tui]`: colour scheme, styling, toolbar and key bindings of the TUI.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TuiConfig {
    /// Colour scheme: `default` (= `catppuccin-mocha`), `tokyonight`, `gruvbox-dark`,
    /// `nord`, `rose-pine`, … `light`, `high-contrast`, `terminal` (the terminal's own ANSI colours).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub theme: String,
    /// Pane borders: `rounded` (default), `plain`, `double`, `thick`, `none`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub border: String,
    /// Title and footer bars: `blocks` (default), `powerline` (needs a Nerd Font), `plain`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub statusline: String,
    /// Glyphs: `unicode` (default), `nerd` (Nerd Font icons), `ascii`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icons: String,
    /// Keep the terminal's background (default); false paints the scheme's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transparent: Option<bool>,
    /// `comfortable` (default) or `compact` (no spacing rows, no padding).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub density: String,
    /// Highlight the whole selected row (default true).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursorline: Option<bool>,
    /// Tools on the toolbar, by id (default: git, devices, run, ports, docker).
    /// The others open with `/` (or their key) in a temporary slot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub toolbar: Vec<String>,
    /// Single colours on top of the theme, e.g. `accent = "#ff8800"` or `text = "white"`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
    /// Extra keys for actions and tools (mode normal), e.g. `quit = "ctrl+q"`,
    /// `palette = "<C-k>"`, `docker = "<leader>D"`, `"status.stage" = "S"`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, String>,
    /// Leader key for key sequences (default space; init.lua: `devcmd.g.mapleader`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub leader: String,
    /// Milliseconds an ambiguous key sequence waits before the shorter mapping runs (default 1000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeoutlen: Option<u64>,
    /// Milliseconds before the which-key popup shows the continuations (default 300).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whichkey_delay: Option<u64>,
    /// Show the start screen when the TUI starts (default true).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startscreen: Option<bool>,
    /// T3 chat: the key that sends a message – `ctrl-s` (default; Enter adds a
    /// line) or `enter` (Enter sends, Alt+Enter / Ctrl+J add a line).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub t3_send: String,
    /// How tools share the body: `focus_grow`, `narrow`, `stack`, `tabs_below`,
    /// `aside`, `aside_min`, the sidebar (`sidebar`, `sidebar_width`,
    /// `sidebar_min`, `rail_min`) and `[tui.layout.tools.<id>]` with `ratio` and
    /// `aside` (docs/tui.md#layout).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub layout: BTreeMap<String, toml::Value>,
}

impl TuiConfig {
    pub fn is_default(&self) -> bool {
        *self == TuiConfig::default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct T3Config {
    /// Paired devices may move T3 Code threads here, and list and pull
    /// them from here (`devcmd allow t3`).
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// T3 Code over HTTPS for other devices (`devcmd t3 proxy on`); absent: off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy: Option<T3Proxy>,
    /// The background service may restart T3 Code by itself when a trusted proxy
    /// certificate changed and no agent is working (`devcmd t3 restart --auto on`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_restart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct T3Proxy {
    /// HTTPS port on all interfaces.
    pub port: u16,
    /// T3 Code's port on 127.0.0.1 (default: the running T3 Code's, else 3773).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<u16>,
    /// More names for the certificate (e.g. a DNS name of this machine).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

impl Default for T3Proxy {
    fn default() -> Self {
        T3Proxy {
            port: crate::t3proxy::DEFAULT_PORT,
            upstream: None,
            names: vec![],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvConfig {
    /// Paired devices may read and write `.env` files of projects here
    /// (`devcmd allow env`). Off by default: they hold secrets.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Projects whose `.env` files the service keeps in sync (`devcmd env sync on`).
    #[serde(rename = "project", skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<EnvProject>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillsConfig {
    /// The service links new skills of paired devices every 10 minutes.
    pub auto: bool,
}

impl SkillsConfig {
    pub fn is_default(&self) -> bool {
        *self == SkillsConfig::default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DotfilesConfig {
    /// Paired devices may sync dotfiles with this device (`devcmd allow
    /// dotfiles`). Off by default: shell startup files run code.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// The store this device syncs with, e.g. `devcmd://mac/devcmd/dotfiles.git`
    /// (set by `devcmd dotfiles add`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EnvProject {
    /// Root of the git repository.
    pub path: PathBuf,
    /// Sync with these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Paired devices may open a shell here (`devcmd allow shell`).
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PortsConfig {
    /// Paired devices may reach services listening on localhost here
    /// (`devcmd allow ports`).
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesConfig {
    /// Paired devices may send files here (`devcmd send`). On by default:
    /// files only land in the download folder.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Where received files go (default: ~/Downloads).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            accept: true,
            devices: Vec::new(),
            dir: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardConfig {
    /// Paired devices may read and set the clipboard here (`devcmd clip`).
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Keep the clipboard in sync with paired devices that share theirs.
    pub sync: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowseConfig {
    /// Paired devices may list and fetch files of the home directory here
    /// (`devcmd ls` / `devcmd fetch`, the TUI's file browser). Off by default.
    pub accept: bool,
    /// Only these paired devices (ids); empty: all paired devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Hidden files and folders (dotfiles) are left out unless this is on.
    pub hidden: bool,
    /// macOS: also folders the system guards with a permission prompt
    /// (Desktop, Documents, Downloads …). Off: such a prompt would block requests.
    pub guarded: bool,
}

/// Something a device can share with paired devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareKind {
    Builds,
    Docker,
    Ports,
    Shell,
    Files,
    Clipboard,
    Logs,
    Browse,
    Env,
    Dotfiles,
    T3,
}

impl ShareKind {
    pub const ALL: [ShareKind; 11] = [
        ShareKind::Builds,
        ShareKind::Docker,
        ShareKind::Ports,
        ShareKind::Shell,
        ShareKind::Files,
        ShareKind::Clipboard,
        ShareKind::Logs,
        ShareKind::Browse,
        ShareKind::Env,
        ShareKind::Dotfiles,
        ShareKind::T3,
    ];

    pub fn from_name(s: &str) -> Option<ShareKind> {
        Self::ALL.into_iter().find(|k| k.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            ShareKind::Builds => "builds",
            ShareKind::Docker => "docker",
            ShareKind::Ports => "ports",
            ShareKind::Shell => "shell",
            ShareKind::Files => "files",
            ShareKind::Clipboard => "clipboard",
            ShareKind::Logs => "logs",
            ShareKind::Browse => "browse",
            ShareKind::Env => "env",
            ShareKind::Dotfiles => "dotfiles",
            ShareKind::T3 => "t3",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Stable random id; identifies this device to its peers even when its
    /// name or IP address changes.
    pub id: Option<String>,
    /// Display name (defaults to the host name).
    pub name: Option<String>,
}

/// A device linked with `devcmd pair`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Peer {
    pub id: String,
    pub name: String,
    /// Host part of `devcmd://<slug>/…` remote URLs. Fixed at pairing time.
    pub slug: String,
    /// Token we present to the peer's server.
    pub token: String,
    /// Token the peer presents to our server.
    pub grant: String,
    /// Last known `host:port`, kept up to date via mDNS.
    pub addr: String,
    /// SHA-256 of the peer's TLS certificate, pinned at pairing. Empty for
    /// devices paired before encryption (they have to pair again).
    pub fp: String,
    /// MAC address it reported (`devcmd wake`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mac: String,
    /// Other addresses it reported (VPN, Tailscale, other networks): tried
    /// when the last known address does not answer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
    /// Addresses set with `devcmd address` (`host` or `host:port`), e.g. a
    /// Tailscale name or a fixed IP outside the local network.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            root: None,
            port: DEFAULT_PORT,
            token: None,
            name: None,
            serve: true,
            mirror_wip: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KnownServer {
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Config {
    fn share_rule(&mut self, k: ShareKind) -> (&mut bool, &mut Vec<String>) {
        match k {
            ShareKind::Builds => (&mut self.build.accept, &mut self.build.devices),
            ShareKind::Docker => (&mut self.docker.accept, &mut self.docker.devices),
            ShareKind::Ports => (&mut self.ports.accept, &mut self.ports.devices),
            ShareKind::Shell => (&mut self.shell.accept, &mut self.shell.devices),
            ShareKind::Files => (&mut self.files.accept, &mut self.files.devices),
            ShareKind::Clipboard => (&mut self.clipboard.accept, &mut self.clipboard.devices),
            ShareKind::Logs => (&mut self.logs.accept, &mut self.logs.devices),
            ShareKind::Browse => (&mut self.browse.accept, &mut self.browse.devices),
            ShareKind::Env => (&mut self.env.accept, &mut self.env.devices),
            ShareKind::Dotfiles => (&mut self.dotfiles.accept, &mut self.dotfiles.devices),
            ShareKind::T3 => (&mut self.t3.accept, &mut self.t3.devices),
        }
    }

    /// Is `k` shared, and with which devices (empty: all paired devices)?
    pub fn share(&self, k: ShareKind) -> (bool, Vec<String>) {
        let mut c = self.clone();
        let (a, d) = c.share_rule(k);
        (*a, d.clone())
    }

    /// May the paired device `peer_id` use `k`? (`"local"`: this device – always.)
    pub fn allows(&self, k: ShareKind, peer_id: &str) -> bool {
        if peer_id == "local" {
            return true;
        }
        let (on, devices) = self.share(k);
        on && (devices.is_empty() || devices.iter().any(|d| d == peer_id))
    }

    /// `devcmd allow` / `deny`, optionally only for some devices (peer ids).
    pub fn set_share(&mut self, k: ShareKind, on: bool, only: &[String]) {
        let all: Vec<String> = self.peers.iter().map(|p| p.id.clone()).collect();
        let (accept, devices) = self.share_rule(k);
        match (on, only.is_empty()) {
            (true, true) => {
                *accept = true;
                devices.clear();
            }
            (true, false) => {
                if !*accept {
                    devices.clear();
                }
                if *accept && devices.is_empty() {
                    // Already shared with everyone: nothing to add.
                } else {
                    for id in only {
                        if !devices.contains(id) {
                            devices.push(id.clone());
                        }
                    }
                }
                *accept = true;
            }
            (false, true) => {
                *accept = false;
                devices.clear();
            }
            (false, false) => {
                if *accept && devices.is_empty() {
                    *devices = all;
                }
                devices.retain(|d| !only.contains(d));
                if devices.is_empty() {
                    *accept = false;
                }
            }
        }
    }

    /// Ends the timed shares whose time ran out; the ones that ended.
    pub fn expire_shares(&mut self, now: u64) -> Vec<TimedShare> {
        let (gone, keep): (Vec<TimedShare>, Vec<TimedShare>) = std::mem::take(&mut self.timed)
            .into_iter()
            .partition(|t| t.until <= now);
        self.timed = keep;
        for t in &gone {
            let Some(k) = ShareKind::from_name(&t.what) else {
                continue;
            };
            if t.peer.is_empty() {
                let (accept, devices) = self.share_rule(k);
                match &t.before {
                    Some(d) if !d.is_empty() => {
                        *accept = true;
                        *devices = d.clone();
                    }
                    _ => {
                        *accept = false;
                        devices.clear();
                    }
                }
            } else {
                self.set_share(k, false, std::slice::from_ref(&t.peer));
            }
        }
        gone
    }

    /// Timed shares of `k` (soonest first).
    pub fn timed_shares(&self, k: ShareKind) -> Vec<&TimedShare> {
        let mut v: Vec<&TimedShare> = self.timed.iter().filter(|t| t.what == k.name()).collect();
        v.sort_by_key(|t| t.until);
        v
    }

    /// The config file as it is, without ending timed shares.
    pub fn load_raw() -> Result<Self> {
        Self::load_raw_at(&Self::path())
    }

    /// The config file at `path` as it is (missing: defaults).
    pub fn load_raw_at(path: &std::path::Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("devcmd")
            .join("config.toml")
    }

    /// The configuration; shares whose time ran out are already ended (the
    /// service also removes them from the file).
    pub fn load() -> Result<Self> {
        let mut cfg = Self::load_raw()?;
        if !cfg.timed.is_empty() {
            cfg.expire_shares(unix_now());
        }
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.save_at(&Self::path())
    }

    pub fn save_at(&self, path: &std::path::Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // The file contains tokens: keep it private.
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn repo_root(&self) -> PathBuf {
        self.server.root.clone().unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("devcmd")
                .join("repos")
        })
    }

    /// Name of this device: in the network, on peers and in the sync history.
    pub fn device_name(&self) -> String {
        std::env::var("DEVCMD_DEVICE")
            .ok()
            .filter(|d| !d.is_empty())
            .or_else(|| self.device.name.clone())
            .or_else(|| self.sync.device.clone())
            .or_else(|| self.server.name.clone())
            .unwrap_or_else(crate::util::hostname)
    }

    pub fn server_name(&self) -> String {
        self.device_name()
    }

    /// The device id, generated (and saved) on first use.
    pub fn ensure_device_id(&mut self) -> Result<String> {
        if let Some(id) = &self.device.id {
            return Ok(id.clone());
        }
        let id = crate::util::random_token()[..12].to_string();
        self.device.id = Some(id.clone());
        self.save()?;
        Ok(id)
    }

    /// Paired device by name, slug or id (case-insensitive).
    pub fn peer(&self, spec: &str) -> Option<&Peer> {
        self.peers.iter().find(|p| {
            p.id == spec || p.slug.eq_ignore_ascii_case(spec) || p.name.eq_ignore_ascii_case(spec)
        })
    }

    /// Base URL of our own server as used by this machine itself.
    pub fn self_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.server.port)
    }

    /// Returns the local server token, generating and saving one if necessary.
    pub fn ensure_token(&mut self) -> Result<String> {
        if let Some(t) = &self.server.token {
            return Ok(t.clone());
        }
        let token = crate::util::random_token();
        self.server.token = Some(token.clone());
        self.save()?;
        Ok(token)
    }

    /// Token for a remote server identified by `host:port`.
    pub fn token_for(&self, host_port: &str) -> Option<String> {
        if let Some(p) = self.peers.iter().find(|p| p.addr == host_port) {
            return Some(p.token.clone());
        }
        if let Some(s) = self.servers.get(host_port) {
            return Some(s.token.clone());
        }
        // Our own server (possibly started with --port), reached through a local address.
        let (host, _port) = host_port.rsplit_once(':')?;
        if crate::util::is_local_host(host) {
            return self.server.token.clone();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn for_time_parsing() {
        assert_eq!(parse_for_time("30m").unwrap(), 1800);
        assert_eq!(parse_for_time("1h").unwrap(), 3600);
        assert_eq!(parse_for_time("2h30m").unwrap(), 9000);
        assert_eq!(parse_for_time("1d").unwrap(), 86_400);
        assert_eq!(parse_for_time("45").unwrap(), 2700);
        assert!(parse_for_time("10s").is_err());
        assert!(parse_for_time("1x").is_err());
        assert!(parse_for_time("").is_err());
        assert_eq!(remaining(30), "in less than a minute");
        assert_eq!(remaining(3600), "in 1 h");
        assert_eq!(remaining(3900), "in 1 h 5 min");
    }

    #[test]
    fn timed_shares_expire() {
        let mut c = cfg_with(&["a", "b"]);
        // Shell for a only, until t=100; Docker for all until t=200 (was off).
        c.set_share(ShareKind::Shell, true, &["a".to_string()]);
        c.timed.push(TimedShare {
            what: "shell".into(),
            peer: "a".into(),
            until: 100,
            before: None,
        });
        c.set_share(ShareKind::Docker, true, &[]);
        c.timed.push(TimedShare {
            what: "docker".into(),
            peer: String::new(),
            until: 200,
            before: None,
        });
        // Ports for all until t=100, before only for b.
        c.set_share(ShareKind::Ports, true, &[]);
        c.timed.push(TimedShare {
            what: "ports".into(),
            peer: String::new(),
            until: 100,
            before: Some(vec!["b".into()]),
        });
        assert!(c.expire_shares(50).is_empty());
        assert!(c.allows(ShareKind::Shell, "a"));
        let gone = c.expire_shares(150);
        assert_eq!(gone.len(), 2);
        assert!(!c.allows(ShareKind::Shell, "a"));
        assert!(c.allows(ShareKind::Docker, "a"));
        assert!(!c.allows(ShareKind::Ports, "a"));
        assert!(c.allows(ShareKind::Ports, "b"));
        assert_eq!(c.expire_shares(250).len(), 1);
        assert!(!c.allows(ShareKind::Docker, "b"));
        assert!(c.timed.is_empty());
        // Survives a TOML round trip.
        c.timed.push(TimedShare {
            what: "logs".into(),
            peer: "b".into(),
            until: 9,
            before: None,
        });
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back.timed, c.timed);
    }

    fn cfg_with(peers: &[&str]) -> Config {
        let mut c = Config::default();
        for id in peers {
            c.peers.push(Peer {
                id: id.to_string(),
                ..Default::default()
            });
        }
        c
    }

    #[test]
    fn per_device_sharing() {
        let mut c = cfg_with(&["a", "b", "c"]);
        assert!(!c.allows(ShareKind::Docker, "a"));
        assert!(c.allows(ShareKind::Docker, "local"));
        assert!(c.allows(ShareKind::Files, "a"), "files are on by default");

        c.set_share(ShareKind::Docker, true, &["a".into()]);
        assert!(c.allows(ShareKind::Docker, "a") && !c.allows(ShareKind::Docker, "b"));
        c.set_share(ShareKind::Docker, true, &["b".into()]);
        assert!(c.allows(ShareKind::Docker, "b"));

        c.set_share(ShareKind::Docker, true, &[]);
        assert!(c.allows(ShareKind::Docker, "c"));
        c.set_share(ShareKind::Docker, false, &["b".into()]);
        assert!(
            c.allows(ShareKind::Docker, "a")
                && !c.allows(ShareKind::Docker, "b")
                && c.allows(ShareKind::Docker, "c")
        );
        c.set_share(ShareKind::Docker, false, &["a".into(), "c".into()]);
        assert!(!c.share(ShareKind::Docker).0, "nobody left: off");

        c.set_share(ShareKind::Shell, true, &[]);
        c.set_share(ShareKind::Shell, false, &[]);
        assert!(!c.allows(ShareKind::Shell, "a"));
    }
}
