//! `devcmd dotfiles`: shell, git and editor settings below the home directory
//! kept the same on paired devices.
//!
//! Built on the vault sync: the dotfiles live in an internal vault (the
//! "store", `<data>/devcmd/dotfiles`) whose `home/` folder mirrors the synced
//! paths below `$HOME`, with `paths.txt` listing what is synced (`.gitconfig`,
//! `.config/nvim/`). One device hosts the store as `devcmd/dotfiles.git`; the
//! others join it. History, three-way merges and conflict records come from
//! the vault engine. A round on every device:
//!
//! 1. collect – files changed in `$HOME` since the last round go into the store
//! 2. sync – the store is committed, merged with the host's and pushed
//! 3. apply – store files this device has not changed locally go into `$HOME`
//!
//! A file changed on both sides is merged like a note; what cannot be merged
//! (and a differing local file the first time a device takes part) becomes a
//! vault conflict – the local file stays as it is until it is resolved.
//!
//! Machine specific versions: `home/.zshenv##os.macos`, `##os.linux` or
//! `##host.<device>` in the store win over the plain `home/.zshenv` on matching
//! devices. Never synced: devcmd's own keys and tokens, SSH/GPG keys, files
//! known to hold credentials, private keys by content, symlinks out of `$HOME`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Peer, ShareKind, VaultConfig};
use crate::sync::{self, conflicts, merge};
use crate::{peers, server, util};

/// The store on the hosting device's server (not listed, gated by `allow dotfiles`).
pub const REPO: &str = "devcmd/dotfiles.git";
/// Name of the store in vault commands (`devcmd vault conflicts`).
pub const NAME: &str = "dotfiles";
const HOME: &str = "home";
const MANIFEST: &str = "paths.txt";
const LOCK: &str = "devcmd-dotfiles.lock";
/// Larger files are no settings.
const MAX_FILE: u64 = 1024 * 1024;
/// Files per synced folder at most (guards against `add ~/.config`).
const MAX_FILES: usize = 1000;

pub fn is_repo(repo: &str) -> bool {
    repo.eq_ignore_ascii_case(REPO)
}

pub fn store_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join(NAME)
}

/// The store as a vault (when this device takes part).
pub fn vault(cfg: &Config) -> Option<VaultConfig> {
    cfg.dotfiles.remote.clone().map(|remote| VaultConfig {
        name: NAME.into(),
        path: store_dir(),
        remote,
    })
}

// ---------------------------------------------------------------- safety

/// Folders below home that are never synced (keys, tokens, credentials).
const DENY_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".password-store",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".pki",
    ".terraform.d",
    ".local/share/keyrings",
    ".config/gcloud",
    ".config/gh",
    ".config/hub",
    ".config/devcmd",
    ".local/share/devcmd",
    "Library/Keychains",
    "Library/Application Support/devcmd",
    "Library/Cookies",
];
/// File names that hold credentials or history.
const DENY_NAMES: &[&str] = &[
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".vault-token",
    ".Xauthority",
    ".ICEauthority",
    "credentials",
    "credentials.json",
    "credentials.toml",
    ".bash_history",
    ".zsh_history",
    ".python_history",
    ".node_repl_history",
    ".psql_history",
    ".mysql_history",
    ".lesshst",
    ".viminfo",
];
/// Endings of key and keystore files.
const DENY_EXT: &[&str] = &[
    ".pem",
    ".key",
    ".p12",
    ".pfx",
    ".kdbx",
    ".gpg",
    ".keystore",
    ".jks",
    ".ppk",
];
/// Never walked into, never synced.
const SKIP: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    ".cache",
    ".DS_Store",
    ".devcmd-tmp",
];

/// The TUI's Lua configuration (`init.lua`, `lua/*.lua`): synced only when
/// you add it, like a shell rc file – the rest of devcmd's config holds keys.
fn tui_lua(rel: &str) -> bool {
    let inside = [".config/devcmd/", "Library/Application Support/devcmd/"]
        .iter()
        .find_map(|d| rel.strip_prefix(d));
    inside.is_some_and(|r| {
        r == "init.lua" || r == "lua" || (r.starts_with("lua/") && r.ends_with(".lua"))
    }) && !rel.split('/').any(|c| SKIP.contains(&c))
}

/// Why `rel` (below home) must not be synced, if so.
pub fn denied(rel: &str) -> Option<&'static str> {
    if rel == ".ssh/config" || tui_lua(rel) {
        return None;
    }
    if DENY_DIRS
        .iter()
        .any(|d| rel == *d || rel.starts_with(&format!("{d}/")))
    {
        return Some("keys and tokens are never synced");
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if DENY_NAMES.contains(&name) || name == ".env" || name.starts_with(".env.") {
        return Some("it may hold credentials");
    }
    let lower = name.to_lowercase();
    if DENY_EXT.iter().any(|e| lower.ends_with(e))
        || (lower.starts_with("id_") && !lower.ends_with(".pub"))
    {
        return Some("private keys are never synced");
    }
    if rel.split('/').any(|c| SKIP.contains(&c)) {
        return Some("caches and repositories are not synced");
    }
    None
}

/// browse's never-handed-out paths (devcmd's own state, SSH/GPG keys) – but
/// `~/.ssh/config` may be synced.
fn secret(rhome: &Path, real: &Path) -> bool {
    real != rhome.join(".ssh/config") && crate::browse::secret(rhome, real)
}

fn private_key(data: &[u8]) -> bool {
    data.windows(16).any(|w| w == b"PRIVATE KEY-----")
}

fn real_home(home: &Path) -> PathBuf {
    fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf())
}

/// A path the user named → relative to home (`.config/nvim`), refusing what
/// is outside home, a symlink out of it, or never synced.
pub fn rel_arg(home: &Path, arg: &str) -> Result<String> {
    let expanded = util::expand_tilde(arg);
    let p = Path::new(&expanded);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(n) => parts.push(n.to_string_lossy().to_string()),
            _ => {}
        }
    }
    let abs = PathBuf::from(format!("/{}", parts.join("/")));
    let rhome = real_home(home);
    let rel = abs
        .strip_prefix(home)
        .or_else(|_| abs.strip_prefix(&rhome))
        .map_err(|_| anyhow!("{arg} is not inside the home directory"))?;
    let rel = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/");
    if rel.is_empty() {
        bail!("name files or folders inside the home directory, not the home directory itself");
    }
    if let Some(why) = denied(&rel) {
        bail!("{arg} is not synced: {why}");
    }
    if let Ok(real) = fs::canonicalize(home.join(&rel))
        && (!real.starts_with(&rhome) || secret(&rhome, &real))
    {
        bail!(
            "{arg} points to {} – only files inside the home directory are synced",
            real.display()
        );
    }
    Ok(rel)
}

/// Where to write `rel` in `home`: the file itself, or through a symlink that
/// stays inside home. Refuses never-synced paths and links out of home.
fn target(home: &Path, rel: &str) -> Result<PathBuf> {
    if let Some(why) = denied(rel) {
        bail!("{why}");
    }
    if rel.is_empty()
        || !Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        bail!("invalid path");
    }
    let rhome = real_home(home);
    let p = home.join(rel);
    // The deepest part that exists decides where the write really lands.
    let mut existing = p.as_path();
    while fs::symlink_metadata(existing).is_err() {
        existing = existing.parent().unwrap_or(home);
    }
    let real = fs::canonicalize(existing)?;
    if !real.starts_with(&rhome) || secret(&rhome, &real) {
        bail!(
            "it leads to {} – outside the home directory",
            real.display()
        );
    }
    if existing == p && fs::symlink_metadata(&p)?.file_type().is_symlink() {
        if real.is_dir() {
            bail!("it is a link to a folder");
        }
        return Ok(real);
    }
    Ok(p)
}

// ---------------------------------------------------------------- store names

/// This device as variants see it.
#[derive(Debug, Clone)]
pub struct Device {
    pub os: String,
    pub host: String,
}

impl Device {
    pub fn this(cfg: &Config) -> Device {
        let os = if cfg!(target_os = "macos") {
            "macos"
        } else {
            std::env::consts::OS
        };
        Device {
            os: os.into(),
            host: util::slug(&cfg.device_name()).to_lowercase(),
        }
    }

    /// How well a variant fits: host 2, os 1, plain 0; `None`: another device's.
    fn rank(&self, variant: Option<&str>) -> Option<u8> {
        match variant {
            None => Some(0),
            Some(v) => match v.split_once('.') {
                Some(("os", os))
                    if os.eq_ignore_ascii_case(&self.os)
                        || (os == "darwin" && self.os == "macos") =>
                {
                    Some(1)
                }
                Some(("host", h)) if h.eq_ignore_ascii_case(&self.host) => Some(2),
                _ => None,
            },
        }
    }

    pub fn variant(&self, host: bool) -> String {
        if host {
            format!("host.{}", self.host)
        } else {
            format!("os.{}", self.os)
        }
    }
}

/// Names git itself would interpret inside the store.
const MANGLED: &[&str] = &[".gitignore", ".gitattributes", ".gitmodules"];

/// `.config/git/.gitignore` + `os.linux` → `home/.config/git/dot_gitignore##os.linux`.
pub fn store_rel(rel: &str, variant: Option<&str>) -> String {
    let parts: Vec<String> = rel
        .split('/')
        .map(|c| {
            if MANGLED.contains(&c) {
                format!("dot_{}", &c[1..])
            } else {
                c.to_string()
            }
        })
        .collect();
    let mut s = format!("{HOME}/{}", parts.join("/"));
    if let Some(v) = variant {
        s.push_str("##");
        s.push_str(v);
    }
    s
}

/// The reverse of `store_rel`.
pub fn parse_store_rel(srel: &str) -> Option<(String, Option<String>)> {
    let rest = srel.strip_prefix(&format!("{HOME}/"))?;
    let (path, variant) = match rest.rsplit_once("##") {
        Some((p, v)) if !v.contains('/') => (p, Some(v.to_string())),
        _ => (rest, None),
    };
    let rel = path
        .split('/')
        .map(|c| {
            if MANGLED.iter().any(|m| c == format!("dot_{}", &m[1..])) {
                format!(".{}", &c[4..])
            } else {
                c.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    (!rel.is_empty()).then_some((rel, variant))
}

/// Git's id of a blob with this content – the base kept per file.
pub fn blob_id(data: &[u8]) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(format!("blob {}\0", data.len()).as_bytes());
    ctx.update(data);
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------- manifest

pub fn read_manifest(store: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_to_string(store.join(MANIFEST))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty() && !l.starts_with('#') && denied(l.trim_end_matches('/')).is_none()
        })
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

fn write_manifest(store: &Path, entries: &[String]) -> Result<()> {
    let mut text = String::from(
        "# devcmd dotfiles: synced paths below the home directory (a trailing / is a folder)\n",
    );
    let mut e = entries.to_vec();
    e.sort();
    e.dedup();
    for l in e {
        text.push_str(&l);
        text.push('\n');
    }
    fs::write(store.join(MANIFEST), text)?;
    Ok(())
}

/// Is `rel` one of the entries or inside a folder entry?
pub fn covered(entries: &[String], rel: &str) -> bool {
    entries.iter().any(|e| {
        if e.ends_with('/') {
            rel.starts_with(e.as_str())
        } else {
            rel == e
        }
    })
}

// ---------------------------------------------------------------- files

/// The files below home the entries name: relative path → real path to read.
/// What is refused lands in `skipped`.
fn home_files(
    home: &Path,
    entries: &[String],
    skipped: &mut Vec<(String, String)>,
) -> BTreeMap<String, PathBuf> {
    let rhome = real_home(home);
    let mut out = BTreeMap::new();
    let add = |rel: String,
               p: &Path,
               out: &mut BTreeMap<String, PathBuf>,
               skipped: &mut Vec<(String, String)>| {
        let Ok(meta) = fs::symlink_metadata(p) else {
            return;
        };
        let real = if meta.file_type().is_symlink() {
            match fs::canonicalize(p) {
                Ok(r) if r.starts_with(&rhome) && !secret(&rhome, &r) => r,
                _ => return skipped.push((rel, "a link out of the home directory".into())),
            }
        } else {
            p.to_path_buf()
        };
        if let Some(why) = denied(&rel) {
            return skipped.push((rel, why.into()));
        }
        match fs::metadata(&real) {
            Ok(m) if m.is_file() && m.len() > MAX_FILE => {
                skipped.push((rel, "larger than 1 MB".into()))
            }
            Ok(m) if m.is_file() => {
                out.insert(rel, real);
            }
            _ => {}
        }
    };
    for e in entries {
        let Some(dir) = e.strip_suffix('/') else {
            add(e.clone(), &home.join(e), &mut out, skipped);
            continue;
        };
        let mut stack = vec![dir.to_string()];
        let mut n = 0;
        while let Some(d) = stack.pop() {
            let p = home.join(&d);
            // Folders are walked as they are, never through a link.
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                skipped.push((format!("{d}/"), "a link to a folder".into()));
                continue;
            }
            let mut names: Vec<(String, bool)> = fs::read_dir(&p)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().to_string(),
                        e.file_type().is_ok_and(|t| t.is_dir()),
                    )
                })
                .collect();
            names.sort();
            for (name, is_dir) in names {
                if SKIP.contains(&name.as_str())
                    || name.ends_with(".swp")
                    || name.ends_with(".tmp")
                    || name.ends_with('~')
                {
                    continue;
                }
                let rel = format!("{d}/{name}");
                if is_dir {
                    stack.push(rel);
                } else if n < MAX_FILES {
                    n += 1;
                    add(rel, &p.join(&name), &mut out, skipped);
                } else {
                    skipped.push((format!("{d}/"), format!("more than {MAX_FILES} files")));
                    break;
                }
            }
        }
    }
    out
}

/// Store files, by home path: the best variant for `dev`.
fn store_files(store: &Path, dev: &Device) -> BTreeMap<String, String> {
    let mut best: BTreeMap<String, (u8, String)> = BTreeMap::new();
    let mut stack = vec![store.join(HOME)];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
                continue;
            }
            let Some(srel) = crate::build::rel_name(store, &p) else {
                continue;
            };
            let Some((rel, variant)) = parse_store_rel(&srel) else {
                continue;
            };
            let Some(rank) = dev.rank(variant.as_deref()) else {
                continue;
            };
            if best.get(&rel).is_none_or(|(r, _)| rank > *r) {
                best.insert(rel, (rank, srel));
            }
        }
    }
    best.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

/// The store file that holds `rel` for this device (it may not exist yet).
fn select(store: &Path, dev: &Device, rel: &str) -> String {
    [Some(dev.variant(true)), Some(dev.variant(false)), None]
        .into_iter()
        .map(|v| store_rel(rel, v.as_deref()))
        .find(|s| store.join(s).is_file())
        .unwrap_or_else(|| store_rel(rel, None))
}

fn mode_of(p: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).ok().map(|m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        None
    }
}

/// Writes atomically (a temporary file next to it, then rename).
fn write_atomic(p: &Path, data: &[u8], mode: Option<u32>) -> Result<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = p.with_file_name(format!(
        ".{}.devcmd-tmp",
        p.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&tmp, data)?;
    #[cfg(unix)]
    if let Some(m) = mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(m));
    }
    #[cfg(not(unix))]
    let _ = mode;
    fs::rename(&tmp, p).with_context(|| format!("writing {}", p.display()))
}

// ---------------------------------------------------------------- state

/// Per home path: the blob both the file and the store had after the last round.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    base: BTreeMap<String, String>,
}

fn state_path(store: &Path) -> PathBuf {
    store.join(".git").join("devcmd-dotfiles.json")
}

fn load_state(store: &Path) -> State {
    fs::read(state_path(store))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(store: &Path, st: &State) {
    let _ = fs::write(
        state_path(store),
        serde_json::to_vec_pretty(st).unwrap_or_default(),
    );
}

// ---------------------------------------------------------------- a round

/// Everything a round needs; tests use their own home and store.
pub struct Ctx {
    pub home: PathBuf,
    pub store: PathBuf,
    pub device: String,
    pub dev: Device,
    /// The store's remote; `None`: no sync with other devices (tests).
    pub vault: Option<VaultConfig>,
}

impl Ctx {
    pub fn new(cfg: &Config) -> Result<Ctx> {
        Ok(Ctx {
            home: dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?,
            store: store_dir(),
            device: cfg.device_name(),
            dev: Device::this(cfg),
            vault: vault(cfg),
        })
    }
}

#[derive(Debug, Default)]
pub struct Report {
    /// Local changes put into the store.
    pub sent: Vec<String>,
    /// Store versions written to home.
    pub applied: Vec<String>,
    pub merged: Vec<String>,
    pub removed: Vec<String>,
    pub conflicts: Vec<String>,
    pub skipped: Vec<(String, String)>,
    /// What the vault sync did, or why it failed.
    pub sync: Option<String>,
    pub error: Option<String>,
}

impl Report {
    pub fn summary(&self) -> Option<String> {
        let mut p = Vec::new();
        let list = |v: &[String]| {
            v.iter()
                .take(4)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
                + &if v.len() > 4 {
                    format!(" +{}", v.len() - 4)
                } else {
                    String::new()
                }
        };
        for (label, v) in [
            ("sent", &self.sent),
            ("applied", &self.applied),
            ("merged", &self.merged),
            ("removed", &self.removed),
            ("CONFLICT", &self.conflicts),
        ] {
            if !v.is_empty() {
                p.push(format!("{label} {}", list(v)));
            }
        }
        if let Some(e) = &self.error {
            p.push(format!("sync failed: {e}"));
        }
        (!p.is_empty()).then(|| p.join(" · "))
    }
}

fn open_conflicts(store: &Path) -> BTreeSet<String> {
    conflicts::list(store).into_iter().map(|c| c.path).collect()
}

fn last_author(store: &Path, srel: &str) -> String {
    sync::git(store, &["log", "-1", "--format=%an", "--", srel])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "synced".into())
}

/// Puts `data` into the store at `srel` (staged even if a `.gitignore` would hide it).
fn put(store: &Path, srel: &str, data: &[u8], mode: Option<u32>) -> Result<()> {
    write_atomic(&store.join(srel), data, mode.map(|m| m & 0o755 | 0o600))?;
    sync::git(store, &["add", "-f", "--", srel]).map(drop)
}

fn record(
    ctx: &Ctx,
    srel: &str,
    reason: &str,
    base: Option<&[u8]>,
    store: &[u8],
    local: &[u8],
) -> Result<()> {
    conflicts::record(
        &ctx.store,
        srel,
        reason,
        base,
        store,
        local,
        &last_author(&ctx.store, srel),
        &format!("{} (local file)", ctx.device),
    )
    .map(drop)
}

/// Step 1: local changes into the store.
fn collect(ctx: &Ctx, st: &mut State, r: &mut Report) -> Result<()> {
    let entries = read_manifest(&ctx.store);
    let open = open_conflicts(&ctx.store);
    let files = home_files(&ctx.home, &entries, &mut r.skipped);
    for (rel, real) in &files {
        let srel = select(&ctx.store, &ctx.dev, rel);
        if open.contains(&srel) {
            continue;
        }
        let Ok(data) = fs::read(real) else { continue };
        if private_key(&data) {
            r.skipped
                .push((rel.clone(), "it contains a private key".into()));
            continue;
        }
        let h = blob_id(&data);
        let base = st.base.get(rel).cloned();
        if base.as_deref() == Some(h.as_str()) {
            continue;
        }
        let cur = fs::read(ctx.store.join(&srel)).ok();
        match cur {
            Some(c) if blob_id(&c) == h => {}
            None => {
                put(&ctx.store, &srel, &data, mode_of(real))?;
                r.sent.push(rel.clone());
            }
            Some(c) if base.as_deref() == Some(blob_id(&c).as_str()) => {
                put(&ctx.store, &srel, &data, mode_of(real))?;
                r.sent.push(rel.clone());
            }
            Some(c) => {
                // Changed here and in the store – or a first sync with a different file.
                let base_bytes = base.as_deref().and_then(|b| sync::blob(&ctx.store, b).ok());
                let merged = base_bytes.as_ref().map(|b| {
                    let input = merge::Input {
                        path: &srel,
                        base: Some(b),
                        current: &c,
                        other: &data,
                        newer: merge::Side::Other,
                    };
                    merge::resolve(&ctx.store.join(".git").join("devcmd-merge"), &input)
                });
                match merged {
                    Some(merge::Auto::Merged(bytes, _)) => {
                        put(&ctx.store, &srel, &bytes, mode_of(real))?;
                        write_atomic(real, &bytes, mode_of(real))?;
                        st.base.insert(rel.clone(), blob_id(&bytes));
                        r.merged.push(rel.clone());
                        continue;
                    }
                    Some(merge::Auto::Failed(reason)) => {
                        record(ctx, &srel, reason, base_bytes.as_deref(), &c, &data)?
                    }
                    None => record(
                        ctx,
                        &srel,
                        "differs from the synced version (first sync on this device)",
                        None,
                        &c,
                        &data,
                    )?,
                }
                r.conflicts.push(rel.clone());
            }
        }
        st.base.insert(rel.clone(), h);
    }
    // Deleted here: deleted in the store too, unless it changed there meanwhile.
    let gone: Vec<(String, String)> = st
        .base
        .iter()
        .filter(|(rel, _)| {
            covered(&entries, rel)
                && !files.contains_key(*rel)
                && fs::symlink_metadata(ctx.home.join(rel)).is_err()
        })
        .map(|(a, b)| (a.clone(), b.clone()))
        .collect();
    for (rel, b) in gone {
        let srel = select(&ctx.store, &ctx.dev, &rel);
        if open.contains(&srel) {
            continue;
        }
        if fs::read(ctx.store.join(&srel)).is_ok_and(|c| blob_id(&c) == b) {
            sync::git(&ctx.store, &["rm", "-q", "-f", "--", &srel])?;
            r.removed.push(rel.clone());
        }
        st.base.remove(&rel);
    }
    Ok(())
}

/// Step 3: store versions into home where this device did not change the file.
/// Returns whether conflicts were recorded (they still have to be sent).
fn apply(ctx: &Ctx, st: &mut State, r: &mut Report) -> Result<bool> {
    let entries = read_manifest(&ctx.store);
    let open = open_conflicts(&ctx.store);
    let files = store_files(&ctx.store, &ctx.dev);
    let mut recorded = false;
    for (rel, srel) in &files {
        if !covered(&entries, rel) || open.contains(srel) {
            continue;
        }
        let dest = match target(&ctx.home, rel) {
            Ok(d) => d,
            Err(e) => {
                r.skipped.push((rel.clone(), e.to_string()));
                continue;
            }
        };
        let Ok(data) = fs::read(ctx.store.join(srel)) else {
            continue;
        };
        let s = blob_id(&data);
        let base = st.base.get(rel).cloned();
        let here = fs::read(&dest).ok();
        let mut write = false;
        match here.as_deref().map(|h| (blob_id(h), h)) {
            Some((h, _)) if h == s => {}
            // Deleted here since the last round: the next collect handles it.
            None if base.is_some() => continue,
            // New here, or unchanged here since the last round.
            None => write = true,
            Some((h, _)) if base.as_deref() == Some(h.as_str()) => write = true,
            Some((h, local)) if base.is_none() => {
                // Taking part for the first time with a different file: ask, never overwrite.
                if private_key(local) {
                    continue;
                }
                record(
                    ctx,
                    srel,
                    "differs from the synced version (first sync on this device)",
                    None,
                    &data,
                    local,
                )?;
                r.conflicts.push(rel.clone());
                recorded = true;
                st.base.insert(rel.clone(), h);
                continue;
            }
            // Changed here meanwhile: the next collect sends it.
            Some(_) => continue,
        }
        if write {
            let mode = mode_of(&dest).or_else(|| mode_of(&ctx.store.join(srel)));
            // A folder in the way and the like: this file only, not the round.
            if let Err(e) = write_atomic(&dest, &data, mode) {
                r.skipped.push((rel.clone(), format!("{e:#}")));
                continue;
            }
            r.applied.push(rel.clone());
        }
        st.base.insert(rel.clone(), s);
    }
    // Gone from the store: deleted on another device (still listed) or no
    // longer synced (`dotfiles remove` – the file stays).
    let gone: Vec<(String, String)> = st
        .base
        .iter()
        .filter(|(rel, _)| !files.contains_key(*rel))
        .map(|(a, b)| (a.clone(), b.clone()))
        .collect();
    for (rel, b) in gone {
        if covered(&entries, &rel)
            && let Ok(dest) = target(&ctx.home, &rel)
            && fs::read(&dest).is_ok_and(|h| blob_id(&h) == b)
        {
            fs::remove_file(&dest)?;
            r.removed.push(rel.clone());
        }
        st.base.remove(&rel);
    }
    Ok(recorded)
}

/// One full round: collect, sync with the host, apply.
pub fn round(ctx: &Ctx) -> Result<Report> {
    if !ctx.store.join(".git").exists() {
        bail!("dotfiles are not set up here – devcmd dotfiles add <path>");
    }
    let _lock = sync::Lock::named(&ctx.store, LOCK, Duration::from_secs(30))?;
    let mut st = load_state(&ctx.store);
    let mut r = Report::default();
    let collected = collect(ctx, &mut st, &mut r);
    save_state(&ctx.store, &st);
    collected?;
    if let Some(v) = &ctx.vault {
        match sync::sync_once(v, &ctx.device, Duration::from_secs(30)) {
            Ok(o) => {
                // Both devices changed the same lines: recorded by the vault merge.
                r.conflicts.extend(
                    o.conflicts
                        .iter()
                        .filter_map(|c| parse_store_rel(&c.path).map(|(rel, _)| rel)),
                );
                r.sync = o.summary();
            }
            Err(e) => r.error = Some(e.to_string().lines().next().unwrap_or_default().to_string()),
        }
    } else {
        sync::commit_all(&ctx.store, &ctx.device, None)?;
    }
    let applied = apply(ctx, &mut st, &mut r);
    save_state(&ctx.store, &st);
    if applied? {
        match &ctx.vault {
            Some(v) if r.error.is_none() => {
                let _ = sync::sync_once(v, &ctx.device, Duration::from_secs(30));
            }
            _ => {
                sync::commit_all(&ctx.store, &ctx.device, None)?;
            }
        }
    }
    r.skipped.sort();
    r.skipped.dedup();
    Ok(r)
}

/// Rounds until the list of synced paths stays the same (a round that brings
/// new entries from other devices is followed by one that handles them).
pub fn settle(ctx: &Ctx) -> Result<Report> {
    let mut all = Report::default();
    for _ in 0..3 {
        let before = read_manifest(&ctx.store);
        let r = round(ctx)?;
        for (a, b) in [
            (&mut all.sent, r.sent),
            (&mut all.applied, r.applied),
            (&mut all.merged, r.merged),
            (&mut all.removed, r.removed),
            (&mut all.conflicts, r.conflicts),
        ] {
            a.extend(b.into_iter().filter(|x| !a.contains(x)).collect::<Vec<_>>());
        }
        all.skipped = r.skipped;
        all.sync = r.sync.or(all.sync);
        all.error = r.error;
        if all.error.is_some() || read_manifest(&ctx.store) == before {
            break;
        }
    }
    Ok(all)
}

/// Adds entries (and machine specific versions) to the store.
fn add_entries(ctx: &Ctx, rels: &[(String, bool)], variant: Option<&str>) -> Result<Vec<String>> {
    let _lock = sync::Lock::named(&ctx.store, LOCK, Duration::from_secs(30))?;
    let mut entries = read_manifest(&ctx.store);
    let mut st = load_state(&ctx.store);
    let mut added = Vec::new();
    for (rel, dir) in rels {
        let e = if *dir { format!("{rel}/") } else { rel.clone() };
        if !entries.contains(&e) {
            entries.push(e.clone());
            added.push(e);
        }
        if let Some(v) = variant {
            let p = ctx.home.join(rel);
            let data = fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
            if private_key(&data) {
                bail!("~/{rel} contains a private key – it is never synced");
            }
            put(&ctx.store, &store_rel(rel, Some(v)), &data, mode_of(&p))?;
            st.base.insert(rel.clone(), blob_id(&data));
            added.push(format!("{rel} ({v})"));
        }
    }
    write_manifest(&ctx.store, &entries)?;
    save_state(&ctx.store, &st);
    Ok(added)
}

/// Removes entries; their files leave the store, the copies in home stay.
fn remove_entries(ctx: &Ctx, rels: &[String]) -> Result<Vec<String>> {
    let _lock = sync::Lock::named(&ctx.store, LOCK, Duration::from_secs(30))?;
    let mut entries = read_manifest(&ctx.store);
    let mut st = load_state(&ctx.store);
    let mut removed = Vec::new();
    for rel in rels {
        let before = entries.len();
        entries.retain(|e| e.trim_end_matches('/') != rel);
        if entries.len() == before {
            bail!("~/{rel} is not synced – see `devcmd dotfiles list`");
        }
        removed.push(rel.clone());
    }
    let all = store_files_all(&ctx.store);
    for srel in all {
        if let Some((rel, _)) = parse_store_rel(&srel)
            && !covered(&entries, &rel)
        {
            sync::git(
                &ctx.store,
                &["rm", "-q", "-f", "--ignore-unmatch", "--", &srel],
            )?;
            let _ = fs::remove_file(ctx.store.join(&srel));
            st.base.remove(&rel);
        }
    }
    write_manifest(&ctx.store, &entries)?;
    save_state(&ctx.store, &st);
    Ok(removed)
}

/// Every file below `home/` in the store, all variants.
fn store_files_all(store: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![store.join(HOME)];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            } else if let Some(s) = crate::build::rel_name(store, &e.path()) {
                out.push(s);
            }
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------- joining

/// Does `p` host the store, and may this device use it? 200 / 403 / 404.
fn probe(cfg: &Config, p: &Peer) -> Result<(u16, String)> {
    server::http(
        "GET",
        &peers::endpoint(cfg, Some(p)),
        &format!("/{REPO}/info/refs?service=git-upload-pack"),
        None,
        Duration::from_secs(5),
    )
}

/// The paired device that hosts the store (`None`: none, this one will).
fn find_host(cfg: &mut Config) -> Result<Option<Peer>> {
    if cfg.repo_root().join(REPO).exists() || cfg.peers.is_empty() {
        return Ok(None);
    }
    peers::refresh(cfg);
    let mut hosts = Vec::new();
    let paired: Vec<&Peer> = cfg.peers.iter().filter(|p| !p.fp.is_empty()).collect();
    let cfg_ref = &*cfg;
    let answers = crate::util::par_map(&paired, |p| probe(cfg_ref, p));
    for (p, answer) in paired.into_iter().zip(answers) {
        match answer {
            Ok((200, _)) => hosts.push(p.clone()),
            Ok((403, _)) => bail!(
                "{} keeps dotfiles but does not share them with this device – run `devcmd allow dotfiles` there (and here), then again",
                p.name
            ),
            _ => {}
        }
    }
    match hosts.len() {
        0 => Ok(None),
        1 => Ok(hosts.pop()),
        _ => bail!(
            "several devices keep dotfiles ({}) – choose one with --from",
            hosts
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The host's peer entry (`None`: this device).
fn host_of(cfg: &Config, remote: &str) -> Option<Peer> {
    let slug = remote.strip_prefix(peers::SCHEME)?.split('/').next()?;
    cfg.peers.iter().find(|p| p.slug == slug).cloned()
}

/// Our side of the gate: dotfiles only go to devices this one shares them with.
fn check_gate(cfg: &Config, remote: &str) -> Result<()> {
    match host_of(cfg, remote) {
        Some(p) if !cfg.allows(ShareKind::Dotfiles, &p.id) => bail!(
            "this device does not share dotfiles with {} – devcmd allow dotfiles --for {}",
            p.name,
            p.slug
        ),
        _ => Ok(()),
    }
}

/// Sets this device up to take part (joins the host or hosts the store).
fn ensure_setup(cfg: &mut Config, from: Option<String>) -> Result<VaultConfig> {
    cfg.ensure_device_id()?;
    let remote = match (&cfg.dotfiles.remote, from) {
        (Some(r), None) => r.clone(),
        (_, from) => {
            let host = match from {
                Some(f) => match cfg.peer(&f) {
                    Some(p) => Some(p.clone()),
                    None if peers::remote_url(cfg, Some(&f), REPO).is_ok() => None,
                    None => bail!("'{f}' is not paired – see `devcmd devices`"),
                },
                None => find_host(cfg)?,
            };
            peers::remote_url(cfg, host.as_ref().map(|p| p.slug.as_str()), REPO)?
        }
    };
    check_gate(cfg, &remote)?;
    let store = store_dir();
    sync::setup(&store, &remote, &cfg.device_name())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&store, fs::Permissions::from_mode(0o700));
    }
    if cfg.dotfiles.remote.as_deref() != Some(remote.as_str()) {
        cfg.dotfiles.remote = Some(remote);
        cfg.save()?;
    }
    vault(cfg).ok_or_else(|| anyhow!("dotfiles are not set up"))
}

// ---------------------------------------------------------------- service

/// Size and modification time of every synced file: changes start a round.
fn fingerprint(home: &Path, store: &Path) -> String {
    let mut skipped = Vec::new();
    let mut s = String::new();
    for (rel, p) in home_files(home, &read_manifest(store), &mut skipped) {
        let m = fs::metadata(&p).ok();
        let t = m
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        s.push_str(&format!("{rel}:{t}:{}\n", m.map(|m| m.len()).unwrap_or(0)));
    }
    s
}

/// The background service: a round when a synced file changed (once it is
/// quiet) and every `[sync] fetch_secs` for the other devices' changes.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        let mut sig = String::new();
        let mut since = Instant::now();
        let mut pending = false;
        let mut last: Option<Instant> = None;
        let mut failing: Option<String> = None;
        let mut known: BTreeSet<String> = BTreeSet::new();
        loop {
            let cfg = Config::load().unwrap_or_default();
            let s = cfg.sync.clone();
            if let (Some(v), Ok(ctx)) = (vault(&cfg), Ctx::new(&cfg))
                && ctx.store.join(".git").exists()
            {
                let now_sig = fingerprint(&ctx.home, &ctx.store);
                if now_sig != sig {
                    sig = now_sig;
                    since = Instant::now();
                    pending = last.is_some();
                }
                let quiet = since.elapsed() >= Duration::from_secs(s.quiet_secs);
                let due = last.is_none_or(|t| t.elapsed() >= Duration::from_secs(s.fetch_secs));
                if (pending && quiet) || due {
                    pending = false;
                    last = Some(Instant::now());
                    let problem = check_gate(&cfg, &v.remote)
                        .err()
                        .map(|e| e.to_string())
                        .or_else(|| {
                            let addr = host_of(&cfg, &v.remote)
                                .map(|p| p.addr)
                                .filter(|a| !a.is_empty())?;
                            (!sync::reachable(&addr))
                                .then(|| format!("host not reachable at {addr} – waiting for it"))
                        });
                    let ctx = if problem.is_some() {
                        Ctx { vault: None, ..ctx }
                    } else {
                        ctx
                    };
                    // Without the host: local changes wait in the store (committed).
                    match round(&ctx) {
                        Ok(r) => {
                            let err = problem.or(r.error.clone());
                            if err != failing {
                                if let Some(e) = &err {
                                    log(format!("[dotfiles] {e}"));
                                } else if failing.is_some() {
                                    log("[dotfiles] back online".into());
                                }
                                failing = err;
                            }
                            if let Some(sum) = (Report { error: None, ..r }).summary() {
                                log(format!("[dotfiles] {sum}"));
                            }
                        }
                        Err(e) if e.to_string().contains("busy") => {}
                        Err(e) => log(format!("[dotfiles] {e:#}")),
                    }
                    let open = conflicts::list(&ctx.store);
                    let new: Vec<_> = open.iter().filter(|c| !known.contains(&c.id)).collect();
                    if !new.is_empty() && s.notify {
                        let names = new
                            .iter()
                            .filter_map(|c| parse_store_rel(&c.path).map(|(r, _)| format!("~/{r}")))
                            .collect::<Vec<_>>()
                            .join(", ");
                        crate::notify::send(
                            "Dotfiles conflict",
                            &format!(
                                "{names} differs on two devices.\nRun: devcmd dotfiles resolve"
                            ),
                        );
                    }
                    known = open.into_iter().map(|c| c.id).collect();
                }
            }
            std::thread::sleep(Duration::from_secs(s.check_secs.max(1)));
        }
    });
}

// ---------------------------------------------------------------- CLI

pub enum Action {
    Add {
        paths: Vec<String>,
        os: bool,
        host: bool,
        from: Option<String>,
    },
    Remove {
        paths: Vec<String>,
    },
    List,
    Sync,
    Diff {
        target: Option<String>,
    },
    Conflicts,
    Resolve {
        id: Option<String>,
        choice: Option<conflicts::Choice>,
    },
}

const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";
const YELLOW: &str = "\x1b[33m";
const GREEN: &str = "\x1b[32m";

fn print_report(r: &Report) {
    for (label, v) in [
        ("sent", &r.sent),
        ("applied", &r.applied),
        ("merged", &r.merged),
        ("removed", &r.removed),
    ] {
        for p in v {
            println!("  {GREEN}✓{RESET} {label:<8} ~/{p}");
        }
    }
    for p in &r.conflicts {
        println!("  {YELLOW}!{RESET} conflict ~/{p} – your file stays as it is until you decide");
    }
    for (p, why) in &r.skipped {
        println!("  {DIM}– skipped  ~/{p}: {why}{RESET}");
    }
    if let Some(e) = &r.error {
        println!(
            "  {YELLOW}!{RESET} not synced with the other devices yet: {e}\n    {DIM}The background service keeps trying.{RESET}"
        );
    }
}

/// After a round on a terminal: open conflicts are decided right away.
fn ask(r: &Report) -> Result<()> {
    let open = conflicts::list(&store_dir());
    if open.is_empty() {
        return Ok(());
    }
    if r.conflicts.is_empty() || !std::io::stdin().is_terminal() {
        println!(
            "{YELLOW}{} dotfile conflict(s) need a decision{RESET} – devcmd dotfiles resolve",
            open.len()
        );
        return Ok(());
    }
    println!(
        "\nThese files differ from the synced versions – choose per file ([c] synced version, [o] your local file):\n"
    );
    resolve(None, None)
}

fn resolve(id: Option<&str>, choice: Option<conflicts::Choice>) -> Result<()> {
    let cfg = Config::load()?;
    // Conflicts recorded on another device arrive with a round.
    if vault(&cfg).is_some() {
        let _ = round(&Ctx::new(&cfg)?);
    }
    {
        // Not while the service is in the middle of a round.
        let _lock = sync::Lock::named(&store_dir(), LOCK, Duration::from_secs(30))?;
        conflicts::cli_resolve_in(Some(NAME), id, choice)?;
    }
    // The decision is in the store now: bring it into home.
    if vault(&cfg).is_some() {
        let r = round(&Ctx::new(&cfg)?)?;
        print_report(&Report {
            conflicts: Vec::new(),
            skipped: Vec::new(),
            ..r
        });
    }
    Ok(())
}

fn share_line(cfg: &Config) -> String {
    match share_state(cfg) {
        (false, s) => format!("{YELLOW}{s}{RESET}"),
        (true, s) => s,
    }
}

/// Whether dotfiles are shared at all, and with whom (plain text).
pub fn share_state(cfg: &Config) -> (bool, String) {
    match cfg.share(ShareKind::Dotfiles) {
        (false, _) => (
            false,
            "not shared – devcmd allow dotfiles (on every device that takes part)".into(),
        ),
        (true, d) if d.is_empty() => (true, "shared with all paired devices".into()),
        (true, d) => (
            true,
            format!(
                "shared with {}",
                d.iter()
                    .map(|id| cfg
                        .peers
                        .iter()
                        .find(|p| p.id == *id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| id.clone()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
    }
}

// ---------------------------------------------------------------- overview (list, TUI)

/// The state of one synced file on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    /// Differs on two devices and waits for a decision.
    Conflict,
    Synced,
    /// Changed here, goes out with the next round.
    ChangedHere,
    /// A newer version from another device, applied with the next round.
    Incoming,
    /// Neither here nor in the store.
    Missing,
    /// Here, not in the store yet.
    NotInStore,
}

impl FileState {
    pub fn label(self) -> &'static str {
        match self {
            FileState::Conflict => "conflict – devcmd dotfiles resolve",
            FileState::Synced => "✓ synced",
            FileState::ChangedHere => "changed here – sent with the next sync",
            FileState::Incoming => "newer version from another device – applied with the next sync",
            FileState::Missing => "missing",
            FileState::NotInStore => "not in the store yet",
        }
    }
}

/// One synced file: the store file this device uses and every version kept.
#[derive(Debug, Clone, PartialEq)]
pub struct FileStatus {
    /// The manifest entry it belongs to (`.config/nvim/` or `.zshrc`).
    pub entry: String,
    /// Below home.
    pub rel: String,
    /// The store file used here (`home/.zshenv##os.linux`).
    pub srel: String,
    /// Versions in the store (`None`: the plain one), the one used here included.
    pub variants: Vec<Option<String>>,
    pub state: FileState,
}

impl FileStatus {
    /// The version this device uses (`None`: the plain one).
    pub fn active(&self) -> Option<String> {
        parse_store_rel(&self.srel).and_then(|(_, v)| v)
    }
}

/// What `devcmd dotfiles list` shows, as data.
#[derive(Debug, Default)]
pub struct Overview {
    /// This device takes part (`[dotfiles] remote`).
    pub set_up: bool,
    /// The device that keeps the store ("this device" when it is this one).
    pub host: String,
    pub last_sync: Option<u64>,
    pub last_error: Option<String>,
    pub shared: bool,
    pub sharing: String,
    pub entries: Vec<String>,
    pub files: Vec<FileStatus>,
    /// Refused paths inside synced folders, with the reason.
    pub skipped: Vec<(String, String)>,
    pub conflicts: Vec<conflicts::Conflict>,
    /// os/host as variants see this device.
    pub os: String,
    pub hostname: String,
}

/// The dotfiles of this device (`list`, the TUI's Dotfiles tool).
pub fn overview(cfg: &Config) -> Result<Overview> {
    let ctx = Ctx::new(cfg)?;
    Ok(overview_in(cfg, &ctx))
}

pub fn overview_in(cfg: &Config, ctx: &Ctx) -> Overview {
    let (shared, sharing) = share_state(cfg);
    let mut o = Overview {
        shared,
        sharing,
        os: ctx.dev.os.clone(),
        hostname: ctx.dev.host.clone(),
        ..Default::default()
    };
    let Some(v) = ctx.vault.clone().or_else(|| vault(cfg)) else {
        return o;
    };
    o.set_up = true;
    o.host = host_of(cfg, &v.remote)
        .map(|p| p.name)
        .unwrap_or_else(|| "this device".into());
    let sst = sync::load_state(&ctx.store);
    o.last_sync = sst.last_sync;
    o.last_error = sst.last_error;
    let st = load_state(&ctx.store);
    o.entries = read_manifest(&ctx.store);
    let here = home_files(&ctx.home, &o.entries, &mut o.skipped);
    let store = store_files(&ctx.store, &ctx.dev);
    let open = open_conflicts(&ctx.store);
    let all = store_files_all(&ctx.store);
    for e in &o.entries {
        let mut rels: BTreeSet<&String> = here
            .keys()
            .chain(store.keys())
            .filter(|r| covered(std::slice::from_ref(e), r))
            .collect();
        if !e.ends_with('/') {
            rels.insert(e);
        }
        for rel in rels {
            let srel = store
                .get(rel)
                .cloned()
                .unwrap_or_else(|| store_rel(rel, None));
            let local = here
                .get(rel)
                .and_then(|p| fs::read(p).ok())
                .map(|d| blob_id(&d));
            let synced = fs::read(ctx.store.join(&srel)).ok().map(|d| blob_id(&d));
            let state = if open.contains(&srel) {
                FileState::Conflict
            } else {
                match (&local, &synced) {
                    (Some(l), Some(s)) if l == s => FileState::Synced,
                    (Some(l), _) if Some(l) != st.base.get(rel) => FileState::ChangedHere,
                    (_, Some(_)) => FileState::Incoming,
                    (None, None) => FileState::Missing,
                    (Some(_), None) => FileState::NotInStore,
                }
            };
            let variants = all
                .iter()
                .filter_map(|s| parse_store_rel(s))
                .filter(|(r, _)| r == rel)
                .map(|(_, v)| v)
                .collect();
            o.files.push(FileStatus {
                entry: e.clone(),
                rel: rel.clone(),
                srel,
                variants,
                state,
            });
        }
    }
    o.conflicts = conflicts::list(&ctx.store);
    o
}

/// Where an edit of `~/rel` lands (through a symlink inside home); refuses
/// never-synced paths and links out of home.
pub fn home_path(home: &Path, rel: &str) -> Result<PathBuf> {
    target(home, rel)
}

/// Writes `~/rel` (the TUI editor): atomically, keeping its permissions; the
/// next round sends it. Refuses never-synced paths and private keys.
pub fn write_home(home: &Path, rel: &str, data: &[u8]) -> Result<()> {
    let p = target(home, rel)?;
    if private_key(data) {
        bail!("it contains a private key – it is never synced");
    }
    write_atomic(&p, data, mode_of(&p))
}

/// Writes a version of `rel` into the store (`variant`: `os.linux`,
/// `host.<device>`; `None`: the plain one). The next round commits it and
/// brings it into home on the devices that use it.
pub fn write_store(ctx: &Ctx, rel: &str, variant: Option<&str>, data: &[u8]) -> Result<()> {
    if let Some(why) = denied(rel) {
        bail!("{why}");
    }
    if private_key(data) {
        bail!("it contains a private key – it is never synced");
    }
    let _lock = sync::Lock::named(&ctx.store, LOCK, Duration::from_secs(30))?;
    let srel = store_rel(rel, variant);
    let mode = mode_of(&ctx.store.join(&srel)).or_else(|| mode_of(&ctx.home.join(rel)));
    put(&ctx.store, &srel, data, mode)
}

pub fn run(a: Action) -> Result<()> {
    let mut cfg = Config::load()?;
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home directory"))?;
    match a {
        Action::Add {
            paths,
            os,
            host,
            from,
        } => {
            let mut rels = Vec::new();
            for p in &paths {
                let rel = rel_arg(&home, p)?;
                let dir = home.join(&rel).is_dir();
                if !dir && !home.join(&rel).is_file() {
                    bail!("{p} does not exist");
                }
                if dir && (os || host) {
                    bail!("--os and --host are for single files, {p} is a folder");
                }
                rels.push((rel, dir));
            }
            let v = ensure_setup(&mut cfg, from)?;
            let ctx = Ctx::new(&cfg)?;
            let host_name = host_of(&cfg, &v.remote)
                .map(|p| p.name)
                .unwrap_or_else(|| "this device".into());
            // Join first: what the others sync arrives before this device's files go in.
            let first = settle(&ctx)?;
            let variant = (os || host).then(|| ctx.dev.variant(host));
            for e in add_entries(&ctx, &rels, variant.as_deref())? {
                println!("{GREEN}✓{RESET} ~/{e} is synced (via {host_name})");
            }
            let mut r = settle(&ctx)?;
            r.applied.splice(0..0, first.applied);
            r.conflicts.splice(0..0, first.conflicts);
            print_report(&r);
            if host_name == "this device" && !cfg.peers.is_empty() {
                println!(
                    "{DIM}On your other devices: devcmd allow dotfiles, then devcmd dotfiles sync (or add){RESET}"
                );
            }
            if !cfg.share(ShareKind::Dotfiles).0 && !cfg.peers.is_empty() {
                println!(
                    "{YELLOW}!{RESET} Not shared with other devices yet: devcmd allow dotfiles"
                );
            }
            ask(&r)?;
        }
        Action::Remove { paths } => {
            let Some(_) = vault(&cfg) else {
                bail!("no dotfiles are synced")
            };
            let rels = paths
                .iter()
                .map(|p| rel_arg(&home, p))
                .collect::<Result<Vec<_>>>()?;
            let ctx = Ctx::new(&cfg)?;
            for rel in remove_entries(&ctx, &rels)? {
                println!(
                    "{GREEN}✓{RESET} ~/{rel} is no longer synced {DIM}(the files stay on every device){RESET}"
                );
            }
            sync::commit_all(
                &ctx.store,
                &ctx.device,
                Some("dotfiles: stopped syncing some paths"),
            )?;
            print_report(&settle(&ctx)?);
        }
        Action::Sync => {
            if vault(&cfg).is_none() {
                // Taking part on another device: join the host.
                if find_host(&mut cfg)?.is_none() {
                    bail!(
                        "no paired device keeps dotfiles yet – start with: devcmd dotfiles add <path>"
                    );
                }
                ensure_setup(&mut cfg, None)?;
            }
            let v = vault(&cfg).expect("set up");
            check_gate(&cfg, &v.remote)?;
            let ctx = Ctx::new(&cfg)?;
            let r = settle(&ctx)?;
            if r.summary().is_none() {
                println!("{GREEN}✓{RESET} dotfiles are up to date");
            }
            print_report(&r);
            ask(&r)?;
        }
        Action::List => list(&cfg)?,
        Action::Diff { target } => diff(&cfg, &home, target)?,
        Action::Conflicts => conflicts::cli_list_in(Some(NAME))?,
        Action::Resolve { id, choice } => resolve(id.as_deref(), choice)?,
    }
    Ok(())
}

fn list(cfg: &Config) -> Result<()> {
    let o = overview(cfg)?;
    if !o.set_up {
        println!(
            "No dotfiles are synced. Start with: devcmd dotfiles add ~/.gitconfig ~/.config/nvim"
        );
        println!("Sharing: {}", share_line(cfg));
        return Ok(());
    }
    let last = o.last_sync.map(|t| {
        let (d, h) = util::local_datetime(t);
        format!("{d} {h}")
    });
    println!(
        "\x1b[1mdotfiles\x1b[0m  via {} · last sync {}",
        o.host,
        last.unwrap_or_else(|| "never".into())
    );
    println!("Sharing: {}", share_line(cfg));
    if let Some(e) = &o.last_error {
        println!("\x1b[31merror\x1b[0m   {e}");
    }
    if o.entries.is_empty() {
        println!("\nNothing is synced yet: devcmd dotfiles add <path>");
    }
    for e in &o.entries {
        println!("\n  ~/{e}");
        for f in o.files.iter().filter(|f| &f.entry == e) {
            let state = match f.state {
                FileState::Conflict => format!("{YELLOW}{}{RESET}", f.state.label()),
                FileState::Synced => format!("{GREEN}{}{RESET}", f.state.label()),
                FileState::Missing => format!("{DIM}{}{RESET}", f.state.label()),
                s => s.label().to_string(),
            };
            let variant = f
                .active()
                .map(|v| format!(" {DIM}[{v}]{RESET}"))
                .unwrap_or_default();
            let name = if e.ends_with('/') {
                f.rel.strip_prefix(e.as_str()).unwrap_or(&f.rel)
            } else {
                f.rel.as_str()
            };
            println!("    {name:<32}{variant} {state}");
        }
    }
    for (p, why) in &o.skipped {
        println!("  {DIM}– ~/{p}: {why}{RESET}");
    }
    let n = o.conflicts.len();
    if n > 0 {
        println!("\n{YELLOW}{n} conflict(s){RESET} – devcmd dotfiles resolve");
    }
    Ok(())
}

/// A conflict by id, or the difference between the synced and the local files.
fn diff(cfg: &Config, home: &Path, target: Option<String>) -> Result<()> {
    let v = vault(cfg).ok_or_else(|| anyhow!("no dotfiles are synced"))?;
    if let Some(t) = &target
        && let Some(c) = conflicts::list(&v.path)
            .into_iter()
            .find(|c| c.id.starts_with(t.as_str()))
    {
        return conflicts::print_diff(&v, &c, true);
    }
    let only = target.as_deref().map(|t| rel_arg(home, t)).transpose()?;
    let ctx = Ctx::new(cfg)?;
    let entries = read_manifest(&ctx.store);
    let mut skipped = Vec::new();
    let here = home_files(home, &entries, &mut skipped);
    let store = store_files(&ctx.store, &ctx.dev);
    let mut any = false;
    let rels: BTreeSet<&String> = here
        .keys()
        .chain(store.keys())
        .filter(|r| covered(&entries, r))
        .filter(|r| {
            only.as_ref()
                .is_none_or(|o| *r == o || r.starts_with(&format!("{o}/")))
        })
        .collect();
    for rel in rels {
        let synced = store
            .get(rel)
            .map(|s| ctx.store.join(s))
            .unwrap_or_else(|| PathBuf::from("/dev/null"));
        let local = here
            .get(rel)
            .cloned()
            .unwrap_or_else(|| PathBuf::from("/dev/null"));
        if fs::read(&synced).ok() == fs::read(&local).ok() {
            continue;
        }
        any = true;
        println!("\x1b[1m~/{rel}\x1b[0m  {DIM}synced → this device{RESET}");
        let out = std::process::Command::new("git")
            .args([
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--color=always",
                "--",
            ])
            .arg(&synced)
            .arg(&local)
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for l in text.lines().skip_while(|l| !l.contains("@@")) {
            println!("  {l}");
        }
        println!();
    }
    if !any {
        println!("{GREEN}✓{RESET} No differences.");
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_list() {
        for no in [
            ".ssh/id_ed25519",
            ".ssh/known_hosts",
            ".gnupg/pubring.kbx",
            ".aws/credentials",
            ".netrc",
            ".git-credentials",
            ".config/devcmd/config.toml",
            ".env",
            "work/key.pem",
            "id_rsa",
            ".zsh_history",
            ".config/nvim/.git/config",
        ] {
            assert!(denied(no).is_some(), "{no}");
        }
        assert!(
            denied(".config/devcmd").is_some()
                && denied(".config/devcmd/lua/x.txt").is_some()
                && denied(".config/devcmd/lua/.git/x.lua").is_some()
        );
        for ok in [
            ".gitconfig",
            ".zshrc",
            ".ssh/config",
            ".config/nvim/init.lua",
            ".ssh_id.pub",
            "id_rsa.pub",
            ".config/devcmd/init.lua",
            ".config/devcmd/lua",
            ".config/devcmd/lua/plugins/git.lua",
            "Library/Application Support/devcmd/init.lua",
        ] {
            assert!(denied(ok).is_none(), "{ok}");
        }
        assert!(private_key(b"x\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc"));
        assert!(!private_key(b"[user]\n  name = me\n"));
    }

    #[test]
    fn store_names_and_variants() {
        assert_eq!(
            store_rel(".config/git/.gitignore", Some("os.linux")),
            "home/.config/git/dot_gitignore##os.linux"
        );
        assert_eq!(
            parse_store_rel("home/.config/git/dot_gitignore##os.linux"),
            Some((".config/git/.gitignore".into(), Some("os.linux".into())))
        );
        assert_eq!(
            parse_store_rel("home/.zshrc"),
            Some((".zshrc".into(), None))
        );
        assert_eq!(parse_store_rel("paths.txt"), None);
        let mac = Device {
            os: "macos".into(),
            host: "mbp".into(),
        };
        assert_eq!(mac.rank(Some("os.macos")), Some(1));
        assert_eq!(mac.rank(Some("host.MBP")), Some(2));
        assert_eq!(mac.rank(Some("os.linux")), None);
        assert_eq!(mac.rank(Some("weird")), None);
        assert!(covered(
            &[".config/nvim/".into(), ".zshrc".into()],
            ".config/nvim/lua/a.lua"
        ));
        assert!(!covered(&[".zshrc".into()], ".zshrc.local"));
        // Same id as `git hash-object`.
        assert_eq!(
            blob_id(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    struct Dev {
        ctx: Ctx,
    }

    fn device(root: &Path, name: &str, os: &str, remote: &Path) -> Dev {
        let home = root.join(name).join("home");
        let store = root.join(name).join("store");
        fs::create_dir_all(&home).unwrap();
        sync::setup(&store, &remote.to_string_lossy(), name).unwrap();
        let vault = VaultConfig {
            name: NAME.into(),
            path: store.clone(),
            remote: remote.to_string_lossy().into(),
        };
        Dev {
            ctx: Ctx {
                home,
                store,
                device: name.into(),
                dev: Device {
                    os: os.into(),
                    host: name.into(),
                },
                vault: Some(vault),
            },
        }
    }

    impl Dev {
        fn write(&self, rel: &str, text: &str) {
            let p = self.ctx.home.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fn read(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.ctx.home.join(rel)).ok()
        }
        fn round(&self) -> Report {
            let r = round(&self.ctx).unwrap();
            assert!(r.error.is_none(), "{:?}", r.error);
            r
        }
    }

    #[test]
    fn two_devices() {
        let root = std::env::temp_dir().join(format!("devcmd-dotfiles-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let remote = root.join("remote.git");
        fs::create_dir_all(&root).unwrap();
        sync::git(
            &root,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                &remote.to_string_lossy(),
            ],
        )
        .unwrap();
        let a = device(&root, "linuxbox", "linux", &remote);
        let b = device(&root, "mbp", "macos", &remote);

        // A starts: a file, a folder, a secret inside the folder and a link out of home.
        a.write(".gitconfig", "[user]\n\tname = me\n");
        a.write(".config/nvim/init.lua", "set number\n");
        a.write(".config/nvim/lua/keys.lua", "map\n");
        a.write(".config/nvim/secret.pem", "x");
        a.write(".zshenv", "export LINUX=1\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hostname", a.ctx.home.join(".config/nvim/outside"))
            .unwrap();
        a.round();
        add_entries(
            &a.ctx,
            &[(".gitconfig".into(), false), (".config/nvim".into(), true)],
            None,
        )
        .unwrap();
        add_entries(&a.ctx, &[(".zshenv".into(), false)], Some("os.linux")).unwrap();
        let r = a.round();
        assert!(
            r.sent.contains(&".gitconfig".to_string())
                && r.sent.contains(&".config/nvim/lua/keys.lua".to_string()),
            "{r:?}"
        );
        assert!(
            r.skipped.iter().any(|(p, _)| p.ends_with("secret.pem")),
            "{r:?}"
        );
        assert!(!a.ctx.store.join("home/.config/nvim/secret.pem").exists());
        #[cfg(unix)]
        assert!(
            r.skipped.iter().any(|(p, _)| p.ends_with("outside")),
            "{r:?}"
        );

        // B joins with a different .gitconfig: kept, recorded as a conflict; the rest arrives.
        b.write(".gitconfig", "[user]\n\tname = other\n");
        b.write(".zshenv", "export MAC=1\n");
        let r = b.round();
        assert_eq!(r.conflicts, vec![".gitconfig".to_string()], "{r:?}");
        assert_eq!(b.read(".gitconfig").unwrap(), "[user]\n\tname = other\n");
        assert_eq!(b.read(".config/nvim/init.lua").unwrap(), "set number\n");
        // The linux variant is not for the Mac: its own file was sent as the plain version.
        assert_eq!(b.read(".zshenv").unwrap(), "export MAC=1\n");
        // Resolving with the synced version brings it into home.
        let c = conflicts::list(&b.ctx.store).pop().unwrap();
        conflicts::apply(
            b.ctx.vault.as_ref().unwrap(),
            &c,
            conflicts::Choice::Current,
            None,
            "mbp",
        )
        .unwrap();
        b.round();
        assert_eq!(b.read(".gitconfig").unwrap(), "[user]\n\tname = me\n");

        // Edits in different places on both devices are merged.
        a.write(".config/nvim/init.lua", "set number\nset relativenumber\n");
        b.write(".config/nvim/lua/keys.lua", "map\nmap2\n");
        a.round();
        b.round();
        a.round();
        assert_eq!(a.read(".config/nvim/lua/keys.lua").unwrap(), "map\nmap2\n");
        assert_eq!(
            b.read(".config/nvim/init.lua").unwrap(),
            "set number\nset relativenumber\n"
        );
        // A's variant stays on A.
        assert_eq!(a.read(".zshenv").unwrap(), "export LINUX=1\n");

        // A deletion inside a synced folder travels; `remove` keeps the files.
        fs::remove_file(a.ctx.home.join(".config/nvim/lua/keys.lua")).unwrap();
        a.round();
        b.round();
        assert!(b.read(".config/nvim/lua/keys.lua").is_none());
        remove_entries(&a.ctx, &[".config/nvim".into()]).unwrap();
        a.round();
        b.round();
        assert!(
            b.read(".config/nvim/init.lua").is_some() && a.read(".config/nvim/init.lua").is_some()
        );
        assert!(!b.ctx.store.join("home/.config/nvim/init.lua").exists());

        // A store entry that points at keys is never written to home.
        put(&a.ctx.store, "home/.ssh/authorized_keys", b"evil", None).unwrap();
        let mut m = read_manifest(&a.ctx.store);
        m.push(".ssh/".into());
        write_manifest(&a.ctx.store, &m).unwrap();
        a.round();
        b.round();
        assert!(b.read(".ssh/authorized_keys").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_from_the_user() {
        let home =
            std::env::temp_dir().join(format!("devcmd-dotfiles-home-{}", std::process::id()));
        fs::create_dir_all(home.join(".config")).unwrap();
        assert_eq!(
            rel_arg(&home, &format!("{}/.config/../.zshrc", home.display())).unwrap(),
            ".zshrc"
        );
        assert!(rel_arg(&home, "/etc/passwd").is_err());
        assert!(rel_arg(&home, &home.display().to_string()).is_err());
        assert!(rel_arg(&home, &format!("{}/.ssh/id_rsa", home.display())).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", home.join(".etc")).unwrap();
            assert!(rel_arg(&home, &format!("{}/.etc", home.display())).is_err());
            assert!(target(&home, ".etc/passwd").is_err());
        }
        assert!(target(&home, ".config/x").is_ok());
        let _ = fs::remove_dir_all(&home);
    }
}
