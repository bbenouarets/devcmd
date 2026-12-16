mod config;
mod discovery;
mod git;
mod notify;
mod server;
mod sync;
mod tui;
mod util;

use std::io::{BufRead, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};

use config::{Config, KnownServer};

#[derive(Parser)]
#[command(name = "devcmd", version, about = "Developer toolbox: LAN git server, Obsidian vault sync and a git TUI", long_about = None)]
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
    },
    /// Serve bare repositories to the local network over git's smart HTTP protocol
    Serve {
        /// Port to listen on (default: 9420 or config value)
        #[arg(short, long)]
        port: Option<u16>,
        /// Address to bind to
        #[arg(short, long, default_value = "0.0.0.0")]
        bind: IpAddr,
        /// Directory holding the bare repositories
        #[arg(short, long)]
        root: Option<PathBuf>,
        /// Name announced on the network (default: host name)
        #[arg(short, long)]
        name: Option<String>,
        /// Disable authentication (everyone in the network can read and push)
        #[arg(long)]
        no_auth: bool,
        /// Refuse pushes
        #[arg(long)]
        read_only: bool,
        /// Do not announce the server via mDNS
        #[arg(long)]
        no_mdns: bool,
    },
    /// Find devcmd servers in the local network
    Discover {
        /// Seconds to listen for announcements
        #[arg(short, long, default_value_t = 2.0)]
        timeout: f64,
    },
    /// List repositories of a server (local root when no server is given)
    Repos { server: Option<String> },
    /// Store the token of a remote devcmd server
    Login { server: String, token: String },
    /// Show (or regenerate) the token of the local server
    Token {
        #[arg(long)]
        regenerate: bool,
    },
    /// Publish the current repository to a devcmd server and add it as remote
    Share {
        /// Server (name from `discover`, host, host:port or URL; default: local server)
        server: Option<String>,
        /// Name of the git remote to create
        #[arg(long, default_value = "lan")]
        remote: String,
        /// Repository name on the server (default: directory name)
        #[arg(long)]
        name: Option<String>,
    },
    /// Clone a repository from a devcmd server: `devcmd clone server/repo [dir]`
    Clone { source: String, dir: Option<PathBuf> },
    /// Keep folders such as Obsidian vaults in sync across devices
    #[command(subcommand)]
    Vault(VaultCmd),
    /// git credential helper (used internally by git)
    #[command(hide = true)]
    Credential { action: String },
}

#[derive(Subcommand)]
enum VaultCmd {
    /// Start syncing a folder (existing vault, or an empty folder to receive one)
    Add {
        path: PathBuf,
        /// Server holding the vaults (default: this machine)
        #[arg(short, long)]
        server: Option<String>,
        /// Name of the vault on the server (default: folder name)
        #[arg(short, long)]
        name: Option<String>,
    },
    /// List synced vaults and their state
    List,
    /// Stop syncing a vault (files and history stay untouched)
    Remove { name: String },
    /// Sync now (all vaults or one)
    Sync { name: Option<String> },
    /// Run the sync service in the foreground
    Daemon {
        /// Also run the devcmd git server in the same process
        #[arg(long)]
        serve: bool,
    },
    /// Install the sync service to start automatically (systemd / launchd / task scheduler)
    Install {
        /// The service also runs the git server (use this on the machine that hosts the vaults)
        #[arg(long)]
        serve: bool,
    },
    /// Remove the installed sync service
    Uninstall,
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
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("\x1b[31merror:\x1b[0m {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        None => tui::run(std::env::current_dir()?),
        Some(Cmd::Tui { path }) => tui::run(path.map_or_else(std::env::current_dir, Ok)?),
        Some(Cmd::Serve { port, bind, root, name, no_auth, read_only, no_mdns }) => {
            serve(port, bind, root, name, no_auth, read_only, no_mdns)
        }
        Some(Cmd::Discover { timeout }) => {
            let found = discovery::discover(Duration::from_secs_f64(timeout))?;
            if found.is_empty() {
                println!("No devcmd servers found. (Is mDNS/UDP 5353 allowed by the firewall?)");
            }
            for s in found {
                println!("{:<24} {:<28} {}", s.name, s.url(), if s.auth { "token" } else { "open" });
            }
            Ok(())
        }
        Some(Cmd::Repos { server }) => repos(server),
        Some(Cmd::Login { server, token }) => {
            let url = resolve_server(&server)?;
            let hp = util::host_port(&url).ok_or_else(|| anyhow!("invalid server {server}"))?;
            let info = server::fetch_info(&url, Some(&token))?;
            let mut cfg = Config::load()?;
            cfg.servers.insert(hp.clone(), KnownServer { token, name: Some(info.name.clone()) });
            cfg.save()?;
            println!("✓ Logged in to {} ({hp}) – {} repositories", info.name, info.repos.len());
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
        Some(Cmd::Share { server, remote, name }) => share(server, &remote, name),
        Some(Cmd::Clone { source, dir }) => clone(&source, dir),
        Some(Cmd::Vault(cmd)) => vault(cmd),
        Some(Cmd::Credential { action }) => credential(&action),
    }
}

fn vault(cmd: VaultCmd) -> Result<()> {
    use sync::conflicts::{self, Choice};
    match cmd {
        VaultCmd::Add { path, server, name } => vault_add(path, server, name),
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
            for v in cfg.vaults.iter().filter(|v| name.as_ref().is_none_or(|n| *n == v.name)) {
                any = true;
                match sync::sync_once(v, &device, Duration::from_secs(30)) {
                    Ok(o) => println!("✓ {}: {}", v.name, o.summary().unwrap_or_else(|| "up to date".into())),
                    Err(e) => println!("\x1b[31m✗\x1b[0m {}: {e}", v.name),
                }
                let open = conflicts::list(&v.path).len();
                if open > 0 {
                    println!("  \x1b[33m{open} conflict(s) need a decision\x1b[0m – devcmd vault resolve");
                }
            }
            if !any {
                bail!("no matching vault – see `devcmd vault list`");
            }
            Ok(())
        }
        VaultCmd::Daemon { serve } => sync::daemon(serve),
        VaultCmd::Install { serve } => sync::service::install(serve),
        VaultCmd::Uninstall => sync::service::uninstall(),
        VaultCmd::Conflicts => conflicts::cli_list(),
        VaultCmd::Diff { id, lines } => conflicts::cli_diff(&id, lines),
        VaultCmd::Resolve { id, current, other, both } => {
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

fn vault_add(path: PathBuf, server: Option<String>, name: Option<String>) -> Result<()> {
    std::fs::create_dir_all(&path)?;
    let path = path.canonicalize()?;
    let mut cfg = Config::load()?;
    let base = match server {
        Some(s) => resolve_server(&s)?,
        None => local_server_url(&cfg),
    };
    let name = name.unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "vault".into()));
    let slug = util::slug(&name);
    let repo = format!("vaults/{slug}.git");
    if !util::valid_repo_name(&repo) {
        bail!("invalid vault name '{name}'");
    }
    if cfg.vaults.iter().any(|v| v.name == name && v.path != path) {
        bail!("a different folder is already synced as '{name}' – choose another --name");
    }
    let remote = format!("{base}/{repo}");
    let device = cfg.device_name();
    sync::setup(&path, &remote, &device)?;
    cfg.vaults.retain(|v| v.path != path);
    let vc = config::VaultConfig { name: name.clone(), path: path.clone(), remote: remote.clone() };
    cfg.vaults.push(vc.clone());
    cfg.save()?;
    println!("✓ Vault '{name}' → {remote}");
    match sync::sync_once(&vc, &device, Duration::from_secs(30)) {
        Ok(o) => println!("✓ First sync: {}", o.summary().unwrap_or_else(|| "up to date".into())),
        Err(e) => println!("\x1b[33m!\x1b[0m First sync failed ({e}).\n  It is retried automatically once the service runs."),
    }
    let open = sync::conflicts::list(&path).len();
    if open > 0 {
        println!("\x1b[33m{open} conflict(s) need a decision\x1b[0m – devcmd vault resolve");
    }
    println!("\nKeep it in sync automatically:  devcmd vault install{}", if util::is_local_host(util::host_port(&base).unwrap_or_default().split(':').next().unwrap_or("")) { " --serve   (this machine hosts the vaults)" } else { "" });
    Ok(())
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
    let token = if no_auth { None } else { Some(cfg.ensure_token()?) };
    let opts = server::ServerOptions {
        root: root.unwrap_or_else(|| cfg.repo_root()),
        bind,
        port: port.unwrap_or(cfg.server.port),
        token: token.clone(),
        read_only,
        name: name.unwrap_or_else(|| cfg.server_name()),
        announce: !no_mdns,
        log_fetches: true,
    };
    let handle = server::start(opts, server::Logger::Stdout)?;
    let o = &handle.options;
    println!("\x1b[1;34mdevcmd\x1b[0m git server \x1b[1m{}\x1b[0m", o.name);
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
    println!("  Publish a repo:     devcmd share {}   (or: git push http://…/<name>.git)\n", o.name);
    handle.wait();
    Ok(())
}

/// Resolves a server spec: URL, host[:port], or a name announced via mDNS.
fn resolve_server(spec: &str) -> Result<String> {
    if spec.contains("://") || spec.contains(':') || spec.contains('.') {
        return Ok(util::server_base_url(spec));
    }
    if let Ok(found) = discovery::discover(Duration::from_millis(1500))
        && let Some(s) = found.iter().find(|s| s.name.eq_ignore_ascii_case(spec) || s.host.eq_ignore_ascii_case(&format!("{spec}.local"))) {
            return Ok(s.url());
        }
    Ok(util::server_base_url(spec))
}

fn local_server_url(cfg: &Config) -> String {
    let ip = util::primary_ip().map(|i| i.to_string()).unwrap_or_else(|| "127.0.0.1".into());
    format!("http://{ip}:{}", cfg.server.port)
}

fn repos(server: Option<String>) -> Result<()> {
    let cfg = Config::load()?;
    let (repos, base) = match server {
        None => (server::list_repos(&cfg.repo_root()), local_server_url(&cfg)),
        Some(s) => {
            let url = resolve_server(&s)?;
            let token = util::host_port(&url).and_then(|hp| cfg.token_for(&hp));
            (server::fetch_info(&url, token.as_deref())?.repos, url)
        }
    };
    if repos.is_empty() {
        println!("No repositories.");
    }
    for r in repos {
        println!("{:<28} {}/{}   {}", r.name, base, r.name, r.last_commit.unwrap_or_default());
    }
    Ok(())
}

fn share(server: Option<String>, remote: &str, name: Option<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = git::repo_root(&cwd).context("not inside a git repository")?;
    let cfg = Config::load()?;
    let base = match server {
        Some(s) => resolve_server(&s)?,
        None => local_server_url(&cfg),
    };
    let name = name.unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "repo".into()));
    let name = if name.ends_with(".git") { name } else { format!("{name}.git") };
    if !util::valid_repo_name(&name) {
        bail!("invalid repository name '{name}' (use letters, digits, '.', '_' and '-')");
    }
    let url = format!("{base}/{name}");
    println!("Publishing {} → {url}", root.display());
    let out = git::share(&root, remote, &url)?;
    println!("{out}\n✓ Remote '{remote}' → {url}");
    Ok(())
}

fn clone(source: &str, dir: Option<PathBuf>) -> Result<()> {
    let url = if source.contains("://") {
        source.to_string()
    } else {
        let (server, repo) = source.rsplit_once('/').ok_or_else(|| anyhow!("expected server/repo, e.g. devcmd clone my-pc/app"))?;
        let base = resolve_server(server)?;
        let repo = if repo.ends_with(".git") { repo.to_string() } else { format!("{repo}.git") };
        format!("{base}/{repo}")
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
    let host_port = if host.contains(':') { host } else { format!("{host}:80") };
    let cfg = Config::load()?;
    if let Some(token) = cfg.token_for(&host_port) {
        let mut out = std::io::stdout().lock();
        writeln!(out, "username=devcmd")?;
        writeln!(out, "password={token}")?;
    }
    Ok(())
}
