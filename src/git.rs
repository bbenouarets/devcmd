//! Thin, parse-friendly wrappers around the `git` command line.
//!
//! Shelling out keeps devcmd small and makes it honour the user's git config,
//! hooks, signing setup and credential helpers exactly like plain git does.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, anyhow, bail};

const SEP: char = '\x1f';

pub fn cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    c
}

/// Runs git and returns stdout; a non-zero exit becomes an error carrying stderr.
pub fn run(dir: &Path, args: &[&str]) -> Result<String> {
    let out = cmd(dir)
        .args(args)
        .output()
        .map_err(|e| anyhow!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = if err.trim().is_empty() {
            String::from_utf8_lossy(&out.stdout).into_owned()
        } else {
            err.into_owned()
        };
        Err(anyhow!("{}", msg.trim()))
    }
}

/// Like [`run`] but returns stdout and stderr combined (for user-facing output).
pub fn run_verbose(dir: &Path, args: &[&str]) -> Result<String> {
    let out = cmd(dir)
        .args(args)
        .output()
        .map_err(|e| anyhow!("cannot run git: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(anyhow!("{text}"))
    }
}

fn run_stdin(dir: &Path, args: &[&str], input: &str) -> Result<String> {
    let mut child = cmd(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(anyhow!("{text}"))
    }
}

/// Applies a patch to the index (`reverse` unstages it). Line counts in the
/// hunk headers are recomputed by git, so partial hunks need no exact counts.
pub fn apply_cached(dir: &Path, patch: &str, reverse: bool) -> Result<String> {
    let mut args = vec!["apply", "--cached", "--recount", "--whitespace=nowarn"];
    if reverse {
        args.push("--reverse");
    }
    args.push("-");
    run_stdin(dir, &args, patch)
}

/// Applies a patch to the working tree (`reverse`: takes it out).
pub fn apply_worktree(dir: &Path, patch: &str, reverse: bool) -> Result<String> {
    let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
    if reverse {
        args.push("--reverse");
    }
    args.push("-");
    run_stdin(dir, &args, patch)
}

pub fn repo_root(dir: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(
        run(dir, &["rev-parse", "--show-toplevel"])?.trim(),
    ))
}

pub fn has_head(dir: &Path) -> bool {
    run(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
}

// ---------------------------------------------------------------- status

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Conflicted,
    Staged,
    Unstaged,
    Untracked,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Conflicted => "Conflicts",
            Section::Staged => "Staged",
            Section::Unstaged => "Changes",
            Section::Untracked => "Untracked",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: String,
    pub orig_path: Option<String>,
    /// Status letter relevant for the section (M, A, D, R, C, U, ?).
    pub code: char,
    pub section: Section,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<FileChange>,
}

pub fn status(dir: &Path) -> Result<Status> {
    let out = run(
        dir,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    )?;
    let mut st = Status::default();
    let mut parts = out.split('\0').filter(|s| !s.is_empty());
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut conflicts = Vec::new();
    while let Some(entry) = parts.next() {
        if let Some(b) = entry.strip_prefix("## ") {
            parse_branch_line(b, &mut st);
            continue;
        }
        if entry.len() < 4 {
            continue;
        }
        let mut chars = entry.chars();
        let x = chars.next().unwrap();
        let y = chars.next().unwrap();
        let path = entry[3..].to_string();
        let orig = if matches!(x, 'R' | 'C') {
            parts.next().map(str::to_string)
        } else {
            None
        };
        let xy = format!("{x}{y}");
        if xy == "??" {
            untracked.push(FileChange {
                path,
                orig_path: None,
                code: '?',
                section: Section::Untracked,
            });
        } else if matches!(xy.as_str(), "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU") {
            conflicts.push(FileChange {
                path,
                orig_path: None,
                code: 'U',
                section: Section::Conflicted,
            });
        } else {
            if x != ' ' {
                staged.push(FileChange {
                    path: path.clone(),
                    orig_path: orig.clone(),
                    code: x,
                    section: Section::Staged,
                });
            }
            if y != ' ' {
                unstaged.push(FileChange {
                    path,
                    orig_path: None,
                    code: y,
                    section: Section::Unstaged,
                });
            }
        }
    }
    st.files.extend(conflicts);
    st.files.extend(staged);
    st.files.extend(unstaged);
    st.files.extend(untracked);
    Ok(st)
}

fn parse_branch_line(line: &str, st: &mut Status) {
    // "main...origin/main [ahead 1, behind 2]" | "No commits yet on main" | "HEAD (no branch)"
    let (head, track) = match line.split_once(" [") {
        Some((h, t)) => (h, t.trim_end_matches(']')),
        None => (line, ""),
    };
    let head = head.strip_prefix("No commits yet on ").unwrap_or(head);
    match head.split_once("...") {
        Some((b, u)) => {
            st.branch = b.to_string();
            st.upstream = Some(u.to_string());
        }
        None => st.branch = head.to_string(),
    }
    for part in track.split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            st.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            st.behind = n.parse().unwrap_or(0);
        }
    }
}

pub fn file_diff(dir: &Path, f: &FileChange) -> Result<String> {
    match f.section {
        Section::Staged => run(
            dir,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--cached",
                "--",
                &f.path,
            ],
        ),
        Section::Unstaged | Section::Conflicted => {
            run(dir, &["diff", "--no-color", "--no-ext-diff", "--", &f.path])
        }
        Section::Untracked => {
            let path = dir.join(&f.path);
            let meta = std::fs::metadata(&path)?;
            if meta.len() > 512 * 1024 {
                return Ok(format!(
                    "new file ({} KiB) – too large to preview",
                    meta.len() / 1024
                ));
            }
            let bytes = std::fs::read(&path)?;
            if bytes.contains(&0) {
                return Ok("new binary file".into());
            }
            let text = String::from_utf8_lossy(&bytes);
            let mut out = format!(
                "new file: {}\n@@ -0,0 +1,{} @@\n",
                f.path,
                text.lines().count()
            );
            for l in text.lines() {
                out.push('+');
                out.push_str(l);
                out.push('\n');
            }
            Ok(out)
        }
    }
}

pub fn stage(dir: &Path, paths: &[&str]) -> Result<()> {
    let mut args = vec!["add", "--all", "--"];
    args.extend_from_slice(paths);
    run(dir, &args).map(drop)
}

pub fn unstage(dir: &Path, paths: &[&str]) -> Result<()> {
    let mut args: Vec<&str> = if has_head(dir) {
        vec!["restore", "--staged", "--"]
    } else {
        vec!["rm", "--cached", "-r", "-q", "--"]
    };
    args.extend_from_slice(paths);
    run(dir, &args).map(drop)
}

pub fn stage_all(dir: &Path) -> Result<()> {
    run(dir, &["add", "--all"]).map(drop)
}

pub fn unstage_all(dir: &Path) -> Result<()> {
    if has_head(dir) {
        run(dir, &["reset", "-q"]).map(drop)
    } else {
        run(dir, &["rm", "--cached", "-r", "-q", "."]).map(drop)
    }
}

pub fn discard(dir: &Path, f: &FileChange) -> Result<()> {
    match f.section {
        Section::Untracked => run(dir, &["clean", "-f", "-q", "--", &f.path]).map(drop),
        Section::Staged => {
            unstage(dir, &[&f.path])?;
            if has_head(dir) && run(dir, &["cat-file", "-e", &format!("HEAD:{}", f.path)]).is_ok() {
                run(dir, &["restore", "--", &f.path]).map(drop)
            } else {
                run(dir, &["clean", "-f", "-q", "--", &f.path]).map(drop)
            }
        }
        _ => run(dir, &["restore", "--", &f.path]).map(drop),
    }
}

pub fn commit(dir: &Path, message: &str, amend: bool) -> Result<String> {
    let mut args = vec!["commit", "--cleanup=strip", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    run_stdin(dir, &args, message)
}

pub fn last_commit_message(dir: &Path) -> Option<String> {
    run(dir, &["log", "-1", "--format=%B"])
        .ok()
        .map(|s| s.trim_end().to_string())
}

pub fn config_bool(dir: &Path, key: &str) -> bool {
    run(dir, &["config", "--bool", key])
        .map(|s| s.trim() == "true")
        .unwrap_or(false)
}

// ---------------------------------------------------------------- log

#[derive(Debug, Clone)]
pub struct LogLine {
    pub graph: String,
    pub commit: Option<CommitSummary>,
}

#[derive(Debug, Clone)]
pub struct CommitSummary {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub refs: String,
    pub subject: String,
}

pub fn log(dir: &Path, all: bool, limit: usize) -> Result<Vec<LogLine>> {
    if !has_head(dir) {
        return Ok(Vec::new());
    }
    let n = format!("-n{limit}");
    let mut args = vec![
        "log",
        "--graph",
        "--no-color",
        "--date=relative",
        &n,
        "--format=\x1f%h\x1f%an\x1f%ar\x1f%D\x1f%s",
    ];
    if all {
        args.push("--all");
    }
    let out = run(dir, &args)?;
    Ok(out
        .lines()
        .map(|line| match line.split_once(SEP) {
            Some((graph, rest)) => {
                let f: Vec<&str> = rest.splitn(5, SEP).collect();
                LogLine {
                    graph: graph.to_string(),
                    commit: Some(CommitSummary {
                        hash: f.first().unwrap_or(&"").to_string(),
                        author: f.get(1).unwrap_or(&"").to_string(),
                        date: f.get(2).unwrap_or(&"").to_string(),
                        refs: f.get(3).unwrap_or(&"").to_string(),
                        subject: f.get(4).unwrap_or(&"").to_string(),
                    }),
                }
            }
            None => LogLine {
                graph: line.to_string(),
                commit: None,
            },
        })
        .collect())
}

// ---------------------------------------------------------------- branches

#[derive(Debug, Clone, Default)]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub track: String,
    pub date: String,
    pub subject: String,
    pub worktree: Option<String>,
}

pub fn branches(dir: &Path) -> Result<Vec<Branch>> {
    let fmt = "--format=%(HEAD)%1f%(refname)%1f%(refname:short)%1f%(upstream:short)%1f%(upstream:track)%1f%(committerdate:relative)%1f%(contents:subject)%1f%(worktreepath)";
    let out = run(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            fmt,
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let mut list: Vec<Branch> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(SEP).collect();
            if f.len() < 7 || f[1].ends_with("/HEAD") {
                return None;
            }
            Some(Branch {
                current: f[0] == "*",
                remote: f[1].starts_with("refs/remotes/"),
                name: f[2].to_string(),
                track: f[4].to_string(),
                date: f[5].to_string(),
                subject: f[6].to_string(),
                worktree: f.get(7).filter(|s| !s.is_empty()).map(|s| s.to_string()),
            })
        })
        .collect();
    list.sort_by_key(|b| (b.remote, !b.current));
    Ok(list)
}

pub fn switch(dir: &Path, branch: &Branch) -> Result<String> {
    if branch.remote {
        let local = branch
            .name
            .split_once('/')
            .map(|(_, b)| b)
            .unwrap_or(&branch.name);
        run_verbose(dir, &["switch", local])
    } else {
        run_verbose(dir, &["switch", &branch.name])
    }
}

// ---------------------------------------------------------------- worktrees

#[derive(Debug, Clone, Default)]
pub struct Worktree {
    pub path: String,
    pub head: String,
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
    pub main: bool,
}

pub fn worktrees(dir: &Path) -> Result<Vec<Worktree>> {
    let out = run(dir, &["worktree", "list", "--porcelain"])?;
    let mut list = Vec::new();
    let mut cur: Option<Worktree> = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(w) = cur.take() {
                list.push(w);
            }
            cur = Some(Worktree {
                path: p.to_string(),
                main: list.is_empty(),
                ..Default::default()
            });
        } else if let Some(w) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                w.head = h.chars().take(7).collect();
            } else if let Some(b) = line.strip_prefix("branch ") {
                w.branch = Some(b.trim_start_matches("refs/heads/").to_string());
            } else if line == "bare" {
                w.bare = true;
            } else if line == "detached" {
                w.detached = true;
            } else if line.starts_with("locked") {
                w.locked = true;
            } else if line.starts_with("prunable") {
                w.prunable = true;
            }
        }
    }
    list.extend(cur);
    Ok(list)
}

/// Default location for a new worktree: next to the main worktree.
pub fn default_worktree_path(dir: &Path, branch: &str) -> PathBuf {
    let main = worktrees(dir)
        .ok()
        .and_then(|w| w.into_iter().next())
        .map(|w| PathBuf::from(w.path));
    let main = main.unwrap_or_else(|| dir.to_path_buf());
    let name = main
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".into());
    main.parent()
        .unwrap_or(Path::new("."))
        .join(format!("{name}-{}", crate::util::slug(branch)))
}

pub fn add_worktree(dir: &Path, path: &str, branch: &str) -> Result<String> {
    let exists = run(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok();
    if exists {
        run_verbose(dir, &["worktree", "add", path, branch])
    } else {
        let remote = run(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                &format!("refs/remotes/*/{branch}"),
            ],
        )
        .ok()
        .and_then(|s| s.lines().next().map(str::to_string));
        match remote {
            Some(r) => run_verbose(dir, &["worktree", "add", "--track", "-b", branch, path, &r]),
            None => run_verbose(dir, &["worktree", "add", "-b", branch, path]),
        }
    }
}

// ---------------------------------------------------------------- stash

#[derive(Debug, Clone)]
pub struct Stash {
    pub reference: String,
    pub date: String,
    pub message: String,
}

pub fn stashes(dir: &Path) -> Result<Vec<Stash>> {
    let out = run(dir, &["stash", "list", "--format=%gd\x1f%cr\x1f%gs"])?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, SEP);
            Some(Stash {
                reference: f.next()?.into(),
                date: f.next()?.into(),
                message: f.next().unwrap_or("").into(),
            })
        })
        .collect())
}

// ---------------------------------------------------------------- remotes

pub fn remotes(dir: &Path) -> Vec<(String, String)> {
    run(dir, &["remote", "-v"])
        .unwrap_or_default()
        .lines()
        .filter(|l| l.ends_with("(fetch)"))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.to_string(), it.next()?.to_string()))
        })
        .collect()
}

pub fn push(dir: &Path) -> Result<String> {
    let st = status(dir)?;
    if st.upstream.is_some() {
        return run_verbose(dir, &["push"]);
    }
    let remotes = remotes(dir);
    let Some((remote, _)) = remotes
        .iter()
        .find(|(n, _)| n == "origin")
        .or(remotes.first())
    else {
        bail!("no remote configured – use the Server tab or `devcmd share` to add one");
    };
    run_verbose(dir, &["push", "-u", remote, "HEAD"])
}

// ---------------------------------------------------------------- devcmd remotes

/// Configures the devcmd credential helper for `url` in the repository at `dir`.
pub fn install_credential_helper(dir: &Path, url: &str) -> Result<()> {
    let Some(host_port) = crate::util::host_port(url) else {
        return Ok(());
    };
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().replace('\'', "'\\''");
    let key = format!("credential.http://{host_port}.helper");
    // An empty value first resets helpers inherited from the global config.
    let _ = run(dir, &["config", "--unset-all", &key]);
    run(dir, &["config", "--add", &key, ""])?;
    run(
        dir,
        &["config", "--add", &key, &format!("!'{exe}' credential")],
    )?;
    run(
        dir,
        &[
            "config",
            &format!("credential.http://{host_port}.username"),
            "devcmd",
        ],
    )?;
    Ok(())
}

/// Adds (or updates) `remote` pointing at a devcmd server and pushes everything.
pub fn share(dir: &Path, remote: &str, url: &str) -> Result<String> {
    let exists = remotes(dir).iter().any(|(n, _)| n == remote);
    if exists {
        run(dir, &["remote", "set-url", remote, url])?;
    } else {
        run(dir, &["remote", "add", remote, url])?;
    }
    crate::peers::link_repo(dir, url)?;
    let mut out = run_verbose(dir, &["push", "--all", "-u", remote])?;
    if let Ok(t) = run_verbose(dir, &["push", "--tags", remote]) {
        out.push('\n');
        out.push_str(&t);
    }
    Ok(out)
}

/// Clones `url`; `devcmd://` URLs are fetched from the peer's current address
/// and keep the stable URL as `origin`.
pub fn clone(url: &str, target: &Path) -> Result<String> {
    let cfg = crate::config::Config::load()?;
    let fetch_url = crate::peers::http_url(&cfg, url)?;
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().replace('\'', "'\\''");
    let helper = format!("credential.helper=!'{exe}' credential");
    let out = Command::new("git")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            &helper,
            "clone",
            &fetch_url,
        ])
        .arg(target)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    if !out.status.success() {
        bail!("{text}");
    }
    if fetch_url != url {
        run(target, &["remote", "set-url", "origin", url])?;
    }
    crate::peers::link_repo(target, url)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_line() {
        let mut st = Status::default();
        parse_branch_line("main...origin/main [ahead 2, behind 1]", &mut st);
        assert_eq!(
            (
                st.branch.as_str(),
                st.upstream.as_deref(),
                st.ahead,
                st.behind
            ),
            ("main", Some("origin/main"), 2, 1)
        );
        let mut st = Status::default();
        parse_branch_line("No commits yet on dev", &mut st);
        assert_eq!(st.branch, "dev");
    }
}
