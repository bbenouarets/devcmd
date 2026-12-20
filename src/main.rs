mod appjson;
mod audit;
mod backup;
mod bench;
mod browse;
mod build;
mod cache;
mod clean;
mod config;
mod dashboard;
mod debug;
mod devcontainer;
mod devserver;
mod devsession;
mod discovery;
mod dockerm;
mod dockerx;
mod dotfiles;
mod envsync;
mod expose;
mod git;
mod gocache;
mod handoff;
mod health;
mod hooks;
mod latency;
mod logs;
mod mcp;
mod mirror;
mod notify;
mod peers;
mod plugins;
mod ports;
mod presets;
mod procguard;
mod profile;
mod release;
mod schedule;
mod security;
mod server;
mod session;
mod skills;
mod space;
mod stash;
mod sync;
mod sysinfo;
mod t3;
mod t3client;
mod t3doctor;
mod t3link;
mod t3proxy;
mod testsplit;
mod tls;
mod top;
mod transfer;
mod tui;
mod tunnel;
mod up;
mod update;
mod util;

use std::io::{BufRead, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};

use config::{Config, KnownServer};

#[derive(Parser)]
#[command(
    name = "devcmd",
    version,
    about = "Git, sync, builds, Docker and shells across your own devices – plus a git TUI",
    long_about = None,
    after_help = "Getting started:\n  devcmd pair            on the first device: shows a 6-digit code\n  devcmd pair <code>     on the second device: links both for good\n  devcmd share           publish the current repository on this device\n  devcmd clone <device>/<repo>\n  devcmd vault add <folder>\n  devcmd build --on <device>   build Go/Rust/C# there (after `devcmd allow builds` on it)\n  devcmd docker connect <device>   use its Docker engine (after `devcmd allow docker` on it)\n  devcmd handoff <device>      continue this work there (`devcmd pickup` on it)\n  devcmd shell --on <device>   a shell there (after `devcmd allow shell` on it)\n  devcmd update --all          update this and the paired devices\n\nEvery installation is server and client; a small background service keeps\neverything reachable and in sync."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the TUI (default when no command is given)
    Tui {
        /// Repository to open (defaults to the current directory)
        path: Option<PathBuf>,
        /// Start without ~/.config/devcmd/init.lua
        #[arg(long)]
        clean: bool,
        /// Write a commented starter ~/.config/devcmd/init.lua (never overwrites) and exit
        #[arg(long, conflicts_with_all = ["path", "clean"])]
        init: bool,
    },
    /// TUI plugins of init.lua (devcmd.plugins): list, install, update, sync,
    /// clean, restore (lockfile), check – like lazy.nvim
    Plugins {
        #[command(subcommand)]
        cmd: Option<PluginsCmd>,
    },
    /// Link this device with another one: without a code, show one; with the
    /// code shown on the other device, connect to it
    Pair {
        /// Code shown on the other device
        code: Option<String>,
        /// Address of the other device (if it cannot be found automatically)
        #[arg(long)]
        host: Option<String>,
    },
    /// Show this device, paired devices and devices nearby
    Devices,
    /// Remove the link to a paired device (on both sides)
    Unpair { device: String },
    /// Lock out a lost or stolen device – here and on every other paired device
    Revoke { device: String },
    /// Replace this device's certificate and the tokens with every paired device
    Rotate {
        /// Also when devices are offline (they have to pair again)
        #[arg(long)]
        force: bool,
    },
    /// Publish the current repository (on this device, or --to a paired one)
    Share {
        /// Paired device to publish to (default: this device)
        #[arg(long)]
        to: Option<String>,
        /// Name of the git remote to create
        #[arg(long, default_value = "lan")]
        remote: String,
        /// Repository name (default: directory name)
        #[arg(long)]
        name: Option<String>,
        /// Old syntax: server host or URL
        #[arg(hide = true)]
        server: Option<String>,
    },
    /// Clone a repository: `devcmd clone <device>/<repo> [dir]`
    Clone {
        source: String,
        dir: Option<PathBuf>,
    },
    /// List repositories of a device (default: this device)
    Repos { device: Option<String> },
    /// Build the project here on a paired device (Go, Rust, C#); the
    /// binaries come back to .devcmd/out/<device>/
    Build(BuildArgs),
    /// Run the tests of the project on a paired device
    Test(BuildArgs),
    /// Run the project on a paired device (arguments after -- go to the program)
    Run(BuildArgs),
    /// Run the project's dev server (next dev, vite …) on another device with
    /// hot reload: changes here reach it at once, its ports are forwarded to
    /// the same localhost ports – devcmd dev --on workstation [-- command].
    /// With the background service it keeps running there and comes back after
    /// restarts: devcmd dev ls · stop · logs · attach
    #[command(args_conflicts_with_subcommands = true)]
    Dev {
        #[command(subcommand)]
        cmd: Option<DevCmd>,
        /// Leave it running in the background service instead of attaching
        #[arg(short, long)]
        detach: bool,
        /// Run it on this machine, kept by the service with the memory guard (no sync, no forwarding)
        #[arg(long, conflicts_with_all = ["on", "ports"])]
        here: bool,
        /// Restart it when its processes use more memory: 3G, 512M, auto (¼ of the RAM, 2–8 GB), off.
        /// Default: [dev] memory_limit, else auto for Next.js
        #[arg(long, value_name = "SIZE")]
        mem_limit: Option<String>,
        /// Next.js: run next dev with Turbopack (much less memory)
        #[arg(long)]
        turbopack: bool,
        /// Device to run on (default: the only one that accepts builds; `auto`: the least busy one)
        #[arg(long)]
        on: Option<String>,
        /// Ports to forward (default: those the dev server opens)
        #[arg(short, long = "port", value_name = "PORT")]
        ports: Vec<u16>,
        /// The command (default: the dev script of package.json)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Run any command in the project on a paired device:
    /// devcmd remote --on <device> -- <command>
    Remote {
        /// Device to run on (default: the only device that accepts builds; `all`: every one; `auto`: the least busy one, not on battery)
        #[arg(long)]
        on: Option<String>,
        /// The command (one argument is run by the shell)
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Run the benchmarks of the project on several devices and compare them:
    /// devcmd bench [--on all|a,b] · devcmd bench --time -- <command>
    Bench {
        /// Devices (default and `all`: every build device; `a,b`: these)
        #[arg(long)]
        on: Option<String>,
        /// Language, if it cannot be detected
        #[arg(long, value_enum)]
        lang: Option<build::Lang>,
        /// Measure the wall time of the command after -- instead
        #[arg(long)]
        time: bool,
        /// With --time: runs per device (median and best are shown)
        #[arg(long, default_value_t = 3)]
        runs: u32,
        /// Arguments for the benchmark tool, or the command to time (needed with --time)
        #[arg(last = true, required_if_eq("time", "true"))]
        args: Vec<String>,
    },
    /// Optimised builds for every platform of the build devices (macOS,
    /// Linux, ARM, x86) in parallel, collected in dist/<os>-<arch>/
    Release {
        /// Devices (default and `all`: every build device; `a,b`: these)
        #[arg(long)]
        on: Option<String>,
        /// Language, if it cannot be detected
        #[arg(long, value_enum)]
        lang: Option<build::Lang>,
        /// Folder for the results (default: dist/ in the project)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also pack each platform into <project>-<os>-<arch>.tar.gz
        #[arg(long)]
        archive: bool,
        /// Extra arguments for the build tool
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Profile the project on another device (perf on Linux, Instruments on
    /// macOS, py-spy, node --cpu-prof) and open the flamegraph here
    Profile {
        /// Device to run on (default: the only device that accepts builds)
        #[arg(long)]
        on: Option<String>,
        /// Language, if it cannot be detected
        #[arg(long, value_enum)]
        lang: Option<build::Lang>,
        /// Stop after this many seconds (servers keep running otherwise)
        #[arg(long, default_value_t = 30)]
        seconds: u32,
        /// Do not open the result
        #[arg(long)]
        no_open: bool,
        /// Arguments for the program (Python/Node: the script)
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Docker images between devices without a registry:
    /// devcmd image push <image> --to <device> · pull <image> --from <device>
    #[command(subcommand)]
    Image(ImageCmd),
    /// Database snapshots of containers (PostgreSQL, MySQL/MariaDB, MongoDB):
    /// devcmd db copy mac:db db · dump mac:db · restore db file.sql
    #[command(subcommand)]
    Db(DbCmd),
    /// Run the project's dev container (.devcontainer/devcontainer.json) on
    /// another device: devcmd devcontainer up|shell|sync|down --on <device>
    Devcontainer {
        #[command(subcommand)]
        cmd: DcCmd,
        /// Device whose Docker engine runs it
        #[arg(long, global = true)]
        on: Option<String>,
    },
    /// Make a dev server on localhost reachable in the local network for a
    /// while and show a QR code for phones: devcmd expose 5173
    Expose {
        /// Port on localhost
        port: u16,
        /// Minutes until it ends
        #[arg(long, default_value_t = 30)]
        minutes: u64,
        /// Path for the URL in the QR code, e.g. /admin
        #[arg(long)]
        path: Option<String>,
    },
    /// All devices at a glance: load, battery, builds, containers, dev
    /// servers and vault sync (--watch refreshes, --web opens a local page)
    Dashboard {
        /// Refresh every few seconds
        #[arg(short, long)]
        watch: bool,
        /// Open it as a local web page instead
        #[arg(long)]
        web: bool,
    },
    /// What fills the disk: tool and app caches, simulators, Xcode archives,
    /// Docker, AI models, VMs, toolchain versions and the largest folders.
    /// --clean deletes what is safe to delete (rebuilt or downloaded when needed)
    Space {
        /// Device to look at (default: this one; read-only)
        #[arg(long)]
        on: Option<String>,
        /// macOS: also Desktop, Documents, Downloads, other apps' data and the Trash (asks for permission)
        #[arg(long)]
        deep: bool,
        /// Delete all safe items, or the items named by their key (from the list)
        #[arg(long, num_args = 0.., value_name = "KEY")]
        clean: Option<Vec<String>>,
        /// Only show what --clean would delete
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Delete without asking
        #[arg(short, long)]
        yes: bool,
    },
    /// Move a T3 Code thread (agent session) to another device: thread,
    /// subagents, transcripts, attachments and the repository state; it is
    /// in T3 Code there and continues with its context
    #[command(subcommand)]
    T3(T3Cmd),
    /// The processes that use the most CPU – here or on another device
    Top {
        /// Device to look at (default: this one)
        #[arg(long)]
        on: Option<String>,
        /// Number of processes
        #[arg(short = 'n', long, default_value_t = 15)]
        count: usize,
        /// Refresh every 2 seconds
        #[arg(short, long)]
        watch: bool,
        /// %CPU as the share of the whole device (like a task manager) instead of per core
        #[arg(short, long)]
        machine: bool,
    },
    /// JSON for front ends such as the macOS app: state, overview, containers,
    /// ports, log-sources [device], repos [device], clean [path], project [path],
    /// update, top [device], space [deep|device], audit
    #[command(hide = true)]
    App {
        query: String,
        arg: Option<String>,
        /// clean: include tool caches
        #[arg(long)]
        caches: bool,
    },
    /// Hand the current tmux (or zellij) session over to another device –
    /// windows, folders and scrollback – and attach to it there
    Session {
        /// Target device
        #[arg(long)]
        to: Option<String>,
        /// tmux session (default: the current one)
        #[arg(long)]
        session: Option<String>,
        /// Lines of scrollback per pane
        #[arg(long, default_value_t = 2000)]
        lines: usize,
        /// Only create it there, don't attach
        #[arg(long)]
        no_attach: bool,
        /// End the session here afterwards
        #[arg(long)]
        kill: bool,
    },
    /// devcmd commands the background service runs on a schedule:
    /// devcmd schedule add nightly --every 1d --at 03:00 -- test --on mac
    #[command(subcommand)]
    Schedule(ScheduleCmd),
    /// Shared build cache between paired devices (sccache, Go, Gradle, Bazel):
    /// devcmd cache host on (on one device), devcmd cache use <device> (on the others)
    Cache {
        #[command(subcommand)]
        cmd: Option<CacheCmd>,
    },
    /// Let paired devices build on this device (off by default)
    #[command(subcommand)]
    Builder(BuilderCmd),
    /// Open a shell on a paired device (no SSH needed): devcmd shell --on <device> [-- command]
    Shell {
        /// Device to open the shell on (default: the only one sharing a shell)
        #[arg(long)]
        on: Option<String>,
        /// Run this command instead of an interactive shell
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Continue working on another device: sends branch, staged and unstaged
    /// changes and new files of this repository (this working tree stays as it is)
    Handoff {
        /// Device to continue on
        device: String,
        /// Also send ignored .env files (.env, .env.*, .envrc); deleted on
        /// this device once picked up
        #[arg(long)]
        env: bool,
        /// Also send this ignored file or folder (repeatable)
        #[arg(long, value_name = "PATH")]
        include: Vec<PathBuf>,
    },
    /// Park the uncommitted changes in the same repository on another device
    /// as a git stash entry (its working tree stays untouched), or fetch the
    /// newest one parked there
    #[command(group(clap::ArgGroup::new("dir").args(["to", "from"]).required(true)))]
    Stash {
        /// Device to park the changes on
        #[arg(long)]
        to: Option<String>,
        /// Device to fetch the newest parked changes from
        #[arg(long)]
        from: Option<String>,
        /// Message of the stash entry
        #[arg(short, long)]
        message: Option<String>,
        /// Remove the changes here after sending (kept as a local stash entry)
        #[arg(long = "move", requires = "to")]
        moved: bool,
    },
    /// Keep a project's .env files in sync with the same project on paired
    /// devices (encrypted, never through git)
    #[command(subcommand)]
    Env(EnvCmd),
    /// Take over a handoff from another device (inside the repository, or
    /// anywhere to clone it)
    Pickup {
        /// Repository or device name (if several handoffs are waiting)
        name: Option<String>,
        /// Where to clone the repository if it is not here yet
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Use this branch name instead of the sender's
        #[arg(long = "as", value_name = "BRANCH")]
        as_branch: Option<String>,
        /// Only list waiting handoffs
        #[arg(long)]
        list: bool,
    },
    /// Send files or folders to the download folder of a paired device
    Send {
        /// Files and folders to send
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Device to send to (default: the only paired one)
        #[arg(long)]
        to: Option<String>,
    },
    /// Copy the clipboard to or from a paired device: devcmd clip --to <device>
    Clip {
        /// Send this clipboard (or stdin) to the device
        #[arg(long, conflicts_with = "from")]
        to: Option<String>,
        /// Copy the device's clipboard here (to stdout when piped)
        #[arg(long)]
        from: Option<String>,
        /// With --to: send this file (text or a PNG image) instead of the clipboard
        #[arg(long, requires = "to")]
        file: Option<PathBuf>,
        /// With --from: save the clipboard (text or PNG image) to this file
        #[arg(long, requires = "from")]
        out: Option<PathBuf>,
        /// Text only, never images (for scripts)
        #[arg(long)]
        text: bool,
        /// Keep the clipboard in sync with paired devices that do the same
        #[arg(long, value_name = "on|off", conflicts_with_all = ["to", "from"])]
        sync: Option<OnOff>,
    },
    /// List a folder of another device: devcmd ls mac:Projects (it must share
    /// its files: devcmd allow browse)
    Ls {
        /// <device>:<path> – the path is relative to its home directory
        spec: String,
    },
    /// Copy a file or folder of another device here: devcmd fetch mac:notes.md
    Fetch {
        /// <device>:<path> – the path is relative to its home directory
        spec: String,
        /// Target folder (default: the download folder)
        dest: Option<PathBuf>,
    },
    /// Wake a sleeping paired device (Wake-on-LAN)
    Wake {
        device: String,
        /// Return right away instead of waiting until it is online
        #[arg(long)]
        no_wait: bool,
    },
    /// Load, memory, disk and uptime of this and the paired devices
    Status {
        /// Only this device
        device: Option<String>,
    },
    /// Extra addresses for reaching a paired device outside the local network
    /// (Tailscale name or IP, VPN, fixed IP): devcmd address <device> <host[:port]>
    Address {
        device: String,
        /// `host` or `host:port`; without: list the addresses
        addr: Option<String>,
        /// Remove this address (or with no address: all extra addresses)
        #[arg(long)]
        remove: bool,
    },
    /// Free disk space: build output and dependency folders of projects
    /// (target, node_modules, .build, bin/obj, .venv …), optionally tool caches
    /// and this device's build workspaces on other devices
    Clean {
        /// Folder with projects (default: the current one)
        path: Option<PathBuf>,
        /// Only projects untouched for this long: 30 (days), 4w, 6m
        #[arg(long, value_name = "AGE")]
        older_than: Option<String>,
        /// Also tool caches: Go, Xcode (DerivedData, device support, simulators), npm, yarn, pnpm, Bun,
        /// pip, uv, Gradle, Maven, NuGet, Cargo, Homebrew, Docker … (with --auto on: cleared when the disk runs low)
        #[arg(long)]
        caches: bool,
        /// Also this device's build workspaces on paired devices
        #[arg(long)]
        remote: bool,
        /// Everything: --caches and --remote
        #[arg(long)]
        all: bool,
        /// Only show what would be deleted
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Delete without asking
        #[arg(short, long)]
        yes: bool,
        /// Clean up automatically in the background (projects untouched for 30 days,
        /// or --older-than): devcmd clean --auto on ~/code
        #[arg(long, value_name = "on|off")]
        auto: Option<OnOff>,
    },
    /// Keep backup copies of a paired device's repositories here
    #[command(subcommand)]
    Mirror(MirrorCmd),
    /// Run as an MCP server on stdio (for Claude Code, Cursor, …)
    Mcp,
    /// Update devcmd to the latest release (and with --all the paired devices too)
    Update {
        /// Only check for a new version
        #[arg(long)]
        check: bool,
        /// Also update all paired devices that are online
        #[arg(long)]
        all: bool,
    },
    /// Debug the project on another device: starts it under its debugger
    /// (dlv, debugpy, node --inspect, gdbserver/lldb, JDWP), forwards the port
    /// and prints the VS Code attach configuration
    Debug {
        /// Device to run on (default: the only device that accepts builds)
        #[arg(long)]
        on: Option<String>,
        /// Language, if it cannot be detected
        #[arg(long, value_enum)]
        lang: Option<build::Lang>,
        /// Debugger port (default: 2345 Go, 5678 Python, 9229 Node, 1234 Rust/Swift, 5005 Java)
        #[arg(long)]
        port: Option<u16>,
        /// Add the attach configuration to .vscode/launch.json
        #[arg(long)]
        vscode: bool,
        /// Arguments for the program (Python/Node: the script)
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Read logs of this or a paired device: the devcmd service, Docker
    /// containers (docker:<name>) or user services (unit:<name>)
    Logs {
        /// devcmd (default), docker:<container> or unit:<service>
        source: Option<String>,
        /// Device to read from (default: this one)
        #[arg(long)]
        on: Option<String>,
        /// Keep printing new lines
        #[arg(short, long)]
        follow: bool,
        /// Number of lines from the end
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: u32,
        /// List the available logs
        #[arg(long)]
        list: bool,
    },
    /// Show running dev servers (ports, program, project, Docker container)
    /// here or on a paired device: devcmd ports [--on <device>|all]
    Ports {
        /// Device to look at (default: this one; `all`: this and every paired device)
        #[arg(long)]
        on: Option<String>,
        /// Also ports of other programs and system services
        #[arg(long)]
        all: bool,
    },
    /// Reach ports of a paired device as localhost: devcmd forward 5432 8080:80
    Forward {
        /// Device whose ports to reach (default: the only one sharing ports)
        #[arg(long)]
        on: Option<String>,
        /// `PORT` or `LOCAL:REMOTE`
        #[arg(required_unless_present = "auto")]
        ports: Vec<String>,
        /// Forward the device's dev servers automatically as they start and stop
        #[arg(long)]
        auto: bool,
    },
    /// Use the Docker engine of a paired device (Docker itself stays private)
    #[command(subcommand)]
    Docker(DockerCmd),
    /// Start the project's environment from .devcmd.toml: compose stack on a
    /// device, ports forwarded here, logs followed (devcmd up --init writes one)
    Up {
        /// Device to run it on (overrides `device` in .devcmd.toml)
        #[arg(long)]
        on: Option<String>,
        /// Write a commented .devcmd.toml for this project
        #[arg(long)]
        init: bool,
        /// With --init: overwrite an existing .devcmd.toml
        #[arg(long, requires = "init")]
        force: bool,
        /// Do not follow the logs (start and forward only)
        #[arg(long)]
        no_logs: bool,
    },
    /// Stop the compose stack of .devcmd.toml
    Down {
        /// Device it runs on (overrides `device` in .devcmd.toml)
        #[arg(long)]
        on: Option<String>,
    },
    /// Tests on every push: a git pre-push hook runs `devcmd test --on <device>`
    /// in the background and notifies with the result
    #[command(subcommand)]
    Hooks(HooksCmd),
    /// Run `docker compose` on a paired device with the project files sent
    /// along: devcmd compose --on <device> up -d
    #[command(trailing_var_arg = true)]
    Compose {
        /// Device to run on (default: the only one that accepts builds)
        #[arg(long)]
        on: Option<String>,
        /// Arguments for docker compose
        #[arg(required = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Let paired devices use builds, Docker, ports or a shell on this device
    /// (without argument: show what is shared)
    Allow {
        what: Option<Share>,
        /// Only for this paired device (repeatable); default: all paired devices
        #[arg(long = "for", value_name = "DEVICE")]
        devices: Vec<String>,
        /// builds: only this project (repository folder name; repeatable)
        #[arg(long = "project", value_name = "NAME")]
        projects: Vec<String>,
        /// End the share by itself after this time: 30m, 1h, 2h30m, 1d
        #[arg(long, value_name = "TIME")]
        for_time: Option<String>,
    },
    /// Which paired device used the shell, Docker, builds, ports, logs, files
    /// or the clipboard of this device, and when
    Audit {
        /// Only the last …: 1h, 1d, 1w
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Only this paired device
        #[arg(long)]
        device: Option<String>,
        /// Only this kind: shell, docker, builds, ports, logs, files, clipboard
        #[arg(long)]
        what: Option<String>,
        /// As JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop sharing builds, Docker, ports or the shell with paired devices
    Deny {
        what: Share,
        /// Only for this paired device (repeatable); default: all
        #[arg(long = "for", value_name = "DEVICE")]
        devices: Vec<String>,
        /// builds: no longer this project (repeatable)
        #[arg(long = "project", value_name = "NAME")]
        projects: Vec<String>,
    },
    /// Keep folders such as Obsidian vaults in sync across devices
    #[command(subcommand)]
    Vault(VaultCmd),
    /// Keep dotfiles (shell, git, editor settings below ~) the same on paired
    /// devices (both sides: devcmd allow dotfiles)
    #[command(subcommand)]
    Dotfiles(DotfilesCmd),
    /// Agent skills that are symlinks into a git repository (~/.claude/skills
    /// and others), linked the same way on paired devices
    #[command(subcommand)]
    Skills(SkillsCmd),
    /// The background service (server + sync); installed automatically
    #[command(subcommand)]
    Service(ServiceCmd),
    /// Run a standalone server (advanced; the background service already serves)
    #[command(hide = true)]
    Serve {
        #[arg(short, long)]
        port: Option<u16>,
        #[arg(short, long, default_value = "0.0.0.0")]
        bind: IpAddr,
        #[arg(short, long)]
        root: Option<PathBuf>,
        #[arg(short, long)]
        name: Option<String>,
        #[arg(long)]
        no_auth: bool,
        #[arg(long)]
        read_only: bool,
        #[arg(long)]
        no_mdns: bool,
    },
    /// Find devcmd devices in the network
    #[command(hide = true)]
    Discover {
        #[arg(short, long, default_value_t = 2.0)]
        timeout: f64,
    },
    /// Store the token of a server manually (advanced; prefer `devcmd pair`)
    #[command(hide = true)]
    Login { server: String, token: String },
    /// Show (or regenerate) the token of this device's server (advanced)
    #[command(hide = true)]
    Token {
        #[arg(long)]
        regenerate: bool,
    },
    /// git credential helper (used internally by git)
    #[command(hide = true)]
    Credential { action: String },
}

#[derive(Subcommand)]
enum CacheCmd {
    /// Where the cache is, its size and hits
    Status,
    /// Keep the shared build cache on this device for all paired devices
    Host {
        #[arg(value_enum)]
        on: OnOff,
        /// Size limit: 20G (default), 500M, 1T
        #[arg(long)]
        max: Option<String>,
    },
    /// Builds here use the cache of this device (or: off)
    Use { device: String },
    /// Empty the cache on this device
    Clear,
    /// Shell lines to use the cache in your own shell (sccache, Go, Bazel)
    Env,
    /// Go's GOCACHEPROG helper (started by the go command)
    #[command(hide = true)]
    Goprog,
}

#[derive(Subcommand)]
enum ScheduleCmd {
    /// Add (or replace) a scheduled job
    Add {
        name: String,
        /// Interval: 30m, 6h, 1d, 1w
        #[arg(long)]
        every: String,
        /// Local time for daily or longer intervals, e.g. 03:00
        #[arg(long)]
        at: Option<String>,
        /// Folder to run in (default: the current one)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// The devcmd command, e.g. -- test --on mac
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Scheduled jobs and their last run
    List,
    /// Remove a scheduled job
    Remove { name: String },
    /// Keep a job, but let the service skip it
    Pause { name: String },
    /// Run a paused job on its schedule again
    Resume { name: String },
    /// Run a scheduled job now
    Run { name: String },
    /// Output of the last run
    Log { name: String },
}

#[derive(Subcommand)]
enum DcCmd {
    /// Sync the project there, build/pull the image, start the container
    Up {
        /// Recreate the container
        #[arg(long)]
        rebuild: bool,
    },
    /// A shell (or a command) in the container
    Shell {
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Send changed project files again
    Sync,
    /// Remove the container
    Down,
}

#[derive(Subcommand)]
enum ImageCmd {
    /// Copy images from this device to another
    Push {
        #[arg(required = true)]
        images: Vec<String>,
        /// Device to copy to
        #[arg(long)]
        to: String,
    },
    /// Copy images from another device to this one
    Pull {
        #[arg(required = true)]
        images: Vec<String>,
        /// Device to copy from
        #[arg(long)]
        from: String,
    },
}

#[derive(Subcommand)]
enum T3ProxyCmd {
    /// Start it (kept by the background service)
    On {
        /// HTTPS port (default 13773)
        #[arg(long)]
        port: Option<u16>,
        /// T3 Code's port on 127.0.0.1 (default: the running T3 Code's, else 3773)
        #[arg(long)]
        upstream: Option<u16>,
        /// Another name of this machine for the certificate (repeatable)
        #[arg(long = "name")]
        names: Vec<String>,
    },
    /// Stop it
    Off,
    /// Trust the proxy of a paired device here (fetches its certificate authority
    /// over the paired connection and adds it to the trust store T3 Code uses)
    Trust {
        device: String,
        /// Only save the certificate and print its path
        #[arg(long)]
        print: bool,
    },
    /// Print this device's certificate authority for the proxy (PEM)
    Ca,
}

#[derive(Subcommand)]
enum T3Cmd {
    /// T3 Code threads here or on a device
    List {
        /// Device to look at (default: this one)
        #[arg(long)]
        on: Option<String>,
    },
    /// T3 Code over HTTPS for other devices: https://0.0.0.0:13773 → its
    /// server on http://127.0.0.1:3773 here. Without a subcommand: the status
    Proxy {
        #[command(subcommand)]
        cmd: Option<T3ProxyCmd>,
    },
    /// Link T3 Code here with T3 Code on a paired device (there: devcmd allow t3):
    /// proxy on and trusted on both devices, linked over it
    Link {
        device: String,
        /// What T3 Code's agents here may do there
        #[arg(long, default_value = "approval-required", value_parser = clap::builder::PossibleValuesParser::new(t3link::ACCESS))]
        access: String,
        /// Restart T3 Code here without asking when it must load the new certificate
        #[arg(long)]
        restart: bool,
    },
    /// Restart T3 Code here (it loads trusted certificates only when it starts)
    Restart {
        /// Once no agent is working (in the background)
        #[arg(long)]
        when_idle: bool,
        /// Wait in this process (used by --when-idle)
        #[arg(long, hide = true)]
        wait: bool,
        /// Let the background service restart T3 Code by itself when a trusted
        /// certificate changed and no agent is working
        #[arg(long, value_parser = ["on", "off"])]
        auto: Option<String>,
    },
    /// Move a thread to a paired device (there: devcmd allow t3)
    Move {
        /// Thread id, id prefix or part of its title (default: the thread this runs in)
        thread: Option<String>,
        /// Target device
        #[arg(long)]
        to: String,
        /// Move all threads of a project (title or folder; without a value: the thread's project)
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        project: Option<String>,
        /// Also send the project's ignored .env files
        #[arg(long)]
        env: bool,
        /// Don't restart T3 Code there (only with a 1:1 copy: the thread shows after its next start)
        #[arg(long)]
        no_restart: bool,
        /// Copy the thread 1:1 (tool calls, subagents) into T3 Code's data instead of
        /// T3 Code's session import (restarts T3 Code there when it is idle)
        #[arg(long)]
        full: bool,
        /// Keep the thread here as well (by default it is archived here once moved)
        #[arg(long)]
        keep: bool,
        /// Only show what would be sent
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Check everything T3 Code across devices needs: versions, T3 Code, the
    /// proxy, its certificates, `allow t3` – with the command that fixes each
    Doctor {
        /// Only this paired device (default: all)
        #[arg(long, conflicts_with = "all")]
        on: Option<String>,
        /// All paired devices (the default)
        #[arg(long)]
        all: bool,
    },
    /// Fetch a thread from a paired device (there: devcmd allow t3); it is
    /// archived there once it is here
    Pull {
        /// Thread id, id prefix or part of its title there (devcmd t3 list --on <device>)
        thread: Option<String>,
        /// Device to fetch it from
        #[arg(long)]
        from: String,
        /// Pull all threads of a project (title or folder; without a value: the thread's project)
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        project: Option<String>,
        /// Also fetch the project's ignored .env files (there: devcmd allow env)
        #[arg(long)]
        env: bool,
        /// Don't restart T3 Code here (only with a 1:1 copy)
        #[arg(long)]
        no_restart: bool,
        /// Copy the thread 1:1 (tool calls, subagents) instead of T3 Code's session import
        #[arg(long)]
        full: bool,
        /// Keep the thread there as well (by default it is archived there once here)
        #[arg(long)]
        keep: bool,
    },
    /// Chat with T3 Code in the TUI: threads by project, a thread's conversation
    /// live, send, stop, answer approvals and questions
    Chat {
        /// Open this thread (id, id prefix or part of its title; default: the thread list)
        thread: Option<String>,
        /// T3 Code on a paired device (there: devcmd allow t3)
        #[arg(long)]
        on: Option<String>,
    },
    /// Send a message to a thread's agent
    Send {
        /// Thread id, id prefix or part of its title
        thread: String,
        /// The message ("-": read it from stdin)
        message: String,
        /// Wait for the agent's answer and print it
        #[arg(long)]
        wait: bool,
        /// T3 Code on a paired device (there: devcmd allow t3)
        #[arg(long)]
        on: Option<String>,
    },
    /// Archives a moved thread once its agent is done (started by `move`)
    #[command(hide = true)]
    ArchiveWhenIdle { thread: String },
}

#[derive(Subcommand)]
enum DbCmd {
    /// Write a dump of a database container to a file
    Dump {
        /// Container, on another device as <device>:<container>
        source: String,
        /// File (default: <device>-<container>-<time>.sql)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Only this database (default: all)
        #[arg(long)]
        db: Option<String>,
    },
    /// Load a dump into a database container (replaces its data)
    Restore {
        /// Container, on another device as <device>:<container>
        target: String,
        file: PathBuf,
        /// Only this database
        #[arg(long)]
        db: Option<String>,
        /// Do not ask
        #[arg(short, long)]
        yes: bool,
    },
    /// Copy the data of one database container into another (on any devices)
    Copy {
        /// From: <device>:<container> or <container>
        from: String,
        /// To: <device>:<container> or <container>
        to: String,
        /// Only this database
        #[arg(long)]
        db: Option<String>,
        /// Do not ask
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
struct BuildArgs {
    /// Device to build on (default: the only device that accepts builds;
    /// `all`: every build device at once, e.g. tests on Linux and macOS)
    #[arg(long)]
    on: Option<String>,
    /// Optimised build (cargo --release, dotnet -c Release, go -trimpath -s -w)
    #[arg(short, long)]
    release: bool,
    /// Language, if it cannot be detected
    #[arg(long, value_enum)]
    lang: Option<build::Lang>,
    /// Build/test again whenever a file of the project changes
    #[arg(short, long)]
    watch: bool,
    /// test: divide the test suite between all build devices (`--on a,b`:
    /// only these)
    #[arg(long)]
    split: bool,
    /// Extra arguments for the build tool (for `run`: for the program)
    #[arg(last = true)]
    args: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
enum Share {
    /// build, test, run and remote commands
    Builds,
    /// the Docker engine (equals root access on this device)
    Docker,
    /// services listening on localhost here
    Ports,
    /// interactive shells (devcmd shell)
    Shell,
    /// receiving files (devcmd send) – on by default
    Files,
    /// reading and setting the clipboard (devcmd clip)
    Clipboard,
    /// the devcmd log, container and service logs (devcmd logs)
    Logs,
    /// listing and fetching files of the home directory (devcmd ls / fetch, TUI file browser)
    Browse,
    /// project .env files (devcmd env) – they hold secrets
    Env,
    /// syncing dotfiles with this device (devcmd dotfiles) – shell startup files run code
    Dotfiles,
    /// T3 Code threads: moved here, listed and pulled from here (devcmd t3)
    T3,
}

#[derive(Subcommand)]
enum HooksCmd {
    /// Add the pre-push hook to this repository
    Install {
        /// Device that runs the tests (default: auto, the least busy one)
        #[arg(long)]
        on: Option<String>,
        /// Also when git uses a hooks folder shared by all repositories (core.hooksPath)
        #[arg(long)]
        shared: bool,
    },
    /// Remove devcmd's part of the pre-push hook
    Uninstall,
    /// Whether the hook is installed and the last result
    Status,
    /// Run by the hook: tests, output in .devcmd/hooks/, notification
    #[command(hide = true)]
    Run {
        #[arg(long)]
        on: String,
    },
}

#[derive(Subcommand)]
enum DockerCmd {
    /// Make the Docker engine of a paired device available here (as a docker
    /// context named after the device)
    Connect { device: Option<String> },
    /// Remove a connected Docker engine
    Disconnect { device: String },
    /// Show shared and connected Docker engines
    Status,
    /// Serve the socket in the foreground (when the background service is off)
    Proxy { device: String },
    /// CPU, memory, network and disk I/O of the running containers
    /// (`--on all`: this device and every connected engine)
    Stats {
        /// Device whose engine to read (repeatable; "all"); default: this device
        #[arg(long)]
        on: Vec<String>,
        /// Refresh every 2 seconds until Ctrl-C
        #[arg(short, long)]
        watch: bool,
    },
    /// Disk usage of images, containers, volumes and build cache
    Df {
        /// Device whose engine to read (repeatable; "all"); default: this device
        #[arg(long)]
        on: Vec<String>,
    },
    /// Remove unused Docker data (asks first): devcmd docker prune images --unused --on mac
    Prune {
        /// What to remove (default: all – containers, networks, dangling images, build cache; never volumes)
        #[arg(value_enum)]
        what: Vec<dockerm::Prune>,
        /// Unused too, not only dangling (images, build cache) / named volumes too
        #[arg(long)]
        unused: bool,
        /// Only matching objects, e.g. label=project=x or until=24h (repeatable)
        #[arg(long)]
        filter: Vec<String>,
        /// Device whose engine to clean; default: this device
        #[arg(long)]
        on: Option<String>,
        /// Don't ask
        #[arg(short, long)]
        yes: bool,
    },
    /// Back up or restore a volume as tar.gz on this device (through a
    /// short-lived alpine helper container on the volume's engine)
    #[command(subcommand)]
    Volume(VolumeCmd),
}

#[derive(Subcommand)]
enum VolumeCmd {
    /// Write a volume's files to a tar.gz here
    Backup {
        volume: String,
        /// Output file (default: <volume>-<date>-<time>.tar.gz)
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Device whose engine has the volume; default: this device
        #[arg(long)]
        on: Option<String>,
    },
    /// Unpack a tar.gz into a volume (created if missing)
    Restore {
        volume: String,
        file: PathBuf,
        /// Empty the volume first (otherwise files are added/overwritten)
        #[arg(long)]
        replace: bool,
        /// Device whose engine has the volume; default: this device
        #[arg(long)]
        on: Option<String>,
        /// Don't ask
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum EnvCmd {
    /// Sync the .env files of this project with paired devices (all, or --with)
    Sync {
        #[arg(value_enum)]
        state: OnOff,
        /// Only with this device (repeatable)
        #[arg(long, value_name = "DEVICE")]
        with: Vec<String>,
    },
    /// Send this project's .env files to a device once (its versions are kept as conflict copies)
    Push {
        #[arg(long)]
        to: String,
    },
    /// Fetch the .env files of this project from a device once (yours are kept as conflict copies)
    Pull {
        #[arg(long)]
        from: String,
    },
    /// Which .env files are synced, with whom and when
    Status,
}

#[derive(Subcommand)]
enum PluginsCmd {
    /// The plugins of the spec with state, commit and lockfile commit
    List,
    /// Clone missing plugins (shows their URLs and asks first)
    Install {
        /// Only this plugin
        name: Option<String>,
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Fetch and check out what the spec asks for; shows the new commits
    Update { name: Option<String> },
    /// Install missing, update the rest, remove plugins no longer in the spec
    Sync {
        #[arg(long, short)]
        yes: bool,
    },
    /// Remove plugin directories no longer in the spec
    Clean {
        #[arg(long, short)]
        yes: bool,
    },
    /// Check out the commits of plugins-lock.json
    Restore { name: Option<String> },
    /// Fetch and show which plugins have updates (changes nothing)
    Check { name: Option<String> },
}

#[derive(Subcommand)]
enum MirrorCmd {
    /// Mirror all repositories of a device, or one: devcmd mirror add <device> [repo]
    Add {
        device: String,
        repo: Option<String>,
    },
    /// Stop mirroring (the copy stays unless --delete)
    Remove {
        device: String,
        repo: Option<String>,
        #[arg(long)]
        delete: bool,
    },
    /// Let paired devices keep a backup copy of this device's repository
    /// (the current one, the named one, or all of them)
    Push {
        repo: Option<String>,
        /// All repositories of this device (also inside a repository)
        #[arg(long, conflicts_with = "repo")]
        all: bool,
        /// all, or devices separated by commas
        #[arg(long, default_value = "all")]
        to: String,
    },
    /// Show mirrors, when they were updated and their newest WIP snapshot
    List,
    /// Update all mirrors now
    Update,
    /// Recreate a working repository from a mirror: all branches as local
    /// branches, tags, the device's remotes and stash entries
    Restore {
        device: String,
        repo: String,
        /// Target folder (default: ./<repo>)
        dir: Option<std::path::PathBuf>,
        /// Also apply the newest snapshot of the uncommitted changes
        #[arg(long)]
        wip: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Subcommand)]
enum BuilderCmd {
    /// Accept builds from paired devices
    On,
    /// Stop accepting builds
    Off,
    /// Show whether builds are accepted, toolchains and workspace usage
    Status,
    /// Delete the build workspaces of other devices on this device
    Clean,
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install and start the background service
    Install,
    /// Stop and remove the background service
    Uninstall,
    /// Show whether service and server are running
    Status,
    /// Run the service in the foreground (logs on stdout)
    Run,
}

#[derive(Subcommand)]
enum SkillsCmd {
    /// Linked skills here and on the paired devices, and what is missing here
    #[command(alias = "status")]
    List {
        /// Only this device
        #[arg(long)]
        from: Option<String>,
    },
    /// Link the skills of the paired devices here (the same repository, found
    /// below the project folders); nothing is overwritten
    Sync {
        /// Only from this device
        #[arg(long)]
        from: Option<String>,
        /// Clone repositories that are missing into the first project folder
        #[arg(long)]
        clone: bool,
        /// Only show what would happen
        #[arg(long)]
        dry_run: bool,
    },
    /// Let the service link new skills of paired devices every 10 minutes
    Auto {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}

#[derive(Subcommand)]
enum DotfilesCmd {
    /// Sync files or folders below the home directory (joins the paired
    /// device that keeps dotfiles, or this device keeps them)
    Add {
        #[arg(required = true)]
        paths: Vec<String>,
        /// A version of this file only for devices with this operating system
        #[arg(long)]
        os: bool,
        /// A version of this file only for this device
        #[arg(long, conflicts_with = "os")]
        host: bool,
        /// Device that keeps the dotfiles (default: found automatically)
        #[arg(long)]
        from: Option<String>,
    },
    /// Stop syncing paths (the files stay on every device)
    Remove {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Synced paths and the state of every file
    #[command(alias = "status")]
    List,
    /// Sync now (on another device: join the dotfiles of a paired device)
    Sync,
    /// What differs between the synced and the local files (or a conflict by id)
    Diff { target: Option<String> },
    /// List dotfile conflicts that need a decision
    Conflicts,
    /// Resolve dotfile conflicts interactively, or directly with a flag
    #[command(group(clap::ArgGroup::new("choice").args(["current", "other", "both"])))]
    Resolve {
        id: Option<String>,
        /// Keep the synced version
        #[arg(long)]
        current: bool,
        /// Take the other version (for a first sync: the local file)
        #[arg(long)]
        other: bool,
        /// Keep both (the other one is saved next to it in the store)
        #[arg(long)]
        both: bool,
    },
}

#[derive(Subcommand)]
enum VaultCmd {
    /// Start syncing a folder. Joins the vault of the same name on a paired
    /// device if there is one, otherwise this device hosts it.
    Add {
        #[arg(required_unless_present = "preset")]
        path: Option<PathBuf>,
        /// Device that holds the vault (default: found automatically)
        #[arg(short, long, alias = "server")]
        from: Option<String>,
        /// Name of the vault (default: folder name)
        #[arg(short, long)]
        name: Option<String>,
        /// Settings instead of a folder: vscode, zed or shell (the right path
        /// on every device, only the settings files)
        #[arg(long, value_enum, conflicts_with_all = ["path", "name"])]
        preset: Option<presets::Preset>,
        /// shell preset: also source it from ~/.zshrc / ~/.bashrc
        #[arg(long, requires = "preset")]
        install: bool,
    },
    /// List synced vaults and their state
    List,
    /// Stop syncing a vault (files and history stay untouched)
    Remove { name: String },
    /// Sync now (all vaults or one)
    Sync { name: Option<String> },
    /// List conflicts that need a decision
    Conflicts,
    /// Compare both versions of a conflict
    Diff {
        id: String,
        /// Line diff instead of word diff
        #[arg(long)]
        lines: bool,
    },
    /// Resolve conflicts interactively, or directly with a flag
    #[command(group(clap::ArgGroup::new("choice").args(["current", "other", "both"])))]
    Resolve {
        /// Conflict id (default: all open conflicts)
        id: Option<String>,
        /// Keep the version that is in the vault now
        #[arg(long)]
        current: bool,
        /// Take the version of the other device
        #[arg(long)]
        other: bool,
        /// Keep both (the other version is saved next to the note)
        #[arg(long)]
        both: bool,
    },
    /// Old name of `devcmd service run`
    #[command(hide = true)]
    Daemon {
        #[arg(long)]
        serve: bool,
    },
    /// Old name of `devcmd service install`
    #[command(hide = true)]
    Install {
        #[arg(long)]
        serve: bool,
        #[arg(long)]
        no_serve: bool,
    },
    /// Old name of `devcmd service uninstall`
    #[command(hide = true)]
    Uninstall,
}

#[derive(Subcommand)]
enum DevCmd {
    /// Dev servers the background service keeps running
    #[command(alias = "list")]
    Ls,
    /// Stop a dev server (default: the one of this folder; `all`: every one)
    Stop { id: Option<String> },
    /// Show the output of a dev server
    Logs {
        id: Option<String>,
        /// Keep following it (Ctrl-C only stops following)
        #[arg(short, long)]
        follow: bool,
    },
    /// Follow a dev server again; Ctrl-C stops it, closing the terminal detaches
    Attach { id: Option<String> },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("\x1b[31merror:\x1b[0m {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    // Every installation is server and client: make sure the service runs.
    // Not for the macOS app's queries: app and service run independently.
    if !matches!(
        cli.command,
        Some(
            Cmd::Service(_)
                | Cmd::Credential { .. }
                | Cmd::Serve { .. }
                | Cmd::Mcp
                | Cmd::App { .. }
                | Cmd::Plugins { .. }
        ) | Some(Cmd::Vault(VaultCmd::Daemon { .. } | VaultCmd::Uninstall))
            | Some(Cmd::Cache {
                cmd: Some(CacheCmd::Goprog)
            })
    ) {
        sync::service::ensure();
    }
    match cli.command {
        None => tui::run(std::env::current_dir()?, false),
        Some(Cmd::Tui { init: true, .. }) => {
            let path = tui::write_starter()?;
            println!(
                "\x1b[32m✓\x1b[0m Wrote {} – edit it, then :reload in the TUI (docs/lua.md).",
                path.display()
            );
            Ok(())
        }
        Some(Cmd::Tui { path, clean, .. }) => {
            tui::run(path.map_or_else(std::env::current_dir, Ok)?, clean)
        }
        Some(Cmd::Plugins { cmd }) => {
            use plugins::Op;
            let (op, name, yes) = match cmd {
                None | Some(PluginsCmd::List) => (None, None, false),
                Some(PluginsCmd::Install { name, yes }) => (Some(Op::Install), name, yes),
                Some(PluginsCmd::Update { name }) => (Some(Op::Update), name, false),
                Some(PluginsCmd::Sync { yes }) => (Some(Op::Sync), None, yes),
                Some(PluginsCmd::Clean { yes }) => (Some(Op::Clean), None, yes),
                Some(PluginsCmd::Restore { name }) => (Some(Op::Restore), name, false),
                Some(PluginsCmd::Check { name }) => (Some(Op::Check), name, false),
            };
            let (specs, warnings) = tui::plugin_specs();
            plugins::cli(
                op,
                name.as_deref(),
                yes,
                &specs,
                &warnings,
                &tui::config_dir(),
            )
        }
        Some(Cmd::Pair {
            code: Some(code),
            host,
        }) => {
            println!(
                "Looking for the device showing {}…",
                peers::format_code(&peers::normalize_code(&code))
            );
            let p = peers::join(&code, host.as_deref())?;
            println!(
                "\x1b[32m✓\x1b[0m Paired with \x1b[1m{}\x1b[0m ({}). The link stays, also when its address changes.",
                p.name, p.addr
            );
            println!(
                "  Clone from it:  devcmd clone {}/<repo>     Its repositories:  devcmd repos {}",
                p.slug, p.slug
            );
            Ok(())
        }
        Some(Cmd::Pair { code: None, .. }) => pair_wait(),
        Some(Cmd::Devices) => devices(),
        Some(Cmd::Revoke { device }) => security::revoke(&device),
        Some(Cmd::Rotate { force }) => security::rotate(force),
        Some(Cmd::Unpair { device }) => {
            let p = peers::unpair(&device)?;
            println!("✓ {} is no longer paired.", p.name);
            Ok(())
        }
        Some(Cmd::Serve {
            port,
            bind,
            root,
            name,
            no_auth,
            read_only,
            no_mdns,
        }) => serve(port, bind, root, name, no_auth, read_only, no_mdns),
        Some(Cmd::Discover { timeout }) => {
            let found = discovery::discover(Duration::from_secs_f64(timeout))?;
            if found.is_empty() {
                println!("No devcmd devices found. (Is mDNS/UDP 5353 allowed by the firewall?)");
            }
            for s in found {
                println!("{:<24} {}", s.name, s.url());
            }
            Ok(())
        }
        Some(Cmd::Repos { device }) => repos(device),
        Some(Cmd::Login { server, token }) => {
            let url = resolve_server(&server)?;
            let hp = util::host_port(&url).ok_or_else(|| anyhow!("invalid server {server}"))?;
            let info = server::fetch_info(&tls::Endpoint::plain(hp.clone(), Some(token.clone())))?;
            let mut cfg = Config::load()?;
            cfg.servers.insert(
                hp.clone(),
                KnownServer {
                    token,
                    name: Some(info.name.clone()),
                },
            );
            cfg.save()?;
            println!(
                "✓ Logged in to {} ({hp}) – {} repositories",
                info.name,
                info.repos.len()
            );
            Ok(())
        }
        Some(Cmd::Token { regenerate }) => {
            let mut cfg = Config::load()?;
            if regenerate {
                cfg.server.token = None;
            }
            let token = cfg.ensure_token()?;
            println!("{token}");
            Ok(())
        }
        Some(Cmd::Share {
            to,
            remote,
            name,
            server,
        }) => {
            let _srv = local_server(&mut Config::load()?, None, false)?;
            share(to, server, &remote, name)
        }
        Some(Cmd::Clone { source, dir }) => {
            let _srv = local_server(&mut Config::load()?, None, false)?;
            clone(&source, dir)
        }
        Some(Cmd::Build(a)) => remote_build(build::Action::Build, a),
        Some(Cmd::Test(a)) => remote_build(build::Action::Test, a),
        Some(Cmd::Run(a)) => remote_build(build::Action::Run, a),
        Some(Cmd::Dev { cmd: Some(cmd), .. }) => match cmd {
            DevCmd::Ls => devsession::ls(),
            DevCmd::Stop { id } => devsession::stop(id.as_deref()),
            DevCmd::Logs { id, follow } => devsession::logs(id.as_deref(), follow),
            DevCmd::Attach { id } => {
                let s = devsession::resolve(id.as_deref())?;
                devsession::attach(&s.id, true).map(|_| ())
            }
        },
        Some(Cmd::Dev {
            cmd: None,
            on,
            ports,
            command,
            detach,
            here,
            mem_limit,
            turbopack,
        }) => {
            let code = devserver::run(devserver::Opts {
                on,
                ports,
                args: command,
                detach,
                here,
                mem_limit,
                turbopack,
            })?;
            if code != 0 {
                std::process::exit(code.clamp(1, 255));
            }
            Ok(())
        }
        Some(Cmd::Remote { on, command }) => remote_build(
            build::Action::Exec,
            BuildArgs {
                on,
                release: false,
                lang: None,
                watch: false,
                split: false,
                args: command,
            },
        ),
        Some(Cmd::Builder(cmd)) => builder(cmd),
        Some(Cmd::Release {
            on,
            lang,
            out,
            archive,
            args,
        }) => {
            let code = release::run(release::ReleaseOpts {
                on,
                lang,
                out,
                archive,
                args,
            })?;
            if code != 0 {
                std::process::exit(if (1..=255).contains(&code) { code } else { 1 });
            }
            Ok(())
        }
        Some(Cmd::Profile {
            on,
            lang,
            seconds,
            no_open,
            args,
        }) => {
            let code = profile::run(profile::ProfileOpts {
                on,
                lang,
                seconds,
                open: !no_open,
                args,
            })?;
            if code != 0 {
                std::process::exit(if (1..=255).contains(&code) { code } else { 1 });
            }
            Ok(())
        }
        Some(Cmd::Devcontainer { cmd, on }) => devcontainer::run(
            on,
            match cmd {
                DcCmd::Up { rebuild } => devcontainer::DcCmd::Up { rebuild },
                DcCmd::Shell { command } => devcontainer::DcCmd::Shell { command },
                DcCmd::Sync => devcontainer::DcCmd::Sync,
                DcCmd::Down => devcontainer::DcCmd::Down,
            },
        ),
        Some(Cmd::App { query, arg, caches }) => appjson::run(&query, arg, caches),
        Some(Cmd::Session {
            to,
            session,
            lines,
            no_attach,
            kill,
        }) => session::run(session::SessionOpts {
            to,
            session,
            lines,
            no_attach,
            kill,
        }),
        Some(Cmd::Cache { cmd }) => match cmd.unwrap_or(CacheCmd::Status) {
            CacheCmd::Status => cache::status(),
            CacheCmd::Host { on, max } => cache::host(matches!(on, OnOff::On), max),
            CacheCmd::Use { device } => cache::use_host(&device),
            CacheCmd::Clear => cache::clear(),
            CacheCmd::Env => cache::env(),
            CacheCmd::Goprog => gocache::run(),
        },
        Some(Cmd::Schedule(c)) => schedule::run(match c {
            ScheduleCmd::Add {
                name,
                every,
                at,
                dir,
                args,
            } => schedule::Action::Add {
                name,
                every,
                at,
                dir,
                args,
            },
            ScheduleCmd::List => schedule::Action::List,
            ScheduleCmd::Remove { name } => schedule::Action::Remove { name },
            ScheduleCmd::Pause { name } => schedule::Action::Pause { name, paused: true },
            ScheduleCmd::Resume { name } => schedule::Action::Pause {
                name,
                paused: false,
            },
            ScheduleCmd::Run { name } => schedule::Action::Run { name },
            ScheduleCmd::Log { name } => schedule::Action::Log { name },
        }),
        Some(Cmd::Dashboard { watch, web }) => dashboard::run(web, watch),
        Some(Cmd::Top {
            on,
            count,
            watch,
            machine,
        }) => top::run(on, count, watch, machine),
        Some(Cmd::T3(T3Cmd::List { on })) => t3::list(on.as_deref()),
        Some(Cmd::T3(T3Cmd::Proxy { cmd })) => match cmd {
            None => t3proxy::status(),
            Some(T3ProxyCmd::On {
                port,
                upstream,
                names,
            }) => t3proxy::on(t3proxy::OnOpts {
                port,
                upstream,
                names,
            }),
            Some(T3ProxyCmd::Off) => t3proxy::off(),
            Some(T3ProxyCmd::Trust { device, print }) => t3proxy::trust(&device, print),
            Some(T3ProxyCmd::Ca) => t3proxy::print_ca(),
        },
        Some(Cmd::T3(T3Cmd::Move {
            thread,
            to,
            project,
            env,
            no_restart,
            full,
            keep,
            dry_run,
        })) => t3::move_thread(t3::MoveOpts {
            thread,
            to,
            project,
            env,
            no_restart,
            full,
            keep,
            dry_run,
        }),
        Some(Cmd::T3(T3Cmd::Pull {
            thread,
            from,
            project,
            env,
            no_restart,
            full,
            keep,
        })) => t3::pull(t3::PullOpts {
            thread,
            from,
            project,
            env,
            no_restart,
            full,
            keep,
        }),
        Some(Cmd::T3(T3Cmd::Doctor { on, all: _ })) => t3doctor::run(on.as_deref()),
        Some(Cmd::T3(T3Cmd::ArchiveWhenIdle { thread })) => t3::archive_when_idle(&thread),
        Some(Cmd::T3(T3Cmd::Chat { thread, on })) => {
            tui::run_t3chat(std::env::current_dir()?, thread, on.unwrap_or_default())
        }
        Some(Cmd::T3(T3Cmd::Send {
            thread,
            message,
            wait,
            on,
        })) => {
            let text = if message == "-" {
                let mut s = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                s
            } else {
                message
            };
            t3client::send(on.as_deref().unwrap_or_default(), &thread, &text, wait)
        }
        Some(Cmd::T3(T3Cmd::Link {
            device,
            access,
            restart,
        })) => t3link::link(t3link::LinkOpts {
            device,
            access,
            restart,
        }),
        Some(Cmd::T3(T3Cmd::Restart {
            when_idle,
            wait,
            auto,
        })) => t3::restart(when_idle, wait, auto.map(|a| a == "on")),
        Some(Cmd::Space {
            on,
            deep,
            clean,
            dry_run,
            yes,
        }) => space::run(space::Opts {
            on,
            deep,
            clean,
            yes,
            dry_run,
        }),
        Some(Cmd::Expose {
            port,
            minutes,
            path,
        }) => expose::run(port, minutes, path),
        Some(Cmd::Image(ImageCmd::Push { images, to })) => dockerx::image(true, images, to),
        Some(Cmd::Image(ImageCmd::Pull { images, from })) => dockerx::image(false, images, from),
        Some(Cmd::Db(DbCmd::Dump { source, out, db })) => {
            dockerx::db(dockerx::DbAction::Dump { from: source, out }, db)
        }
        Some(Cmd::Db(DbCmd::Restore {
            target,
            file,
            db,
            yes,
        })) => dockerx::db(
            dockerx::DbAction::Restore {
                to: target,
                file,
                yes,
            },
            db,
        ),
        Some(Cmd::Db(DbCmd::Copy { from, to, db, yes })) => {
            dockerx::db(dockerx::DbAction::Copy { from, to, yes }, db)
        }
        Some(Cmd::Bench {
            on,
            lang,
            time,
            runs,
            args,
        }) => {
            let code = bench::run(bench::BenchOpts {
                on,
                lang,
                time,
                runs,
                args,
            })?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Some(Cmd::Forward { on, ports, auto }) => tunnel::forward(on, ports, auto),
        Some(Cmd::Ports { on, all }) => ports::run(on, all),
        Some(Cmd::Debug {
            on,
            lang,
            port,
            vscode,
            args,
        }) => {
            let code = debug::run(debug::Opts {
                on,
                lang,
                port,
                vscode,
                args,
            })?;
            if code != 0 {
                std::process::exit(if (1..=255).contains(&code) { code } else { 1 });
            }
            Ok(())
        }
        Some(Cmd::Logs {
            source,
            on,
            follow,
            lines,
            list,
        }) => logs::run(logs::Opts {
            source,
            on,
            follow,
            lines,
            list,
        }),
        Some(Cmd::Shell { on, command }) => {
            let code = tunnel::shell(on, command)?;
            if code != 0 {
                std::process::exit(code.clamp(1, 255));
            }
            Ok(())
        }
        Some(Cmd::Handoff {
            device,
            env,
            include,
        }) => handoff::send(handoff::SendOpts {
            device,
            env,
            include,
        }),
        Some(Cmd::Stash {
            to,
            from,
            message,
            moved,
        }) => stash::run(stash::Opts {
            to,
            from,
            message,
            moved,
        }),
        Some(Cmd::Env(cmd)) => envsync::run(match cmd {
            EnvCmd::Sync { state, with } => envsync::Action::Sync {
                on: matches!(state, OnOff::On),
                with,
            },
            EnvCmd::Push { to } => envsync::Action::Push { to },
            EnvCmd::Pull { from } => envsync::Action::Pull { from },
            EnvCmd::Status => envsync::Action::Status,
        }),
        Some(Cmd::Pickup { list: true, .. }) => handoff::list(),
        Some(Cmd::Pickup {
            name,
            dir,
            as_branch,
            list: false,
        }) => {
            // The handoff is fetched through this device's server.
            let _srv = local_server(&mut Config::load()?, None, false)?;
            handoff::pickup(handoff::PickupOpts {
                name,
                dir,
                as_branch,
            })
        }
        Some(Cmd::Mirror(MirrorCmd::Push { repo, all, to })) => {
            mirror::push(repo, all, &to)?;
            if !sync::service::installed() {
                println!(
                    "  \x1b[33m!\x1b[0m They fetch from this device's server – keep devcmd running here (devcmd service install)."
                );
            }
            Ok(())
        }
        Some(Cmd::Mirror(cmd)) => {
            let action = match cmd {
                MirrorCmd::Push { .. } => unreachable!(),
                MirrorCmd::Add { device, repo } => mirror::Action::Add { device, repo },
                MirrorCmd::Remove {
                    device,
                    repo,
                    delete,
                } => mirror::Action::Remove {
                    device,
                    repo,
                    delete,
                },
                MirrorCmd::List => mirror::Action::List,
                MirrorCmd::Update => mirror::Action::Update,
                MirrorCmd::Restore {
                    device,
                    repo,
                    dir,
                    wip,
                } => mirror::Action::Restore {
                    device,
                    repo,
                    dir,
                    wip,
                },
            };
            // Fetching goes through this device's server.
            let _server = if matches!(action, mirror::Action::Add { .. } | mirror::Action::Update) {
                local_server(&mut Config::load()?, None, false)?
            } else {
                None
            };
            mirror::run(action)
        }
        Some(Cmd::Mcp) => mcp::run(),
        Some(Cmd::Clean {
            path,
            older_than,
            caches,
            all,
            auto: Some(on),
            ..
        }) => clean::set_auto(
            matches!(on, OnOff::On),
            path,
            older_than.as_deref().map(clean::parse_age).transpose()?,
            caches || all,
        ),
        Some(Cmd::Clean {
            path,
            older_than,
            caches,
            remote,
            all,
            dry_run,
            yes,
            auto: None,
        }) => clean::run(clean::Opts {
            path,
            older_than: older_than.as_deref().map(clean::parse_age).transpose()?,
            yes,
            dry_run,
            remote: remote || all,
            caches: caches || all,
        }),
        Some(Cmd::Send { paths, to }) => transfer::send(paths, to),
        Some(Cmd::Clip { sync: Some(on), .. }) => clip_sync(matches!(on, OnOff::On)),
        Some(Cmd::Clip {
            to,
            from,
            file,
            out,
            text,
            sync: None,
        }) => transfer::clip(to, from, file, out, text),
        Some(Cmd::Ls { spec }) => browse::ls(&spec),
        Some(Cmd::Fetch { spec, dest }) => browse::fetch(&spec, dest),
        Some(Cmd::Wake { device, no_wait }) => wake(&device, !no_wait),
        Some(Cmd::Status { device }) => status(device),
        Some(Cmd::Address {
            device,
            addr,
            remove,
        }) => address(&device, addr, remove),
        Some(Cmd::Update { check, all }) => update::run(update::Opts { check, all }),
        Some(Cmd::Docker(cmd)) => match cmd {
            DockerCmd::Connect { device } => tunnel::docker_connect(device),
            DockerCmd::Disconnect { device } => tunnel::docker_disconnect(&device),
            DockerCmd::Status => tunnel::docker_status(),
            DockerCmd::Proxy { device } => tunnel::docker_proxy(&device),
            DockerCmd::Stats { on, watch } => dockerm::stats_cli(on, watch),
            DockerCmd::Df { on } => dockerm::df_cli(on),
            DockerCmd::Prune {
                what,
                unused,
                filter,
                on,
                yes,
            } => dockerm::prune_cli(on, what, unused, filter, yes),
            DockerCmd::Volume(VolumeCmd::Backup { volume, out, on }) => {
                dockerm::volume_backup(on, volume, out)
            }
            DockerCmd::Volume(VolumeCmd::Restore {
                volume,
                file,
                replace,
                on,
                yes,
            }) => dockerm::volume_restore(on, volume, file, replace, yes),
        },
        Some(Cmd::Compose { on, args }) => compose(on, args),
        Some(Cmd::Up {
            on,
            init,
            force,
            no_logs,
        }) => up::up(up::Opts {
            on,
            init,
            force,
            no_logs,
        }),
        Some(Cmd::Down { on }) => up::down(on),
        Some(Cmd::Hooks(c)) => {
            let cwd = std::env::current_dir()?;
            match c {
                HooksCmd::Install { on, shared } => hooks::install(&cwd, on, shared),
                HooksCmd::Uninstall => hooks::uninstall(&cwd),
                HooksCmd::Status => hooks::status(&cwd),
                HooksCmd::Run { on } => hooks::run(&cwd, on),
            }
        }
        Some(Cmd::Allow {
            what,
            devices,
            projects,
            for_time,
        }) => share_access(
            what,
            true,
            devices,
            projects,
            for_time
                .as_deref()
                .map(config::parse_for_time)
                .transpose()?,
        ),
        Some(Cmd::Audit {
            since,
            device,
            what,
            json,
        }) => audit::run(since, device, what, json),
        Some(Cmd::Deny {
            what,
            devices,
            projects,
        }) => share_access(Some(what), false, devices, projects, None),
        Some(Cmd::Vault(cmd)) => {
            // Vaults of paired devices sync through this device's server.
            let _srv = match cmd {
                VaultCmd::Add { .. } | VaultCmd::Sync { .. } => {
                    local_server(&mut Config::load()?, None, false)?
                }
                _ => None,
            };
            vault(cmd)
        }
        Some(Cmd::Skills(cmd)) => match cmd {
            SkillsCmd::List { from } => skills::list(from),
            SkillsCmd::Sync {
                from,
                clone,
                dry_run,
            } => skills::run_sync(from, clone, dry_run),
            SkillsCmd::Auto { state } => skills::set_auto(state == "on"),
        },
        Some(Cmd::Dotfiles(cmd)) => {
            // The store syncs through this device's server.
            let _srv = match cmd {
                DotfilesCmd::Add { .. }
                | DotfilesCmd::Sync
                | DotfilesCmd::Remove { .. }
                | DotfilesCmd::Resolve { .. } => local_server(&mut Config::load()?, None, false)?,
                _ => None,
            };
            dotfiles::run(match cmd {
                DotfilesCmd::Add {
                    paths,
                    os,
                    host,
                    from,
                } => dotfiles::Action::Add {
                    paths,
                    os,
                    host,
                    from,
                },
                DotfilesCmd::Remove { paths } => dotfiles::Action::Remove { paths },
                DotfilesCmd::List => dotfiles::Action::List,
                DotfilesCmd::Sync => dotfiles::Action::Sync,
                DotfilesCmd::Diff { target } => dotfiles::Action::Diff { target },
                DotfilesCmd::Conflicts => dotfiles::Action::Conflicts,
                DotfilesCmd::Resolve {
                    id,
                    current,
                    other,
                    both,
                } => {
                    use sync::conflicts::Choice;
                    let choice = if current {
                        Some(Choice::Current)
                    } else if other {
                        Some(Choice::Other)
                    } else if both {
                        Some(Choice::Both)
                    } else {
                        None
                    };
                    dotfiles::Action::Resolve { id, choice }
                }
            })
        }
        Some(Cmd::Service(cmd)) => match cmd {
            ServiceCmd::Install => sync::service::install(),
            ServiceCmd::Uninstall => sync::service::uninstall(),
            ServiceCmd::Status => sync::service::status(),
            ServiceCmd::Run => sync::daemon(false),
        },
        Some(Cmd::Credential { action }) => credential(&action),
    }
}

/// `devcmd pair` without a code: show one and wait for the other device.
fn pair_wait() -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.ensure_device_id()?;
    let token = cfg.ensure_token()?;
    let known: Vec<String> = cfg.peers.iter().map(|p| p.id.clone()).collect();
    // Normally the background service answers; otherwise serve for the moment.
    let _temp = local_server(&mut cfg, Some(token), true)?;
    let code = peers::start_pairing()?;
    println!("Pairing code for \x1b[1m{}\x1b[0m:\n", cfg.device_name());
    println!("      \x1b[1;34m{}\x1b[0m\n", peers::format_code(&code));
    println!("On the other device run:  devcmd pair {code}");
    println!(
        "(or press j in the Devices tab of the TUI). Valid for {} minutes – waiting…",
        peers::PAIR_SECS / 60
    );
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(c) = Config::load()
            && let Some(p) = c.peers.iter().find(|p| !known.contains(&p.id))
        {
            println!(
                "\x1b[32m✓\x1b[0m Paired with \x1b[1m{}\x1b[0m ({}).",
                p.name, p.addr
            );
            return Ok(());
        }
        if peers::pairing_secs_left().is_none() {
            bail!(
                "no device paired – the code expired or was entered wrong too often. Run `devcmd pair` again."
            );
        }
    }
}

/// Makes sure this device's server runs (normally the background service):
/// pairing answers through it, and git reaches paired devices through it.
/// Returns a temporary server to keep alive while the command runs.
fn local_server(
    cfg: &mut Config,
    token: Option<String>,
    announce: bool,
) -> Result<Option<server::ServerHandle>> {
    let up = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], cfg.server.port)),
        Duration::from_millis(300),
    )
    .is_ok();
    if up {
        return Ok(None);
    }
    cfg.ensure_device_id()?;
    let token = match token {
        Some(t) => t,
        None => cfg.ensure_token()?,
    };
    let opts = server::ServerOptions {
        announce,
        ..own_server_options(cfg, token)
    };
    Ok(Some(
        server::start(opts, server::Logger::Buffer(Default::default()))
            .context("starting this device's server")?,
    ))
}

/// Server settings of this installation (service, TUI fallback, pairing).
pub fn own_server_options(cfg: &Config, token: String) -> server::ServerOptions {
    server::ServerOptions {
        root: cfg.repo_root(),
        bind: std::net::Ipv4Addr::UNSPECIFIED.into(),
        port: cfg.server.port,
        token: Some(token),
        read_only: false,
        name: cfg.device_name(),
        announce: true,
        log_fetches: true,
        peers: true,
        device_id: cfg.device.id.clone(),
        tls: true,
    }
}

fn clip_sync(on: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.clipboard.sync = on;
    if on {
        // Syncing means the other devices may set this clipboard.
        cfg.clipboard.accept = true;
    }
    cfg.save()?;
    if on {
        println!(
            "\x1b[32m✓\x1b[0m Clipboard sync on: copied text goes to paired devices with sync on, and theirs comes here."
        );
        println!("  Turn it on on the other devices too: devcmd clip --sync on");
        if !sync::service::installed() {
            println!(
                "  \x1b[33m!\x1b[0m Sync runs in the background service: devcmd service install"
            );
        }
    } else {
        println!(
            "Clipboard sync off. (`devcmd deny clipboard` also stops `devcmd clip` from other devices.)"
        );
    }
    Ok(())
}

fn wake(device: &str, wait: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let p = cfg
        .peer(device)
        .cloned()
        .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
    if p.mac.is_empty() {
        bail!(
            "the MAC address of {} is not known yet – it is learned while the device is online (devcmd devices); update devcmd there if needed",
            p.name
        );
    }
    let last_ip = p.addr.rsplit_once(':').and_then(|(h, _)| h.parse().ok());
    sysinfo::send_magic(&p.mac, last_ip)?;
    println!("Wake-up packet sent to {} ({}).", p.name, p.mac);
    if !wait {
        return Ok(());
    }
    if peers::wait_online(&mut cfg, &p.id, Duration::from_secs(90)) {
        println!("\x1b[32m●\x1b[0m {} is online.", p.name);
        Ok(())
    } else {
        bail!(
            "{} did not come online – is Wake-on-LAN enabled there (BIOS/UEFI; macOS: Energy → Wake for network access)?",
            p.name
        )
    }
}

fn status(only: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let mut rows: Vec<(String, Option<sysinfo::Stats>, String)> = Vec::new();
    let me = cfg.device_name();
    let wanted = |name: &str, slug: &str| {
        only.as_deref()
            .is_none_or(|o| o.eq_ignore_ascii_case(name) || o.eq_ignore_ascii_case(slug))
    };
    if wanted(&me, &util::slug(&me))
        || only
            .as_deref()
            .is_some_and(|o| ["self", "this", "local"].contains(&o))
    {
        rows.push((
            format!("{me} (this)"),
            Some(sysinfo::stats()),
            String::new(),
        ));
    }
    if let Some(o) = &only
        && rows.is_empty()
        && cfg.peer(o).is_none()
    {
        bail!("'{o}' is not paired – see `devcmd devices`");
    }
    let ids: Vec<(String, String, String)> = cfg
        .peers
        .iter()
        .filter(|p| {
            wanted(&p.name, &p.slug)
                || only
                    .as_deref()
                    .is_some_and(|o| cfg.peer(o).is_some_and(|q| q.id == p.id))
        })
        .map(|p| (p.id.clone(), p.name.clone(), p.addr.clone()))
        .collect();
    let mut infos: Vec<(String, String, Option<server::ServerInfo>)> = std::thread::scope(|s| {
        let cfg = &cfg;
        let hs: Vec<_> = ids
            .iter()
            .map(|(id, name, addr)| {
                (
                    id.clone(),
                    name.clone(),
                    s.spawn(move || {
                        cfg.peer(id)
                            .and_then(|p| peers::info_at(cfg, p, addr, Duration::from_secs(3)).ok())
                    }),
                )
            })
            .collect();
        hs.into_iter()
            .map(|(id, n, h)| (id, n, h.join().ok().flatten()))
            .collect()
    });
    // Not at its last address: look for it elsewhere.
    let mut learned = false;
    for (id, _, info) in infos.iter_mut().filter(|i| i.2.is_none()) {
        *info = peers::locate(&mut cfg, id, Duration::from_secs(3));
        learned |= info.is_some();
    }
    let mut versions = Vec::new();
    for (id, name, info) in infos {
        match info {
            Some(i) => {
                learned |= peers::learn(&mut cfg, &id, &i);
                versions.push((name.clone(), i.version.clone()));
                let note = if i.stats.is_none() {
                    "update devcmd there for status".to_string()
                } else {
                    String::new()
                };
                rows.push((name, i.stats, note));
            }
            None => rows.push((name, None, "offline".into())),
        }
    }
    if learned {
        let _ = cfg.save();
        let _ = peers::write_gitconfig(&cfg);
    }
    println!(
        "\x1b[1m{:<24} {:>10} {:>22} {:>22} {:>8} {:>10} {:>5}\x1b[0m",
        "DEVICE", "CPU", "MEMORY", "DISK", "UP", "POWER", "JOBS"
    );
    for (name, st, note) in rows {
        match st {
            Some(st) => println!(
                "{:<24} {:>10} {:>22} {:>22} {:>8} {:>10} {:>5}",
                name,
                format!("{:.0}% ×{}", st.cpu_share() * 100.0, st.cpus),
                format!(
                    "{} / {}",
                    sysinfo::human_bytes(st.mem_used()),
                    sysinfo::human_bytes(st.mem_total)
                ),
                format!("{} free", sysinfo::human_bytes(st.disk_free)),
                sysinfo::human_uptime(st.uptime),
                match (st.battery, st.on_battery) {
                    (Some(b), true) => format!("🔋 {b}%"),
                    (Some(b), false) => format!("⚡ {b}%"),
                    (None, _) => "⚡".into(),
                },
                st.jobs
            ),
            None => println!("\x1b[2m{name:<24} {note}\x1b[0m"),
        }
    }
    if let Some(note) = update::mismatch_note(&versions) {
        println!("{note}");
    }
    Ok(())
}

fn address(device: &str, addr: Option<String>, remove: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let id = cfg
        .peer(device)
        .map(|p| p.id.clone())
        .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
    let p = cfg.peers.iter_mut().find(|p| p.id == id).expect("peer");
    match (addr, remove) {
        (None, false) => {
            println!("\x1b[1m{}\x1b[0m", p.name);
            println!(
                "  current   {}",
                if p.addr.is_empty() {
                    "unknown"
                } else {
                    &p.addr
                }
            );
            for a in &p.extra {
                println!("  extra     {a}");
            }
            for a in &p.seen {
                println!("  \x1b[2mreported  {a}\x1b[0m");
            }
            if !p.mac.is_empty() {
                println!("  \x1b[2mMAC       {}\x1b[0m", p.mac);
            }
            return Ok(());
        }
        (None, true) => p.extra.clear(),
        (Some(a), true) => p.extra.retain(|x| x != &a),
        (Some(a), false) => {
            if a.contains('/') || a.contains(char::is_whitespace) {
                bail!(
                    "expected host or host:port, e.g. macbook.tail1234.ts.net or 100.101.102.103:9420"
                );
            }
            if !p.extra.contains(&a) {
                p.extra.push(a.clone());
            }
            let name = p.name.clone();
            let found = peers::locate(&mut cfg, &id, Duration::from_secs(3));
            cfg.save()?;
            peers::write_gitconfig(&cfg)?;
            match found {
                Some(_) => println!(
                    "\x1b[32m✓\x1b[0m {name} reachable at {}.",
                    cfg.peer(&id).map(|p| p.addr.clone()).unwrap_or_default()
                ),
                None => println!(
                    "Saved. {name} does not answer right now; devcmd tries {a} whenever it looks for it."
                ),
            }
            return Ok(());
        }
    }
    cfg.save()?;
    println!("Extra addresses of {device} updated.");
    Ok(())
}

fn devices() -> Result<()> {
    let mut cfg = Config::load()?;
    let my_id = cfg.ensure_device_id()?;
    let up = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], cfg.server.port)),
        Duration::from_millis(300),
    )
    .is_ok();
    println!(
        "\x1b[1m{}\x1b[0m  (this device)  {}",
        cfg.device_name(),
        if up {
            format!("\x1b[32m● online\x1b[0m  port {}", cfg.server.port)
        } else {
            "\x1b[33m○ server not running\x1b[0m – devcmd service install".into()
        }
    );
    if let Ok(id) = tls::identity() {
        println!(
            "  \x1b[2mcertificate {} (encrypted connections)\x1b[0m",
            tls::short_fp(&id.fp)
        );
    }
    let found = peers::refresh(&mut cfg);
    println!();
    if cfg.peers.is_empty() {
        println!(
            "No paired devices yet. Run `devcmd pair` on one device and `devcmd pair <code>` on the other."
        );
    } else {
        println!("Paired devices:");
    }
    let mut learned: Vec<(String, server::ServerInfo)> = Vec::new();
    // Every device at once; printed in order.
    let answers = util::par_map(&cfg.peers, |p| {
        (!p.fp.is_empty()).then(|| {
            server::http(
                "GET",
                &peers::endpoint(&cfg, Some(p)),
                "/api/info",
                None,
                Duration::from_secs(2),
            )
        })
    });
    for (p, answer) in cfg.peers.iter().zip(answers) {
        let Some(answer) = answer else {
            println!(
                "  \x1b[33m●\x1b[0m {:<20} {:<22} paired before encryption – pair again (devcmd pair)",
                p.name, p.addr
            );
            continue;
        };
        match answer {
            Ok((200, body)) => {
                let info = serde_json::from_str::<server::ServerInfo>(&body).ok();
                if let Some(i) = &info {
                    learned.push((p.id.clone(), i.clone()));
                }
                let n = info.as_ref().map(|i| i.repos.len()).unwrap_or(0);
                let version = info.as_ref().map(|i| i.version.clone());
                let mut builds = match info.as_ref().and_then(|i| i.build.clone()) {
                    Some(b) if b.accept => format!(
                        " · builds {} ({})",
                        b.platform(),
                        if b.tools.is_empty() {
                            "no toolchains".into()
                        } else {
                            b.tools.join(", ")
                        }
                    ),
                    _ => String::new(),
                };
                if let Some(a) = info.and_then(|i| i.access) {
                    if a.docker && a.docker_engine {
                        builds.push_str(" · docker");
                    }
                    if a.ports {
                        builds.push_str(" · ports");
                    }
                    if a.shell {
                        builds.push_str(" · shell");
                    }
                    if a.clipboard {
                        builds.push_str(" · clipboard");
                    }
                }
                if let Some(v) = version.filter(|v| v != update::VERSION) {
                    builds.push_str(&format!(" · \x1b[33mdevcmd {v}\x1b[0m"));
                }
                println!(
                    "  \x1b[32m●\x1b[0m {:<20} {:<22} online · {n} repositories{builds}",
                    p.name, p.addr
                );
            }
            Ok((401, _)) => println!(
                "  \x1b[31m●\x1b[0m {:<20} {:<22} refuses access – pair again",
                p.name, p.addr
            ),
            _ => println!("  \x1b[2m○ {:<20} {:<22} offline\x1b[0m", p.name, p.addr),
        }
    }
    let versions: Vec<(String, String)> = learned
        .iter()
        .filter_map(|(id, i)| {
            cfg.peers
                .iter()
                .find(|p| &p.id == id)
                .map(|p| (p.name.clone(), i.version.clone()))
        })
        .collect();
    if let Some(note) = update::mismatch_note(&versions) {
        println!("{note}");
    }
    let mut changed = false;
    for (id, info) in &learned {
        changed |= peers::learn(&mut cfg, id, info);
    }
    if changed {
        let _ = cfg.save();
    }
    let nearby: Vec<_> = found
        .iter()
        .filter(|d| !d.id.is_empty() && d.id != my_id && cfg.peers.iter().all(|p| p.id != d.id))
        .collect();
    if !nearby.is_empty() {
        println!("\nNearby, not paired:");
        for d in nearby {
            println!("  ◆ {:<20} {}:{}", d.name, d.addr, d.port);
        }
        println!("  Pair: `devcmd pair` there, then `devcmd pair <code>` here.");
    }
    Ok(())
}

fn remote_build(action: build::Action, a: BuildArgs) -> Result<()> {
    if a.split {
        if action != build::Action::Test {
            bail!("--split works with test");
        }
        let code = testsplit::run(build::Opts {
            on: a.on,
            action,
            release: a.release,
            lang: a.lang,
            args: a.args,
        })?;
        if code != 0 {
            std::process::exit(if (1..=255).contains(&code) { code } else { 1 });
        }
        return Ok(());
    }
    if a.watch {
        if !matches!(action, build::Action::Build | build::Action::Test) {
            bail!("--watch works with build and test");
        }
        return build::watch(build::Opts {
            on: a.on,
            action,
            release: a.release,
            lang: a.lang,
            args: a.args,
        });
    }
    let started = std::time::Instant::now();
    let code = build::run(build::Opts {
        on: a.on,
        action,
        release: a.release,
        lang: a.lang,
        args: a.args,
    })?;
    // Long builds: tell the user, who has probably switched windows.
    if action != build::Action::Exec && started.elapsed() > Duration::from_secs(15) {
        let what = match action {
            build::Action::Test => "Tests",
            build::Action::Run => "Program",
            _ => "Build",
        };
        if code == 0 {
            notify::send(
                &format!("{what} finished"),
                &format!("after {}s", started.elapsed().as_secs()),
            );
        } else {
            notify::send(
                &format!("{what} failed"),
                &format!("exit code {code} after {}s", started.elapsed().as_secs()),
            );
        }
    }
    if code != 0 {
        std::process::exit(if (1..=255).contains(&code) { code } else { 1 });
    }
    Ok(())
}

fn compose(on: Option<String>, args: Vec<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    // The files live in a build workspace there: keep the project name of this folder.
    let full = up::compose_command(&cwd, None, &args);
    remote_build(
        build::Action::Exec,
        BuildArgs {
            on,
            release: false,
            lang: None,
            watch: false,
            split: false,
            args: full,
        },
    )
}

impl Share {
    fn kind(self) -> config::ShareKind {
        match self {
            Share::Builds => config::ShareKind::Builds,
            Share::Docker => config::ShareKind::Docker,
            Share::Ports => config::ShareKind::Ports,
            Share::Shell => config::ShareKind::Shell,
            Share::Files => config::ShareKind::Files,
            Share::Clipboard => config::ShareKind::Clipboard,
            Share::Logs => config::ShareKind::Logs,
            Share::Browse => config::ShareKind::Browse,
            Share::Env => config::ShareKind::Env,
            Share::Dotfiles => config::ShareKind::Dotfiles,
            Share::T3 => config::ShareKind::T3,
        }
    }
}

fn share_access(
    what: Option<Share>,
    on: bool,
    only: Vec<String>,
    projects: Vec<String>,
    for_time: Option<u64>,
) -> Result<()> {
    let mut cfg = Config::load()?;
    if for_time.is_some() && what.is_none() {
        bail!(
            "name what to share: devcmd allow <builds|docker|ports|shell|files|clipboard|logs> --for-time 1h"
        );
    }
    if for_time.is_some() && !projects.is_empty() {
        bail!(
            "--for-time limits devices, not projects: devcmd allow builds --for <device> --for-time 1h"
        );
    }
    if !projects.is_empty() {
        if !matches!(what, Some(Share::Builds)) {
            bail!("--project is for builds: devcmd allow builds --project <name>");
        }
        if !only.is_empty() {
            bail!(
                "--project applies to all devices that may build here; limit devices separately with --for"
            );
        }
        if on {
            for p in &projects {
                if !cfg.build.projects.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                    cfg.build.projects.push(p.clone());
                }
            }
            if !cfg.build.accept {
                cfg.set_share(config::ShareKind::Builds, true, &[]);
            }
        } else {
            if cfg.build.projects.is_empty() {
                bail!(
                    "builds are allowed for all projects – limit them with: devcmd allow builds --project <name>"
                );
            }
            cfg.build
                .projects
                .retain(|x| !projects.iter().any(|p| p.eq_ignore_ascii_case(x)));
            if cfg.build.projects.is_empty() {
                // An empty list would mean "all projects".
                cfg.set_share(config::ShareKind::Builds, false, &[]);
                println!("\x1b[2mNo project left – builds are off now.\x1b[0m\n");
            }
        }
        cfg.save()?;
    } else if let Some(w) = what {
        let ids = only
            .iter()
            .map(|d| {
                cfg.peer(d)
                    .map(|p| p.id.clone())
                    .ok_or_else(|| anyhow!("'{d}' is not paired – see `devcmd devices`"))
            })
            .collect::<Result<Vec<_>>>()?;
        let k = w.kind();
        let (was_on, was_devices) = cfg.share(k);
        match for_time {
            Some(secs) => {
                let until = config::unix_now() + secs;
                if let Some(note) = grant_for_time(&mut cfg, k, &ids, until, was_on, &was_devices) {
                    println!("\x1b[2m{note}\x1b[0m\n");
                }
            }
            None => {
                // A plain allow or deny replaces time limits of the same devices.
                cfg.timed
                    .retain(|t| t.what != k.name() || !(ids.is_empty() || ids.contains(&t.peer)));
                cfg.set_share(k, on, &ids);
                if on && !ids.is_empty() && was_on && was_devices.is_empty() {
                    println!(
                        "\x1b[2m{} was already shared with all paired devices. To limit it: devcmd deny {} --for <device>\x1b[0m\n",
                        k.name(),
                        k.name()
                    );
                }
            }
        }
        cfg.save()?;
    } else if !only.is_empty() {
        bail!(
            "name what to share: devcmd allow <builds|docker|ports|shell|files|clipboard|logs|browse> --for <device>"
        );
    }
    let names = |ids: &[String]| {
        ids.iter()
            .map(|id| {
                cfg.peers
                    .iter()
                    .find(|p| p.id == *id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| format!("unpaired {}", &id[..id.len().min(6)]))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let row = |k: config::ShareKind, note: &str| {
        let (shared, devices) = cfg.share(k);
        let mark = match (shared, devices.is_empty()) {
            (false, _) => "\x1b[2m○ not shared\x1b[0m".to_string(),
            (true, true) => "\x1b[32m● all devices\x1b[0m".to_string(),
            (true, false) => format!("\x1b[32m● {}\x1b[0m", names(&devices)),
        };
        let mut only = if k == config::ShareKind::Builds && shared && !cfg.build.projects.is_empty()
        {
            format!(" · only {}", cfg.build.projects.join(", "))
        } else {
            String::new()
        };
        let now = config::unix_now();
        for t in cfg.timed_shares(k) {
            let who = if t.peer.is_empty() {
                "all".to_string()
            } else {
                names(std::slice::from_ref(&t.peer))
            };
            only += &format!(
                " \x1b[33m⏱ {who} ends {}\x1b[0m",
                config::remaining(t.until.saturating_sub(now))
            );
        }
        println!(
            "  {:<10} {mark}{only}\n  {:<10} \x1b[2m{note}\x1b[0m",
            k.name(),
            ""
        );
    };
    use config::ShareKind as K;
    println!(
        "\x1b[1m{}\x1b[0m shares with paired devices:",
        cfg.device_name()
    );
    row(
        K::Builds,
        "build, test, run and remote commands (runs their code here)",
    );
    row(
        K::Docker,
        if tunnel::docker_socket().is_some() {
            "the Docker engine (equals root access here)"
        } else {
            "the Docker engine – none running here"
        },
    );
    row(K::Ports, "services listening on localhost here");
    row(K::Shell, "a shell as your user here (devcmd shell)");
    row(
        K::Files,
        "receive files into the download folder (devcmd send)",
    );
    row(K::Clipboard, "read and set the clipboard (devcmd clip)");
    row(
        K::Logs,
        "read the devcmd log, container and service logs (devcmd logs)",
    );
    row(
        K::Browse,
        "list and fetch files of the home directory (devcmd ls / fetch)",
    );
    row(
        K::Env,
        "read and write the .env files of projects here (devcmd env)",
    );
    row(
        K::T3,
        "T3 Code threads: move them here, list and pull them from here (devcmd t3)",
    );
    row(
        K::Dotfiles,
        "sync dotfiles with this device (devcmd dotfiles) – shell startup files run code",
    );
    let slug = util::slug(&cfg.device_name());
    match (what, on) {
        (None, _) => println!(
            "\nChange with: devcmd allow|deny <builds|docker|ports|shell|files|clipboard|logs|browse|env|t3|dotfiles> [--for <device>]"
        ),
        (Some(Share::Docker), true) => {
            println!("\nOn a paired device:  devcmd docker connect {slug}")
        }
        (Some(Share::Browse), true) => println!(
            "\nOn a paired device:  devcmd ls {slug}:   (hidden files: [browse] hidden = true)"
        ),
        (Some(Share::Shell), true) => println!("\nOn a paired device:  devcmd shell --on {slug}"),
        (Some(Share::Ports), true) => {
            println!("\nOn a paired device:  devcmd forward --on {slug} <port>")
        }
        (Some(Share::Clipboard), true) => {
            println!("\nOn a paired device:  devcmd clip --from {slug}  /  devcmd clip --to {slug}")
        }
        (Some(Share::Logs), true) => println!(
            "\nOn a paired device:  devcmd logs --on {slug} [docker:<container>|unit:<service>] [-f]"
        ),
        _ => {}
    }
    Ok(())
}

/// `devcmd allow <what> [--for …] --for-time …`: shares `k` until `until`.
/// Returns a note when nothing had to change (already shared for good).
fn grant_for_time(
    cfg: &mut Config,
    k: config::ShareKind,
    ids: &[String],
    until: u64,
    was_on: bool,
    was_devices: &[String],
) -> Option<String> {
    let name = k.name().to_string();
    if ids.is_empty() {
        let existing = cfg
            .timed
            .iter()
            .position(|t| t.what == name && t.peer.is_empty());
        if existing.is_none() && was_on && was_devices.is_empty() {
            return Some(format!(
                "{name} is already shared with all paired devices without a time limit – to limit it: devcmd deny {name}, then allow it with --for-time"
            ));
        }
        // Extending a timed grant keeps what it restores at the end.
        let before = match existing {
            Some(i) => cfg.timed.remove(i).before,
            None => was_on.then(|| was_devices.to_vec()),
        };
        cfg.timed.push(config::TimedShare {
            what: name,
            peer: String::new(),
            until,
            before,
        });
        cfg.set_share(k, true, &[]);
        return None;
    }
    let mut skipped = Vec::new();
    for id in ids {
        let existing = cfg
            .timed
            .iter()
            .position(|t| t.what == name && t.peer == *id);
        let for_good = was_on
            && (was_devices.is_empty() || was_devices.contains(id))
            && existing.is_none()
            && !cfg
                .timed
                .iter()
                .any(|t| t.what == name && t.peer.is_empty());
        if for_good {
            skipped.push(
                cfg.peers
                    .iter()
                    .find(|p| p.id == *id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| id.clone()),
            );
            continue;
        }
        if let Some(i) = existing {
            cfg.timed.remove(i);
        }
        cfg.timed.push(config::TimedShare {
            what: name.clone(),
            peer: id.clone(),
            until,
            before: None,
        });
        cfg.set_share(k, true, std::slice::from_ref(id));
    }
    (!skipped.is_empty()).then(|| format!("{name} is already shared with {} without a time limit – to limit it: devcmd deny {name} --for <device>, then allow it with --for-time", skipped.join(", ")))
}

fn builder(cmd: BuilderCmd) -> Result<()> {
    let mut cfg = Config::load()?;
    match cmd {
        BuilderCmd::On | BuilderCmd::Off => {
            cfg.set_share(
                config::ShareKind::Builds,
                matches!(cmd, BuilderCmd::On),
                &[],
            );
            cfg.save()?;
        }
        BuilderCmd::Clean => {
            let freed = build::clean()?;
            println!(
                "✓ Build workspaces removed ({:.1} MB freed)",
                freed as f64 / 1048576.0
            );
            return Ok(());
        }
        BuilderCmd::Status => {}
    }
    let info = build::local_info(cfg.build.accept);
    if info.accept {
        println!(
            "\x1b[32m●\x1b[0m \x1b[1m{}\x1b[0m accepts builds from paired devices ({})",
            cfg.device_name(),
            info.platform()
        );
    } else {
        println!(
            "○ \x1b[1m{}\x1b[0m does not accept builds – enable with `devcmd builder on`",
            cfg.device_name()
        );
    }
    let tools = |t: &str| {
        if info.tools.iter().any(|x| x == t) {
            "\x1b[32m✓\x1b[0m"
        } else {
            "\x1b[2m–\x1b[0m"
        }
    };
    println!(
        "  toolchains  {} go   {} cargo   {} dotnet",
        tools("go"),
        tools("cargo"),
        tools("dotnet")
    );
    let (n, bytes) = build::workspace_usage();
    if n > 0 {
        println!(
            "  workspaces  {n} ({:.1} MB) – free with `devcmd builder clean`",
            bytes as f64 / 1048576.0
        );
    }
    if info.accept && matches!(cmd, BuilderCmd::On) {
        println!(
            "\nOn a paired device:  devcmd build --on {}",
            util::slug(&cfg.device_name())
        );
    }
    Ok(())
}

fn vault(cmd: VaultCmd) -> Result<()> {
    use sync::conflicts::{self, Choice};
    match cmd {
        VaultCmd::Add {
            path,
            from,
            name,
            preset: None,
            ..
        } => vault_add(path.unwrap_or_default(), from, name),
        VaultCmd::Add {
            from,
            preset: Some(p),
            install,
            ..
        } => {
            let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
            let dir = p.path(&home, cfg!(target_os = "macos"));
            presets::prepare(p, &dir)?;
            vault_add(dir.clone(), from, Some(p.name().to_string()))?;
            if p == presets::Preset::Shell {
                if install {
                    for f in presets::install_rc(&home, &dir)? {
                        println!("✓ {} reads it now", f.display());
                    }
                } else {
                    println!(
                        "Put aliases and exports into {}; to load it, add to ~/.zshrc or ~/.bashrc:\n  {}\n  (or run this again with --install)",
                        dir.join("rc.sh").display(),
                        presets::rc_line(&dir)
                    );
                }
            }
            Ok(())
        }
        VaultCmd::List => {
            let cfg = Config::load()?;
            if cfg.vaults.is_empty() {
                println!("No vaults yet. Start with: devcmd vault add <path-to-vault>");
            }
            for v in &cfg.vaults {
                let st = sync::load_state(&v.path);
                let open = conflicts::list(&v.path).len();
                let last = st.last_sync.map(|t| {
                    let (d, h) = util::local_datetime(t);
                    format!("{d} {h}")
                });
                println!("\x1b[1m{}\x1b[0m  {}", v.name, v.path.display());
                println!("    remote    {}", v.remote);
                println!("    last sync {}", last.unwrap_or_else(|| "never".into()));
                if let Some(e) = st.last_error {
                    println!("    \x1b[31merror\x1b[0m     {e}");
                }
                if open > 0 {
                    println!("    \x1b[33m{open} conflict(s)\x1b[0m – devcmd vault resolve");
                }
            }
            Ok(())
        }
        VaultCmd::Remove { name } => {
            let mut cfg = Config::load()?;
            let before = cfg.vaults.len();
            cfg.vaults.retain(|v| v.name != name);
            if cfg.vaults.len() == before {
                bail!("no vault named '{name}'");
            }
            cfg.save()?;
            println!("✓ '{name}' is no longer synced (files were not touched).");
            Ok(())
        }
        VaultCmd::Sync { name } => {
            let cfg = Config::load()?;
            let device = cfg.device_name();
            let mut any = false;
            for v in cfg
                .vaults
                .iter()
                .filter(|v| name.as_ref().is_none_or(|n| *n == v.name))
            {
                any = true;
                match sync::sync_once(v, &device, Duration::from_secs(30)) {
                    Ok(o) => println!(
                        "✓ {}: {}",
                        v.name,
                        o.summary().unwrap_or_else(|| "up to date".into())
                    ),
                    Err(e) => println!("\x1b[31m✗\x1b[0m {}: {e}", v.name),
                }
                let open = conflicts::list(&v.path).len();
                if open > 0 {
                    println!(
                        "  \x1b[33m{open} conflict(s) need a decision\x1b[0m – devcmd vault resolve"
                    );
                }
            }
            if !any {
                bail!("no matching vault – see `devcmd vault list`");
            }
            Ok(())
        }
        VaultCmd::Daemon { serve } => sync::daemon(serve),
        VaultCmd::Install { .. } => sync::service::install(),
        VaultCmd::Uninstall => sync::service::uninstall(),
        VaultCmd::Conflicts => conflicts::cli_list(),
        VaultCmd::Diff { id, lines } => conflicts::cli_diff(&id, lines),
        VaultCmd::Resolve {
            id,
            current,
            other,
            both,
        } => {
            let choice = match (current, other, both) {
                (true, _, _) => Some(Choice::Current),
                (_, true, _) => Some(Choice::Other),
                (_, _, true) => Some(Choice::Both),
                _ => None,
            };
            conflicts::cli_resolve(id.as_deref(), choice)
        }
    }
}

fn vault_add(path: PathBuf, from: Option<String>, name: Option<String>) -> Result<()> {
    std::fs::create_dir_all(&path)?;
    let path = path.canonicalize()?;
    let mut cfg = Config::load()?;
    cfg.ensure_device_id()?;
    let name = name.unwrap_or_else(|| {
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "vault".into())
    });
    let slug = util::slug(&name);
    let repo = format!("vaults/{slug}.git");
    if !util::valid_repo_name(&repo) {
        bail!("invalid vault name '{name}'");
    }
    if cfg.vaults.iter().any(|v| v.name == name && v.path != path) {
        bail!("a different folder is already synced as '{name}' – choose another --name");
    }
    let (remote, host) = match from {
        // Old syntax: a server address instead of a paired device.
        Some(f) if cfg.peer(&f).is_none() && (f.contains(':') || f.contains('.')) => {
            let base = resolve_server(&f)?;
            (format!("{base}/{repo}"), base)
        }
        Some(f) => (
            peers::remote_url(&cfg, Some(&f), &repo)?,
            cfg.peer(&f)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "this device".into()),
        ),
        None => match find_vault_host(&mut cfg, &repo)? {
            Some(p) => (peers::remote_url(&cfg, Some(&p.slug), &repo)?, p.name),
            None => (peers::remote_url(&cfg, None, &repo)?, "this device".into()),
        },
    };
    let device = cfg.device_name();
    sync::setup(&path, &remote, &device)?;
    cfg.vaults.retain(|v| v.path != path);
    let vc = config::VaultConfig {
        name: name.clone(),
        path: path.clone(),
        remote: remote.clone(),
    };
    cfg.vaults.push(vc.clone());
    cfg.save()?;
    println!("✓ Vault '{name}' syncs via {host}");
    match sync::sync_once(&vc, &device, Duration::from_secs(30)) {
        Ok(o) => println!(
            "✓ First sync: {}",
            o.summary().unwrap_or_else(|| "up to date".into())
        ),
        Err(e) => println!(
            "\x1b[33m!\x1b[0m First sync failed ({e}).\n  The background service keeps trying."
        ),
    }
    let open = sync::conflicts::list(&path).len();
    if open > 0 {
        println!("\x1b[33m{open} conflict(s) need a decision\x1b[0m – devcmd vault resolve");
    }
    if host == "this device" && !cfg.peers.is_empty() {
        println!("On your other devices:  devcmd vault add <folder> --name {name}");
    } else if cfg.peers.is_empty() {
        println!("Pair another device to sync with it:  devcmd pair");
    }
    Ok(())
}

/// The paired device that already holds `repo` (a vault), if any.
fn find_vault_host(cfg: &mut Config, repo: &str) -> Result<Option<config::Peer>> {
    if server::list_repos(&cfg.repo_root())
        .iter()
        .any(|r| r.name == repo)
    {
        return Ok(None);
    }
    if cfg.peers.is_empty() {
        return Ok(None);
    }
    peers::refresh(cfg);
    let cfg_ref = &*cfg;
    let has = util::par_map(&cfg.peers, |p| {
        server::fetch_info(&peers::endpoint(cfg_ref, Some(p)))
            .is_ok_and(|info| info.repos.iter().any(|r| r.name == repo))
    });
    let mut hosts: Vec<_> = cfg
        .peers
        .iter()
        .zip(has)
        .filter(|(_, h)| *h)
        .map(|(p, _)| p.clone())
        .collect();
    match hosts.len() {
        0 => Ok(None),
        1 => Ok(hosts.pop()),
        _ => bail!(
            "the vault exists on several devices ({}) – choose one with --from",
            hosts
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn serve(
    port: Option<u16>,
    bind: IpAddr,
    root: Option<PathBuf>,
    name: Option<String>,
    no_auth: bool,
    read_only: bool,
    no_mdns: bool,
) -> Result<()> {
    let mut cfg = Config::load()?;
    let token = if no_auth {
        None
    } else {
        Some(cfg.ensure_token()?)
    };
    let opts = server::ServerOptions {
        root: root.unwrap_or_else(|| cfg.repo_root()),
        bind,
        port: port.unwrap_or(cfg.server.port),
        token: token.clone(),
        read_only,
        name: name.unwrap_or_else(|| cfg.server_name()),
        announce: !no_mdns,
        log_fetches: true,
        peers: false,
        device_id: None,
        tls: false,
    };
    let handle = server::start(opts, server::Logger::Stdout)?;
    let o = &handle.options;
    println!(
        "\x1b[1;34mdevcmd\x1b[0m git server \x1b[1m{}\x1b[0m",
        o.name
    );
    println!("  root     {}", o.root.display());
    for url in handle.urls() {
        println!("  url      {url}");
    }
    match &token {
        Some(t) => {
            println!("  token    {t}");
            let url = handle.urls().into_iter().next().unwrap_or_default();
            println!("\n  On other machines:  devcmd login {url} {t}");
        }
        None => println!("  auth     \x1b[33mdisabled – everyone in the network has access\x1b[0m"),
    }
    println!("  Publish a repo:     git push http://…/<name>.git\n");
    handle.wait();
    Ok(())
}

/// Resolves a server spec: URL, host[:port], or a name announced via mDNS.
fn resolve_server(spec: &str) -> Result<String> {
    if spec.contains("://") || spec.contains(':') || spec.contains('.') {
        return Ok(util::server_base_url(spec));
    }
    if let Ok(found) = discovery::discover(Duration::from_millis(1500))
        && let Some(s) = found.iter().find(|s| {
            s.name.eq_ignore_ascii_case(spec)
                || s.host.eq_ignore_ascii_case(&format!("{spec}.local"))
        })
    {
        return Ok(s.url());
    }
    Ok(util::server_base_url(spec))
}

fn repos(device: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let (repos, base) = match device {
        None => (
            server::list_repos(&cfg.repo_root()),
            "this device".to_string(),
        ),
        Some(d) => match cfg.peer(&d).cloned() {
            Some(p) => {
                peers::refresh(&mut cfg);
                let p = cfg.peer(&p.id).cloned().unwrap_or(p);
                (
                    server::fetch_info(&peers::endpoint(&cfg, Some(&p)))
                        .with_context(|| format!("{} is not reachable", p.name))?
                        .repos,
                    p.slug.clone(),
                )
            }
            None => {
                let url = resolve_server(&d)?;
                let ep = peers::endpoint_for_url(&cfg, &url)
                    .ok_or_else(|| anyhow!("invalid server {url}"))?;
                (server::fetch_info(&ep)?.repos, url)
            }
        },
    };
    if repos.is_empty() {
        println!("No repositories on {base}.");
    }
    for r in repos {
        let clone = if base == "this device" {
            format!(
                "devcmd clone {}/{}",
                util::slug(&cfg.device_name()),
                r.name.trim_end_matches(".git")
            )
        } else {
            format!("devcmd clone {base}/{}", r.name.trim_end_matches(".git"))
        };
        println!(
            "{:<28} {:<44} {}",
            r.name,
            clone,
            r.last_commit.unwrap_or_default()
        );
    }
    Ok(())
}

fn share(
    to: Option<String>,
    legacy: Option<String>,
    remote: &str,
    name: Option<String>,
) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = git::repo_root(&cwd).context("not inside a git repository")?;
    let mut cfg = Config::load()?;
    let name = name.unwrap_or_else(|| {
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "repo".into())
    });
    let name = if name.ends_with(".git") {
        name
    } else {
        format!("{name}.git")
    };
    if !util::valid_repo_name(&name) {
        bail!("invalid repository name '{name}' (use letters, digits, '.', '_' and '-')");
    }
    let target = to.or(legacy);
    let url = match target.as_deref() {
        Some(t) if cfg.peer(t).is_none() && (t.contains(':') || t.contains('.')) => {
            format!("{}/{name}", resolve_server(t)?)
        }
        Some(t) => {
            peers::refresh(&mut cfg);
            peers::remote_url(&cfg, Some(t), &name)?
        }
        None => peers::remote_url(&cfg, None, &name)?,
    };
    println!("Publishing {} → {url}", root.display());
    let out = git::share(&root, remote, &url)?;
    println!("{out}\n✓ Remote '{remote}' → {url}");
    if target.is_none() {
        println!(
            "  Other devices:  devcmd clone {}/{}",
            util::slug(&cfg.device_name()),
            name.trim_end_matches(".git")
        );
    }
    Ok(())
}

fn clone(source: &str, dir: Option<PathBuf>) -> Result<()> {
    let mut cfg = Config::load()?;
    let url = if source.contains("://") {
        source.to_string()
    } else {
        let (device, repo) = source
            .rsplit_once('/')
            .ok_or_else(|| anyhow!("expected device/repo, e.g. devcmd clone laptop/app"))?;
        let repo = if repo.ends_with(".git") {
            repo.to_string()
        } else {
            format!("{repo}.git")
        };
        if cfg.peer(device).is_some() || peers::remote_url(&cfg, Some(device), &repo).is_ok() {
            peers::refresh(&mut cfg);
            peers::remote_url(&cfg, Some(device), &repo)?
        } else {
            format!("{}/{repo}", resolve_server(device)?)
        }
    };
    let target = dir.unwrap_or_else(|| {
        let last = url.rsplit('/').next().unwrap_or("repo");
        PathBuf::from(last.trim_end_matches(".git"))
    });
    println!("Cloning {url} → {}", target.display());
    println!("{}", git::clone(&url, &target)?);
    Ok(())
}

/// Implements git's credential helper protocol for devcmd servers.
fn credential(action: &str) -> Result<()> {
    if action != "get" {
        return Ok(()); // store / erase: tokens are managed by devcmd itself
    }
    let mut host = None;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some(h) = line.strip_prefix("host=") {
            host = Some(h.to_string());
        }
    }
    let Some(host) = host else { return Ok(()) };
    let host_port = if host.contains(':') {
        host
    } else {
        format!("{host}:80")
    };
    let cfg = Config::load()?;
    if let Some(token) = cfg.token_for(&host_port) {
        let mut out = std::io::stdout().lock();
        writeln!(out, "username=devcmd")?;
        writeln!(out, "password={token}")?;
    }
    Ok(())
}
