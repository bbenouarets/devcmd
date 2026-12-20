//! `devcmd skills`: the globally installed agent skills that are symlinks into
//! a git repository (`~/.claude/skills/opngw -> ~/Projects/opngw-skills/opngw`)
//! linked the same way on every paired device.
//!
//! Every device lists its linked skills at `GET /api/skills` (paired devices
//! only): the agent folder, the link name, the repository (folder name and
//! origin URL) and the path inside it. `devcmd skills sync` reads the lists of
//! the online devices and, for skills missing here, finds the same repository
//! below the project folders (by origin URL, else by folder name) and creates
//! the link; `--clone` clones repositories that are missing into the first
//! project folder. Nothing is ever overwritten or removed: a name that is
//! taken by something else is reported. With `devcmd skills auto on` the
//! service links new skills every 10 minutes (no clones).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::config::Config;
use crate::{git, peers};

/// Skill folders of agents below the home directory.
pub const AGENT_DIRS: [(&str, &str); 6] = [
    ("Claude Code", ".claude/skills"),
    ("Codex", ".codex/skills"),
    ("Agents", ".agents/skills"),
    ("OpenCode", ".config/opencode/skills"),
    ("Gemini", ".gemini/skills"),
    ("Cursor", ".cursor/skills"),
];

const INTERVAL: Duration = Duration::from_secs(600);

/// A linked skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skill {
    /// Agent folder below home (`.claude/skills`).
    pub dir: String,
    /// Link name (`opngw-api`).
    pub name: String,
    /// Folder name of the repository (`opngw-skills`).
    pub repo: String,
    /// Its origin URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Path inside the repository (`opngw-api`; "": the repository itself).
    pub path: String,
    /// Where the link points on its device.
    pub target: String,
}

impl Skill {
    pub fn agent(&self) -> &'static str {
        AGENT_DIRS
            .iter()
            .find(|a| a.1 == self.dir)
            .map_or("?", |a| a.0)
    }
}

/// A device's linked skills.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Manifest {
    pub device: String,
    pub skills: Vec<Skill>,
    /// Links that are not synced: `(dir/name, reason)`.
    #[serde(default)]
    pub skipped: Vec<(String, String)>,
}

/// The linked skills below `home`.
pub fn scan(home: &Path) -> Manifest {
    let mut m = Manifest::default();
    for (_, dir) in AGENT_DIRS {
        let Ok(rd) = std::fs::read_dir(home.join(dir)) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_symlink()) {
                continue;
            }
            let key = format!("{dir}/{name}");
            match describe(&e.path()) {
                Ok((repo, url, path, target)) => m.skills.push(Skill {
                    dir: dir.to_string(),
                    name,
                    repo,
                    url,
                    path,
                    target,
                }),
                Err(why) => m.skipped.push((key, why)),
            }
        }
    }
    m
}

/// Repository, origin, path inside and target of a link.
fn describe(link: &Path) -> Result<(String, Option<String>, String, String), String> {
    let target = std::fs::canonicalize(link).map_err(|_| "the link is broken".to_string())?;
    let dir = if target.is_dir() {
        target.clone()
    } else {
        target.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let root = git::run(&dir, &["rev-parse", "--show-toplevel"])
        .map_err(|_| "not inside a git repository".to_string())?;
    let root = std::fs::canonicalize(root.trim()).map_err(|e| e.to_string())?;
    let path = target
        .strip_prefix(&root)
        .map_err(|_| "outside its repository".to_string())?
        .to_string_lossy()
        .to_string();
    let repo = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let url = git::run(&root, &["remote", "get-url", "origin"])
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    Ok((repo, url, path, target.to_string_lossy().to_string()))
}

/// `git@github.com:a/b.git`, `https://github.com/a/b` → `github.com/a/b`.
pub fn norm_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let u = u.split_once("://").map_or(u, |(_, r)| r);
    let u = u.rsplit_once('@').map_or(u, |(_, r)| r);
    // scp form: host:path (not a port).
    let u = match u.split_once(':') {
        Some((h, p)) if !p.starts_with(|c: char| c.is_ascii_digit()) => format!("{h}/{p}"),
        Some((h, p)) => format!("{h}/{}", p.split_once('/').map_or("", |(_, r)| r)),
        None => u.to_string(),
    };
    u.to_lowercase()
}

/// Local repositories below the project folders: by normalized origin URL and by folder name.
pub struct Local {
    by_url: BTreeMap<String, PathBuf>,
    by_name: BTreeMap<String, PathBuf>,
    pub roots: Vec<PathBuf>,
}

impl Local {
    pub fn scan(cfg: &Config, home: &Path) -> Local {
        let roots = crate::tui::devtabs::clean_roots(cfg, home);
        let mut l = Local {
            by_url: BTreeMap::new(),
            by_name: BTreeMap::new(),
            roots: roots.clone(),
        };
        for p in crate::tui::repos::find(&roots) {
            if let Ok(u) = git::run(&p, &["remote", "get-url", "origin"]) {
                l.by_url.entry(norm_url(&u)).or_insert_with(|| p.clone());
            }
            if let Some(n) = p.file_name() {
                l.by_name
                    .entry(n.to_string_lossy().to_string())
                    .or_insert(p);
            }
        }
        l
    }

    /// The local copy of a skill's repository.
    pub fn find(&self, s: &Skill) -> Option<&PathBuf> {
        s.url
            .as_ref()
            .and_then(|u| self.by_url.get(&norm_url(u)))
            .or_else(|| self.by_name.get(&s.repo))
    }
}

/// A skill of another device, seen from here.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Linked here (to the same repository and path).
    Linked,
    /// The repository is here: the link can be made.
    Ready(PathBuf),
    /// The repository is missing (`--clone`).
    NoRepo,
    /// The repository is here but not the path inside it (pull it).
    NoPath(PathBuf),
    /// Something else has that name.
    Taken(String),
}

pub fn state(home: &Path, local: &Local, s: &Skill) -> State {
    let at = home.join(&s.dir).join(&s.name);
    let want = local.find(s).map(|r| {
        if s.path.is_empty() {
            r.clone()
        } else {
            r.join(&s.path)
        }
    });
    let exists = std::fs::symlink_metadata(&at).is_ok();
    // A broken link (its repository moved or is not on this device) is repaired.
    let broken = exists
        && std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink())
        && std::fs::canonicalize(&at).is_err();
    if exists && !broken {
        let here = std::fs::canonicalize(&at).ok();
        return match (&here, &want) {
            (Some(h), Some(w)) if std::fs::canonicalize(w).ok().as_ref() == Some(h) => {
                State::Linked
            }
            // Linked into the same repository and path under another folder name still counts.
            (Some(_), _)
                if describe(&at).is_ok_and(|(repo, url, path, _)| {
                    path == s.path
                        && (repo == s.repo
                            || (url.is_some()
                                && url.as_deref().map(norm_url) == s.url.as_deref().map(norm_url)))
                }) =>
            {
                State::Linked
            }
            (Some(h), _) => State::Taken(h.display().to_string()),
            (None, _) => State::Taken("unreadable".into()),
        };
    }
    match want {
        Some(w) if w.exists() => State::Ready(w),
        Some(w) => State::NoPath(w),
        None => State::NoRepo,
    }
}

// ---------------------------------------------------------------- devices

/// `GET /api/skills` for paired devices.
pub fn serve(req: Request, own_token: Option<&str>, password: Option<String>) -> Result<()> {
    if crate::build::requester(own_token, password.as_deref()).is_none() {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    }
    let home = dirs::home_dir().unwrap_or_default();
    let mut m = scan(&home);
    m.device = Config::load().map(|c| c.device_name()).unwrap_or_default();
    req.respond(Response::from_string(serde_json::to_string(&m)?))
        .map_err(Into::into)
}

/// The linked skills of the paired devices (all, or `from`); unreachable
/// devices are listed with their error.
/// Devices that could not be asked: `(name, error)`.
pub type Unreachable = Vec<(String, String)>;

pub fn remote(cfg: &mut Config, from: Option<&str>) -> Result<(Vec<Manifest>, Unreachable)> {
    let list: Vec<_> = match from {
        Some(spec) => vec![
            cfg.peer(spec)
                .cloned()
                .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?,
        ],
        None => cfg.peers.clone(),
    };
    if list.iter().any(|p| p.addr.is_empty()) {
        peers::refresh(cfg);
    }
    let cfg = &*cfg;
    let results: Vec<(String, Result<Manifest>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = list
            .iter()
            .map(|p| {
                let p = cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone());
                sc.spawn(move || {
                    let ep = peers::endpoint(cfg, Some(&p));
                    let r = crate::server::http(
                        "GET",
                        &ep,
                        "/api/skills",
                        None,
                        Duration::from_secs(6),
                    )
                    .map_err(|e| anyhow!("not reachable ({e})"))
                    .and_then(|(status, body)| match status {
                        200 => Ok(serde_json::from_str::<Manifest>(&body)?),
                        404 => {
                            bail!("runs an older devcmd without skill sync – devcmd update --all")
                        }
                        s => bail!("HTTP {s}: {}", body.trim()),
                    });
                    (
                        p.name.clone(),
                        r.map(|mut m| {
                            if m.device.is_empty() {
                                m.device = p.name.clone();
                            }
                            m
                        }),
                    )
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut ok = Vec::new();
    let mut failed = Vec::new();
    for (name, r) in results {
        match r {
            Ok(m) => ok.push(m),
            Err(e) => failed.push((name, format!("{e:#}"))),
        }
    }
    Ok((ok, failed))
}

/// The skills of other devices, one per agent folder and name (first device wins).
pub fn wanted(lists: &[Manifest]) -> Vec<(String, Skill)> {
    let mut seen = BTreeMap::new();
    for m in lists {
        for s in &m.skills {
            seen.entry((s.dir.clone(), s.name.clone()))
                .or_insert_with(|| (m.device.clone(), s.clone()));
        }
    }
    seen.into_values().collect()
}

// ---------------------------------------------------------------- sync

/// What a sync did.
#[derive(Debug, Default)]
pub struct Report {
    pub linked: Vec<String>,
    pub cloned: Vec<String>,
    pub present: usize,
    /// `(skill, why)`: not linked.
    pub open: Vec<(String, String)>,
    pub unreachable: Unreachable,
}

/// Links (and with `clone` clones) the skills of `lists` here.
pub fn apply(home: &Path, local: &mut Local, lists: &[Manifest], clone: bool, dry: bool) -> Report {
    let mut r = Report::default();
    for (device, s) in wanted(lists) {
        let key = format!("{}/{}", s.dir, s.name);
        let mut st = state(home, local, &s);
        if st == State::NoRepo && clone {
            match (&s.url, local.roots.first()) {
                (Some(url), Some(root)) => {
                    let dest = root.join(&s.repo);
                    if dest.exists() {
                        r.open.push((
                            key,
                            format!("{} exists but is another repository", dest.display()),
                        ));
                        continue;
                    }
                    if dry {
                        r.cloned.push(format!("{url} → {}", dest.display()));
                        st = State::Ready(dest.join(&s.path));
                    } else {
                        match git::run_verbose(
                            root,
                            &["clone", "--quiet", url, &dest.to_string_lossy()],
                        ) {
                            Ok(_) => {
                                r.cloned.push(format!("{url} → {}", dest.display()));
                                local.by_url.insert(norm_url(url), dest.clone());
                                local.by_name.insert(s.repo.clone(), dest);
                                st = state(home, local, &s);
                            }
                            Err(e) => {
                                r.open.push((
                                    key,
                                    format!(
                                        "clone of {url} failed: {}",
                                        e.to_string().lines().next().unwrap_or("")
                                    ),
                                ));
                                continue;
                            }
                        }
                    }
                }
                (None, _) => {
                    r.open.push((
                        key,
                        format!("{} on {device} has no origin to clone from", s.repo),
                    ));
                    continue;
                }
                (_, None) => {
                    r.open.push((key, "no project folder to clone into".into()));
                    continue;
                }
            }
        }
        match st {
            State::Linked => r.present += 1,
            State::Ready(target) => {
                let at = home.join(&s.dir).join(&s.name);
                if dry {
                    r.linked.push(format!("{key} → {}", target.display()));
                    continue;
                }
                // Only a broken link can be in the way here (state() checked).
                if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
                    let _ = std::fs::remove_file(&at);
                }
                let made =
                    std::fs::create_dir_all(home.join(&s.dir)).and_then(|_| symlink(&target, &at));
                match made {
                    Ok(()) => r.linked.push(format!("{key} → {}", target.display())),
                    Err(e) => r.open.push((key, e.to_string())),
                }
            }
            State::NoRepo => r.open.push((
                key,
                format!(
                    "repository {} is not here (from {device}) – devcmd skills sync --clone",
                    s.url.as_deref().unwrap_or(&s.repo)
                ),
            )),
            State::NoPath(p) => r.open.push((
                key,
                format!("{} is missing – pull the repository", p.display()),
            )),
            State::Taken(what) => r
                .open
                .push((key, format!("the name is taken here ({what})"))),
        }
    }
    r
}

#[cfg(unix)]
fn symlink(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _at: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("symlinks are not supported here"))
}

/// One sync round from the paired devices.
pub fn sync(cfg: &mut Config, from: Option<&str>, clone: bool, dry: bool) -> Result<Report> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?;
    let (lists, unreachable) = remote(cfg, from)?;
    let mut local = Local::scan(cfg, &home);
    let mut r = apply(&home, &mut local, &lists, clone, dry);
    r.unreachable = unreachable;
    Ok(r)
}

/// Service: links new skills of the paired devices (`skills auto on`).
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        loop {
            if let Ok(mut cfg) = Config::load()
                && cfg.skills.auto
                && !cfg.peers.is_empty()
                && let Ok(r) = sync(&mut cfg, None, false, false)
            {
                for l in &r.linked {
                    log(format!("skills: linked {l}"));
                }
            }
            std::thread::sleep(INTERVAL);
        }
    });
}

// ---------------------------------------------------------------- CLI

pub fn list(from: Option<String>) -> Result<()> {
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?;
    let mut cfg = Config::load()?;
    let own = scan(&home);
    println!("\x1b[1mLinked skills here\x1b[0m");
    if own.skills.is_empty() {
        println!(
            "  \x1b[2mnone – skills that are symlinks into a git repository below {}\x1b[0m",
            AGENT_DIRS.map(|a| format!("~/{}", a.1)).join(", ")
        );
    }
    for s in &own.skills {
        println!(
            "  {:<28} \x1b[2m{:<12}\x1b[0m {}{}",
            s.name,
            s.agent(),
            s.repo,
            if s.path.is_empty() {
                String::new()
            } else {
                format!("/{}", s.path)
            }
        );
    }
    for (k, why) in &own.skipped {
        println!("  \x1b[33m▲\x1b[0m {k}: {why} \x1b[2m(not synced)\x1b[0m");
    }
    if cfg.peers.is_empty() {
        println!("\nNo paired devices – pair one with `devcmd pair`.");
        return Ok(());
    }
    let (lists, failed) = remote(&mut cfg, from.as_deref())?;
    let local = Local::scan(&cfg, &home);
    for m in &lists {
        println!("\n\x1b[1mOn {}\x1b[0m", m.device);
        for s in &m.skills {
            let (glyph, text) = match state(&home, &local, s) {
                State::Linked => ("\x1b[32m✓\x1b[0m", "linked here".to_string()),
                State::Ready(p) => (
                    "\x1b[34m●\x1b[0m",
                    format!("can be linked → {}", p.display()),
                ),
                State::NoRepo => ("\x1b[33m○\x1b[0m", format!("{} missing (--clone)", s.repo)),
                State::NoPath(p) => (
                    "\x1b[33m▲\x1b[0m",
                    format!("{} missing – pull", p.display()),
                ),
                State::Taken(w) => ("\x1b[31m✗\x1b[0m", format!("name taken ({w})")),
            };
            println!(
                "  {glyph} {:<28} \x1b[2m{:<12}\x1b[0m {text}",
                s.name,
                s.agent()
            );
        }
    }
    for (d, e) in failed {
        println!("\n\x1b[2m{d}: {e}\x1b[0m");
    }
    println!(
        "\n\x1b[2mdevcmd skills sync links the missing ones (--clone also clones their repositories); auto: {}\x1b[0m",
        if cfg.skills.auto {
            "on"
        } else {
            "off (devcmd skills auto on)"
        }
    );
    Ok(())
}

pub fn run_sync(from: Option<String>, clone: bool, dry: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    if cfg.peers.is_empty() {
        bail!("no paired devices – pair one with `devcmd pair`");
    }
    let r = sync(&mut cfg, from.as_deref(), clone, dry)?;
    let verb = if dry { "would " } else { "" };
    for c in &r.cloned {
        println!("\x1b[32m↓\x1b[0m {verb}clone {c}");
    }
    for l in &r.linked {
        println!("\x1b[32m✓\x1b[0m {verb}link {l}");
    }
    for (k, why) in &r.open {
        println!("\x1b[33m▲\x1b[0m {k}: {why}");
    }
    for (d, e) in &r.unreachable {
        println!("\x1b[2m{d}: {e}\x1b[0m");
    }
    println!(
        "{} linked, {} already here, {} open",
        r.linked.len(),
        r.present,
        r.open.len()
    );
    Ok(())
}

pub fn set_auto(on: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.skills.auto = on;
    cfg.save()?;
    println!(
        "{}",
        if on {
            "Skills of paired devices are linked automatically (every 10 minutes, no clones)."
        } else {
            "Automatic skill sync is off."
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_init(dir: &Path, url: &str) {
        std::fs::create_dir_all(dir).unwrap();
        git::run(dir, &["init", "-q"]).unwrap();
        git::run(dir, &["remote", "add", "origin", url]).unwrap();
    }

    #[test]
    fn urls() {
        for u in [
            "git@github.com:Acme/Skills.git",
            "https://github.com/acme/skills",
            "ssh://git@github.com/acme/skills.git/",
            "https://user@github.com/acme/skills.git",
        ] {
            assert_eq!(norm_url(u), "github.com/acme/skills", "{u}");
        }
        assert_eq!(norm_url("ssh://git@host:2222/a/b.git"), "host/a/b");
    }

    /// Device A links skills into a repository; device B has the same
    /// repository elsewhere (another folder name): sync links them there,
    /// keeps what is taken, reports what is missing.
    #[test]
    fn scan_and_apply() {
        let base = std::env::temp_dir().join(format!("devcmd-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        let repo_a = a.join("Projects/team-skills");
        git_init(&repo_a, "git@github.com:acme/team-skills.git");
        std::fs::create_dir_all(repo_a.join("lint")).unwrap();
        std::fs::create_dir_all(repo_a.join("deploy")).unwrap();
        std::fs::create_dir_all(a.join(".claude/skills")).unwrap();
        symlink(&repo_a.join("lint"), &a.join(".claude/skills/lint")).unwrap();
        symlink(&repo_a.join("deploy"), &a.join(".claude/skills/deploy")).unwrap();
        // Not synced: a plain folder, a link outside git, a broken link.
        std::fs::create_dir_all(a.join(".claude/skills/plain")).unwrap();
        std::fs::create_dir_all(a.join("loose")).unwrap();
        symlink(&a.join("loose"), &a.join(".claude/skills/loose")).unwrap();
        symlink(&a.join("gone"), &a.join(".claude/skills/gone")).unwrap();
        // Another repository only A has.
        let other = a.join("Projects/solo");
        git_init(&other, "https://github.com/acme/solo");
        symlink(
            &other,
            &a.join(".codex/skills/solo")
                .parent()
                .map(|p| {
                    std::fs::create_dir_all(p).unwrap();
                    p.join("solo")
                })
                .unwrap(),
        )
        .unwrap();
        let mut m = scan(&a);
        m.device = "a".into();
        let names: Vec<&str> = m.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["deploy", "lint", "solo"]);
        assert_eq!(m.skills[1].path, "lint");
        assert_eq!(m.skills[1].repo, "team-skills");
        assert_eq!(m.skills[2].path, "");
        assert_eq!(m.skipped.len(), 2, "{:?}", m.skipped);

        // B: the same repository as "skills", the name `deploy` taken by a folder.
        let repo_b = b.join("code/skills");
        git_init(&repo_b, "https://github.com/acme/team-skills");
        std::fs::create_dir_all(repo_b.join("lint")).unwrap();
        std::fs::create_dir_all(b.join(".claude/skills/deploy")).unwrap();
        // `lint` is a broken link on B (its repository was elsewhere): repaired.
        symlink(&b.join("old/lint"), &b.join(".claude/skills/lint")).unwrap();
        let mut cfg = Config::default();
        cfg.clean.paths = vec![b.join("code")];
        let mut local = Local::scan(&cfg, &b);
        // A dry run changes nothing.
        let r = apply(&b, &mut local, std::slice::from_ref(&m), false, true);
        assert_eq!(r.linked.len(), 1);
        assert_eq!(
            std::fs::read_link(b.join(".claude/skills/lint")).unwrap(),
            b.join("old/lint")
        );
        let r = apply(&b, &mut local, std::slice::from_ref(&m), false, false);
        assert_eq!(r.linked.len(), 1, "{r:?}");
        assert_eq!(
            std::fs::canonicalize(b.join(".claude/skills/lint")).unwrap(),
            std::fs::canonicalize(repo_b.join("lint")).unwrap()
        );
        let open: Vec<&str> = r.open.iter().map(|o| o.0.as_str()).collect();
        assert_eq!(
            open,
            [".claude/skills/deploy", ".codex/skills/solo"],
            "{r:?}"
        );
        assert!(
            r.open[0].1.contains("taken") && r.open[1].1.contains("--clone"),
            "{r:?}"
        );
        // Again: everything that could be linked is there.
        let r = apply(&b, &mut local, std::slice::from_ref(&m), false, false);
        assert_eq!((r.linked.len(), r.present), (0, 1));
        // --clone clones the missing repository (from a local origin here) and links it.
        let src = base.join("origin-solo");
        git_init(&src, "x");
        git::run(
            &src,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        )
        .unwrap();
        let mut m2 = m.clone();
        m2.skills[2].url = Some(src.to_string_lossy().to_string());
        let r = apply(&b, &mut local, &[m2], true, false);
        assert_eq!(r.cloned.len(), 1, "{r:?}");
        assert_eq!(
            std::fs::canonicalize(b.join(".codex/skills/solo")).unwrap(),
            std::fs::canonicalize(b.join("code/solo")).unwrap()
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
