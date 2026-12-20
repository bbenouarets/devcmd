//! Source side of `devcmd mirror`: before a paired device refreshes its mirror
//! of a repository, this device copies what only its working copy has into
//! the bare repository its server publishes, below `refs/devcmd/`:
//!
//! * `refs/devcmd/backup/heads/*`, `…/tags/*`: every local branch and tag
//! * `refs/devcmd/backup/stash/<n>`: the stash entries (0 = newest)
//! * `refs/devcmd/backup/meta`: remotes, upstreams and the current branch
//! * `refs/devcmd/wip/<unix time>`: snapshots of the uncommitted changes
//!   (tracked modifications and untracked, not ignored files, as a stash
//!   commit built with a temporary index – working tree and index stay
//!   untouched); only when something changed, the newest [`KEEP_WIP`] stay.
//!
//! Normal clones only fetch `refs/heads` and `refs/tags`, so none of this
//! shows up there; mirrors fetch `refs/devcmd/*` as well.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::envsync::{ProjectRef, find_project};
use crate::{git, peers, util};

/// WIP snapshots kept per repository.
pub const KEEP_WIP: usize = 10;
/// Untracked files larger than this are left out of WIP snapshots.
pub const MAX_FILE: u64 = 5 * 1024 * 1024;
/// At most this much of untracked files per snapshot.
pub const MAX_TOTAL: u64 = 50 * 1024 * 1024;
/// A repository is snapshotted at most this often (seconds).
const MIN_GAP: u64 = 60;
const WIP: &str = "refs/devcmd/wip/";
const META: &str = "refs/devcmd/backup/meta";

/// Answer to `POST /api/mirror/snapshot`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    /// A working copy of the repository was found on this device.
    pub found: bool,
    /// It has uncommitted changes (the newest snapshot holds them).
    pub dirty: bool,
    /// Untracked files left out (too large).
    pub skipped: Vec<String>,
    /// Why the backup was incomplete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Working copy per repository, when it was last backed up and the result.
type Seen = HashMap<String, (PathBuf, u64, Report)>;
static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// `POST /api/mirror/snapshot` from paired device `peer_id` (about to refresh
/// its mirror): back up the working copy of the repository into the served one.
pub fn handle(body: &str, _peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    #[derive(Deserialize)]
    struct Req {
        repo: String,
    }
    let Ok(req) = serde_json::from_str::<Req>(body) else {
        return (400, "invalid request\n".into());
    };
    let cfg = Config::load().unwrap_or_default();
    let bare = cfg.repo_root().join(&req.repo);
    if !req.repo.ends_with(".git")
        || req.repo.starts_with("handoff/")
        || req.repo.starts_with("vaults/")
        || req.repo.starts_with("mirrors/")
        || !util::valid_repo_name(&req.repo)
        || !bare.join("HEAD").exists()
    {
        return (404, "no such repository\n".into());
    }
    if !cfg.server.mirror_wip {
        // Turned off: what was there before is no longer served.
        if let Some(m) = SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            m.remove(&req.repo);
        }
        for (name, _) in refs(&bare, "refs/devcmd/") {
            let _ = git::run(&bare, &["update-ref", "-d", &name]);
        }
        return (
            200,
            serde_json::to_string(&Report {
                error: Some("backups of working copies are off there".into()),
                ..Default::default()
            })
            .unwrap_or_default(),
        );
    }
    let report = backup_cached(&cfg, &req.repo, &bare);
    if let Some(e) = &report.error {
        log(format!("mirror backup of {}: {e}", req.repo));
    }
    (200, serde_json::to_string(&report).unwrap_or_default())
}

fn backup_cached(cfg: &Config, repo: &str, bare: &Path) -> Report {
    let now = crate::config::unix_now();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let map = seen.get_or_insert_with(HashMap::new);
    if let Some((_, at, r)) = map.get(repo)
        && now.saturating_sub(*at) < MIN_GAP
    {
        return r.clone();
    }
    let want = ProjectRef {
        name: String::new(),
        ids: vec![format!(
            "dev:{}/{}",
            cfg.device.id.clone().unwrap_or_default(),
            repo.trim_end_matches(".git")
        )],
    };
    let dir = map
        .get(repo)
        .map(|(d, _, _)| d.clone())
        .filter(|d| {
            crate::envsync::project_ref(cfg, d)
                .ids
                .contains(&want.ids[0])
        })
        .or_else(|| find_project(cfg, &want));
    let Some(dir) = dir else {
        return Report::default();
    };
    let report = backup(cfg, &dir, bare);
    map.insert(repo.to_string(), (dir, now, report.clone()));
    report
}

/// Copies branches, tags, stashes and a WIP snapshot of the working copy
/// `dir` into the bare repository `bare`.
pub fn backup(cfg: &Config, dir: &Path, bare: &Path) -> Report {
    let mut r = Report {
        found: true,
        ..Default::default()
    };
    let target = bare.to_string_lossy().to_string();
    let push = |refspecs: &[String], prune: bool| -> Result<()> {
        let mut args = vec!["push", "--quiet", "--no-verify", "--force"];
        if prune {
            args.push("--prune");
        }
        args.push(&target);
        args.extend(refspecs.iter().map(String::as_str));
        git::run(dir, &args).map(drop)
    };
    let mut errors = Vec::new();
    if let Err(e) = push(
        &[
            "+refs/heads/*:refs/devcmd/backup/heads/*".into(),
            "+refs/tags/*:refs/devcmd/backup/tags/*".into(),
        ],
        true,
    ) {
        errors.push(format!("branches: {e}"));
    }

    // Stash entries, newest first; extra ones from before are removed.
    let stashes: Vec<String> = git::run(dir, &["stash", "list", "--format=%H"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let mut specs: Vec<String> = stashes
        .iter()
        .enumerate()
        .map(|(i, sha)| format!("+{sha}:refs/devcmd/backup/stash/{i}"))
        .collect();
    if let Ok(meta) = meta_commit(cfg, dir) {
        specs.push(format!("+{meta}:{META}"));
    }
    let wip = match crate::stash::create_limited(dir, "devcmd wip snapshot", MAX_FILE, MAX_TOTAL) {
        Ok((sha, skipped)) => {
            r.dirty = sha.is_some();
            r.skipped = skipped;
            sha
        }
        Err(e) => {
            errors.push(format!("uncommitted changes: {e}"));
            None
        }
    };
    let new_ref = wip
        .as_ref()
        .map(|_| format!("{WIP}{:010}", crate::config::unix_now()));
    if let (Some(sha), Some(name)) = (&wip, &new_ref) {
        specs.push(format!("+{sha}:{name}"));
    }
    if !specs.is_empty()
        && let Err(e) = push(&specs, false)
    {
        errors.push(format!("stashes: {e}"));
    }
    for old in refs(bare, "refs/devcmd/backup/stash/")
        .into_iter()
        .filter(|(n, _)| {
            n.rsplit('/')
                .next()
                .and_then(|i| i.parse::<usize>().ok())
                .is_none_or(|i| i >= stashes.len())
        })
    {
        let _ = git::run(bare, &["update-ref", "-d", &old.0]);
    }
    prune_wip(bare, new_ref.as_deref());
    if !errors.is_empty() {
        r.error = Some(errors.join("; "));
    }
    r
}

/// Refs below `prefix` in `bare`: (name, sha), sorted by name.
fn refs(bare: &Path, prefix: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = git::run(
        bare,
        &["for-each-ref", "--format=%(refname) %(objectname)", prefix],
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|l| {
        l.split_once(' ')
            .map(|(a, b)| (a.to_string(), b.to_string()))
    })
    .collect();
    v.sort();
    v
}

/// What a snapshot holds (working tree, base commit, untracked files) –
/// equal for snapshots of unchanged work.
fn content(bare: &Path, sha: &str) -> String {
    let main = git::run(
        bare,
        &[
            "rev-parse",
            &format!("{sha}^{{tree}}"),
            &format!("{sha}^1"),
            &format!("{sha}^2^{{tree}}"),
        ],
    )
    .unwrap_or_default();
    let untracked = git::run(
        bare,
        &["rev-parse", "--verify", "-q", &format!("{sha}^3^{{tree}}")],
    )
    .unwrap_or_default();
    format!("{main}{untracked}")
}

/// Drops `new` if it holds the same as the snapshot before it, and all but
/// the newest [`KEEP_WIP`] snapshots.
fn prune_wip(bare: &Path, new: Option<&str>) {
    let mut list = refs(bare, WIP);
    if let Some(new) = new
        && let Some(i) = list.iter().position(|(n, _)| n == new)
        && i > 0
        && content(bare, &list[i].1) == content(bare, &list[i - 1].1)
    {
        let _ = git::run(bare, &["update-ref", "-d", new]);
        list.remove(i);
    }
    let extra = list.len().saturating_sub(KEEP_WIP);
    for (name, _) in &list[..extra] {
        let _ = git::run(bare, &["update-ref", "-d", name]);
    }
}

/// Newest WIP snapshot in a (mirror) repository: (ref, unix time).
pub fn newest_wip(bare: &Path) -> Option<(String, u64)> {
    newest(bare, WIP)
}

/// Newest of the refs `<prefix><unix time>` in `repo`.
pub fn newest(repo: &Path, prefix: &str) -> Option<(String, u64)> {
    refs(repo, prefix)
        .into_iter()
        .filter_map(|(n, _)| Some((n.clone(), n.strip_prefix(prefix)?.parse().ok()?)))
        .max_by_key(|(_, t)| *t)
}

// ---------------------------------------------------------------- meta

/// Remote URL as other devices understand it: repositories on devcmd devices
/// as `dev:<device id>/<path>`, anything else as it is.
fn portable(cfg: &Config, url: &str) -> String {
    let peer = |slug: &str| {
        cfg.peers
            .iter()
            .find(|p| p.slug.eq_ignore_ascii_case(slug))
            .map(|p| p.id.clone())
    };
    if let Some((slug, path)) = url
        .strip_prefix(peers::SCHEME)
        .and_then(|r| r.split_once('/'))
        && let Some(id) = peer(slug)
    {
        return format!("dev:{id}/{path}");
    }
    if let Some(path) = url.strip_prefix(&format!("{}/", cfg.self_url())) {
        if let Some((slug, path)) = path.strip_prefix("~peer/").and_then(|r| r.split_once('/')) {
            if let Some(id) = peer(slug) {
                return format!("dev:{id}/{path}");
            }
        } else {
            return format!("dev:{}/{path}", cfg.device.id.clone().unwrap_or_default());
        }
    }
    url.to_string()
}

/// The other way round, on the device that restores: None when the device is
/// not known here.
pub fn local_url(cfg: &Config, url: &str) -> Option<String> {
    let Some((id, path)) = url.strip_prefix("dev:").and_then(|r| r.split_once('/')) else {
        return Some(url.to_string());
    };
    if cfg.device.id.as_deref() == Some(id) {
        return Some(format!("{}/{path}", cfg.self_url()));
    }
    cfg.peers
        .iter()
        .find(|p| p.id == id)
        .map(|p| format!("{}{}/{path}", peers::SCHEME, p.slug))
}

/// A commit with the file `config` (remotes and upstreams in `git config`
/// form, URLs portable) and `head` (the current branch). Fixed dates: the
/// same settings give the same commit.
fn meta_commit(cfg: &Config, dir: &Path) -> Result<String> {
    let raw = git::run(
        dir,
        &[
            "config",
            "--local",
            "--get-regexp",
            r"^(remote\..*\.(url|pushurl|fetch)|branch\..*\.(remote|merge))$",
        ],
    )
    .unwrap_or_default();
    let mut text = String::new();
    for l in raw.lines() {
        let Some((k, v)) = l.split_once(' ') else {
            continue;
        };
        let v = if k.ends_with(".url") || k.ends_with(".pushurl") {
            portable(cfg, v)
        } else {
            v.to_string()
        };
        text.push_str(&format!("{k} {v}\n"));
    }
    let head = git::run(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
    let blob = |s: &str| -> Result<String> {
        let f = std::env::temp_dir().join(format!(
            "devcmd-meta-{}-{}",
            std::process::id(),
            &util::random_token()[..8]
        ));
        fs::write(&f, s)?;
        let sha = git::run(dir, &["hash-object", "-w", &f.to_string_lossy()]);
        let _ = fs::remove_file(&f);
        Ok(sha?.trim().to_string())
    };
    let tree_in = format!(
        "100644 blob {}\tconfig\n100644 blob {}\thead\n",
        blob(&text)?,
        blob(head.trim())?
    );
    let tree = run_stdin(dir, &["mktree"], &tree_in)?;
    let mut c = git::cmd(dir);
    c.args(["commit-tree", &tree, "-m", "devcmd mirror metadata"]);
    for (k, v) in [
        ("GIT_AUTHOR_NAME", "devcmd"),
        ("GIT_AUTHOR_EMAIL", "devcmd@localhost"),
        ("GIT_COMMITTER_NAME", "devcmd"),
        ("GIT_COMMITTER_EMAIL", "devcmd@localhost"),
        ("GIT_AUTHOR_DATE", "@0 +0000"),
        ("GIT_COMMITTER_DATE", "@0 +0000"),
    ] {
        c.env(k, v);
    }
    let out = c.output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn run_stdin(dir: &Path, args: &[&str], input: &str) -> Result<String> {
    use std::io::Write;
    let mut child = git::cmd(dir)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("no stdin"))?
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// What a mirror's metadata commit holds.
#[derive(Debug, Default)]
pub struct Meta {
    /// `git config` entries (remotes and upstreams; URLs portable).
    pub config: Vec<(String, String)>,
    /// The branch that was checked out.
    pub head: Option<String>,
}

pub fn read_meta(bare: &Path) -> Option<Meta> {
    let config = git::run(bare, &["show", &format!("{META}:config")]).ok()?;
    let head = git::run(bare, &["show", &format!("{META}:head")])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(Meta {
        config: config
            .lines()
            .filter_map(|l| {
                l.split_once(' ')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect(),
        head,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn repo(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir).unwrap();
        git::run(dir, &["init", "-q", "-b", "main"]).unwrap();
        for (k, v) in [
            ("user.name", "t"),
            ("user.email", "t@t"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
        ] {
            git::run(dir, &["config", k, v]).unwrap();
        }
    }

    #[test]
    fn backup_copies_branches_stashes_and_wip() {
        let base = std::env::temp_dir().join(format!("devcmd-backup-test-{}", std::process::id()));
        let (w, b) = (base.join("w"), base.join("b.git"));
        repo(&w);
        let _ = fs::remove_dir_all(&b);
        git::run(&base, &["init", "-q", "--bare", b.to_str().unwrap()]).unwrap();
        let cfg = Config::default();
        fs::write(w.join("f.txt"), "one\n").unwrap();
        fs::write(w.join(".gitignore"), "secret\n").unwrap();
        git::run(&w, &["add", "."]).unwrap();
        git::run(&w, &["commit", "-qm", "init"]).unwrap();
        git::run(&w, &["branch", "feature"]).unwrap();
        git::run(&w, &["tag", "v1"]).unwrap();
        git::run(
            &w,
            &["remote", "add", "origin", "https://example.com/app.git"],
        )
        .unwrap();
        fs::write(w.join("f.txt"), "stashed\n").unwrap();
        git::run(&w, &["stash", "-q"]).unwrap();

        // Clean tree: branches, tags, stash and meta, no WIP.
        let r = backup(&cfg, &w, &b);
        assert!(r.found && !r.dirty && r.error.is_none(), "{r:?}");
        let names: Vec<String> = refs(&b, "refs/devcmd/")
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        for want in [
            "refs/devcmd/backup/heads/main",
            "refs/devcmd/backup/heads/feature",
            "refs/devcmd/backup/tags/v1",
            "refs/devcmd/backup/stash/0",
            META,
        ] {
            assert!(
                names.iter().any(|n| n == want),
                "{want} missing in {names:?}"
            );
        }
        assert!(newest_wip(&b).is_none());
        let meta = read_meta(&b).unwrap();
        assert_eq!(meta.head.as_deref(), Some("main"));
        assert!(meta.config.contains(&(
            "remote.origin.url".into(),
            "https://example.com/app.git".into()
        )));

        // Uncommitted work: a snapshot, the working tree and index untouched.
        fs::write(w.join("f.txt"), "two\n").unwrap();
        fs::write(w.join("new.txt"), "new\n").unwrap();
        fs::write(w.join("secret"), "ignored\n").unwrap();
        fs::write(w.join("big.bin"), vec![0u8; (MAX_FILE + 1) as usize]).unwrap();
        let index_before = fs::read(w.join(".git/index")).unwrap();
        let r = backup(&cfg, &w, &b);
        assert!(r.dirty && r.skipped == vec!["big.bin".to_string()], "{r:?}");
        assert_eq!(fs::read(w.join(".git/index")).unwrap(), index_before);
        assert!(
            git::run(&w, &["status", "--porcelain"])
                .unwrap()
                .contains("?? new.txt")
        );
        let (wip, _) = newest_wip(&b).unwrap();
        assert_eq!(
            git::run(&b, &["show", &format!("{wip}:f.txt")]).unwrap(),
            "two\n"
        );
        assert_eq!(
            git::run(&b, &["show", &format!("{wip}^3:new.txt")]).unwrap(),
            "new\n"
        );
        assert!(
            git::run(&b, &["show", &format!("{wip}^3:secret")]).is_err(),
            "ignored files stay out"
        );
        assert!(
            git::run(&b, &["show", &format!("{wip}^3:big.bin")]).is_err(),
            "large files stay out"
        );

        // Unchanged work: no second snapshot; history bounded.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        backup(&cfg, &w, &b);
        assert_eq!(refs(&b, WIP).len(), 1);
        for i in 0..(KEEP_WIP + 2) {
            git::run(
                &b,
                &[
                    "update-ref",
                    &format!("{WIP}{:010}", 1000 + i),
                    &refs(&b, WIP)[0].1,
                ],
            )
            .unwrap();
        }
        prune_wip(&b, None);
        assert_eq!(refs(&b, WIP).len(), KEEP_WIP);

        // Branches and stashes deleted there disappear here too.
        git::run(&w, &["branch", "-D", "-q", "feature"]).unwrap();
        git::run(&w, &["stash", "drop", "-q"]).unwrap();
        backup(&cfg, &w, &b);
        let names: Vec<String> = refs(&b, "refs/devcmd/backup/")
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert!(
            !names
                .iter()
                .any(|n| n.ends_with("/feature") || n.contains("/stash/")),
            "{names:?}"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn urls_round_trip() {
        let mut cfg = Config::default();
        cfg.device.id = Some("me".into());
        cfg.peers.push(crate::config::Peer {
            id: "p1".into(),
            slug: "mac".into(),
            name: "Mac".into(),
            ..Default::default()
        });
        assert_eq!(portable(&cfg, "devcmd://mac/app.git"), "dev:p1/app.git");
        assert_eq!(
            portable(&cfg, &format!("{}/team/app.git", cfg.self_url())),
            "dev:me/team/app.git"
        );
        assert_eq!(
            portable(&cfg, "git@github.com:me/app.git"),
            "git@github.com:me/app.git"
        );
        // On another device that knows "me" as a peer.
        let mut other = Config::default();
        other.device.id = Some("p1".into());
        other.peers.push(crate::config::Peer {
            id: "me".into(),
            slug: "laptop".into(),
            name: "Laptop".into(),
            ..Default::default()
        });
        assert_eq!(
            local_url(&other, "dev:me/team/app.git").as_deref(),
            Some("devcmd://laptop/team/app.git")
        );
        assert_eq!(
            local_url(&other, "dev:p1/app.git"),
            Some(format!("{}/app.git", other.self_url()))
        );
        assert_eq!(local_url(&other, "dev:gone/app.git"), None);
    }
}
