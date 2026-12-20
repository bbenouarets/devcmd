//! `devcmd env`: a project's `.env` files (secrets git must not see) kept in
//! sync with the same project on paired devices – over the pinned TLS
//! connection only, never through git.
//!
//! The same project on the other device is found by its git remotes (a
//! devcmd-hosted repository is named by device id, so `devcmd://mac/app.git`
//! here and `http://127.0.0.1:9420/app.git` there are the same) or, without
//! remotes, by the folder name. Newest wins when both sides changed a file
//! since the last sync; the losing version stays next to it as
//! `<file>.conflict-<device>-<time>` (ignored by git). Deletions are not
//! synced – a secret is never removed on another device.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::config::{Config, EnvProject, Peer, ShareKind};
use crate::{git, peers, server, util};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// Larger files are not `.env` files.
const MAX_FILE: u64 = 1024 * 1024;
/// How often the service syncs the projects that have it on.
const INTERVAL: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------- which project

/// A project as the other device can find it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectRef {
    /// Folder name of the repository (slug).
    pub name: String,
    /// Its git remotes in a device independent form.
    pub ids: Vec<String>,
}

/// Remote URL in a form that is the same on every device: devcmd-hosted
/// repositories by device id (`dev:<id>/<repo>`), others without scheme, user
/// and `.git` (`github.com/me/app`).
pub fn portable_url(cfg: &Config, url: &str) -> Option<String> {
    let url = url.trim();
    let strip = |p: &str| p.trim_matches('/').trim_end_matches(".git").to_string();
    if let Some(rest) = url.strip_prefix(peers::SCHEME) {
        let (slug, path) = rest.split_once('/')?;
        let p = cfg
            .peers
            .iter()
            .find(|p| p.slug.eq_ignore_ascii_case(slug))?;
        return Some(format!("dev:{}/{}", p.id, strip(path)));
    }
    let own = cfg.self_url();
    if let Some(path) = url.strip_prefix(&format!("{own}/")) {
        if let Some((slug, path)) = path.strip_prefix("~peer/").and_then(|r| r.split_once('/')) {
            let p = cfg
                .peers
                .iter()
                .find(|p| p.slug.eq_ignore_ascii_case(slug))?;
            return Some(format!("dev:{}/{}", p.id, strip(path)));
        }
        return Some(format!(
            "dev:{}/{}",
            cfg.device.id.clone().unwrap_or_default(),
            strip(path)
        ));
    }
    Some(normalize_url(url))
}

/// `git@github.com:me/app.git`, `https://user@github.com/me/app` → `github.com/me/app`.
fn normalize_url(url: &str) -> String {
    let mut u = url.trim().to_string();
    if let Some(i) = u.find("://") {
        u = u[i + 3..].to_string();
    } else if let Some((host, path)) = u.split_once(':')
        && !host.contains('/')
    {
        // scp-like syntax
        u = format!("{host}/{path}");
    }
    if let Some((user, rest)) = u.split_once('@')
        && !user.contains('/')
    {
        u = rest.to_string();
    }
    let (host, path) = u.split_once('/').unwrap_or((&u, ""));
    // Drop a port: the same repository is reachable through several.
    let host = host.split(':').next().unwrap_or(host).to_lowercase();
    format!("{host}/{}", path.trim_matches('/').trim_end_matches(".git"))
}

/// The identity of the repository at `dir`.
pub fn project_ref(cfg: &Config, dir: &Path) -> ProjectRef {
    let name = util::slug(&dir.file_name().unwrap_or_default().to_string_lossy());
    let raw = git::run(dir, &["config", "--get-regexp", r"^remote\..*\.url$"]).unwrap_or_default();
    let mut ids: Vec<String> = raw
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .filter_map(|u| portable_url(cfg, u))
        .collect();
    ids.sort();
    ids.dedup();
    ProjectRef { name, ids }
}

fn matches(want: &ProjectRef, have: &ProjectRef) -> bool {
    if !want.ids.is_empty() && !have.ids.is_empty() {
        return want.ids.iter().any(|i| have.ids.contains(i));
    }
    !want.name.is_empty() && want.name == have.name
}

/// Folders searched for projects that are not registered: the cleanup folders
/// and the usual project folders below home (never Documents or Desktop –
/// macOS would ask for permission).
fn search_roots(cfg: &Config) -> Vec<PathBuf> {
    let mut v = cfg.clean.paths.clone();
    if let Some(home) = dirs::home_dir() {
        for d in [
            "Projects",
            "projects",
            "code",
            "Code",
            "src",
            "dev",
            "Developer",
            "workspace",
            "Workspace",
            "repos",
            "git",
            "GitHub",
            "github",
            "Sites",
            "work",
            "Work",
        ] {
            let p = home.join(d);
            if p.is_dir() && !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

fn git_dirs(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if root.join(".git").exists() {
        out.push(root.to_path_buf());
        return;
    }
    if depth == 0 {
        return;
    }
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(
                name.as_str(),
                "node_modules" | "target" | "vendor" | "build" | "dist"
            )
        {
            continue;
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            git_dirs(&e.path(), depth - 1, out);
        }
    }
}

/// The repository on this device that is `want`: registered projects first,
/// then a search of the usual project folders. Several equally good matches
/// by name only: none (ambiguous).
pub fn find_project(cfg: &Config, want: &ProjectRef) -> Option<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for p in &cfg.env.projects {
        if p.path.join(".git").exists() && matches(want, &project_ref(cfg, &p.path)) {
            return Some(p.path.clone());
        }
        seen.push(p.path.clone());
    }
    let mut candidates = Vec::new();
    for root in search_roots(cfg) {
        git_dirs(&root, 3, &mut candidates);
    }
    let mut by_name = Vec::new();
    for c in candidates.into_iter().filter(|c| !seen.contains(c)) {
        let r = project_ref(cfg, &c);
        if !want.ids.is_empty() && !r.ids.is_empty() {
            if want.ids.iter().any(|i| r.ids.contains(i)) {
                return Some(c);
            }
        } else if matches(want, &r) {
            by_name.push(c);
        }
    }
    (by_name.len() == 1).then(|| by_name.remove(0))
}

// ---------------------------------------------------------------- which files

/// `.env`, `.env.local`, `.envrc` … – not templates and not our conflict copies.
pub fn is_env_name(base: &str) -> bool {
    if base.contains(".conflict-") {
        return false;
    }
    if base == ".env" || base == ".envrc" {
        return true;
    }
    base.starts_with(".env.")
        && ![
            ".example",
            ".sample",
            ".template",
            ".dist",
            ".defaults",
            ".schema",
        ]
        .iter()
        .any(|s| base.ends_with(s))
}

fn walk_env(dir: &Path, rel: &str, depth: usize, out: &mut Vec<String>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_file() && is_env_name(&name) {
            out.push(r);
        } else if ft.is_dir()
            && depth > 0
            && !name.starts_with('.')
            && !matches!(
                name.as_str(),
                "node_modules" | "target" | "vendor" | "dist" | "build" | "venv" | "__pycache__"
            )
        {
            walk_env(&e.path(), &r, depth - 1, out);
        }
    }
}

/// The `.env` files of the repository at `dir` (relative paths) that git does
/// not track.
pub fn env_files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk_env(dir, "", 4, &mut found);
    if found.is_empty() {
        return found;
    }
    let mut args = vec!["ls-files", "-z", "--"];
    args.extend(found.iter().map(String::as_str));
    let tracked: Vec<String> = git::run(dir, &args)
        .unwrap_or_default()
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    found.retain(|f| !tracked.contains(f));
    found.sort();
    found
}

/// A path another device may write: relative, inside the project, an env file name.
fn valid_rel(rel: &str) -> bool {
    let p = Path::new(rel);
    let base = p
        .file_name()
        .map(|b| b.to_string_lossy().to_string())
        .unwrap_or_default();
    !rel.is_empty()
        && is_env_name(&base)
        && p.components().all(|c| matches!(c, Component::Normal(n) if !n.to_string_lossy().starts_with(".git") && n != "node_modules"))
        && p.components().count() <= 6
}

fn sha(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn mtime(p: &Path) -> u64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvFile {
    pub path: String,
    pub mtime: u64,
    pub hash: String,
    /// Base64; empty in listings.
    pub data: String,
    /// The version the sender last synced with this device (receiver: keep a
    /// conflict copy when its own version is a different one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

fn read_files(dir: &Path) -> Vec<EnvFile> {
    env_files(dir)
        .into_iter()
        .filter_map(|rel| {
            let p = dir.join(&rel);
            if fs::metadata(&p).ok()?.len() > MAX_FILE {
                return None;
            }
            let data = fs::read(&p).ok()?;
            Some(EnvFile {
                hash: sha(&data),
                mtime: mtime(&p),
                data: B64.encode(&data),
                path: rel,
                base: None,
            })
        })
        .collect()
}

/// `.env.local` → `.env.local.conflict-mac-20261218-0915`
/// `.env.local` → `.env.local.conflict-mac-20261218-091500` (the device whose
/// version it is).
pub fn conflict_name(rel: &str, device: &str, ts: u64) -> String {
    let (d, t) = util::local_datetime(ts);
    format!(
        "{rel}.conflict-{}-{}-{}{:02}",
        util::slug(device).to_lowercase(),
        d.replace('-', ""),
        t.replace(':', ""),
        ts % 60
    )
}

/// A conflict copy name that is not taken yet.
fn free_conflict_name(dir: &Path, rel: &str, device: &str) -> String {
    let base = conflict_name(rel, device, now());
    let mut name = base.clone();
    let mut n = 2;
    while dir.join(&name).exists() {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

/// Git must never pick up conflict copies (they hold secrets).
fn exclude_conflicts(dir: &Path) {
    let Ok(p) = git::run(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    ) else {
        return;
    };
    let p = PathBuf::from(p.trim());
    let text = fs::read_to_string(&p).unwrap_or_default();
    if text.lines().any(|l| l.trim() == ".env*.conflict-*") {
        return;
    }
    let _ = fs::create_dir_all(p.parent().unwrap_or(Path::new(".")));
    let mut t = text;
    if !t.is_empty() && !t.ends_with('\n') {
        t.push('\n');
    }
    t.push_str("# devcmd env: conflict copies\n.env*.conflict-*\n");
    let _ = fs::write(&p, t);
}

fn write_private(p: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = p.with_file_name(format!(
        ".{}.devcmd-tmp",
        p.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, p)?;
    Ok(())
}

/// Writes `f` into the project at `dir`; a different current version that is
/// not `f.base` is kept as a conflict copy named after this device (`own`).
/// Returns the conflict copy, if one was made.
fn apply(dir: &Path, f: &EnvFile, own: &str) -> Result<Option<String>> {
    if !valid_rel(&f.path) {
        bail!("refusing to write {:?}", f.path);
    }
    let data = B64
        .decode(&f.data)
        .map_err(|_| anyhow!("invalid data for {}", f.path))?;
    if sha(&data) != f.hash {
        bail!("{} arrived damaged", f.path);
    }
    let p = dir.join(&f.path);
    // Never overwrite a file git tracks.
    if git::run(dir, &["ls-files", "--error-unmatch", "--", &f.path]).is_ok() {
        bail!("{} is tracked by git there", f.path);
    }
    let mut copy = None;
    if let Ok(cur) = fs::read(&p) {
        let h = sha(&cur);
        if h == f.hash {
            return Ok(None);
        }
        if f.base.as_deref() != Some(h.as_str()) {
            let name = free_conflict_name(dir, &f.path, own);
            exclude_conflicts(dir);
            write_private(&dir.join(&name), &cur)?;
            copy = Some(name);
        }
    }
    write_private(&p, &data)?;
    Ok(copy)
}

// ---------------------------------------------------------------- sync state

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// "<project>|<peer id>|<file>" → hash both sides had after the last sync.
    base: BTreeMap<String, String>,
    /// "<project>|<peer id>" → last successful sync (unix seconds).
    ok: BTreeMap<String, u64>,
    /// "<project>|<peer id>" → last error.
    error: BTreeMap<String, String>,
}

fn state_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("env-sync.json")
}

fn load_state() -> State {
    fs::read(state_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(s: &State) {
    let p = state_path();
    let _ = fs::create_dir_all(p.parent().unwrap());
    let _ = fs::write(&p, serde_json::to_vec_pretty(s).unwrap_or_default());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    }
}

fn key(dir: &Path, peer: &str) -> String {
    format!("{}|{peer}", dir.display())
}

// ---------------------------------------------------------------- server side

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Request {
    project: ProjectRef,
    files: Vec<EnvFile>,
    /// Files that are the same on both sides now: (path, hash).
    synced: Vec<(String, String)>,
}

/// `POST /api/env/files` and `/api/env/put` from paired device `peer_id`.
pub fn handle(path: &str, body: &str, peer_id: &str, log: &dyn Fn(String)) -> (u16, String) {
    let cfg = Config::load().unwrap_or_default();
    if !cfg.allows(ShareKind::Env, peer_id) {
        return (
            403,
            format!(
                "{} does not share .env files – run `devcmd allow env` there\n",
                cfg.device_name()
            ),
        );
    }
    let Ok(req) = serde_json::from_str::<Request>(body) else {
        return (400, "invalid request\n".into());
    };
    let Some(dir) = find_project(&cfg, &req.project) else {
        return (
            404,
            format!(
                "{} has no project '{}' (looked for its git remote in the project folders) – run `devcmd env sync on` in it there\n",
                cfg.device_name(),
                req.project.name
            ),
        );
    };
    let who = cfg
        .peers
        .iter()
        .find(|p| p.id == peer_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| peer_id.to_string());
    match path {
        "/api/env/files" => (
            200,
            serde_json::json!({ "files": read_files(&dir) }).to_string(),
        ),
        "/api/env/put" => {
            let mut st = load_state();
            let k = key(&dir, peer_id);
            let mut written = Vec::new();
            let mut copies = Vec::new();
            for f in &req.files {
                match apply(&dir, f, &cfg.device_name()) {
                    Ok(c) => {
                        st.base.insert(format!("{k}|{}", f.path), f.hash.clone());
                        written.push(f.path.clone());
                        copies.extend(c);
                    }
                    Err(e) => return (400, format!("{e}\n")),
                }
            }
            for (p, h) in &req.synced {
                if valid_rel(p) {
                    st.base.insert(format!("{k}|{p}"), h.clone());
                }
            }
            st.ok.insert(k, now());
            save_state(&st);
            if !written.is_empty() {
                let name = dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                log(format!("env: {} of {name} from {who}", written.join(", ")));
            }
            if !copies.is_empty() {
                crate::notify::send(
                    &format!(".env conflict from {who}"),
                    &format!("Your version was kept as {}", copies.join(", ")),
                );
            }
            (
                200,
                serde_json::json!({ "written": written, "conflicts": copies }).to_string(),
            )
        }
        _ => (404, "not found\n".into()),
    }
}

// ---------------------------------------------------------------- client side

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// Both ways, newest wins.
    Sync,
    /// Ours replace theirs (theirs kept as conflict copies).
    Push,
    /// Theirs replace ours (ours kept as conflict copies).
    Pull,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub sent: Vec<String>,
    pub received: Vec<String>,
    pub conflicts: Vec<String>,
}

fn call(cfg: &Config, p: &Peer, path: &str, body: &Request, timeout: Duration) -> Result<String> {
    let body = serde_json::to_string(body)?;
    match server::http(
        "POST",
        &peers::endpoint(cfg, Some(p)),
        path,
        Some(&body),
        timeout,
    ) {
        Ok((200, text)) => Ok(text),
        Ok((404, text)) if text.starts_with("not found") => bail!(
            "{} runs an older devcmd without env sync – update it (devcmd update --all)",
            p.name
        ),
        Ok((_, text)) => bail!("{}", text.trim()),
        Err(e) => Err(e.context(format!("{} is not reachable", p.name))),
    }
}

/// Decides per file what goes where. `base`: hash both had after the last sync.
fn plan(
    mode: Mode,
    local: &HashMap<String, EnvFile>,
    remote: &HashMap<String, EnvFile>,
    base: &dyn Fn(&str) -> Option<String>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut send, mut take, mut same) = (Vec::new(), Vec::new(), Vec::new());
    let mut paths: Vec<&String> = local.keys().chain(remote.keys()).collect();
    paths.sort();
    paths.dedup();
    for p in paths {
        match (local.get(p), remote.get(p)) {
            (Some(l), Some(r)) if l.hash == r.hash => same.push(p.clone()),
            (Some(_), None) if mode != Mode::Pull => send.push(p.clone()),
            (None, Some(_)) if mode != Mode::Push => take.push(p.clone()),
            (Some(l), Some(r)) => match mode {
                Mode::Push => send.push(p.clone()),
                Mode::Pull => take.push(p.clone()),
                Mode::Sync => {
                    let b = base(p);
                    if b.as_deref() == Some(r.hash.as_str()) {
                        send.push(p.clone());
                    } else if b.as_deref() == Some(l.hash.as_str()) || r.mtime > l.mtime {
                        take.push(p.clone());
                    } else {
                        send.push(p.clone());
                    }
                }
            },
            _ => {}
        }
    }
    (send, take, same)
}

/// Syncs the `.env` files of the project at `dir` with `p`.
pub fn sync_with(cfg: &Config, dir: &Path, p: &Peer, mode: Mode) -> Result<Outcome> {
    let project = project_ref(cfg, dir);
    let timeout = Duration::from_secs(20);
    let listing = call(
        cfg,
        p,
        "/api/env/files",
        &Request {
            project: project.clone(),
            ..Default::default()
        },
        timeout,
    )?;
    #[derive(Deserialize)]
    struct Listing {
        files: Vec<EnvFile>,
    }
    let remote: HashMap<String, EnvFile> = serde_json::from_str::<Listing>(&listing)?
        .files
        .into_iter()
        .filter(|f| valid_rel(&f.path))
        .map(|f| (f.path.clone(), f))
        .collect();
    let local: HashMap<String, EnvFile> = read_files(dir)
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    let mut st = load_state();
    let k = key(dir, &p.id);
    let base_of = |path: &str| st.base.get(&format!("{k}|{path}")).cloned();
    let (send, take, same) = plan(mode, &local, &remote, &base_of);

    let mut out = Outcome::default();
    // Theirs first: a failure leaves their side untouched.
    for path in &take {
        let mut f = remote[path].clone();
        // Pull: ours is replaced on purpose – keep a copy of it.
        f.base = if mode == Mode::Pull {
            None
        } else {
            base_of(path)
        };
        if let Some(c) = apply(dir, &f, &cfg.device_name())? {
            out.conflicts.push(format!("your version is kept as {c}"));
        }
        out.received.push(path.clone());
    }
    let files: Vec<EnvFile> = send
        .iter()
        .map(|path| {
            let mut f = local[path].clone();
            f.base = match mode {
                // Push: their version is replaced on purpose – keep a copy of it there.
                Mode::Push => None,
                _ => base_of(path),
            };
            f
        })
        .collect();
    let mut synced: Vec<(String, String)> = same
        .iter()
        .map(|p| (p.clone(), local[p].hash.clone()))
        .collect();
    synced.extend(take.iter().map(|p| (p.clone(), remote[p].hash.clone())));
    let reply = call(
        cfg,
        p,
        "/api/env/put",
        &Request {
            project,
            files: files.clone(),
            synced: synced.clone(),
        },
        timeout,
    )?;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&reply) {
        out.conflicts.extend(
            v["conflicts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c.as_str())
                .map(|c| format!("{}'s version is kept there as {c}", p.name)),
        );
    }
    out.sent = send;
    for f in &files {
        synced.push((f.path.clone(), f.hash.clone()));
    }
    for (path, h) in synced {
        st.base.insert(format!("{k}|{path}"), h);
    }
    st.ok.insert(k.clone(), now());
    st.error.remove(&k);
    save_state(&st);
    Ok(out)
}

fn targets(cfg: &Config, devices: &[String]) -> Vec<Peer> {
    cfg.peers
        .iter()
        .filter(|p| !p.fp.is_empty() && (devices.is_empty() || devices.contains(&p.id)))
        .cloned()
        .collect()
}

/// Background sync of all projects that have it on.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        loop {
            if let Ok(cfg) = Config::load() {
                for proj in &cfg.env.projects {
                    if !proj.path.join(".git").exists() {
                        continue;
                    }
                    for p in targets(&cfg, &proj.devices) {
                        let k = key(&proj.path, &p.id);
                        match sync_with(&cfg, &proj.path, &p, Mode::Sync) {
                            Ok(o) => {
                                let name = proj
                                    .path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .to_string();
                                if !o.sent.is_empty() || !o.received.is_empty() {
                                    log(format!(
                                        "env {name} ↔ {}: sent {}, received {}",
                                        p.name,
                                        o.sent.len(),
                                        o.received.len()
                                    ));
                                }
                                if !o.conflicts.is_empty() {
                                    crate::notify::send(
                                        &format!(".env conflict in {name}"),
                                        &o.conflicts.join(", "),
                                    );
                                }
                            }
                            Err(e) => {
                                let msg = format!("{e:#}").lines().next().unwrap_or("").to_string();
                                let mut st = load_state();
                                if st.error.get(&k) != Some(&msg) {
                                    log(format!("env {} ↔ {}: {msg}", proj.path.display(), p.name));
                                    st.error.insert(k, msg);
                                    save_state(&st);
                                }
                            }
                        }
                    }
                }
            }
            std::thread::sleep(INTERVAL);
        }
    });
}

// ---------------------------------------------------------------- CLI

pub enum Action {
    Sync { on: bool, with: Vec<String> },
    Push { to: String },
    Pull { from: String },
    Status,
}

fn here() -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    git::repo_root(&cwd).context("not inside a git repository")
}

fn print_outcome(p: &Peer, o: &Outcome) {
    let mut parts = Vec::new();
    if !o.sent.is_empty() {
        parts.push(format!("sent {}", o.sent.join(", ")));
    }
    if !o.received.is_empty() {
        parts.push(format!("received {}", o.received.join(", ")));
    }
    if parts.is_empty() {
        parts.push("up to date".into());
    }
    println!("\x1b[32m✓\x1b[0m {}: {}", p.name, parts.join(" · "));
    for c in &o.conflicts {
        println!("  \x1b[33m!\x1b[0m conflict – {c}");
    }
}

pub fn run(a: Action) -> Result<()> {
    let mut cfg = Config::load()?;
    match a {
        Action::Sync { on, with } => {
            let dir = here()?;
            let mut ids = Vec::new();
            for w in &with {
                ids.push(
                    cfg.peer(w)
                        .map(|p| p.id.clone())
                        .ok_or_else(|| anyhow!("'{w}' is not paired – see `devcmd devices`"))?,
                );
            }
            if !on {
                let before = cfg.env.projects.clone();
                if ids.is_empty() {
                    cfg.env.projects.retain(|p| p.path != dir);
                } else if let Some(p) = cfg.env.projects.iter_mut().find(|p| p.path == dir) {
                    if p.devices.is_empty() {
                        p.devices = cfg.peers.iter().map(|x| x.id.clone()).collect();
                    }
                    p.devices.retain(|d| !ids.contains(d));
                    if p.devices.is_empty() {
                        cfg.env.projects.retain(|p| p.path != dir);
                    }
                }
                if cfg.env.projects == before {
                    println!("The .env files of this project are not synced.");
                } else {
                    cfg.save()?;
                    println!(
                        "Stopped syncing the .env files of {}{}.",
                        dir.display(),
                        if ids.is_empty() {
                            String::new()
                        } else {
                            format!(" with {}", with.join(", "))
                        }
                    );
                }
                return Ok(());
            }
            if cfg.peers.is_empty() {
                bail!("no paired devices yet – devcmd pair");
            }
            match cfg.env.projects.iter_mut().find(|p| p.path == dir) {
                Some(p) if ids.is_empty() => p.devices.clear(),
                Some(p) => {
                    if !p.devices.is_empty() {
                        for id in ids {
                            if !p.devices.contains(&id) {
                                p.devices.push(id);
                            }
                        }
                    }
                }
                None => cfg.env.projects.push(EnvProject {
                    path: dir.clone(),
                    devices: ids,
                }),
            }
            cfg.save()?;
            let files = env_files(&dir);
            println!(
                "Syncing {} of {} with {}",
                if files.is_empty() {
                    "the .env files".to_string()
                } else {
                    files.join(", ")
                },
                dir.display(),
                {
                    let p = cfg
                        .env
                        .projects
                        .iter()
                        .find(|p| p.path == dir)
                        .cloned()
                        .unwrap_or_default();
                    if p.devices.is_empty() {
                        "all paired devices".to_string()
                    } else {
                        targets(&cfg, &p.devices)
                            .iter()
                            .map(|p| p.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                }
            );
            let proj = cfg
                .env
                .projects
                .iter()
                .find(|p| p.path == dir)
                .cloned()
                .unwrap_or_default();
            peers::refresh(&mut cfg);
            for p in targets(&cfg, &proj.devices) {
                match sync_with(&cfg, &dir, &p, Mode::Sync) {
                    Ok(o) => print_outcome(&p, &o),
                    Err(e) => println!("  \x1b[33m!\x1b[0m {}: {e:#}", p.name),
                }
            }
            println!(
                "  \x1b[2mThe background service keeps them in sync every 2 minutes. The other device needs `devcmd allow env` – and the project.\x1b[0m"
            );
            if !crate::sync::service::installed() {
                println!(
                    "  \x1b[33m!\x1b[0m That runs in the background service: devcmd service install"
                );
            }
        }
        Action::Push { to } => {
            let dir = here()?;
            peers::refresh(&mut cfg);
            let p = cfg
                .peer(&to)
                .cloned()
                .ok_or_else(|| anyhow!("'{to}' is not paired – see `devcmd devices`"))?;
            let o = sync_with(&cfg, &dir, &p, Mode::Push)?;
            print_outcome(&p, &o);
        }
        Action::Pull { from } => {
            let dir = here()?;
            peers::refresh(&mut cfg);
            let p = cfg
                .peer(&from)
                .cloned()
                .ok_or_else(|| anyhow!("'{from}' is not paired – see `devcmd devices`"))?;
            let o = sync_with(&cfg, &dir, &p, Mode::Pull)?;
            print_outcome(&p, &o);
        }
        Action::Status => {
            let st = load_state();
            let dir = std::env::current_dir()
                .ok()
                .and_then(|d| git::repo_root(&d).ok());
            let shared = cfg.share(ShareKind::Env).0;
            println!(
                "Other devices may {}read and write .env files here{}",
                if shared { "" } else { "not " },
                if shared { "" } else { " (devcmd allow env)" }
            );
            let list: Vec<EnvProject> = match &dir {
                Some(d) => vec![
                    cfg.env
                        .projects
                        .iter()
                        .find(|p| &p.path == d)
                        .cloned()
                        .unwrap_or(EnvProject {
                            path: d.clone(),
                            devices: vec!["-".into()],
                        }),
                ],
                None => cfg.env.projects.clone(),
            };
            if list.is_empty() {
                println!("No project syncs its .env files. In a project: devcmd env sync on");
            }
            for proj in list {
                let off = proj.devices == ["-"];
                println!(
                    "\n\x1b[1m{}\x1b[0m  {}",
                    proj.path.display(),
                    if off {
                        "\x1b[2mnot synced (devcmd env sync on)\x1b[0m"
                    } else {
                        "synced"
                    }
                );
                let files = env_files(&proj.path);
                println!(
                    "  files: {}",
                    if files.is_empty() {
                        "none".into()
                    } else {
                        files.join(", ")
                    }
                );
                if off {
                    continue;
                }
                for p in targets(&cfg, &proj.devices) {
                    let k = key(&proj.path, &p.id);
                    match (st.error.get(&k), st.ok.get(&k)) {
                        (Some(e), _) => println!("  \x1b[31m✗\x1b[0m {:<16} {e}", p.name),
                        (None, Some(t)) => {
                            let (d, tm) = util::local_datetime(*t);
                            println!(
                                "  \x1b[32m✓\x1b[0m {:<16} \x1b[2mlast sync {d} {tm}\x1b[0m",
                                p.name
                            )
                        }
                        (None, None) => println!("  · {:<16} \x1b[2mnot synced yet\x1b[0m", p.name),
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_names() {
        for ok in [".env", ".envrc", ".env.local", ".env.production"] {
            assert!(is_env_name(ok), "{ok}");
        }
        for no in [
            ".env.example",
            ".env.sample",
            ".env.template",
            "env",
            ".environment",
            ".env.local.conflict-mac-20261218-0915",
            "x.env",
        ] {
            assert!(!is_env_name(no), "{no}");
        }
        assert!(valid_rel("apps/web/.env.local"));
        assert!(
            !valid_rel("../.env")
                && !valid_rel("/etc/.env")
                && !valid_rel(".git/.env")
                && !valid_rel("src/main.rs")
        );
    }

    #[test]
    fn conflict_copies_are_not_synced() {
        let c = conflict_name(".env.local", "My Mac", 0);
        assert!(
            c.starts_with(".env.local.conflict-my-mac-")
                && c.len() == ".env.local.conflict-my-mac-19700101-010000".len(),
            "{c}"
        );
        assert!(!is_env_name(
            Path::new(&c).file_name().unwrap().to_str().unwrap()
        ));
    }

    #[test]
    fn urls_are_portable() {
        assert_eq!(
            normalize_url("git@github.com:me/app.git"),
            "github.com/me/app"
        );
        assert_eq!(
            normalize_url("https://user@GitHub.com/me/app"),
            "github.com/me/app"
        );
        assert_eq!(
            normalize_url("ssh://git@github.com:22/me/app.git"),
            "github.com/me/app"
        );
        let mut cfg = Config::default();
        cfg.device.id = Some("own".into());
        cfg.peers.push(Peer {
            id: "p1".into(),
            slug: "mac".into(),
            ..Default::default()
        });
        assert_eq!(
            portable_url(&cfg, "devcmd://mac/team/app.git").as_deref(),
            Some("dev:p1/team/app")
        );
        let own = format!("{}/team/app.git", cfg.self_url());
        assert_eq!(
            portable_url(&cfg, &own).as_deref(),
            Some("dev:own/team/app")
        );
        let via = format!("{}/~peer/mac/app.git", cfg.self_url());
        assert_eq!(portable_url(&cfg, &via).as_deref(), Some("dev:p1/app"));
    }

    fn f(path: &str, hash: &str, mtime: u64) -> (String, EnvFile) {
        (
            path.into(),
            EnvFile {
                path: path.into(),
                hash: hash.into(),
                mtime,
                ..Default::default()
            },
        )
    }

    #[test]
    fn planning() {
        let local: HashMap<_, _> = [
            f(".env", "a", 10),
            f(".env.l", "x", 5),
            f(".env.new", "n", 1),
            f(".env.both", "l2", 30),
        ]
        .into();
        let remote: HashMap<_, _> = [
            f(".env", "a", 1),
            f(".env.l", "y", 50),
            f(".env.r", "r", 1),
            f(".env.both", "r2", 20),
        ]
        .into();
        // .env.l: only they changed (ours is the base) → take; .env.both: both changed, ours newer → send.
        let base = |p: &str| match p {
            ".env.l" => Some("x".to_string()),
            ".env.both" => Some("old".to_string()),
            _ => None,
        };
        let (send, take, same) = plan(Mode::Sync, &local, &remote, &base);
        assert_eq!(same, vec![".env"]);
        assert_eq!(send, vec![".env.both", ".env.new"]);
        assert_eq!(take, vec![".env.l", ".env.r"]);
        let (send, take, _) = plan(Mode::Push, &local, &remote, &base);
        assert_eq!((send.len(), take.len()), (3, 0));
        let (send, take, _) = plan(Mode::Pull, &local, &remote, &base);
        assert_eq!((send.len(), take.len()), (0, 3));
    }

    #[test]
    fn files_in_a_repo() {
        let dir = std::env::temp_dir().join(format!("devcmd-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("web/node_modules/x")).unwrap();
        git::run(&dir, &["init", "-q"]).unwrap();
        for (p, t) in [
            (".env", "A=1"),
            (".env.example", "A="),
            ("web/.env.local", "B=2"),
            ("web/node_modules/x/.env", "no"),
            (".env.tracked", "T=1"),
        ] {
            fs::write(dir.join(p), t).unwrap();
        }
        git::run(&dir, &["add", "-f", ".env.tracked"]).unwrap();
        assert_eq!(env_files(&dir), vec![".env", "web/.env.local"]);

        // Applying: a different version that was not the base becomes a conflict copy.
        let data = b"A=2";
        let file = EnvFile {
            path: ".env".into(),
            hash: sha(data),
            data: B64.encode(data),
            mtime: 0,
            base: None,
        };
        let copy = apply(&dir, &file, "mac").unwrap().expect("conflict copy");
        assert_eq!(fs::read_to_string(dir.join(".env")).unwrap(), "A=2");
        assert_eq!(fs::read_to_string(dir.join(&copy)).unwrap(), "A=1");
        let status = git::run(&dir, &["status", "--porcelain", "--ignored=no"]).unwrap();
        assert!(
            !status.contains("conflict"),
            "conflict copy must be ignored: {status}"
        );
        // With the right base: replaced without a copy.
        let data = b"A=3";
        let file = EnvFile {
            path: ".env".into(),
            hash: sha(data),
            data: B64.encode(data),
            mtime: 0,
            base: Some(sha(b"A=2")),
        };
        assert!(apply(&dir, &file, "mac").unwrap().is_none());
        // Tracked files and other paths are refused.
        let tracked = EnvFile {
            path: ".env.tracked".into(),
            hash: sha(data),
            data: B64.encode(data),
            mtime: 0,
            base: None,
        };
        assert!(apply(&dir, &tracked, "mac").is_err());
        let evil = EnvFile {
            path: "../.env".into(),
            hash: sha(data),
            data: B64.encode(data),
            mtime: 0,
            base: None,
        };
        assert!(apply(&dir, &evil, "mac").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
