//! Plugin manager in the spirit of lazy.nvim: specs come from init.lua
//! (`devcmd.plugins({ "user/repo", … })`), plugins are git checkouts in
//! `<data dir>/devcmd/plugins/<name>`, and `plugins-lock.json` next to
//! init.lua pins each one to a commit (name → branch and commit).
//!
//! The operations – install, update, sync, clean, restore, check – are plain
//! `git` commands that never prompt, so they run on background threads (the
//! TUI's Plugin Explorer) or in the terminal (`devcmd plugins …`). Nothing
//! here runs plugin code; loading plugins into Lua is src/tui/plugins.rs.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// The lockfile, next to init.lua.
pub const LOCKFILE: &str = "plugins-lock.json";

/// Plugins run this many git operations at once.
const PARALLEL: usize = 8;

/// Where plugins are installed: `<data dir>/devcmd/plugins`.
pub fn root() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("plugins")
}

/// A key that loads a lazy plugin (`keys = { "<leader>x", { "X", mode = "status" } }`).
#[derive(Debug, Clone, PartialEq)]
pub struct LazyKey {
    pub lhs: String,
    pub mode: String,
    pub desc: String,
}

/// What loads a lazy plugin; all empty: loaded at startup.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lazy {
    /// `"ToolEnter"` or `"ToolEnter log"` (event and pattern).
    pub events: Vec<String>,
    pub keys: Vec<LazyKey>,
    pub cmds: Vec<String>,
    /// `lazy = true`: only `require` (or a trigger) loads it.
    pub explicit: bool,
}

impl Lazy {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.keys.is_empty() && self.cmds.is_empty()
    }

    /// `event ToolEnter · keys <leader>x · cmd Foo`.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if !self.events.is_empty() {
            parts.push(format!("event {}", self.events.join(", ")));
        }
        if !self.keys.is_empty() {
            parts.push(format!(
                "keys {}",
                self.keys
                    .iter()
                    .map(|k| k.lhs.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !self.cmds.is_empty() {
            parts.push(format!("cmd {}", self.cmds.join(", ")));
        }
        parts.join(" · ")
    }
}

/// One plugin of the spec.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spec {
    /// Directory name and identity (`repo` of `user/repo`, or `name = …`).
    pub name: String,
    /// As written: `user/repo` or a URL (empty for a local `dev` plugin).
    pub src: String,
    /// The git URL (empty for a local `dev` plugin).
    pub url: String,
    /// A local directory used instead of a checkout (`dev = "~/code/x"`).
    pub dev: Option<PathBuf>,
    pub branch: Option<String>,
    /// A tag or a glob (`v1.*`): the newest matching tag.
    pub tag: Option<String>,
    pub commit: Option<String>,
    pub enabled: bool,
    /// Module for `require(main).setup(opts)` (default: derived from the name).
    pub main: Option<String>,
    pub lazy: Lazy,
    pub has_config: bool,
    pub has_opts: bool,
}

/// `user/repo` → GitHub; URLs (`https://`, `ssh://`, `file://`, `git@host:…`) as they are.
pub fn resolve_url(src: &str) -> Result<String> {
    let s = src.trim();
    if s.is_empty() || s.starts_with('-') || s.chars().any(char::is_whitespace) {
        bail!("invalid plugin source {src:?}");
    }
    if s.contains("://") || (s.starts_with("git@") && s.contains(':')) {
        return Ok(s.to_string());
    }
    let ok = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    match s.split_once('/') {
        Some((user, repo)) if ok(user) && ok(repo) => Ok(format!(
            "https://github.com/{user}/{}.git",
            repo.trim_end_matches(".git")
        )),
        _ => bail!("invalid plugin source {src:?}: use user/repo or a git URL"),
    }
}

/// The directory name of a URL or path: its last component without `.git`.
pub fn name_of(src: &str) -> String {
    let s = src.trim().trim_end_matches('/');
    let last = s.rsplit(['/', ':']).next().unwrap_or(s);
    last.trim_end_matches(".git").to_string()
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with('.')
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A ref name that cannot be taken for a git option.
fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && !r.starts_with('-')
        && !r.chars().any(|c| c.is_whitespace() || c.is_control())
        && !r.contains("..")
}

impl Spec {
    /// A spec from its source and optional `dev` directory and `name`.
    pub fn new(src: &str, dev: Option<&str>, name: Option<&str>) -> Result<Spec> {
        let dev = dev
            .filter(|d| !d.is_empty())
            .map(|d| PathBuf::from(crate::util::expand_tilde(d)));
        let url = if src.is_empty() {
            String::new()
        } else {
            resolve_url(src)?
        };
        if url.is_empty() && dev.is_none() {
            bail!("plugin spec without a source: \"user/repo\", a URL or dev = \"~/dir\"");
        }
        let name = match name {
            Some(n) => n.to_string(),
            None if !src.is_empty() => name_of(src),
            None => dev
                .as_ref()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        };
        if !valid_name(&name) {
            bail!("invalid plugin name {name:?} (letters, digits, - _ .)");
        }
        Ok(Spec {
            name,
            src: src.to_string(),
            url,
            dev,
            enabled: true,
            ..Default::default()
        })
    }

    /// Checks branch, tag and commit (they end up as git arguments).
    pub fn validate(&self) -> Result<()> {
        for (k, v) in [("branch", &self.branch), ("tag", &self.tag)] {
            if let Some(v) = v
                && !valid_ref(v)
            {
                bail!("{}: invalid {k} {v:?}", self.name);
            }
        }
        if let Some(c) = &self.commit
            && (c.len() < 4 || !c.chars().all(|c| c.is_ascii_hexdigit()))
        {
            bail!(
                "{}: commit must be a hexadecimal hash, not {c:?}",
                self.name
            );
        }
        Ok(())
    }

    /// Its directory: the `dev` directory or `<root>/<name>`.
    pub fn dir(&self, root: &Path) -> PathBuf {
        self.dev.clone().unwrap_or_else(|| root.join(&self.name))
    }

    pub fn installed(&self, root: &Path) -> bool {
        self.dir(root).is_dir()
    }

    pub fn is_lazy(&self) -> bool {
        self.lazy.explicit || !self.lazy.is_empty()
    }

    /// Managed by git here (not a local `dev` directory).
    pub fn managed(&self) -> bool {
        self.dev.is_none()
    }

    /// The module `opts` is passed to: `main`, else the name without
    /// `devcmd-`/`devcmd.` prefixes and `-devcmd`/`.devcmd`/`.lua` suffixes.
    pub fn module(&self) -> String {
        if let Some(m) = &self.main {
            return m.clone();
        }
        let mut n = self.name.as_str();
        for p in ["devcmd-", "devcmd."] {
            n = n.strip_prefix(p).unwrap_or(n);
        }
        for s in ["-devcmd", ".devcmd", ".lua"] {
            n = n.strip_suffix(s).unwrap_or(n);
        }
        n.to_string()
    }

    /// What the spec asks for: `tag v1.*`, `branch main`, `commit abc1234`, `default branch`.
    pub fn wants(&self) -> String {
        if let Some(c) = &self.commit {
            format!("commit {}", short(c))
        } else if let Some(t) = &self.tag {
            format!("tag {t}")
        } else if let Some(b) = &self.branch {
            format!("branch {b}")
        } else {
            "default branch".into()
        }
    }
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

// ---------------------------------------------------------------- lockfile

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockEntry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    pub commit: String,
}

pub type Lock = BTreeMap<String, LockEntry>;

/// The lockfile; missing or unreadable: empty.
pub fn read_lock(path: &Path) -> Lock {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn write_lock(path: &Path, lock: &Lock) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(lock)? + "\n")?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// ---------------------------------------------------------------- git

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            std::env::var("GIT_SSH_COMMAND").unwrap_or_else(|_| "ssh -o BatchMode=yes".into()),
        )
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("failed")
            .trim();
        bail!(
            "git {}: {}",
            args.first().copied().unwrap_or(""),
            line.trim_start_matches("fatal: ")
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The checked-out commit.
pub fn head(dir: &Path) -> Result<String> {
    git(dir, &["rev-parse", "HEAD"])
}

/// One-line description of a commit: `abc1234 subject (2 days ago)`.
pub fn describe(dir: &Path, rev: &str) -> Option<String> {
    git(dir, &["log", "-1", "--format=%h %s (%cr)", rev, "--"])
        .ok()
        .filter(|s| !s.is_empty())
}

/// The remote's default branch (`main`).
fn default_branch(dir: &Path) -> Option<String> {
    git(dir, &["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .ok()
        .map(|s| s.trim_start_matches("origin/").to_string())
        .filter(|s| s != "origin/HEAD" && !s.is_empty())
}

/// The commit the spec asks for (after a fetch) and its label.
fn target(dir: &Path, spec: &Spec) -> Result<(String, String)> {
    let (rev, label) = if let Some(c) = &spec.commit {
        (c.clone(), format!("commit {}", short(c)))
    } else if let Some(pat) = &spec.tag {
        let tags = git(dir, &["tag", "-l", "--sort=-v:refname", pat])?;
        let t = tags
            .lines()
            .next()
            .ok_or_else(|| anyhow!("no tag matches {pat:?}"))?
            .to_string();
        (format!("refs/tags/{t}"), format!("tag {t}"))
    } else if let Some(b) = &spec.branch {
        (format!("refs/remotes/origin/{b}"), format!("branch {b}"))
    } else {
        if default_branch(dir).is_none() {
            let _ = git(dir, &["remote", "set-head", "origin", "-a"]);
        }
        let b = default_branch(dir)
            .ok_or_else(|| anyhow!("cannot tell the remote's default branch – set branch = …"))?;
        (format!("refs/remotes/origin/{b}"), format!("branch {b}"))
    };
    let sha = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|_| anyhow!("{label} not found"))?;
    Ok((sha, label))
}

fn checkout(dir: &Path, sha: &str) -> Result<()> {
    git(dir, &["checkout", "-q", "--detach", sha]).map(|_| ())
}

fn fetch(dir: &Path) -> Result<()> {
    git(
        dir,
        &["fetch", "-q", "--tags", "--force", "--prune", "origin"],
    )
    .map(|_| ())
}

/// Commits in `from..to`, newest first (at most 50).
fn new_commits(dir: &Path, from: &str, to: &str) -> Vec<String> {
    git(
        dir,
        &[
            "log",
            "--format=%h %s (%cr)",
            "-n",
            "50",
            &format!("{from}..{to}"),
            "--",
        ],
    )
    .map(|s| s.lines().map(str::to_string).collect())
    .unwrap_or_default()
}

/// The branch to record in the lockfile.
fn lock_branch(dir: &Path, spec: &Spec) -> String {
    spec.branch
        .clone()
        .or_else(|| {
            if spec.commit.is_none() && spec.tag.is_none() {
                default_branch(dir)
            } else {
                None
            }
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- operations

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Install,
    Update,
    Sync,
    Clean,
    Restore,
    Check,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Install => "install",
            Op::Update => "update",
            Op::Sync => "sync",
            Op::Clean => "clean",
            Op::Restore => "restore",
            Op::Check => "check",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Unchanged,
    Installed,
    Updated,
    Restored,
    Removed,
    UpdateAvailable,
    Skipped,
    Failed,
}

/// What an operation did to one plugin.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub name: String,
    pub status: Status,
    pub msg: String,
    /// New commits (update, check), newest first.
    pub log: Vec<String>,
}

impl Outcome {
    fn new(name: &str, status: Status, msg: impl Into<String>) -> Outcome {
        Outcome {
            name: name.into(),
            status,
            msg: msg.into(),
            log: Vec::new(),
        }
    }

    /// Something changed on disk.
    pub fn changed(&self) -> bool {
        matches!(
            self.status,
            Status::Installed | Status::Updated | Status::Restored | Status::Removed
        )
    }
}

/// Live state of a running operation: plugin → current step.
pub type Progress = Arc<Mutex<BTreeMap<String, String>>>;

fn say(p: &Progress, name: &str, msg: &str) {
    if let Ok(mut m) = p.lock() {
        m.insert(name.to_string(), msg.to_string());
    }
}

fn install_one(
    spec: &Spec,
    root: &Path,
    lock: Option<&LockEntry>,
    p: &Progress,
) -> Result<Outcome> {
    let dir = spec.dir(root);
    if dir.is_dir() {
        return Ok(Outcome::new(&spec.name, Status::Unchanged, "installed"));
    }
    std::fs::create_dir_all(root)?;
    let tmp = root.join(format!(".{}.tmp-{}", spec.name, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    say(p, &spec.name, &format!("cloning {}", spec.url));
    let r = (|| -> Result<(String, String)> {
        let out = Command::new("git")
            .args(["clone", "-q", "--no-checkout", "--", &spec.url])
            .arg(&tmp)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .output()?;
        if !out.status.success() {
            bail!(
                "git clone: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("failed")
                    .trim_start_matches("fatal: ")
            );
        }
        // The lockfile wins on a fresh install unless the spec pins a commit (like lazy.nvim).
        let locked = lock
            .filter(|l| spec.commit.is_none() && l.branch == lock_branch(&tmp, spec))
            .and_then(|l| {
                git(
                    &tmp,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{}^{{commit}}", l.commit),
                    ],
                )
                .ok()
            });
        let (sha, label) = match locked {
            Some(sha) => (sha, "lockfile".to_string()),
            None => target(&tmp, spec)?,
        };
        say(p, &spec.name, &format!("checking out {label}"));
        checkout(&tmp, &sha)?;
        Ok((sha, label))
    })();
    match r {
        Ok((sha, label)) => {
            std::fs::rename(&tmp, &dir)?;
            Ok(Outcome::new(
                &spec.name,
                Status::Installed,
                format!("installed {} ({label})", short(&sha)),
            ))
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(e)
        }
    }
}

fn update_one(spec: &Spec, root: &Path, apply: bool, p: &Progress) -> Result<Outcome> {
    let dir = spec.dir(root);
    if !dir.is_dir() {
        return Ok(Outcome::new(&spec.name, Status::Skipped, "not installed"));
    }
    say(p, &spec.name, "fetching");
    fetch(&dir)?;
    let (sha, label) = target(&dir, spec)?;
    let from = head(&dir)?;
    if from == sha {
        return Ok(Outcome::new(
            &spec.name,
            Status::Unchanged,
            format!("up to date ({label})"),
        ));
    }
    let log = new_commits(&dir, &from, &sha);
    let n = if log.is_empty() {
        format!("moves to {}", short(&sha))
    } else {
        format!(
            "{} new commit{}",
            log.len(),
            if log.len() == 1 { "" } else { "s" }
        )
    };
    if !apply {
        return Ok(Outcome {
            log,
            ..Outcome::new(
                &spec.name,
                Status::UpdateAvailable,
                format!("{n} ({label})"),
            )
        });
    }
    say(p, &spec.name, &format!("checking out {label}"));
    checkout(&dir, &sha)?;
    Ok(Outcome {
        log,
        ..Outcome::new(
            &spec.name,
            Status::Updated,
            format!("{} → {} · {n} ({label})", short(&from), short(&sha)),
        )
    })
}

fn restore_one(
    spec: &Spec,
    root: &Path,
    lock: Option<&LockEntry>,
    p: &Progress,
) -> Result<Outcome> {
    let Some(l) = lock else {
        return Ok(Outcome::new(
            &spec.name,
            Status::Skipped,
            "not in the lockfile",
        ));
    };
    let dir = spec.dir(root);
    if !dir.is_dir() {
        return Ok(Outcome::new(&spec.name, Status::Skipped, "not installed"));
    }
    if !valid_ref(&l.commit) {
        bail!("invalid commit in the lockfile");
    }
    let has = |d: &Path| git(d, &["cat-file", "-e", &format!("{}^{{commit}}", l.commit)]).is_ok();
    if !has(&dir) {
        say(p, &spec.name, "fetching");
        fetch(&dir)?;
        if !has(&dir) {
            bail!(
                "commit {} of the lockfile is not in the repository",
                short(&l.commit)
            );
        }
    }
    let from = head(&dir)?;
    let sha = git(&dir, &["rev-parse", &format!("{}^{{commit}}", l.commit)])?;
    if from == sha {
        return Ok(Outcome::new(
            &spec.name,
            Status::Unchanged,
            format!("at {}", short(&sha)),
        ));
    }
    checkout(&dir, &sha)?;
    Ok(Outcome::new(
        &spec.name,
        Status::Restored,
        format!("{} → {}", short(&from), short(&sha)),
    ))
}

/// Directories in `root` that no spec names (`clean` removes them).
pub fn clean_candidates(root: &Path, specs: &[Spec]) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            !specs.iter().any(|s| s.managed() && s.name == n)
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    }
}

/// Runs `op` for the enabled plugins of `specs` (only `only`, if given):
/// up to eight at once, steps in `progress`; the lockfile is updated after
/// install, update and sync. Never runs plugin code.
pub fn run(
    op: Op,
    specs: &[Spec],
    only: Option<&str>,
    root: &Path,
    lock_path: &Path,
    progress: &Progress,
) -> Vec<Outcome> {
    let mut lock = read_lock(lock_path);
    let chosen: Vec<&Spec> = specs
        .iter()
        .filter(|s| s.enabled && s.managed() && only.is_none_or(|o| o == s.name))
        .collect();
    let mut out: Vec<Outcome> = Vec::new();
    if op != Op::Clean {
        for s in &chosen {
            say(progress, &s.name, "waiting");
        }
        let lock_ref = &lock;
        for chunk in chosen.chunks(PARALLEL) {
            let results: Vec<Outcome> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|s| {
                        scope.spawn(move || {
                            let l = lock_ref.get(&s.name);
                            let r = match op {
                                Op::Install => install_one(s, root, l, progress),
                                Op::Update => update_one(s, root, true, progress),
                                Op::Check => update_one(s, root, false, progress),
                                Op::Restore => restore_one(s, root, l, progress),
                                Op::Sync if s.installed(root) => {
                                    update_one(s, root, true, progress)
                                }
                                Op::Sync => install_one(s, root, l, progress),
                                Op::Clean => unreachable!(),
                            };
                            let o = r.unwrap_or_else(|e| {
                                Outcome::new(&s.name, Status::Failed, format!("{e:#}"))
                            });
                            say(progress, &s.name, &format!("{} {}", mark(o.status), o.msg));
                            o
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Outcome::new("?", Status::Failed, "panicked"))
                    })
                    .collect()
            });
            out.extend(results);
        }
    }
    if matches!(op, Op::Clean | Op::Sync) && only.is_none() {
        for path in clean_candidates(root, specs) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let o = match remove(&path) {
                Ok(()) => Outcome::new(
                    &name,
                    Status::Removed,
                    format!("removed {}", path.display()),
                ),
                Err(e) => Outcome::new(&name, Status::Failed, format!("{}: {e}", path.display())),
            };
            if !name.starts_with('.') {
                say(progress, &name, &format!("{} {}", mark(o.status), o.msg));
                out.push(o);
            }
        }
    }
    if matches!(op, Op::Install | Op::Update | Op::Sync) {
        let before = lock.clone();
        for s in specs.iter().filter(|s| s.managed() && s.installed(root)) {
            if let Ok(c) = head(&s.dir(root)) {
                let dir = s.dir(root);
                lock.insert(
                    s.name.clone(),
                    LockEntry {
                        branch: lock_branch(&dir, s),
                        commit: c,
                    },
                );
            }
        }
        lock.retain(|k, _| specs.iter().any(|s| s.managed() && s.name == *k));
        if lock != before
            && lock_path.parent().is_some_and(Path::is_dir)
            && let Err(e) = write_lock(lock_path, &lock)
        {
            out.push(Outcome::new(LOCKFILE, Status::Failed, format!("{e:#}")));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// A one-character mark for a status.
pub fn mark(s: Status) -> &'static str {
    match s {
        Status::Unchanged => "·",
        Status::Installed | Status::Updated | Status::Restored => "✓",
        Status::Removed => "✗",
        Status::UpdateAvailable => "↑",
        Status::Skipped => "-",
        Status::Failed => "!",
    }
}

/// Plugins of the spec that `install` would clone.
pub fn missing<'a>(specs: &'a [Spec], root: &Path) -> Vec<&'a Spec> {
    specs
        .iter()
        .filter(|s| s.enabled && s.managed() && !s.installed(root))
        .collect()
}

// ---------------------------------------------------------------- CLI

/// `devcmd plugins [list|install|update|sync|clean|restore|check]`.
pub fn cli(
    op: Option<Op>,
    only: Option<&str>,
    yes: bool,
    specs: &[Spec],
    warnings: &[String],
    config_dir: &Path,
) -> Result<()> {
    let root = root();
    let lock_path = config_dir.join(LOCKFILE);
    for w in warnings {
        eprintln!("\x1b[33mnote:\x1b[0m {w}");
    }
    if let Some(o) = only
        && !specs.iter().any(|s| s.name == o)
    {
        bail!("no plugin {o:?} in the spec");
    }
    let Some(op) = op else {
        if specs.is_empty() {
            println!(
                "No plugins – add devcmd.plugins({{ \"user/repo\" }}) to {} (docs/plugins.md).",
                config_dir.join("init.lua").display()
            );
            return Ok(());
        }
        let lock = read_lock(&lock_path);
        for s in specs {
            let dir = s.dir(&root);
            let (state, color) = if !s.enabled {
                ("disabled", "90")
            } else if s.dev.is_some() {
                ("dev", "35")
            } else if !dir.is_dir() {
                ("missing", "33")
            } else if s.is_lazy() {
                ("lazy", "36")
            } else {
                ("installed", "32")
            };
            let commit = head(&dir)
                .map(|c| short(&c).to_string())
                .unwrap_or_else(|_| "-".into());
            let locked = lock
                .get(&s.name)
                .map(|l| short(&l.commit).to_string())
                .unwrap_or_else(|| "-".into());
            let src = if s.managed() {
                s.url.clone()
            } else {
                dir.display().to_string()
            };
            println!(
                "\x1b[{color}m●\x1b[0m {:<24} \x1b[{color}m{state:<9}\x1b[0m {commit:<8} lock {locked:<8} {:<16} {src}",
                s.name,
                s.wants()
            );
        }
        println!(
            "\n{} plugins in {} · lockfile {}",
            specs.len(),
            root.display(),
            lock_path.display()
        );
        return Ok(());
    };
    if matches!(op, Op::Install | Op::Sync) {
        let new: Vec<&Spec> = missing(specs, &root)
            .into_iter()
            .filter(|s| only.is_none_or(|o| o == s.name))
            .collect();
        if !new.is_empty() {
            println!("Plugins run code with your permissions. To be installed:");
            for s in &new {
                println!("  {:<24} {}", s.name, s.url);
            }
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("not a terminal – pass --yes to install these");
                }
                eprint!("Install? [y/N] ");
                let _ = std::io::stderr().flush();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
                    bail!("cancelled");
                }
            }
        }
    }
    if matches!(op, Op::Clean | Op::Sync) && only.is_none() {
        let gone = clean_candidates(&root, specs);
        if !gone.is_empty() && !yes {
            println!("Not in the spec any more – will be removed:");
            for p in &gone {
                println!("  {}", p.display());
            }
            if std::io::stdin().is_terminal() {
                eprint!("Remove? [y/N] ");
                let _ = std::io::stderr().flush();
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
                    bail!("cancelled");
                }
            } else {
                bail!("not a terminal – pass --yes to remove these");
            }
        }
    }
    let progress: Progress = Default::default();
    let out = run(op, specs, only, &root, &lock_path, &progress);
    let mut failed = 0;
    for o in &out {
        let c = match o.status {
            Status::Failed => "31",
            Status::UpdateAvailable => "33",
            s if mark(s) == "✓" => "32",
            _ => "90",
        };
        println!(
            "\x1b[{c}m{}\x1b[0m {:<24} {}",
            mark(o.status),
            o.name,
            o.msg
        );
        for l in &o.log {
            println!("    {l}");
        }
        failed += (o.status == Status::Failed) as usize;
    }
    if out.is_empty() {
        println!("Nothing to do.");
    }
    if failed > 0 {
        bail!(
            "{failed} plugin{} failed",
            if failed == 1 { "" } else { "s" }
        );
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A bare repository at `<base>/remotes/<name>.git` with commits (`v1.0`
    /// on the first, `v1.1` on the second); returns its file:// URL.
    pub fn fake_remote(base: &Path, name: &str, files: &[(&str, &str)]) -> String {
        let work = base.join("work").join(name);
        let bare = base.join("remotes").join(format!("{name}.git"));
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&bare);
        std::fs::create_dir_all(&work).unwrap();
        let g = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&work)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        };
        g(&["init", "-q", "-b", "main"]);
        for (f, c) in files {
            let p = work.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        }
        g(&["add", "-A"]);
        g(&["commit", "-q", "-m", "first"]);
        g(&["tag", "v1.0"]);
        std::fs::write(work.join("CHANGELOG"), "1.1").unwrap();
        g(&["add", "-A"]);
        g(&["commit", "-q", "-m", "second"]);
        g(&["tag", "v1.1"]);
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        let o = Command::new("git")
            .args(["clone", "-q", "--bare"])
            .arg(&work)
            .arg(&bare)
            .output()
            .unwrap();
        assert!(o.status.success());
        format!("file://{}", bare.display())
    }

    /// Adds a commit to the fake remote.
    pub fn push_commit(base: &Path, name: &str, msg: &str) {
        let work = base.join("work").join(name);
        let g = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&work)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        };
        std::fs::write(work.join("CHANGELOG"), msg).unwrap();
        g(&["commit", "-q", "-am", msg]);
        let bare = base.join("remotes").join(format!("{name}.git"));
        g(&["push", "-q", bare.to_str().unwrap(), "main"]);
    }

    #[test]
    fn urls_names_modules() {
        assert_eq!(
            resolve_url("folke/lazy.nvim").unwrap(),
            "https://github.com/folke/lazy.nvim.git"
        );
        assert_eq!(
            resolve_url("https://example.com/a/b.git").unwrap(),
            "https://example.com/a/b.git"
        );
        assert_eq!(
            resolve_url("git@github.com:me/x.git").unwrap(),
            "git@github.com:me/x.git"
        );
        for bad in ["", "-u/x", "a/b/c", "nope", "a b/c", "../x"] {
            assert!(resolve_url(bad).is_err(), "{bad}");
        }
        assert_eq!(
            name_of("https://github.com/me/devcmd-todo.git"),
            "devcmd-todo"
        );
        assert_eq!(name_of("git@host:me/x.git"), "x");
        let s = Spec::new("me/devcmd-todo", None, None).unwrap();
        assert_eq!(
            (s.name.as_str(), s.module()),
            ("devcmd-todo", "todo".to_string())
        );
        assert_eq!(
            Spec::new("", Some("/tmp/my.devcmd"), None)
                .unwrap()
                .module(),
            "my"
        );
        assert!(Spec::new("", None, None).is_err());
        let mut s = Spec::new("me/x", None, None).unwrap();
        s.tag = Some("--upload-pack=evil".into());
        assert!(s.validate().is_err());
        s.tag = Some("v1.*".into());
        s.commit = Some("xyz".into());
        assert!(s.validate().is_err());
        s.commit = Some("abc123".into());
        assert!(s.validate().is_ok());
        assert_eq!(s.wants(), "commit abc123");
    }

    fn base(name: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("devcmd-plugins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        std::fs::create_dir_all(b.join("cfg")).unwrap();
        b
    }

    #[test]
    fn install_update_check_restore_clean() {
        let b = base("ops");
        let url = fake_remote(&b, "alpha", &[("lua/alpha.lua", "return {}")]);
        let url2 = fake_remote(&b, "beta", &[("plugin/b.lua", "")]);
        let root = b.join("plugins");
        let lock_path = b.join("cfg").join(LOCKFILE);
        let mut alpha = Spec::new(&url, None, None).unwrap();
        let mut beta = Spec::new(&url2, None, None).unwrap();
        beta.tag = Some("v1.*".into());
        let p = Progress::default();
        let specs = vec![alpha.clone(), beta.clone()];
        assert_eq!(missing(&specs, &root).len(), 2);
        let out = run(Op::Install, &specs, None, &root, &lock_path, &p);
        assert!(out.iter().all(|o| o.status == Status::Installed), "{out:?}");
        assert!(root.join("alpha/lua/alpha.lua").exists());
        assert_eq!(
            git(&root.join("beta"), &["describe", "--tags"]).unwrap(),
            "v1.1"
        );
        let lock = read_lock(&lock_path);
        assert_eq!(lock["alpha"].branch, "main");
        assert_eq!(lock["beta"].branch, "");
        assert!(p.lock().unwrap()["alpha"].starts_with("✓ installed"));

        // A new upstream commit: check sees it, update applies it with the log.
        let old = head(&root.join("alpha")).unwrap();
        push_commit(&b, "alpha", "third");
        let out = run(Op::Check, &specs, None, &root, &lock_path, &p);
        let a = out.iter().find(|o| o.name == "alpha").unwrap();
        assert_eq!(a.status, Status::UpdateAvailable, "{out:?}");
        assert!(a.log[0].contains("third"));
        assert_eq!(
            out.iter().find(|o| o.name == "beta").unwrap().status,
            Status::Unchanged
        );
        assert_eq!(
            head(&root.join("alpha")).unwrap(),
            old,
            "check changes nothing"
        );
        let out = run(Op::Update, &specs, Some("alpha"), &root, &lock_path, &p);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].status, Status::Updated);
        assert!(out[0].log[0].contains("third"));
        assert_ne!(read_lock(&lock_path)["alpha"].commit, old);

        // Restore goes back to the lockfile.
        let mut lock = read_lock(&lock_path);
        lock.get_mut("alpha").unwrap().commit = old.clone();
        write_lock(&lock_path, &lock).unwrap();
        let out = run(Op::Restore, &specs, None, &root, &lock_path, &p);
        assert_eq!(
            out.iter().find(|o| o.name == "alpha").unwrap().status,
            Status::Restored
        );
        assert_eq!(head(&root.join("alpha")).unwrap(), old);

        // A fresh install follows the lockfile; a pinned commit wins.
        std::fs::remove_dir_all(root.join("alpha")).unwrap();
        run(Op::Install, &specs, None, &root, &lock_path, &p);
        assert_eq!(head(&root.join("alpha")).unwrap(), old);
        alpha.commit = Some(git(&root.join("alpha"), &["rev-parse", "HEAD~1"]).unwrap());
        let out = run(
            Op::Update,
            &[alpha.clone(), beta.clone()],
            Some("alpha"),
            &root,
            &lock_path,
            &p,
        );
        assert_eq!(out[0].status, Status::Updated, "{out:?}");

        // Clean removes what the spec no longer names; sync with one spec.
        std::fs::create_dir_all(root.join("stray")).unwrap();
        assert_eq!(clean_candidates(&root, &specs), vec![root.join("stray")]);
        let out = run(Op::Clean, &specs, None, &root, &lock_path, &p);
        assert_eq!(out.len(), 1);
        assert!(!root.join("stray").exists());
        let out = run(
            Op::Sync,
            std::slice::from_ref(&alpha),
            None,
            &root,
            &lock_path,
            &p,
        );
        assert!(
            out.iter()
                .any(|o| o.name == "beta" && o.status == Status::Removed),
            "{out:?}"
        );
        assert!(!read_lock(&lock_path).contains_key("beta"));

        // Errors are per plugin.
        let bad = Spec::new(&format!("file://{}/nope.git", b.display()), None, None).unwrap();
        let out = run(Op::Install, &[bad], None, &root, &lock_path, &p);
        assert_eq!(out[0].status, Status::Failed);
        assert!(!root.join("nope").exists() && clean_candidates(&root, &[alpha]).is_empty());
        let _ = std::fs::remove_dir_all(&b);
    }
}
