//! Folder / Obsidian vault synchronisation on top of the devcmd git server.
//!
//! Every vault is a git repository whose `main` branch is mirrored to
//! `vaults/<name>.git` on a devcmd server. A small daemon on every device
//! commits local edits once the vault is quiet, fetches the other devices'
//! edits, merges them (resolving conflicts automatically where it is safe) and
//! pushes the result. Conflicts it cannot decide are recorded in the vault
//! (`.devcmd-sync/conflicts/`, hidden from Obsidian and synced to all devices)
//! while the note itself always keeps a clean, marker-free version.

pub mod conflicts;
pub mod merge;
pub mod service;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, VaultConfig};

pub const REMOTE: &str = "devcmd-sync";
pub const BRANCH: &str = "main";
pub const STORE: &str = ".devcmd-sync";
const REMOTE_REF: &str = "refs/remotes/devcmd-sync/main";

/// Files that are device specific or pure caches.
const IGNORE: &[&str] = &[
    ".obsidian/workspace.json",
    ".obsidian/workspace-mobile.json",
    ".obsidian/cache",
    ".trash/",
    ".DS_Store",
    "Thumbs.db",
    "desktop.ini",
    "*.tmp",
    "*.swp",
    "~$*",
];

pub fn log(msg: impl AsRef<str>) {
    println!("{} {}", crate::server::timestamp(), msg.as_ref());
    let _ = std::io::stdout().flush();
}

// ---------------------------------------------------------------- git helpers

fn git_cmd(dir: &Path, device: Option<&str>) -> Command {
    let mut c = crate::git::cmd(dir);
    c.args([
        "-c",
        "core.quotepath=false",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
    ]);
    if let Some(d) = device {
        c.args([
            "-c",
            &format!("user.name={d}"),
            "-c",
            &format!("user.email=devcmd@{}", crate::util::slug(d)),
        ]);
    }
    c
}

fn run(mut c: Command) -> Result<String> {
    let out = c.output().map_err(|e| anyhow!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        Err(anyhow!("{}", err.trim()))
    }
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut c = git_cmd(dir, None);
    c.args(args);
    run(c)
}

fn git_as(dir: &Path, device: &str, args: &[&str]) -> Result<String> {
    let mut c = git_cmd(dir, Some(device));
    c.args(args);
    run(c)
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git_cmd(dir, None)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub(crate) fn blob(dir: &Path, sha: &str) -> Result<Vec<u8>> {
    let out = git_cmd(dir, None)
        .args(["cat-file", "blob", sha])
        .output()?;
    if !out.status.success() {
        bail!("cannot read blob {sha}");
    }
    Ok(out.stdout)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- lock

/// Serialises the daemon and CLI commands working on the same vault.
pub struct Lock(PathBuf);

impl Lock {
    pub fn acquire(vault: &Path, wait: Duration) -> Result<Lock> {
        Self::named(vault, "devcmd-sync.lock", wait)
    }

    /// A lock of its own in the vault's `.git` (e.g. dotfiles around a sync).
    pub fn named(vault: &Path, name: &str, wait: Duration) -> Result<Lock> {
        let path = vault.join(".git").join(name);
        let start = Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(Lock(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if Self::stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() >= wait {
                        bail!("vault is busy (another devcmd sync is running)");
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => return Err(e).context("creating sync lock"),
            }
        }
    }

    fn stale(path: &Path) -> bool {
        let old = fs::metadata(path)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(600))
            .unwrap_or(true);
        if old {
            return true;
        }
        // On Linux a lock of a process that no longer exists is stale.
        let pid = fs::read_to_string(path).unwrap_or_default();
        cfg!(target_os = "linux")
            && !pid.trim().is_empty()
            && !Path::new(&format!("/proc/{}", pid.trim())).exists()
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// ---------------------------------------------------------------- setup

/// Prepares `path` as a synchronised vault (idempotent).
pub fn setup(path: &Path, remote_url: &str, device: &str) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
    if !path.join(".git").exists() {
        git(path, &["init", "-q", "-b", BRANCH])?;
    }
    for (k, v) in [
        ("core.quotepath", "false"),
        ("core.untrackedCache", "true"),
        ("core.autocrlf", "false"),
        ("core.precomposeunicode", "true"),
        ("commit.gpgsign", "false"),
        ("merge.renames", "true"),
        ("user.name", device),
    ] {
        git(path, &["config", k, v])?;
    }
    git(
        path,
        &[
            "config",
            "user.email",
            &format!("devcmd@{}", crate::util::slug(device)),
        ],
    )?;

    // .gitignore: add our entries without touching the user's own ones.
    let gi = path.join(".gitignore");
    let existing = fs::read_to_string(&gi).unwrap_or_default();
    let missing: Vec<&str> = IGNORE
        .iter()
        .copied()
        .filter(|e| !existing.lines().any(|l| l.trim() == *e))
        .collect();
    if !missing.is_empty() {
        let mut text = existing.clone();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !existing.contains("# devcmd sync") {
            text.push_str("# devcmd sync: device specific files\n");
        }
        for m in missing {
            text.push_str(m);
            text.push('\n');
        }
        fs::write(&gi, text)?;
    }
    // Files that were tracked before but are ignored now.
    for e in [
        ".obsidian/workspace.json",
        ".obsidian/workspace-mobile.json",
    ] {
        let _ = git(path, &["rm", "--cached", "-q", "--ignore-unmatch", "--", e]);
    }

    if git(path, &["remote", "get-url", REMOTE]).is_ok() {
        git(path, &["remote", "set-url", REMOTE, remote_url])?;
    } else {
        git(path, &["remote", "add", REMOTE, remote_url])?;
    }
    crate::peers::link_repo(path, remote_url)?;
    Ok(())
}

// ---------------------------------------------------------------- state

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SyncState {
    pub last_sync: Option<u64>,
    pub last_error: Option<String>,
}

fn state_path(vault: &Path) -> PathBuf {
    vault.join(".git").join("devcmd-sync-state.json")
}

pub fn load_state(vault: &Path) -> SyncState {
    fs::read_to_string(state_path(vault))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(vault: &Path, st: &SyncState) {
    if let Ok(s) = serde_json::to_string(st) {
        let _ = fs::write(state_path(vault), s);
    }
}

// ---------------------------------------------------------------- sync

#[derive(Debug, Default)]
pub struct Outcome {
    pub committed: Option<String>,
    pub pulled: bool,
    pub pushed: bool,
    pub auto_resolved: Vec<(String, &'static str)>,
    pub conflicts: Vec<conflicts::Conflict>,
}

impl Outcome {
    pub fn summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(c) = &self.committed {
            parts.push(format!("committed {c}"));
        }
        if self.pulled {
            parts.push("received changes".into());
        }
        if self.pushed {
            parts.push("sent changes".into());
        }
        for (p, how) in &self.auto_resolved {
            parts.push(format!("auto-resolved {p} ({how})"));
        }
        for c in &self.conflicts {
            parts.push(format!("CONFLICT {} [{}]", c.path, c.id));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// One full synchronisation round for a vault.
pub fn sync_once(vault: &VaultConfig, device: &str, wait: Duration) -> Result<Outcome> {
    let dir = &vault.path;
    if !dir.join(".git").exists() {
        bail!(
            "{} is not set up – run `devcmd vault add {}`",
            dir.display(),
            dir.display()
        );
    }
    let _lock = Lock::acquire(dir, wait)?;
    let result = sync_inner(dir, device);
    let mut st = load_state(dir);
    match &result {
        Ok(_) => {
            st.last_sync = Some(now_secs());
            st.last_error = None;
        }
        Err(e) => {
            st.last_error = Some(e.to_string().lines().next().unwrap_or_default().to_string())
        }
    }
    save_state(dir, &st);
    result
}

fn sync_inner(dir: &Path, device: &str) -> Result<Outcome> {
    if dir.join(".git").join("MERGE_HEAD").exists() {
        let _ = git(dir, &["merge", "--abort"]);
    }
    let mut out = Outcome {
        committed: commit_all(dir, device, None)?,
        ..Default::default()
    };

    for attempt in 0..3 {
        let fetched = git(
            dir,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                REMOTE,
                &format!("+refs/heads/{BRANCH}:{REMOTE_REF}"),
            ],
        );
        let has_remote = match fetched {
            Ok(_) => true,
            // Empty repository, or none yet (the first push creates it).
            Err(e)
                if e.to_string().contains("couldn't find remote ref")
                    || e.to_string().contains("not found") =>
            {
                false
            }
            Err(e) => {
                return Err(anyhow!(
                    "cannot reach server: {}",
                    first_line(&e.to_string())
                ));
            }
        };
        let has_local = git_ok(dir, &["rev-parse", "--verify", "-q", "HEAD"]);
        if !has_remote {
            if has_local {
                push(dir)?;
                out.pushed = true;
            }
            return Ok(out);
        }
        if !has_local {
            git(dir, &["checkout", "-q", "-B", BRANCH, REMOTE_REF])?;
            out.pulled = true;
            return Ok(out);
        }
        let local = git(dir, &["rev-parse", "HEAD"])?.trim().to_string();
        let remote = git(dir, &["rev-parse", REMOTE_REF])?.trim().to_string();
        if local == remote {
            return Ok(out);
        }
        if git_ok(dir, &["merge-base", "--is-ancestor", &local, &remote]) {
            git(dir, &["merge", "--ff-only", "-q", REMOTE_REF])?;
            out.pulled = true;
            return Ok(out);
        }
        if !git_ok(dir, &["merge-base", "--is-ancestor", &remote, &local]) {
            merge_remote(dir, device, &mut out)?;
            out.pulled = true;
        }
        match push(dir) {
            Ok(()) => {
                out.pushed = true;
                return Ok(out);
            }
            // Another device pushed in the meantime: fetch and merge again.
            Err(e) if attempt < 2 && is_rejected(&e) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

fn first_line(s: &str) -> &str {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or(s)
}

fn is_rejected(e: &anyhow::Error) -> bool {
    let s = e.to_string();
    s.contains("rejected") || s.contains("fetch first") || s.contains("non-fast-forward")
}

fn push(dir: &Path) -> Result<()> {
    git(
        dir,
        &[
            "push",
            "--quiet",
            REMOTE,
            &format!("HEAD:refs/heads/{BRANCH}"),
        ],
    )
    .map(drop)
}

/// Commits everything in the vault. Returns a short description if something was committed.
pub fn commit_all(dir: &Path, device: &str, message: Option<&str>) -> Result<Option<String>> {
    git(dir, &["add", "-A"])?;
    if git_ok(dir, &["diff", "--cached", "--quiet"]) {
        return Ok(None);
    }
    let names = git(dir, &["diff", "--cached", "--name-only", "-z"])?;
    let names: Vec<&str> = names.split('\0').filter(|s| !s.is_empty()).collect();
    let short: Vec<String> = names
        .iter()
        .take(3)
        .map(|n| n.rsplit('/').next().unwrap_or(n).to_string())
        .collect();
    let mut desc = short.join(", ");
    if names.len() > 3 {
        desc.push_str(&format!(" +{}", names.len() - 3));
    }
    let msg = message
        .map(str::to_string)
        .unwrap_or_else(|| format!("sync: {desc}"));
    git_as(dir, device, &["commit", "-q", "--no-verify", "-m", &msg])?;
    Ok(Some(desc))
}

fn merge_remote(dir: &Path, device: &str, out: &mut Outcome) -> Result<()> {
    let msg = "sync: merge changes from other devices";
    let merged = git_as(
        dir,
        device,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "--no-verify",
            "--allow-unrelated-histories",
            "-m",
            msg,
            REMOTE_REF,
        ],
    );
    if merged.is_ok() {
        return Ok(());
    }
    if !dir.join(".git").join("MERGE_HEAD").exists() {
        return Err(merged.unwrap_err());
    }
    if let Err(e) = resolve_unmerged(dir, device, out) {
        let _ = git(dir, &["merge", "--abort"]);
        return Err(e);
    }
    git_as(dir, device, &["commit", "-q", "--no-edit", "--no-verify"])?;
    Ok(())
}

fn commit_time(dir: &Path, rev: &str, path: &str) -> u64 {
    git(dir, &["log", "-1", "--format=%ct", rev, "--", path])
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn write_file(dir: &Path, rel: &str, bytes: &[u8]) -> Result<()> {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&p, bytes).with_context(|| format!("writing {}", p.display()))
}

fn resolve_unmerged(dir: &Path, device: &str, out: &mut Outcome) -> Result<()> {
    let ls = git(dir, &["ls-files", "-u", "-z"])?;
    let mut files: BTreeMap<String, [Option<String>; 3]> = BTreeMap::new();
    for entry in ls.split('\0').filter(|e| !e.is_empty()) {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let f: Vec<&str> = meta.split_whitespace().collect();
        let (Some(sha), Some(stage)) = (f.get(1), f.get(2).and_then(|s| s.parse::<usize>().ok()))
        else {
            continue;
        };
        if (1..=3).contains(&stage) {
            files.entry(path.to_string()).or_default()[stage - 1] = Some(sha.to_string());
        }
    }
    let scratch = dir.join(".git").join("devcmd-merge");
    for (path, [base, ours, theirs]) in files {
        match (ours, theirs) {
            (Some(_), None) => {
                git(dir, &["add", "--", &path])?;
                out.auto_resolved
                    .push((path, "kept the edit, it was deleted on another device"));
            }
            (None, Some(t)) => {
                write_file(dir, &path, &blob(dir, &t)?)?;
                git(dir, &["add", "--", &path])?;
                out.auto_resolved.push((
                    path,
                    "kept the edit from another device, it was deleted here",
                ));
            }
            (None, None) => {
                git(
                    dir,
                    &["rm", "--cached", "-q", "--ignore-unmatch", "--", &path],
                )?;
            }
            (Some(o), Some(t)) => {
                let cur = blob(dir, &o)?;
                let oth = blob(dir, &t)?;
                let base = base.map(|b| blob(dir, &b)).transpose()?;
                let newer =
                    if commit_time(dir, "MERGE_HEAD", &path) > commit_time(dir, "HEAD", &path) {
                        merge::Side::Other
                    } else {
                        merge::Side::Current
                    };
                let input = merge::Input {
                    path: &path,
                    base: base.as_deref(),
                    current: &cur,
                    other: &oth,
                    newer,
                };
                match merge::resolve(&scratch, &input) {
                    merge::Auto::Merged(bytes, how) => {
                        write_file(dir, &path, &bytes)?;
                        git(dir, &["add", "--", &path])?;
                        out.auto_resolved.push((path, how));
                    }
                    merge::Auto::Failed(reason) => {
                        // Keep this device's version in place, store both for the user.
                        write_file(dir, &path, &cur)?;
                        git(dir, &["add", "--", &path])?;
                        let other_device = git(
                            dir,
                            &["log", "-1", "--format=%an", "MERGE_HEAD", "--", &path],
                        )
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "another device".into());
                        let c = conflicts::record(
                            dir,
                            &path,
                            reason,
                            base.as_deref(),
                            &cur,
                            &oth,
                            device,
                            &other_device,
                        )?;
                        out.conflicts.push(c);
                    }
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    if dir.join(STORE).exists() {
        git(dir, &["add", "--", STORE])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- daemon

struct VaultState {
    sig: String,
    sig_since: Instant,
    dirty_since: Option<Instant>,
    last_fetch: Option<Instant>,
    known_conflicts: HashSet<String>,
    failing: bool,
}

/// Cheap fingerprint of local changes: git status plus modification times
/// (status alone does not change while a note keeps being edited).
fn local_signature(dir: &Path) -> Result<String> {
    let st = git(
        dir,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )?;
    let mut sig = st.clone();
    for entry in st.split('\0').filter(|e| e.len() > 3) {
        if let Ok(m) = fs::metadata(dir.join(&entry[3..])).and_then(|m| m.modified()) {
            let t = m
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            sig.push_str(&t.to_string());
        }
    }
    Ok(sig)
}

fn notify_conflicts(vault: &VaultConfig, new: &[conflicts::Conflict]) {
    match new {
        [] => {}
        [c] => crate::notify::send(
            &format!("Sync conflict in {}", vault.name),
            &format!(
                "{} was changed on {} and {}.\nRun: devcmd vault resolve",
                c.path, c.current_device, c.other_device
            ),
        ),
        many => crate::notify::send(
            &format!("{} sync conflicts in {}", many.len(), vault.name),
            &format!(
                "{} …\nRun: devcmd vault resolve",
                many.iter()
                    .map(|c| c.path.as_str())
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
    }
}

pub fn daemon(serve: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let cfg_path = Config::path();
    let mtime = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut cfg_mtime = mtime(&cfg_path);

    // Every installation serves (unless `[server] serve = false`) and is at the
    // same time a client: its vaults sync with this or any paired device.
    let device_id = cfg.ensure_device_id()?;
    let _ = crate::peers::write_gitconfig(&cfg);
    // Run by the service manager: after a remote update, exit to restart.
    if !serve && crate::sync::service::installed() {
        crate::update::RESTART_ON_UPDATE.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let mut server: Option<crate::server::ServerHandle> = None;
    let mut server_retry: Option<Instant> = None;
    let update_server = |cfg: &mut Config,
                         server: &mut Option<crate::server::ServerHandle>,
                         retry: &mut Option<Instant>| {
        let want = serve || cfg.server.serve;
        if !want {
            if let Some(h) = server.take() {
                h.stop();
                log("git server stopped");
            }
            return;
        }
        if server.is_some() || retry.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        let started = cfg.ensure_token().and_then(|token| {
            crate::server::start(
                crate::server::ServerOptions {
                    root: cfg.repo_root(),
                    bind: std::net::Ipv4Addr::UNSPECIFIED.into(),
                    port: cfg.server.port,
                    token: Some(token),
                    read_only: false,
                    name: cfg.server_name(),
                    announce: true,
                    log_fetches: false,
                    peers: true,
                    device_id: Some(device_id.clone()),
                    tls: true,
                },
                crate::server::Logger::Stdout,
            )
        });
        match started {
            Ok(h) => {
                log(format!("git server listening on {}", h.urls().join(", ")));
                *server = Some(h);
                *retry = None;
            }
            Err(e) => {
                if retry.is_none() {
                    log(format!(
                        "git server could not start: {e:#} – retrying every 30 s"
                    ));
                }
                *retry = Some(Instant::now());
            }
        }
    };
    // Jobs an earlier service left running would hold their ports.
    crate::build::reap_jobs(log);
    update_server(&mut cfg, &mut server, &mut server_retry);
    crate::transfer::sync_loop(log);
    crate::mirror::watch(log);
    crate::envsync::watch(log);
    crate::dotfiles::watch(log);
    crate::skills::watch(log);
    crate::devsession::watch(log);
    crate::build::prune_loop(log);
    crate::clean::auto_loop(log);
    crate::health::watch(log);
    crate::audit::expire_loop(log);
    crate::t3proxy::run_loop(log);
    crate::t3proxy::trust_loop(log);
    crate::schedule::watch(log);
    crate::security::watch(log);
    watch_peers();

    let device = cfg.device_name();
    log(format!(
        "devcmd sync running as '{device}' for {} vault(s)",
        cfg.vaults.len()
    ));
    if cfg.vaults.is_empty() {
        log(
            "no vaults configured yet – add one with `devcmd vault add <path>` (picked up automatically)",
        );
    }
    let mut states: HashMap<PathBuf, VaultState> = HashMap::new();
    // Follows the paired devices through address changes.
    let mut browser = crate::discovery::Browser::new()
        .map_err(|e| log(format!("device discovery disabled: {e}")))
        .ok();
    let mut browser_since = Instant::now();
    let mut rediscover = false;
    // Local sockets for the Docker engines of paired devices (`devcmd docker connect`).
    let mut docker = crate::tunnel::Proxies::default();

    loop {
        // A fresh browse queries the network again: regularly, and soon after a
        // sync failed (the other device may have a new address).
        let age = browser_since.elapsed();
        if browser.is_some()
            && (age > Duration::from_secs(120) || (rediscover && age > Duration::from_secs(15)))
        {
            drop(browser.take());
            browser = crate::discovery::Browser::new().ok();
            browser_since = Instant::now();
            rediscover = false;
        }
        if let Some(b) = &browser {
            let found = b.poll();
            if !found.is_empty() {
                let mut fresh = Config::load().unwrap_or_else(|_| cfg.clone());
                if crate::peers::apply_discovered(&mut fresh, &found) {
                    for d in found
                        .iter()
                        .filter(|d| fresh.peers.iter().any(|p| p.id == d.id))
                    {
                        log(format!("device {} at {}:{}", d.name, d.addr, d.port));
                    }
                    let _ = fresh.save();
                    let _ = crate::peers::write_gitconfig(&fresh);
                }
            }
        }
        if mtime(&cfg_path) != cfg_mtime {
            cfg_mtime = mtime(&cfg_path);
            if let Ok(c) = Config::load() {
                cfg = c;
                log(format!(
                    "configuration reloaded: {} vault(s)",
                    cfg.vaults.len()
                ));
            }
        }
        update_server(&mut cfg, &mut server, &mut server_retry);
        docker.reconcile(&cfg, &|m| log(m));
        let s = cfg.sync.clone();
        for vault in &cfg.vaults {
            let state = states.entry(vault.path.clone()).or_insert_with(|| {
                let open = conflicts::list(&vault.path);
                if !open.is_empty() {
                    log(format!(
                        "[{}] {} open conflict(s) – run `devcmd vault resolve`",
                        vault.name,
                        open.len()
                    ));
                    if s.notify {
                        notify_conflicts(vault, &open);
                    }
                }
                VaultState {
                    sig: String::new(),
                    sig_since: Instant::now(),
                    dirty_since: None,
                    last_fetch: None,
                    known_conflicts: open.into_iter().map(|c| c.id).collect(),
                    failing: false,
                }
            });
            if !vault.path.join(".git").exists() {
                if !state.failing {
                    log(format!(
                        "[{}] {} is missing or not set up",
                        vault.name,
                        vault.path.display()
                    ));
                    state.failing = true;
                }
                continue;
            }
            let Ok(sig) = local_signature(&vault.path) else {
                continue;
            };
            let now = Instant::now();
            if sig != state.sig {
                state.sig = sig;
                state.sig_since = now;
            }
            let dirty = !state.sig.is_empty();
            if dirty {
                state.dirty_since.get_or_insert(now);
            } else {
                state.dirty_since = None;
            }
            let quiet = now.duration_since(state.sig_since) >= Duration::from_secs(s.quiet_secs);
            let overdue = state
                .dirty_since
                .is_some_and(|d| now.duration_since(d) >= Duration::from_secs(60));
            let fetch_due = state
                .last_fetch
                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(s.fetch_secs));
            // While the user is typing, wait (at most a minute) before touching the vault.
            if dirty && !quiet && !overdue {
                continue;
            }
            if !(dirty || fetch_due) {
                continue;
            }
            // A paired device that does not answer: skip quickly instead of
            // waiting for git's connect timeout, and look for its new address.
            if let Some(addr) = peer_addr(&cfg, &vault.remote)
                && !reachable(&addr)
            {
                if !state.failing {
                    log(format!(
                        "[{}] {} not reachable at {addr} – waiting for it",
                        vault.name,
                        vault
                            .remote
                            .trim_start_matches(crate::peers::SCHEME)
                            .split('/')
                            .next()
                            .unwrap_or("")
                    ));
                }
                state.failing = true;
                state.last_fetch = Some(Instant::now());
                rediscover = true;
                continue;
            }
            match sync_once(vault, &device, Duration::ZERO) {
                Ok(outcome) => {
                    if state.failing {
                        log(format!("[{}] back online", vault.name));
                    }
                    state.failing = false;
                    if let Some(sum) = outcome.summary() {
                        log(format!("[{}] {sum}", vault.name));
                    }
                }
                Err(e) if e.to_string().contains("busy") => {}
                Err(e) => {
                    if !state.failing {
                        log(format!(
                            "[{}] sync failed: {}",
                            vault.name,
                            first_line(&e.to_string())
                        ));
                    }
                    state.failing = true;
                    rediscover = true;
                }
            }
            state.last_fetch = Some(Instant::now());
            state.dirty_since = None;
            state.sig.clear();
            // Conflicts may come from this device or arrive from another one.
            let open = conflicts::list(&vault.path);
            let new: Vec<_> = open
                .iter()
                .filter(|c| !state.known_conflicts.contains(&c.id))
                .cloned()
                .collect();
            if !new.is_empty() && s.notify {
                notify_conflicts(vault, &new);
            }
            state.known_conflicts = open.into_iter().map(|c| c.id).collect();
        }
        std::thread::sleep(Duration::from_secs(s.check_secs.max(1)));
    }
}

/// Every few minutes: asks the paired devices for their network facts (MAC for
/// Wake-on-LAN, other addresses) and looks for those that do not answer at
/// their last address (other network, VPN, no mDNS).
fn watch_peers() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if let Ok(mut cfg) = Config::load() {
                let before = serde_json::to_string(&cfg.peers).unwrap_or_default();
                let ids: Vec<String> = cfg
                    .peers
                    .iter()
                    .filter(|p| !p.fp.is_empty())
                    .map(|p| p.id.clone())
                    .collect();
                // All devices at once: one unreachable device costs 4 s, not 4 s each.
                let moved = crate::peers::each_peer(&mut cfg, &ids, |cfg, id| {
                    let Some(p) = cfg.peers.iter().find(|p| p.id == id).cloned() else {
                        return false;
                    };
                    match crate::peers::info_at(cfg, &p, &p.addr, Duration::from_secs(4)) {
                        Ok(info) => {
                            crate::peers::learn(cfg, id, &info);
                            false
                        }
                        Err(_) => crate::peers::locate(cfg, id, Duration::from_secs(4)).is_some(),
                    }
                });
                for id in moved {
                    if let Some(p) = cfg.peers.iter().find(|q| q.id == id) {
                        log(format!("device {} at {}", p.name, p.addr));
                    }
                }
                if serde_json::to_string(&cfg.peers).unwrap_or_default() != before {
                    // Merge into the current file: only the peers' network facts.
                    if let Ok(mut fresh) = Config::load() {
                        for p in &cfg.peers {
                            if let Some(f) = fresh.peers.iter_mut().find(|f| f.id == p.id) {
                                f.addr = p.addr.clone();
                                f.mac = p.mac.clone();
                                f.seen = p.seen.clone();
                            }
                        }
                        let _ = fresh.save();
                        let _ = crate::peers::write_gitconfig(&fresh);
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(180));
        }
    });
}

/// Current `host:port` of the paired device behind a `devcmd://` remote.
fn peer_addr(cfg: &Config, remote: &str) -> Option<String> {
    let slug = remote
        .strip_prefix(crate::peers::SCHEME)?
        .split('/')
        .next()?;
    cfg.peers
        .iter()
        .find(|p| p.slug == slug)
        .map(|p| p.addr.clone())
        .filter(|a| !a.is_empty())
}

pub(crate) fn reachable(addr: &str) -> bool {
    use std::net::ToSocketAddrs;
    addr.to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_secs(1)).is_ok())
}
