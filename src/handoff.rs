//! `devcmd handoff <device>` / `devcmd pickup`: continue working on another
//! device – branch, staged and unstaged changes and new files, without a WIP
//! commit and without touching the working tree here.
//!
//! The sender snapshots its state as two commits on top of HEAD (index, then
//! working tree incl. untracked files), pushes them into a bare repository
//! `handoff/<repo>.git` that its own server serves, and tells the other device.
//! `pickup` there fetches the snapshot through the encrypted peer route and
//! restores branch, index and working tree.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::{git, peers, server, util};

/// Where the snapshot's remote came from, portable between devices.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Any URL (GitHub, …): used as is.
    Url { name: String, url: String },
    /// A repository on a devcmd device, named by device id.
    Device {
        name: String,
        id: String,
        path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    /// Sending device (its slug on the receiving device; set by the receiver).
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub from_name: String,
    /// Name of the bare repo on the sender: `handoff/<repo>.git`.
    pub repo: String,
    pub branch: Option<String>,
    pub head: String,
    pub index: String,
    pub work: String,
    pub origin: Option<Origin>,
    pub files: usize,
    #[serde(default)]
    pub time: u64,
    /// Ignored files sent along on purpose (`--env`, `--include`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<String>,
}

/// Sender side: which device each handoff repository went to (only that
/// device may remove it after the pickup).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Sent {
    repo: String,
    to: String,
}

fn sent_path() -> PathBuf {
    store_path().with_file_name("handoffs-sent.json")
}

fn load_sent() -> Vec<Sent> {
    fs::read(sent_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_sent(list: &[Sent]) -> Result<()> {
    fs::write(sent_path(), serde_json::to_vec_pretty(list)?)?;
    Ok(())
}

fn valid_handoff_repo(repo: &str) -> bool {
    repo.strip_prefix("handoff/")
        .and_then(|r| r.strip_suffix(".git"))
        .is_some_and(|r| !r.is_empty() && !r.contains('/') && !r.starts_with('.'))
        && util::valid_repo_name(repo)
}

/// `POST /api/handoff/done` from the device that picked a handoff up: the
/// snapshot (possibly with secrets) is deleted here.
pub fn handle_done(body: &str, peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    #[derive(Deserialize)]
    struct Done {
        repo: String,
    }
    let Ok(d) = serde_json::from_str::<Done>(body) else {
        return (400, "invalid request\n".into());
    };
    if !valid_handoff_repo(&d.repo) {
        return (400, "invalid request\n".into());
    }
    let mut sent = load_sent();
    if !sent.iter().any(|s| s.repo == d.repo && s.to == peer_id) {
        return (404, "no such handoff\n".into());
    }
    sent.retain(|s| s.repo != d.repo);
    let _ = save_sent(&sent);
    let cfg = Config::load().unwrap_or_default();
    let bare = cfg.repo_root().join(&d.repo);
    match fs::remove_dir_all(&bare) {
        Ok(()) => {
            let who = cfg
                .peers
                .iter()
                .find(|p| p.id == peer_id)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            log(format!(
                "handoff of {} picked up by {who} – removed here",
                repo_short(&d.repo)
            ));
            (200, "{}".into())
        }
        Err(e) => (500, format!("{e}\n")),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn store_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("handoffs.json")
}

pub(crate) fn load() -> Vec<Handoff> {
    fs::read(store_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(list: &[Handoff]) -> Result<()> {
    let p = store_path();
    fs::create_dir_all(p.parent().unwrap())?;
    fs::write(&p, serde_json::to_vec_pretty(list)?)?;
    Ok(())
}

fn is_sha(s: &str) -> bool {
    (40..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------- receiver (server side)

/// `POST /api/handoff` from paired device `peer_id`.
pub fn handle(body: &str, peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    let Ok(mut h) = serde_json::from_str::<Handoff>(body) else {
        return (400, "invalid handoff\n".into());
    };
    let cfg = Config::load().unwrap_or_default();
    let Some(peer) = cfg.peers.iter().find(|p| p.id == peer_id) else {
        return (403, "not paired\n".into());
    };
    let name_ok = valid_handoff_repo(&h.repo);
    if !name_ok
        || ![&h.head, &h.index, &h.work].iter().all(|s| is_sha(s))
        || h.branch
            .as_deref()
            .is_some_and(|b| b.is_empty() || b.starts_with('-'))
    {
        return (400, "invalid handoff\n".into());
    }
    h.from = peer.slug.clone();
    h.from_name = peer.name.clone();
    h.time = now();
    let mut list = load();
    list.retain(|o| !(o.from == h.from && o.repo == h.repo));
    list.push(h.clone());
    if let Err(e) = save(&list) {
        return (500, format!("{e:#}\n"));
    }
    let short = repo_short(&h.repo);
    let what = h
        .branch
        .as_deref()
        .map(|b| format!(" ({b})"))
        .unwrap_or_default();
    log(format!("handoff of {short}{what} from {}", peer.name));
    crate::notify::send(
        &format!("Handoff from {}", peer.name),
        &format!("{short}{what} – run `devcmd pickup` in the repository"),
    );
    (200, "{}".into())
}

fn repo_short(repo: &str) -> &str {
    repo.strip_prefix("handoff/")
        .and_then(|r| r.strip_suffix(".git"))
        .unwrap_or(repo)
}

// ---------------------------------------------------------------- sender

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let mut c = git::cmd(dir);
    c.args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let out = c.output().map_err(|e| anyhow!("cannot run git: {e}"))?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

const IDENT: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "devcmd"),
    ("GIT_AUTHOR_EMAIL", "devcmd@localhost"),
    ("GIT_COMMITTER_NAME", "devcmd"),
    ("GIT_COMMITTER_EMAIL", "devcmd@localhost"),
];

/// Origin of the repository in a form the other device understands.
fn portable_origin(cfg: &Config, dir: &Path) -> Option<Origin> {
    let names = git::run(dir, &["remote"]).ok()?;
    let names: Vec<&str> = names
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let name = names
        .iter()
        .find(|n| **n == "origin")
        .or(names.first())?
        .to_string();
    // The configured URL – `git remote -v` would show it after insteadOf rewriting.
    let url = git::run(dir, &["config", "--get", &format!("remote.{name}.url")])
        .ok()?
        .trim()
        .to_string();
    let peer_path = |slug: &str, path: &str| {
        cfg.peers
            .iter()
            .find(|p| p.slug == slug)
            .map(|p| Origin::Device {
                name: name.clone(),
                id: p.id.clone(),
                path: path.to_string(),
            })
    };
    if let Some(rest) = url.strip_prefix(peers::SCHEME) {
        let (slug, path) = rest.split_once('/')?;
        return peer_path(slug, path);
    }
    let own = cfg.self_url();
    if let Some(path) = url.strip_prefix(&format!("{own}/")) {
        if let Some((slug, path)) = path.strip_prefix("~peer/").and_then(|r| r.split_once('/')) {
            return peer_path(slug, path);
        }
        return Some(Origin::Device {
            name,
            id: cfg.device.id.clone().unwrap_or_default(),
            path: path.to_string(),
        });
    }
    Some(Origin::Url { name, url })
}

/// Ignored files to send along: `.env`, `.env.*`, `.envrc` (with `env`) and
/// the given paths (relative to the repository root).
fn ignored_extras(dir: &Path, env: bool, include: &[PathBuf]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if env {
        let ignored = git::run(
            dir,
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
        )?;
        for name in ignored.split('\0').filter(|n| !n.is_empty()) {
            let base = name.rsplit('/').next().unwrap_or(name);
            let is_env = base == ".env"
                || base == ".envrc"
                || (base.starts_with(".env.")
                    && !base.ends_with(".example")
                    && !base.ends_with(".sample"));
            if is_env && !name.split('/').any(|c| c == "node_modules") {
                out.push(name.to_string());
            }
        }
    }
    let cwd = std::env::current_dir()?;
    for p in include {
        let abs = if p.is_absolute() {
            p.clone()
        } else {
            cwd.join(p)
        };
        let abs = abs
            .canonicalize()
            .with_context(|| format!("{}", p.display()))?;
        let root = dir.canonicalize()?;
        let rel = abs
            .strip_prefix(&root)
            .map_err(|_| anyhow!("{} is not inside the repository", p.display()))?;
        out.push(rel.to_string_lossy().replace('\\', "/"));
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub struct SendOpts {
    pub device: String,
    /// Also send ignored `.env` files.
    pub env: bool,
    /// Also send these ignored files or folders.
    pub include: Vec<PathBuf>,
}

/// Snapshots branch, index and working tree of `dir` (plus `extra_refs`, pushed
/// as they are) into this device's `handoff/<name>.git`, where a paired device
/// fetches it.
pub(crate) fn snapshot(
    cfg: &Config,
    dir: &Path,
    name: Option<&str>,
    env: bool,
    include: &[PathBuf],
    extra_refs: &[String],
) -> Result<Handoff> {
    let dir = dir.to_path_buf();
    if !git::has_head(&dir) {
        bail!("the repository has no commits yet – commit once, then hand off");
    }
    let name = util::slug(&name.map(str::to_string).unwrap_or_else(|| {
        dir.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    }));
    let name = if name.is_empty() {
        "repo".to_string()
    } else {
        name
    };
    let repo = format!("handoff/{name}.git");
    let branch = git::run(&dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let head = git::run(&dir, &["rev-parse", "HEAD"])?.trim().to_string();

    // Index as it is (fails with unresolved conflicts) …
    let index_tree = git::run(&dir, &["write-tree"])
        .map_err(|_| anyhow!("resolve the merge conflicts first"))?
        .trim()
        .to_string();
    // … and the working tree including untracked files, via a temporary index.
    let real_index = PathBuf::from(
        git::run(
            &dir,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?
        .trim(),
    );
    let tmp_index =
        std::env::temp_dir().join(format!("devcmd-handoff-{}.index", std::process::id()));
    if real_index.exists() {
        fs::copy(&real_index, &tmp_index)?;
    }
    let tmp = tmp_index.to_string_lossy().to_string();
    let extra = ignored_extras(&dir, env, include)?;
    let work_tree = git_env(&dir, &["add", "-A"], &[("GIT_INDEX_FILE", &tmp)])
        .and_then(|_| {
            if extra.is_empty() {
                return Ok(String::new());
            }
            let mut args = vec!["add", "-f", "--"];
            args.extend(extra.iter().map(String::as_str));
            git_env(&dir, &args, &[("GIT_INDEX_FILE", &tmp)])
        })
        .and_then(|_| git_env(&dir, &["write-tree"], &[("GIT_INDEX_FILE", &tmp)]));
    let _ = fs::remove_file(&tmp_index);
    let work_tree = work_tree?;

    let index = git_env(
        &dir,
        &[
            "commit-tree",
            &index_tree,
            "-p",
            &head,
            "-m",
            "devcmd handoff: index",
        ],
        &IDENT,
    )?;
    let work = git_env(
        &dir,
        &[
            "commit-tree",
            &work_tree,
            "-p",
            &index,
            "-m",
            "devcmd handoff: working tree",
        ],
        &IDENT,
    )?;
    let files = git::run(&dir, &["diff", "--name-only", &head, &work])?
        .lines()
        .filter(|l| !l.is_empty())
        .count();

    // Into this device's server, where the other device fetches it.
    let bare = cfg.repo_root().join(&repo);
    if !bare.join("HEAD").exists() {
        fs::create_dir_all(&bare)?;
        git::run(&bare, &["init", "--bare", "--quiet"])?;
    }
    let bref = format!("refs/heads/{}", branch.as_deref().unwrap_or("handoff"));
    let bare_s = bare.to_string_lossy().to_string();
    let mut push: Vec<String> = ["push", "--force", "--quiet", "--no-verify", &bare_s]
        .iter()
        .map(|s| s.to_string())
        .collect();
    push.extend([
        format!("{head}:{bref}"),
        format!("{index}:refs/handoff/index"),
        format!("{work}:refs/handoff/work"),
    ]);
    push.extend(extra_refs.iter().map(|r| format!("+{r}:{r}")));
    let push: Vec<&str> = push.iter().map(String::as_str).collect();
    git::run(&dir, &push)?;
    git::run(&bare, &["symbolic-ref", "HEAD", &bref])?;

    Ok(Handoff {
        from: String::new(),
        from_name: String::new(),
        repo,
        branch,
        head,
        index,
        work,
        origin: portable_origin(cfg, &dir),
        files,
        time: 0,
        extra,
    })
}

pub fn send(o: SendOpts) -> Result<()> {
    let device = o.device.as_str();
    let cwd = std::env::current_dir()?;
    let dir = git::repo_root(&cwd).context("not inside a git repository")?;
    let mut cfg = Config::load()?;
    cfg.ensure_device_id()?;
    let peer = cfg
        .peer(device)
        .cloned()
        .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        bail!("address of {} unknown – is it online?", peer.name);
    }
    let h = snapshot(&cfg, &dir, None, o.env, &o.include, &[])?;
    let (repo, branch, files, extra) = (h.repo.clone(), h.branch.clone(), h.files, h.extra.clone());
    let name = repo_short(&repo).to_string();
    let body = serde_json::to_string(&h)?;
    match server::http(
        "POST",
        &peers::endpoint(&cfg, Some(&peer)),
        "/api/handoff",
        Some(&body),
        Duration::from_secs(10),
    ) {
        Ok((200, _)) => {
            let mut sent = load_sent();
            sent.retain(|s| s.repo != repo);
            sent.push(Sent {
                repo: repo.clone(),
                to: peer.id.clone(),
            });
            save_sent(&sent)?;
        }
        Ok((404, _)) => bail!(
            "{} runs an older devcmd without handoff – update it (devcmd update --all)",
            peer.name
        ),
        Ok((401, _)) => bail!(
            "{} does not accept this device any more – pair again",
            peer.name
        ),
        Ok((_, text)) => bail!("{}: {}", peer.name, text.trim()),
        Err(e) => return Err(e.context(format!("{} is not reachable", peer.name))),
    }

    let what = branch
        .as_deref()
        .map(|b| format!("branch {b}"))
        .unwrap_or_else(|| "detached HEAD".into());
    let changes = match files {
        0 => "no uncommitted changes".to_string(),
        1 => "1 changed file".to_string(),
        n => format!("{n} changed files"),
    };
    println!(
        "\x1b[32m✓\x1b[0m Handed off \x1b[1m{name}\x1b[0m ({what}, {changes}) to {}.",
        peer.name
    );
    if !extra.is_empty() {
        println!(
            "  \x1b[33m!\x1b[0m With ignored file(s): {} – deleted here once picked up.",
            extra.join(", ")
        );
    }
    println!("  There, in the repository:  devcmd pickup      (anywhere else it clones it)");
    println!("  \x1b[2mYour working tree here is unchanged.\x1b[0m");
    if !crate::sync::service::installed() {
        println!(
            "  \x1b[33m!\x1b[0m Keep devcmd running here until it is picked up (no background service: devcmd service install)."
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- receiver (pickup)

pub fn list() -> Result<()> {
    let list = load();
    if list.is_empty() {
        println!("No handoffs waiting. On the other device: devcmd handoff <this device>");
        return Ok(());
    }
    println!("Waiting handoffs:");
    for h in &list {
        let (date, time) = util::local_datetime(h.time);
        let what = h.branch.as_deref().unwrap_or("detached");
        println!(
            "  {:<20} {:<20} from {:<14} {date} {time}  {} changed file(s)",
            repo_short(&h.repo),
            what,
            h.from_name,
            h.files
        );
    }
    println!(
        "\nPick one up inside its repository (or anywhere to clone it):  devcmd pickup [name]"
    );
    Ok(())
}

pub struct PickupOpts {
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    pub as_branch: Option<String>,
}

fn origin_url(cfg: &Config, o: &Origin) -> Option<(String, String)> {
    match o {
        Origin::Url { name, url } => Some((name.clone(), url.clone())),
        Origin::Device { name, id, path } if cfg.device.id.as_ref() == Some(id) => {
            Some((name.clone(), format!("{}/{path}", cfg.self_url())))
        }
        Origin::Device { name, id, path } => cfg
            .peers
            .iter()
            .find(|p| p.id == *id)
            .map(|p| (name.clone(), format!("{}{}/{path}", peers::SCHEME, p.slug))),
    }
}

/// Clones the handoff repository of `h` to `target`, pointing it where the
/// sender's repository points to.
pub(crate) fn clone_for(cfg: &Config, h: &Handoff, target: &Path) -> Result<()> {
    let url = format!("{}{}/{}", peers::SCHEME, h.from, h.repo);
    git::clone(&url, target)?;
    // Point the clone where the original points to.
    match h.origin.as_ref().and_then(|or| origin_url(cfg, or)) {
        Some((name, u)) => {
            git::run(target, &["remote", "rename", "origin", &name]).ok();
            git::run(target, &["remote", "set-url", &name, &u])?;
            peers::link_repo(target, &u)?;
            // Tracking refs came from the handoff copy, not from there.
            if let Ok(refs) = git::run(
                target,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    &format!("refs/remotes/{name}/"),
                ],
            ) {
                for r in refs.lines() {
                    let _ = git::run(target, &["update-ref", "-d", r]);
                }
            }
            let _ = git::run(target, &["branch", "--unset-upstream"]);
            println!(
                "  \x1b[2mRemote '{name}' → {u} (git fetch {name} to get its branches)\x1b[0m"
            );
        }
        None => {
            git::run(target, &["remote", "remove", "origin"])?;
        }
    }
    Ok(())
}

/// Fetches the handoff `h` into `dir` and restores branch, index and working
/// tree there (plus `refspecs`, fetched as well).
pub(crate) fn restore(
    cfg: &Config,
    dir: &Path,
    h: &Handoff,
    as_branch: Option<&str>,
    refspecs: &[&str],
) -> Result<()> {
    let url = format!("{}{}/{}", peers::SCHEME, h.from, h.repo);
    let dirty = git::run(dir, &["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        bail!(
            "this working tree has uncommitted changes – commit or stash them first (git stash -u)"
        );
    }
    // Fetch through this device's server (encrypted to the sender).
    let fetch_url = peers::http_url(cfg, &url)?;
    let exe = std::env::current_exe()?
        .to_string_lossy()
        .replace('\'', "'\\''");
    let helper = format!("credential.helper=!'{exe}' credential");
    let fetch = git::run(
        dir,
        &[
            &[
                "-c",
                "credential.helper=",
                "-c",
                &helper,
                "fetch",
                "--quiet",
                "--no-tags",
                &fetch_url,
                "+refs/handoff/*:refs/devcmd-handoff/*",
                "+refs/heads/*:refs/devcmd-handoff/heads/*",
            ][..],
            refspecs,
        ]
        .concat(),
    );
    if let Err(e) = fetch {
        bail!(
            "could not fetch the handoff from {} – is it online and devcmd running there?\n{e:#}",
            h.from_name
        );
    }
    for sha in [&h.head, &h.index, &h.work] {
        git::run(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).map_err(|_| {
            anyhow!(
                "the handoff changed on {} – pick up the newer one",
                h.from_name
            )
        })?;
    }

    // Branch at the sender's HEAD.
    match as_branch.or(h.branch.as_deref()) {
        Some(b) => {
            let local = git::run(
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{b}"),
                ],
            )
            .ok()
            .map(|s| s.trim().to_string());
            match local {
                None => {
                    git::run(dir, &["checkout", "--quiet", "-b", b, &h.head])?;
                    let up = format!("refs/remotes/origin/{b}");
                    if git::run(dir, &["rev-parse", "--verify", "--quiet", &up]).is_ok() {
                        let _ = git::run(
                            dir,
                            &[
                                "branch",
                                "--quiet",
                                "--set-upstream-to",
                                &format!("origin/{b}"),
                                b,
                            ],
                        );
                    }
                }
                Some(l) if l == h.head => {
                    git::run(dir, &["checkout", "--quiet", b])?;
                }
                Some(l) => {
                    if git::run(dir, &["merge-base", "--is-ancestor", &l, &h.head]).is_err() {
                        bail!(
                            "branch {b} here has commits the handoff does not have – pick up into a new branch: devcmd pickup --as {b}-handoff"
                        );
                    }
                    git::run(dir, &["checkout", "--quiet", b])?;
                    git::run(dir, &["merge", "--quiet", "--ff-only", &h.head])?;
                }
            }
        }
        None => {
            git::run(dir, &["checkout", "--quiet", "--detach", &h.head])?;
        }
    }

    // Index first, then the working tree on top of HEAD.
    git::run(dir, &["read-tree", &h.index])?;
    let diff = git::cmd(dir)
        .args(["diff", "--binary", "--full-index", &h.head, &h.work])
        .output()?;
    if !diff.status.success() {
        bail!(
            "git diff failed: {}",
            String::from_utf8_lossy(&diff.stderr).trim()
        );
    }
    if !diff.stdout.is_empty() {
        let mut child = git::cmd(dir)
            .args(["apply", "--whitespace=nowarn", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(&diff.stdout)?;
        let out = child.wait_with_output()?;
        if !out.status.success() {
            bail!(
                "could not restore the changes (an untracked file here may be in the way): {}\nThe snapshot stays available: refs/devcmd-handoff/work",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }

    // Done: forget it.
    for r in ["refs/devcmd-handoff/index", "refs/devcmd-handoff/work"] {
        let _ = git::run(dir, &["update-ref", "-d", r]);
    }
    if let Ok(refs) = git::run(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/devcmd-handoff/heads/",
        ],
    ) {
        for r in refs.lines() {
            let _ = git::run(dir, &["update-ref", "-d", r]);
        }
    }
    Ok(())
}

pub fn pickup(o: PickupOpts) -> Result<()> {
    let cfg = Config::load()?;
    let mut list = load();
    if list.is_empty() {
        bail!(
            "no handoff waiting – on the other device: devcmd handoff {}",
            util::slug(&cfg.device_name())
        );
    }
    let cwd = std::env::current_dir()?;
    let here = if o.dir.is_none() {
        git::repo_root(&cwd).ok()
    } else {
        None
    };

    let matches_name =
        |h: &Handoff, n: &str| repo_short(&h.repo) == n || h.from == n || h.from_name == n;
    let matches_repo = |h: &Handoff, dir: &Path| {
        let short = util::slug(&dir.file_name().unwrap_or_default().to_string_lossy());
        let origin = h
            .origin
            .as_ref()
            .and_then(|o| origin_url(&cfg, o))
            .map(|(_, u)| u);
        let raw =
            git::run(dir, &["config", "--get-regexp", r"^remote\..*\.url$"]).unwrap_or_default();
        repo_short(&h.repo) == short
            || origin.is_some_and(|u| {
                raw.lines()
                    .any(|l| l.split_whitespace().nth(1) == Some(u.as_str()))
            })
    };
    let candidates: Vec<usize> = (0..list.len())
        .filter(|&i| match (&o.name, &here) {
            (Some(n), _) => matches_name(&list[i], n),
            (None, Some(d)) => matches_repo(&list[i], d),
            (None, None) => true,
        })
        .collect();
    let idx = match candidates.as_slice() {
        [i] => *i,
        [] if here.is_some() && o.name.is_none() => {
            bail!("no handoff for this repository – `devcmd pickup --list` shows what is waiting")
        }
        [] => bail!("no matching handoff – `devcmd pickup --list` shows what is waiting"),
        _ => bail!(
            "several handoffs match – name one: devcmd pickup <name>  (see devcmd pickup --list)"
        ),
    };
    let h = list[idx].clone();
    if cfg.peer(&h.from).is_none() {
        bail!("{} is not paired any more", h.from_name);
    }

    let dir = match here {
        Some(d) => d,
        None => {
            let target = o
                .dir
                .clone()
                .unwrap_or_else(|| cwd.join(repo_short(&h.repo)));
            if target.exists()
                && fs::read_dir(&target)
                    .map(|mut r| r.next().is_some())
                    .unwrap_or(true)
            {
                bail!(
                    "{} already exists – run `devcmd pickup` inside it, or choose another --dir",
                    target.display()
                );
            }
            println!(
                "Cloning {} from {} → {}",
                repo_short(&h.repo),
                h.from_name,
                target.display()
            );
            clone_for(&cfg, &h, &target)?;
            target
        }
    };

    restore(&cfg, &dir, &h, o.as_branch.as_deref(), &[])?;
    list.retain(|x| !(x.from == h.from && x.repo == h.repo));
    save(&list)?;
    // The sender may delete its copy now (it may contain secrets).
    if let Some(p) = cfg.peer(&h.from) {
        let body = serde_json::json!({ "repo": h.repo }).to_string();
        let _ = server::http(
            "POST",
            &peers::endpoint(&cfg, Some(p)),
            "/api/handoff/done",
            Some(&body),
            Duration::from_secs(5),
        );
    }
    if !h.extra.is_empty() {
        #[cfg(unix)]
        for f in &h.extra {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join(f);
            if p.is_file() {
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
            }
        }
        // Drop the fetched snapshot objects as well (they hold the secrets).
        let _ = git::run(
            &dir,
            &["reflog", "expire", "--expire-unreachable=now", "--all"],
        );
        let _ = git::run(&dir, &["prune", "--expire=now"]);
    }

    let what = o
        .as_branch
        .as_deref()
        .or(h.branch.as_deref())
        .map(|b| format!("on branch {b}"))
        .unwrap_or_else(|| "detached HEAD".into());
    println!(
        "\x1b[32m✓\x1b[0m Picked up {} from {} ({what}, {} changed file(s)) in {}",
        repo_short(&h.repo),
        h.from_name,
        h.files,
        dir.display()
    );
    if !h.extra.is_empty() {
        println!("  With ignored file(s): {}", h.extra.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shas_and_names() {
        assert!(is_sha(&"a".repeat(40)));
        assert!(!is_sha("main"));
        assert_eq!(repo_short("handoff/app.git"), "app");
    }
}
