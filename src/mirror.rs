//! `devcmd mirror`: keep backup copies of a paired device's repositories here
//! (bare mirrors below `<repos>/mirrors/<device>/`, refreshed by the service).
//!
//! Before each refresh the device is asked to copy the local branches, tags,
//! stashes and uncommitted changes of its working copy into the repository it
//! serves (see [`crate::backup`]); the mirror fetches them with the rest.
//! `devcmd mirror restore` turns a mirror back into a working repository.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, MirrorConfig, Peer};
use crate::{backup, peers, server, util};

/// How often the service refreshes the mirrors.
pub const INTERVAL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Last successful update (unix seconds).
    ok: u64,
    /// Last error, if the last attempt failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// What the device reported about its working copy at the last update.
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<backup::Report>,
}

fn state_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("mirrors.json")
}

fn load_state() -> BTreeMap<String, State> {
    fs::read(state_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(s: &BTreeMap<String, State>) {
    let p = state_path();
    let _ = fs::create_dir_all(p.parent().unwrap());
    let _ = fs::write(p, serde_json::to_vec_pretty(s).unwrap_or_default());
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn mirror_dir(cfg: &Config, slug: &str) -> PathBuf {
    cfg.repo_root().join("mirrors").join(slug)
}

fn valid_repo(name: &str) -> bool {
    let parts: Vec<&str> = name.split('/').collect();
    name.ends_with(".git")
        && parts.len() <= 2
        && parts.iter().all(|p| !p.is_empty() && !p.starts_with('.'))
        && util::valid_repo_name(name)
}

/// Normalizes `app` / `group/app` to `app.git` / `group/app.git`.
fn repo_name(r: &str) -> String {
    let r = r.trim_matches('/');
    if r.ends_with(".git") {
        r.to_string()
    } else {
        format!("{r}.git")
    }
}

/// Asks `p` to back up its working copy of `repo` into the repository it
/// serves. None: it runs an older devcmd or does not answer.
fn request_backup(cfg: &Config, p: &Peer, repo: &str) -> Option<backup::Report> {
    let body = serde_json::json!({ "repo": repo }).to_string();
    match server::http(
        "POST",
        &peers::endpoint(cfg, Some(p)),
        "/api/mirror/snapshot",
        Some(&body),
        Duration::from_secs(120),
    ) {
        Ok((200, text)) => serde_json::from_str(&text).ok(),
        _ => None,
    }
}

/// Fetches one repository of `p` into its mirror: branches, tags and the
/// backups below `refs/devcmd/`.
fn update_one(
    cfg: &Config,
    p: &Peer,
    repo: &str,
    head: Option<&str>,
) -> Result<Option<backup::Report>> {
    if !valid_repo(repo) {
        bail!("invalid repository name {repo:?}");
    }
    let bare = mirror_dir(cfg, &p.slug).join(repo);
    if !bare.join("HEAD").exists() {
        fs::create_dir_all(&bare)?;
        git(&bare, &["init", "--bare", "--quiet"])?;
    }
    let report = request_backup(cfg, p, repo);
    let url = peers::http_url(cfg, &format!("{}{}/{}", peers::SCHEME, p.slug, repo))?;
    let exe = std::env::current_exe()?
        .to_string_lossy()
        .replace('\'', "'\\''");
    let helper = format!("credential.helper=!'{exe}' credential");
    git(
        &bare,
        &[
            "-c",
            "credential.helper=",
            "-c",
            &helper,
            "fetch",
            "--quiet",
            "--prune",
            "--no-write-fetch-head",
            &url,
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
            "+refs/devcmd/*:refs/devcmd/*",
        ],
    )?;
    if let Some(h) = head {
        let _ = git(&bare, &["symbolic-ref", "HEAD", &format!("refs/heads/{h}")]);
    }
    Ok(report)
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Updates all mirrors (the service calls this regularly). Returns
/// (repositories updated, failures, devices offline).
pub fn update_all(cfg: &Config, log: &dyn Fn(String)) -> (usize, usize, usize) {
    let mut state = load_state();
    let (mut ok, mut failed, mut offline) = (0, 0, 0);
    for m in &cfg.mirrors {
        let Some(p) = cfg.peers.iter().find(|p| p.id == m.device) else {
            continue;
        };
        let info = match server::fetch_info(&peers::endpoint(cfg, Some(p))) {
            Ok(i) => i,
            Err(_) => {
                // Offline: next round.
                offline += 1;
                continue;
            }
        };
        let repos: Vec<(String, Option<String>)> = match &m.repo {
            Some(r) => vec![(
                r.clone(),
                info.repos
                    .iter()
                    .find(|i| &i.name == r)
                    .and_then(|i| i.head.clone()),
            )],
            None => info
                .repos
                .iter()
                .map(|r| (r.name.clone(), r.head.clone()))
                .collect(),
        };
        for (repo, head) in repos {
            let key = format!("{}/{repo}", p.slug);
            let st = state.entry(key.clone()).or_default();
            match update_one(cfg, p, &repo, head.as_deref()) {
                Ok(report) => {
                    st.ok = now();
                    st.error = None;
                    st.source = report;
                    ok += 1;
                }
                Err(e) => {
                    let msg = e.to_string().lines().last().unwrap_or("").to_string();
                    if st.error.as_deref() != Some(&msg) {
                        log(format!("mirror {key}: {msg}"));
                    }
                    st.error = Some(msg);
                    failed += 1;
                }
            }
        }
    }
    save_state(&state);
    (ok, failed, offline)
}

/// Repositories of mirror `m` seen so far: (repo, last update, last error).
pub fn repo_states(cfg: &Config, m: &MirrorConfig) -> Vec<(String, u64, Option<String>)> {
    let Some(p) = cfg.peers.iter().find(|p| p.id == m.device) else {
        return Vec::new();
    };
    let prefix = format!("{}/", p.slug);
    load_state()
        .into_iter()
        .filter_map(|(k, st)| k.strip_prefix(&prefix).map(|r| (r.to_string(), st)))
        .filter(|(r, _)| m.repo.as_deref().is_none_or(|x| x == r))
        .map(|(r, st)| (r, st.ok, st.error))
        .collect()
}

/// Background refresh in the service.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(45));
        loop {
            if let Ok(cfg) = Config::load()
                && !cfg.mirrors.is_empty()
            {
                update_all(&cfg, &log);
            }
            std::thread::sleep(INTERVAL);
        }
    });
}

/// Adds a mirror of `device`'s repositories (one or all); false: it was there already.
fn add_mirror(cfg: &mut Config, device: &str, repo: Option<String>) -> Result<bool> {
    if cfg
        .mirrors
        .iter()
        .any(|x| x.device == device && (x.repo.is_none() || x.repo == repo))
    {
        return Ok(false);
    }
    if repo.is_none() {
        cfg.mirrors.retain(|x| x.device != device);
    }
    cfg.mirrors.push(MirrorConfig {
        device: device.to_string(),
        repo,
    });
    cfg.save()?;
    Ok(true)
}

/// `POST /api/mirror/request` from paired device `peer_id`: keep a backup copy
/// of its repositories (one or all) here. Allowed when it may send files here.
pub fn handle_request(body: &str, peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    #[derive(Deserialize)]
    struct Req {
        repo: Option<String>,
    }
    let Ok(req) = serde_json::from_str::<Req>(body) else {
        return (400, "invalid request\n".into());
    };
    let mut cfg = Config::load().unwrap_or_default();
    if !cfg.allows(crate::config::ShareKind::Files, peer_id) {
        return (
            403,
            format!(
                "{} does not accept data from this device – `devcmd allow files` there\n",
                cfg.device_name()
            ),
        );
    }
    let Some(p) = cfg.peers.iter().find(|p| p.id == peer_id).cloned() else {
        return (403, "not paired\n".into());
    };
    let repo = req.repo.map(|r| repo_name(&r));
    if repo.as_deref().is_some_and(|r| !valid_repo(r)) {
        return (400, "invalid repository name\n".into());
    }
    let added = match add_mirror(&mut cfg, &p.id, repo.clone()) {
        Ok(a) => a,
        Err(e) => return (500, format!("{e:#}\n")),
    };
    let what = repo.clone().unwrap_or_else(|| "all repositories".into());
    if added {
        log(format!(
            "mirror: now keeping a copy of {what} of {}",
            p.name
        ));
    }
    // The first copy right away, in the background.
    let only = Config {
        mirrors: vec![MirrorConfig {
            device: p.id.clone(),
            repo,
        }],
        ..cfg.clone()
    };
    std::thread::spawn(move || {
        update_all(&only, &|_| {});
    });
    (
        200,
        serde_json::json!({ "added": added, "path": mirror_dir(&cfg, &p.slug) }).to_string(),
    )
}

/// `devcmd mirror push [repo] --to all|<devices>`: every chosen paired device
/// keeps a backup copy of this device's repository (or all of them).
pub fn push(repo: Option<String>, all: bool, to: &str) -> Result<()> {
    let mut cfg = Config::load()?;
    let repo = match repo {
        Some(r) => Some(repo_name(&r)),
        None if all => None,
        None => own_repo_here(&cfg),
    };
    let ours = server::list_repos(&cfg.repo_root());
    match &repo {
        Some(r) if !valid_repo(r) => bail!("invalid repository name {r:?}"),
        Some(r) if !ours.iter().any(|x| &x.name == r) => bail!(
            "this device has no repository {r} – `devcmd share` publishes the current one, `devcmd repos` lists them"
        ),
        None if ours
            .iter()
            .all(|x| x.name.starts_with("vaults/") || x.name.starts_with("handoff/")) =>
        {
            bail!("this device has no repositories yet – `devcmd share` publishes the current one")
        }
        _ => {}
    }
    peers::refresh(&mut cfg);
    let targets: Vec<Peer> = if to == "all" {
        cfg.peers
            .iter()
            .filter(|p| !p.fp.is_empty())
            .cloned()
            .collect()
    } else {
        to.split(',')
            .map(|d| {
                cfg.peer(d.trim())
                    .cloned()
                    .ok_or_else(|| anyhow!("'{}' is not paired – see `devcmd devices`", d.trim()))
            })
            .collect::<Result<_>>()?
    };
    if targets.is_empty() {
        bail!("no paired devices yet – devcmd pair");
    }
    let what = repo.clone().unwrap_or_else(|| "all repositories".into());
    println!(
        "Mirroring {what} of this device to {} device(s):",
        targets.len()
    );
    let body = serde_json::json!({ "repo": repo }).to_string();
    let mut ok = 0;
    for p in &targets {
        match server::http(
            "POST",
            &peers::endpoint(&cfg, Some(p)),
            "/api/mirror/request",
            Some(&body),
            Duration::from_secs(15),
        ) {
            Ok((200, text)) => {
                ok += 1;
                let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                let path = v["path"].as_str().unwrap_or("");
                let new = if v["added"].as_bool() == Some(true) {
                    ""
                } else {
                    " (already mirrored, updating)"
                };
                println!(
                    "  \x1b[32m✓\x1b[0m {:<16} \x1b[2m→ {path}\x1b[0m{new}",
                    p.name
                );
            }
            Ok((404, _)) => println!(
                "  \x1b[33m!\x1b[0m {:<16} runs an older devcmd – update it (devcmd update --all)",
                p.name
            ),
            Ok((_, text)) => println!("  \x1b[31m✗\x1b[0m {:<16} {}", p.name, text.trim()),
            Err(_) => println!(
                "  \x1b[33m!\x1b[0m {:<16} not reachable – run this again when it is online",
                p.name
            ),
        }
    }
    if ok > 0 {
        println!(
            "\x1b[2mThey fetch it now and keep it updated every 15 minutes (devcmd mirror list there).\x1b[0m"
        );
    }
    Ok(())
}

/// The repository of this device's server the current folder belongs to.
fn own_repo_here(cfg: &Config) -> Option<String> {
    let dir = crate::git::repo_root(&std::env::current_dir().ok()?).ok()?;
    let raw = crate::git::run(&dir, &["config", "--get-regexp", r"^remote\..*\.url$"]).ok()?;
    let own = format!("{}/", cfg.self_url());
    raw.lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .find_map(|u| {
            u.strip_prefix(&own)
                .filter(|r| !r.starts_with("~peer/"))
                .map(repo_name)
        })
}

pub enum Action {
    Add {
        device: String,
        repo: Option<String>,
    },
    Remove {
        device: String,
        repo: Option<String>,
        delete: bool,
    },
    List,
    Update,
    Restore {
        device: String,
        repo: String,
        dir: Option<PathBuf>,
        wip: bool,
    },
}

pub fn run(a: Action) -> Result<()> {
    let mut cfg = Config::load()?;
    match a {
        Action::Restore {
            device,
            repo,
            dir,
            wip,
        } => restore(&cfg, &device, &repo, dir, wip)?,
        Action::Add { device, repo } => {
            let p = cfg
                .peer(&device)
                .cloned()
                .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
            let repo = repo.map(|r| repo_name(&r));
            if let Some(r) = &repo
                && !valid_repo(r)
            {
                bail!("invalid repository name {r:?}");
            }
            // "All" covers the single ones.
            if !add_mirror(&mut cfg, &p.id, repo.clone())? {
                println!("Already mirrored.");
            }
            let what = repo.clone().unwrap_or_else(|| "all repositories".into());
            println!(
                "Mirroring {what} of {} → {}",
                p.name,
                mirror_dir(&cfg, &p.slug).display()
            );
            let only = Config {
                mirrors: vec![MirrorConfig {
                    device: p.id.clone(),
                    repo,
                }],
                ..cfg.clone()
            };
            let (ok, failed, offline) = update_all(&only, &|m| eprintln!("  \x1b[31m✗\x1b[0m {m}"));
            if offline > 0 {
                println!(
                    "  {} is not reachable now – the background service updates the mirror when it is (every 15 minutes).",
                    p.name
                );
            } else if ok + failed == 0 {
                println!(
                    "  {} has no repositories yet – new ones are mirrored as they appear.",
                    p.name
                );
            } else {
                println!(
                    "\x1b[32m✓\x1b[0m {ok} repositor{} up to date{}",
                    if ok == 1 { "y" } else { "ies" },
                    if failed > 0 {
                        format!(", {failed} failed")
                    } else {
                        String::new()
                    }
                );
                println!("  The background service keeps them updated every 15 minutes.");
            }
            if !crate::sync::service::installed() {
                println!(
                    "  \x1b[33m!\x1b[0m Updates run in the background service: devcmd service install"
                );
            }
        }
        Action::Remove {
            device,
            repo,
            delete,
        } => {
            let p = cfg
                .peer(&device)
                .cloned()
                .ok_or_else(|| anyhow!("'{device}' is not paired"))?;
            let repo = repo.map(|r| repo_name(&r));
            let before = cfg.mirrors.len();
            cfg.mirrors
                .retain(|x| !(x.device == p.id && (repo.is_none() || x.repo == repo)));
            if cfg.mirrors.len() == before {
                bail!("not mirrored – see devcmd mirror list");
            }
            cfg.save()?;
            let dir = match &repo {
                Some(r) => mirror_dir(&cfg, &p.slug).join(r),
                None => mirror_dir(&cfg, &p.slug),
            };
            if delete {
                let _ = fs::remove_dir_all(&dir);
                println!("Mirror removed and deleted.");
            } else {
                println!(
                    "No longer updated. The copy stays in {} (delete it with --delete).",
                    dir.display()
                );
            }
        }
        Action::Update => {
            if cfg.mirrors.is_empty() {
                bail!("nothing mirrored yet – devcmd mirror add <device> [repo]");
            }
            let (ok, failed, offline) = update_all(&cfg, &|m| eprintln!("  \x1b[31m✗\x1b[0m {m}"));
            let mut extra = String::new();
            if failed > 0 {
                extra.push_str(&format!(", {failed} failed"));
            }
            if offline > 0 {
                extra.push_str(&format!(", {offline} device(s) offline"));
            }
            println!("\x1b[32m✓\x1b[0m {ok} updated{extra}");
        }
        Action::List => {
            if cfg.mirrors.is_empty() {
                println!(
                    "Nothing mirrored. Keep backup copies of another device's repositories: devcmd mirror add <device> [repo]"
                );
                return Ok(());
            }
            for l in listing(&cfg) {
                println!(
                    "\x1b[1m{}\x1b[0m  {}  \x1b[2m→ {}\x1b[0m",
                    l.device,
                    l.mirror.repo.as_deref().unwrap_or("all repositories"),
                    l.dir.display()
                );
                for r in &l.repos {
                    match &r.error {
                        Some(e) => println!("  \x1b[31m✗\x1b[0m {:<32} {e}", r.repo),
                        None => println!(
                            "  \x1b[32m✓\x1b[0m {:<32} \x1b[2mupdated {}{}\x1b[0m",
                            r.repo,
                            r.when(),
                            r.wip
                        ),
                    }
                }
            }
            println!(
                "\n\x1b[2mRestore: devcmd mirror restore <device> <repo> [dir] [--wip]\x1b[0m"
            );
        }
    }
    Ok(())
}

/// A mirror as `devcmd mirror list` and the TUI's Backups tool show it.
pub struct Listed {
    pub mirror: MirrorConfig,
    /// Device name and slug.
    pub device: String,
    pub slug: String,
    pub dir: PathBuf,
    pub repos: Vec<RepoRow>,
}

/// One mirrored repository.
pub struct RepoRow {
    pub repo: String,
    /// Last successful update (0: never).
    pub updated: u64,
    pub error: Option<String>,
    /// ", WIP 5 min ago (clean since)" – the newest snapshot of uncommitted changes.
    pub wip: String,
    /// Unix time of the newest WIP snapshot.
    pub wip_at: Option<u64>,
}

impl RepoRow {
    /// "12 min ago" / "never".
    pub fn when(&self) -> String {
        if self.updated == 0 {
            "never".into()
        } else {
            ago(now().saturating_sub(self.updated))
        }
    }
}

/// Every mirror of a paired device with its repositories.
pub fn listing(cfg: &Config) -> Vec<Listed> {
    let state = load_state();
    let mut out = Vec::new();
    for m in &cfg.mirrors {
        let Some(p) = cfg.peers.iter().find(|p| p.id == m.device) else {
            continue;
        };
        let dir = mirror_dir(cfg, &p.slug);
        let prefix = format!("{}/", p.slug);
        let repos = state
            .iter()
            .filter_map(|(k, st)| k.strip_prefix(&prefix).map(|r| (r, st)))
            .filter(|(r, _)| m.repo.as_deref().is_none_or(|x| x == *r))
            .map(|(repo, st)| RepoRow {
                repo: repo.to_string(),
                updated: st.ok,
                error: st.error.clone(),
                wip: wip_note(&dir.join(repo), st.source.as_ref()),
                wip_at: backup::newest_wip(&dir.join(repo)).map(|(_, t)| t),
            })
            .collect();
        out.push(Listed {
            mirror: m.clone(),
            device: p.name.clone(),
            slug: p.slug.clone(),
            dir,
            repos,
        });
    }
    out
}

/// ", WIP 5 min ago" – the newest snapshot of uncommitted changes in a mirror,
/// and what the device said about its working copy at the last update.
fn wip_note(bare: &Path, source: Option<&backup::Report>) -> String {
    let mut s = match backup::newest_wip(bare) {
        Some((_, t)) => format!(", WIP {}", ago(now().saturating_sub(t))),
        None => String::new(),
    };
    match source {
        Some(r) if !r.found && r.error.is_none() => {
            s.push_str(", no working copy there (published branches only)")
        }
        Some(r) if !r.dirty && r.skipped.is_empty() && !s.is_empty() => {
            s.push_str(" (clean since)")
        }
        _ => {}
    }
    if let Some(r) = source.filter(|r| !r.skipped.is_empty()) {
        s.push_str(&format!(", {} large file(s) left out", r.skipped.len()));
    }
    if let Some(e) = source.and_then(|r| r.error.as_deref()) {
        s.push_str(&format!(", {e}"));
    }
    s
}

/// `devcmd mirror restore <device> <repo> [dir] [--wip]`: a working repository
/// from a mirror – the device's local branches (else the published ones) as
/// local branches, tags, its remotes, its stash entries and optionally the
/// newest snapshot of its uncommitted changes.
fn restore(cfg: &Config, device: &str, repo: &str, dir: Option<PathBuf>, wip: bool) -> Result<()> {
    // The device may be unpaired by now (lost): its mirror folder still counts.
    let peer = cfg.peer(device).cloned();
    let slug = peer
        .as_ref()
        .map(|p| p.slug.clone())
        .unwrap_or_else(|| util::slug(device));
    let repo = repo_name(repo);
    if !valid_repo(&repo) {
        bail!("invalid repository name {repo:?}");
    }
    let bare = mirror_dir(cfg, &slug).join(&repo);
    if !bare.join("HEAD").exists() {
        bail!("no mirror of {repo} from '{device}' here – see devcmd mirror list");
    }
    let dir = match dir {
        Some(d) => d,
        None => std::env::current_dir()?.join(
            repo.rsplit('/')
                .next()
                .unwrap_or(&repo)
                .trim_end_matches(".git"),
        ),
    };
    if dir.exists() && fs::read_dir(&dir)?.next().is_some() {
        bail!("{} exists and is not empty", dir.display());
    }
    restore_into(
        cfg,
        &bare,
        &dir,
        peer.as_ref()
            .map(|p| format!("{}{}/{repo}", peers::SCHEME, p.slug)),
        wip,
    )
}

fn restore_into(
    cfg: &Config,
    bare: &Path,
    dir: &Path,
    fallback_origin: Option<String>,
    wip: bool,
) -> Result<()> {
    let run = |args: &[&str]| crate::git::run(dir, args);
    fs::create_dir_all(dir)?;
    run(&["init", "--quiet"])?;
    let src = bare.to_string_lossy().to_string();
    // Published branches first, then the device's local ones on top.
    run(&[
        "fetch",
        "--quiet",
        "--no-tags",
        "--update-head-ok",
        &src,
        "+refs/heads/*:refs/heads/*",
        "+refs/tags/*:refs/tags/*",
    ])?;
    let _ = run(&[
        "fetch",
        "--quiet",
        "--no-tags",
        "--update-head-ok",
        &src,
        "+refs/devcmd/backup/heads/*:refs/heads/*",
        "+refs/devcmd/backup/tags/*:refs/tags/*",
        "+refs/devcmd/backup/stash/*:refs/devcmd/restore/stash/*",
        "+refs/devcmd/wip/*:refs/devcmd/restore/wip/*",
    ]);

    // Remotes and upstreams as the device had them.
    let backup::Meta { config, head } = backup::read_meta(bare).unwrap_or_default();
    let mut lost = Vec::new();
    for (k, v) in &config {
        let v = if k.ends_with(".url") || k.ends_with(".pushurl") {
            match backup::local_url(cfg, v) {
                Some(u) => u,
                None => {
                    lost.push(v.clone());
                    continue;
                }
            }
        } else {
            v.clone()
        };
        run(&["config", "--add", k, &v])?;
    }
    let remotes: Vec<String> = run(&["remote"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    for name in &remotes {
        match run(&["config", "--get", &format!("remote.{name}.url")]) {
            Ok(url) => {
                let _ = peers::link_repo(dir, url.trim());
            }
            // Its URL pointed to a device unknown here.
            Err(_) => {
                let _ = run(&["config", "--remove-section", &format!("remote.{name}")]);
            }
        }
    }
    // Without remotes from the device: its repository there.
    let has_remote = run(&["config", "--get-regexp", r"^remote\..*\.url$"]).is_ok();
    if !has_remote && let Some(url) = &fallback_origin {
        run(&["remote", "add", "origin", url])?;
        peers::link_repo(dir, url)?;
    }

    // Check out the branch the device was on (else the mirror's HEAD).
    let bare_head = crate::git::run(bare, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string());
    let branches: Vec<String> = run(&["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let pick = [head, bare_head]
        .into_iter()
        .flatten()
        .find(|b| branches.contains(b))
        .or_else(|| branches.first().cloned());
    if let Some(b) = &pick {
        run(&["symbolic-ref", "HEAD", &format!("refs/heads/{b}")])?;
        run(&["reset", "--hard", "--quiet"])?;
    }

    // Stash entries, oldest first so the newest ends up as stash@{0}.
    let mut stashes: Vec<(usize, String)> = run(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/devcmd/restore/stash/",
    ])
    .unwrap_or_default()
    .lines()
    .filter_map(|l| {
        let (n, sha) = l.split_once(' ')?;
        Some((n.rsplit('/').next()?.parse().ok()?, sha.to_string()))
    })
    .collect();
    stashes.sort_by_key(|s| std::cmp::Reverse(s.0));
    for (_, sha) in &stashes {
        let msg = run(&["log", "-1", "--format=%s", sha]).unwrap_or_default();
        run(&["stash", "store", "-m", msg.trim(), sha])?;
    }

    let newest = backup::newest(dir, "refs/devcmd/restore/wip/").and_then(|(r, t)| {
        run(&["rev-parse", &r])
            .ok()
            .map(|sha| (sha.trim().to_string(), t))
    });
    let mut wip_msg = None;
    if wip {
        match &newest {
            None => wip_msg = Some("no snapshot of uncommitted changes in the mirror".to_string()),
            Some((sha, t)) => {
                let base = run(&["rev-parse", &format!("{sha}^1")]).unwrap_or_default();
                let at = run(&["rev-parse", "HEAD"]).unwrap_or_default();
                if base.trim() == at.trim()
                    && run(&["stash", "apply", "--index", "--quiet", sha]).is_ok()
                {
                    wip_msg = Some(format!(
                        "applied the uncommitted changes from {}",
                        ago(now().saturating_sub(*t))
                    ));
                } else {
                    run(&[
                        "stash",
                        "store",
                        "-m",
                        &format!(
                            "devcmd: uncommitted changes from {}",
                            ago(now().saturating_sub(*t))
                        ),
                        sha,
                    ])?;
                    wip_msg = Some("the uncommitted changes were made on another commit – kept as stash@{0}: git stash branch <new-branch>".to_string());
                }
            }
        }
    }
    // The temporary refs (stash entries and snapshots stay reachable via the stash).
    for l in run(&[
        "for-each-ref",
        "--format=%(refname)",
        "refs/devcmd/restore/",
    ])
    .unwrap_or_default()
    .lines()
    {
        let _ = run(&["update-ref", "-d", l]);
    }

    println!("\x1b[32m✓\x1b[0m Restored into {}", dir.display());
    println!(
        "  {} branch(es){}, {} stash entr{}",
        branches.len(),
        pick.map(|b| format!(" (on {b})")).unwrap_or_default(),
        stashes.len(),
        if stashes.len() == 1 { "y" } else { "ies" }
    );
    for l in run(&["config", "--get-regexp", r"^remote\..*\.url$"])
        .unwrap_or_default()
        .lines()
    {
        if let Some((k, url)) = l.split_once(' ') {
            println!(
                "  remote {} → {url}",
                k.trim_start_matches("remote.").trim_end_matches(".url")
            );
        }
    }
    for u in lost {
        println!("  \x1b[33m!\x1b[0m left out remote {u} (a device not paired here)");
    }
    match (wip_msg, &newest) {
        (Some(m), _) => println!("  {m}"),
        (None, Some((_, t))) => println!(
            "  \x1b[2mUncommitted changes from {} are in the mirror: add --wip to apply them\x1b[0m",
            ago(now().saturating_sub(*t))
        ),
        _ => {}
    }
    Ok(())
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(repo_name("app"), "app.git");
        assert_eq!(repo_name("work/app.git"), "work/app.git");
        assert!(valid_repo("work/app.git"));
        assert!(!valid_repo("../app.git"));
        assert!(!valid_repo("a/b/c.git"));
    }

    #[test]
    fn restore_brings_back_branches_stashes_and_wip() {
        use crate::git::run;
        let base = std::env::temp_dir().join(format!("devcmd-restore-test-{}", std::process::id()));
        let (w, b, r) = (base.join("w"), base.join("b.git"), base.join("r"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&w).unwrap();
        run(&w, &["init", "-q", "-b", "main"]).unwrap();
        for (k, v) in [
            ("user.name", "t"),
            ("user.email", "t@t"),
            ("commit.gpgsign", "false"),
        ] {
            run(&w, &["config", k, v]).unwrap();
        }
        run(&base, &["init", "-q", "--bare", b.to_str().unwrap()]).unwrap();
        fs::write(w.join("f.txt"), "one\n").unwrap();
        run(&w, &["add", "."]).unwrap();
        run(&w, &["commit", "-qm", "init"]).unwrap();
        // Published: main and a branch only the server has.
        run(
            &w,
            &["push", "-q", b.to_str().unwrap(), "main", "main:published"],
        )
        .unwrap();
        // Local only: a commit on main, a branch, a stash, uncommitted work.
        fs::write(w.join("f.txt"), "two\n").unwrap();
        run(&w, &["commit", "-qam", "local"]).unwrap();
        run(&w, &["branch", "feature"]).unwrap();
        run(
            &w,
            &["remote", "add", "origin", "https://example.com/app.git"],
        )
        .unwrap();
        run(&w, &["config", "branch.main.remote", "origin"]).unwrap();
        run(&w, &["config", "branch.main.merge", "refs/heads/main"]).unwrap();
        fs::write(w.join("f.txt"), "stashed\n").unwrap();
        run(&w, &["stash", "-q"]).unwrap();
        fs::write(w.join("f.txt"), "three\n").unwrap();
        fs::write(w.join("new.txt"), "new\n").unwrap();
        let rep = backup::backup(&Config::default(), &w, &b);
        assert!(rep.dirty && rep.error.is_none(), "{rep:?}");

        restore_into(
            &Config::default(),
            &b,
            &r,
            Some("devcmd://dev/app.git".into()),
            true,
        )
        .unwrap();
        let branches = run(
            &r,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
        )
        .unwrap();
        for want in ["main", "feature", "published"] {
            assert!(
                branches.lines().any(|l| l == want),
                "{want} missing: {branches}"
            );
        }
        assert_eq!(
            run(&r, &["log", "-1", "--format=%s", "main"])
                .unwrap()
                .trim(),
            "local",
            "local branch wins"
        );
        assert_eq!(
            run(&r, &["symbolic-ref", "--short", "HEAD"])
                .unwrap()
                .trim(),
            "main"
        );
        assert_eq!(
            run(&r, &["config", "remote.origin.url"]).unwrap().trim(),
            "https://example.com/app.git"
        );
        assert_eq!(
            run(&r, &["config", "branch.main.merge"]).unwrap().trim(),
            "refs/heads/main"
        );
        assert_eq!(run(&r, &["stash", "list"]).unwrap().lines().count(), 1);
        assert_eq!(fs::read_to_string(r.join("f.txt")).unwrap(), "three\n");
        assert_eq!(fs::read_to_string(r.join("new.txt")).unwrap(), "new\n");
        assert!(
            run(&r, &["for-each-ref", "refs/devcmd/"])
                .unwrap()
                .trim()
                .is_empty(),
            "no temporary refs left"
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
