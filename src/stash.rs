//! `devcmd stash --to <device>` / `--from <device>`: park uncommitted changes
//! in the same repository on another device as a `git stash` entry – a lighter
//! handoff that leaves the working tree there untouched.
//!
//! The sender builds a regular stash commit (working tree, index and untracked
//! files, like `git stash -u`), asks the other device which of its commits it
//! already has, and sends a git bundle with the rest. The receiver stores it
//! with `git stash store`. Only entries devcmd parked (message `devcmd: …`) can
//! be fetched back with `--from`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::config::{Config, Peer};
use crate::envsync::{ProjectRef, find_project, project_ref};
use crate::{git, peers, server};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// Marks stash entries devcmd created.
const PREFIX: &str = "devcmd: ";
/// Bundles larger than this are refused (whole histories of big repositories).
pub const MAX_BUNDLE: usize = 64 * 1024 * 1024;

const IDENT: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "devcmd"),
    ("GIT_AUTHOR_EMAIL", "devcmd@localhost"),
    ("GIT_COMMITTER_NAME", "devcmd"),
    ("GIT_COMMITTER_EMAIL", "devcmd@localhost"),
];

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
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn tmp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "devcmd-stash-{}-{tag}-{}",
        std::process::id(),
        &crate::util::random_token()[..8]
    ))
}

/// A stash commit of the uncommitted changes in `dir` (like `git stash -u`),
/// without touching the working tree or the index. None: nothing to stash.
pub fn create(dir: &Path, message: &str) -> Result<Option<String>> {
    Ok(create_limited(dir, message, u64::MAX, u64::MAX)?.0)
}

/// Like [`create`], but untracked files larger than `max_file` bytes, or
/// beyond `max_total` bytes of untracked files altogether, are left out.
/// Returns the stash commit (None: nothing else to stash) and the untracked
/// files left out.
pub fn create_limited(
    dir: &Path,
    message: &str,
    max_file: u64,
    max_total: u64,
) -> Result<(Option<String>, Vec<String>)> {
    if !git::has_head(dir) {
        bail!("the repository has no commits yet – commit once first");
    }
    let head = git::run(dir, &["rev-parse", "HEAD"])?.trim().to_string();
    let branch = git::run(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(no branch)".into());
    let subject = git::run(dir, &["log", "-1", "--format=%h %s", "HEAD"])?
        .trim()
        .to_string();
    let head_tree = git::run(dir, &["rev-parse", "HEAD^{tree}"])?
        .trim()
        .to_string();

    // Index and tracked files as they are in the working tree, from a copy of
    // the index (even `write-tree` would write its cache into the real one).
    let real_index = PathBuf::from(
        git::run(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?
        .trim(),
    );
    let work_index = tmp_path("work");
    if real_index.exists() {
        fs::copy(&real_index, &work_index)?;
        // Same modification time: git re-checks files changed in the same
        // instant as the index ("racily clean") only when the index is not newer.
        if let Ok(t) = fs::metadata(&real_index).and_then(|m| m.modified()) {
            let _ = fs::File::options()
                .write(true)
                .open(&work_index)
                .and_then(|f| f.set_modified(t));
        }
    }
    let wi = work_index.to_string_lossy().to_string();
    let trees = git_env(dir, &["write-tree"], &[("GIT_INDEX_FILE", &wi)])
        .map_err(|_| anyhow!("resolve the merge conflicts first"))
        .and_then(|index_tree| {
            Ok((
                index_tree,
                git_env(dir, &["add", "-u"], &[("GIT_INDEX_FILE", &wi)])
                    .and_then(|_| git_env(dir, &["write-tree"], &[("GIT_INDEX_FILE", &wi)]))?,
            ))
        });
    let _ = fs::remove_file(&work_index);
    let (index_tree, work_tree) = trees?;

    // Untracked files (not ignored ones) in a commit of their own.
    let mut untracked: Vec<String> =
        git::run(dir, &["ls-files", "-z", "--others", "--exclude-standard"])?
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
    let mut skipped = Vec::new();
    if max_file != u64::MAX || max_total != u64::MAX {
        let mut total = 0u64;
        untracked.retain(|f| {
            let len = fs::symlink_metadata(dir.join(f))
                .map(|m| if m.is_dir() { 0 } else { m.len() })
                .unwrap_or(0);
            let keep = len <= max_file && total + len <= max_total;
            if keep {
                total += len;
            } else {
                skipped.push(f.clone());
            }
            keep
        });
    }
    if work_tree == head_tree && index_tree == head_tree && untracked.is_empty() {
        return Ok((None, skipped));
    }
    let index = git_env(
        dir,
        &[
            "commit-tree",
            &index_tree,
            "-p",
            &head,
            "-m",
            &format!("index on {branch}: {subject}"),
        ],
        &IDENT,
    )?;
    let mut parents = vec!["-p".to_string(), head.clone(), "-p".to_string(), index];
    if !untracked.is_empty() {
        let ui = tmp_path("untracked");
        let uis = ui.to_string_lossy().to_string();
        let mut args = vec!["add", "--"];
        args.extend(untracked.iter().map(String::as_str));
        let utree = git_env(dir, &args, &[("GIT_INDEX_FILE", &uis)])
            .and_then(|_| git_env(dir, &["write-tree"], &[("GIT_INDEX_FILE", &uis)]));
        let _ = fs::remove_file(&ui);
        let u = git_env(
            dir,
            &[
                "commit-tree",
                &utree?,
                "-m",
                &format!("untracked files on {branch}: {subject}"),
            ],
            &IDENT,
        )?;
        parents.extend(["-p".to_string(), u]);
    }
    let mut args = vec!["commit-tree".to_string(), work_tree];
    args.extend(parents);
    args.extend(["-m".to_string(), format!("On {branch}: {message}")]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok((Some(git_env(dir, &args, &IDENT)?), skipped))
}

/// Commits the other side probably has: HEAD and its recent history, and the
/// tips of the remote-tracking branches.
fn candidates(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = git::run(dir, &["rev-list", "--max-count=200", "HEAD"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    v.extend(
        git::run(
            dir,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                "refs/remotes/",
                "refs/heads/",
            ],
        )
        .unwrap_or_default()
        .lines()
        .map(str::to_string),
    );
    v.retain(|s| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    v.sort();
    v.dedup();
    v
}

/// The commits of `list` that exist in `dir`.
fn existing(dir: &Path, list: &[String]) -> Vec<String> {
    list.iter()
        .filter(|c| {
            c.len() >= 40
                && c.bytes().all(|b| b.is_ascii_hexdigit())
                && git::run(dir, &["cat-file", "-e", &format!("{c}^{{commit}}")]).is_ok()
        })
        .cloned()
        .collect()
}

/// A bundle with `sha` and what it needs, without the commits in `exclude`.
fn bundle(dir: &Path, sha: &str, exclude: &[String]) -> Result<Vec<u8>> {
    let r = format!("refs/devcmd/stash-out-{}", std::process::id());
    git::run(dir, &["update-ref", &r, sha])?;
    let file = tmp_path("bundle");
    let fs_ = file.to_string_lossy().to_string();
    let mut args = vec!["bundle", "create", "--quiet", &fs_, &r];
    let nots: Vec<String> = exclude.iter().map(|c| format!("^{c}")).collect();
    args.extend(nots.iter().map(String::as_str));
    let res = git::run(dir, &args);
    let _ = git::run(dir, &["update-ref", "-d", &r]);
    res?;
    let data = fs::read(&file);
    let _ = fs::remove_file(&file);
    let data = data?;
    if data.len() > MAX_BUNDLE {
        bail!(
            "the changes and the history they need are too large to send ({} MB)",
            data.len() / 1_000_000
        );
    }
    Ok(data)
}

/// Unpacks a bundle in `dir` and makes sure `sha` is there.
fn unbundle(dir: &Path, data: &[u8], sha: &str) -> Result<()> {
    let file = tmp_path("in");
    fs::write(&file, data)?;
    let f = file.to_string_lossy().to_string();
    let r = format!("refs/devcmd/stash-in-{}", std::process::id());
    let res = git::run(dir, &["bundle", "verify", "--quiet", &f])
        .map_err(|e| {
            anyhow!(
                "the stash needs commits this repository does not have ({e}) – fetch or pull first"
            )
        })
        .and_then(|_| {
            git::run(
                dir,
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    &f,
                    &format!("+refs/devcmd/*:{r}-*"),
                ],
            )
        });
    let _ = fs::remove_file(&file);
    let refs = git::run(
        dir,
        &["for-each-ref", "--format=%(refname)", "refs/devcmd/"],
    )
    .unwrap_or_default();
    for l in refs.lines().filter(|l| l.starts_with(&r)) {
        let _ = git::run(dir, &["update-ref", "-d", l]);
    }
    res?;
    git::run(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")])
        .map_err(|_| anyhow!("the stash did not arrive"))?;
    Ok(())
}

fn store(dir: &Path, sha: &str, message: &str) -> Result<()> {
    git::run(dir, &["stash", "store", "-m", message, sha])?;
    Ok(())
}

/// The newest stash entry devcmd parked here: (sha, message without the prefix).
fn newest(dir: &Path) -> Option<(String, String)> {
    let list = git::run(dir, &["stash", "list", "--format=%H%x00%gs"]).ok()?;
    list.lines().find_map(|l| {
        let (sha, msg) = l.split_once('\0')?;
        // `git stash store -m` keeps the message as is; `git stash` adds "On <branch>: ".
        let m = msg.strip_prefix(PREFIX).map(str::to_string).or_else(|| {
            msg.split_once(": ")
                .and_then(|(_, r)| r.strip_prefix(PREFIX))
                .map(str::to_string)
        })?;
        Some((sha.to_string(), m))
    })
}

// ---------------------------------------------------------------- server side

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Req {
    project: ProjectRef,
    /// have: commits to check; put: unused; get: commits the requester has.
    commits: Vec<String>,
    sha: String,
    message: String,
    /// Base64 git bundle.
    bundle: String,
}

fn is_sha(s: &str) -> bool {
    (40..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `POST /api/stash/have|put|get` from paired device `peer_id`.
pub fn handle(path: &str, body: &str, peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    let cfg = Config::load().unwrap_or_default();
    let Some(peer) = cfg.peers.iter().find(|p| p.id == peer_id) else {
        return (403, "not paired\n".into());
    };
    let Ok(req) = serde_json::from_str::<Req>(body) else {
        return (400, "invalid request\n".into());
    };
    let Some(dir) = find_project(&cfg, &req.project) else {
        return (
            404,
            format!(
                "{} has no repository '{}' (looked for its git remote in the project folders)\n",
                cfg.device_name(),
                req.project.name
            ),
        );
    };
    let name = dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    match path {
        "/api/stash/have" => (
            200,
            serde_json::json!({ "have": existing(&dir, &req.commits) }).to_string(),
        ),
        "/api/stash/put" => {
            if !is_sha(&req.sha) {
                return (400, "invalid request\n".into());
            }
            let Ok(data) = B64.decode(&req.bundle) else {
                return (400, "invalid bundle\n".into());
            };
            let msg = format!(
                "{PREFIX}{} (from {})",
                req.message.lines().next().unwrap_or("").trim(),
                peer.name
            );
            match unbundle(&dir, &data, &req.sha).and_then(|_| store(&dir, &req.sha, &msg)) {
                Ok(()) => {
                    log(format!("stash for {name} from {}", peer.name));
                    crate::notify::send(
                        &format!("Changes parked by {}", peer.name),
                        &format!("{name}: git stash list – git stash apply to use them"),
                    );
                    // Applies cleanly only on the commit it was made on.
                    let head = git::run(&dir, &["rev-parse", "HEAD"]).unwrap_or_default();
                    let base = git::run(&dir, &["rev-parse", &format!("{}^1", req.sha)])
                        .unwrap_or_default();
                    (
                        200,
                        serde_json::json!({ "dir": dir, "sameBase": head.trim() == base.trim() })
                            .to_string(),
                    )
                }
                Err(e) => (409, format!("{e:#}\n")),
            }
        }
        "/api/stash/get" => {
            let Some((sha, message)) = newest(&dir) else {
                return (
                    404,
                    format!(
                        "no stash parked by devcmd in {name} on {}\n",
                        cfg.device_name()
                    ),
                );
            };
            let have = existing(&dir, &req.commits);
            match bundle(&dir, &sha, &have) {
                Ok(b) => {
                    log(format!("stash of {name} fetched by {}", peer.name));
                    (200, serde_json::json!({ "sha": sha, "message": message, "bundle": B64.encode(b) }).to_string())
                }
                Err(e) => (500, format!("{e:#}\n")),
            }
        }
        _ => (404, "not found\n".into()),
    }
}

// ---------------------------------------------------------------- client side

fn call(cfg: &Config, p: &Peer, path: &str, req: &Req, timeout: Duration) -> Result<String> {
    let body = serde_json::to_string(req)?;
    match server::http(
        "POST",
        &peers::endpoint(cfg, Some(p)),
        path,
        Some(&body),
        timeout,
    ) {
        Ok((200, text)) => Ok(text),
        Ok((404, text)) if text.starts_with("not found") => bail!(
            "{} runs an older devcmd without stash – update it (devcmd update --all)",
            p.name
        ),
        Ok((_, text)) => bail!("{}", text.trim()),
        Err(e) => Err(e.context(format!("{} is not reachable", p.name))),
    }
}

pub struct Opts {
    pub to: Option<String>,
    pub from: Option<String>,
    pub message: Option<String>,
    /// Remove the changes here after sending (they stay as a local stash entry).
    pub moved: bool,
}

pub fn run(o: Opts) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let dir = git::repo_root(&cwd).context("not inside a git repository")?;
    let mut cfg = Config::load()?;
    let spec =
        o.to.clone()
            .or(o.from.clone())
            .ok_or_else(|| anyhow!("--to <device> or --from <device>"))?;
    if cfg.peer(&spec).is_some_and(|p| p.addr.is_empty()) {
        peers::refresh(&mut cfg);
    }
    let p = cfg
        .peer(&spec)
        .cloned()
        .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?;
    let project = project_ref(&cfg, &dir);
    let timeout = Duration::from_secs(120);

    if o.to.is_some() {
        let message = o
            .message
            .clone()
            .unwrap_or_else(|| format!("from {}", cfg.device_name()));
        let Some(sha) = create(&dir, &format!("{PREFIX}{message}"))? else {
            println!("No local changes to park.");
            return Ok(());
        };
        let reply = call(
            &cfg,
            &p,
            "/api/stash/have",
            &Req {
                project: project.clone(),
                commits: candidates(&dir),
                ..Default::default()
            },
            Duration::from_secs(30),
        )?;
        let have: Vec<String> = serde_json::from_str::<serde_json::Value>(&reply)?["have"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let data = bundle(&dir, &sha, &have)?;
        let reply = call(
            &cfg,
            &p,
            "/api/stash/put",
            &Req {
                project,
                sha: sha.clone(),
                message: message.clone(),
                bundle: B64.encode(&data),
                ..Default::default()
            },
            timeout,
        )?;
        let v: serde_json::Value = serde_json::from_str(&reply).unwrap_or_default();
        let there = v["dir"].as_str().unwrap_or_default();
        println!(
            "\x1b[32m✓\x1b[0m Parked the changes on {} as a stash entry{}",
            p.name,
            if there.is_empty() {
                String::new()
            } else {
                format!(" in {there}")
            }
        );
        if v["sameBase"].as_bool() == Some(false) {
            println!(
                "  There, on its own branch at the commit they were made on: git stash branch <new-branch>"
            );
        } else {
            println!("  There: git stash list · git stash apply");
        }
        println!(
            "  \x1b[2mFetch them back later: devcmd stash --from {}\x1b[0m",
            crate::util::slug(&p.name)
        );
        if o.moved {
            // A local stash entry keeps them here too, out of the way.
            git::run(
                &dir,
                &[
                    "stash",
                    "store",
                    "-m",
                    &format!("{PREFIX}moved to {} – {message}", p.name),
                    &sha,
                ],
            )?;
            git::run(&dir, &["reset", "--hard", "--quiet"])?;
            git::run(&dir, &["clean", "-fdq"])?;
            println!("  Removed them here (kept as stash entry: git stash list).");
        } else {
            println!(
                "  \x1b[2mYour working tree here is unchanged (--move removes the changes here).\x1b[0m"
            );
        }
        return Ok(());
    }

    let reply = call(
        &cfg,
        &p,
        "/api/stash/get",
        &Req {
            project,
            commits: candidates(&dir),
            ..Default::default()
        },
        timeout,
    )?;
    #[derive(Deserialize)]
    struct Got {
        sha: String,
        message: String,
        bundle: String,
    }
    let got: Got = serde_json::from_str(&reply)?;
    if !is_sha(&got.sha) {
        bail!("invalid answer from {}", p.name);
    }
    let data = B64
        .decode(&got.bundle)
        .map_err(|_| anyhow!("invalid bundle from {}", p.name))?;
    unbundle(&dir, &data, &got.sha)?;
    let base = got
        .message
        .split(" (from ")
        .next()
        .unwrap_or(&got.message)
        .to_string();
    store(&dir, &got.sha, &format!("{PREFIX}{base} (from {})", p.name))?;
    println!(
        "\x1b[32m✓\x1b[0m Fetched the newest parked changes from {} into stash@{{0}}: {}",
        p.name, got.message
    );
    let head = git::run(&dir, &["rev-parse", "HEAD"]).unwrap_or_default();
    let base = git::run(&dir, &["rev-parse", &format!("{}^1", got.sha)]).unwrap_or_default();
    if head.trim() == base.trim() {
        println!("  git stash apply   (or: git stash show -p)");
    } else {
        println!(
            "  They were made on another commit: git stash branch <new-branch>   (or: git stash show -p)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(dir).unwrap();
        git::run(dir, &["init", "-q", "-b", "main"]).unwrap();
        for (k, v) in [
            ("user.name", "t"),
            ("user.email", "t@t"),
            ("commit.gpgsign", "false"),
        ] {
            git::run(dir, &["config", k, v]).unwrap();
        }
    }

    #[test]
    fn stash_round_trip_through_a_bundle() {
        let base = std::env::temp_dir().join(format!("devcmd-stash-test-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        repo(&a);
        fs::write(a.join("f.txt"), "one\n").unwrap();
        fs::write(a.join(".gitignore"), "secret\n").unwrap();
        git::run(&a, &["add", "."]).unwrap();
        git::run(&a, &["commit", "-qm", "init"]).unwrap();
        // b: a clone, so it has the base commit.
        let _ = fs::remove_dir_all(&b);
        git::run(
            &base,
            &["clone", "-q", a.to_str().unwrap(), b.to_str().unwrap()],
        )
        .unwrap();
        assert!(
            create(&a, "devcmd: nothing").unwrap().is_none(),
            "clean tree: nothing to stash"
        );

        fs::write(a.join("f.txt"), "two\n").unwrap();
        fs::write(a.join("staged.txt"), "s\n").unwrap();
        git::run(&a, &["add", "staged.txt"]).unwrap();
        fs::write(a.join("new.txt"), "new\n").unwrap();
        fs::write(a.join("secret"), "ignored\n").unwrap();
        let sha = create(&a, "devcmd: wip").unwrap().expect("changes");
        // The working tree here is untouched.
        assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "two\n");
        assert!(git::run(&a, &["stash", "list"]).unwrap().trim().is_empty());

        let have = existing(&b, &candidates(&a));
        assert!(!have.is_empty(), "b has the base commit");
        let data = bundle(&a, &sha, &have).unwrap();
        unbundle(&b, &data, &sha).unwrap();
        store(&b, &sha, "devcmd: wip (from a)").unwrap();
        assert_eq!(newest(&b).map(|(_, m)| m).as_deref(), Some("wip (from a)"));
        // b's working tree is untouched until it applies the stash.
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "one\n");
        git::run(&b, &["stash", "apply", "--index", "-q"]).unwrap();
        assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "two\n");
        assert_eq!(fs::read_to_string(b.join("new.txt")).unwrap(), "new\n");
        assert!(
            git::run(&b, &["diff", "--cached", "--name-only"])
                .unwrap()
                .contains("staged.txt")
        );
        assert!(!b.join("secret").exists(), "ignored files stay home");
        fs::remove_dir_all(&base).unwrap();
    }
}
