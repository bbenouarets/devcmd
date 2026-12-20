//! Remote file browser: `devcmd ls <device>:<path>`, `devcmd fetch
//! <device>:<path> [dest]` and the TUI's file browser. The other device lists
//! and sends files of its home directory – only to paired devices it shares
//! `browse` with (`devcmd allow browse`), never outside the home directory
//! (symlinks included), never devcmd's own keys and tokens, SSH or GPG keys,
//! and hidden files only with `[browse] hidden = true`.

use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Request, Response};

use crate::build::{self, Http};
use crate::config::{Config, Peer, ShareKind};
use crate::{peers, sysinfo};

/// One entry of a listed folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    /// A symlink (folders behind it can be opened if they stay in the home directory).
    pub link: bool,
    /// Bytes (files only).
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
}

/// A listed folder: `path` relative to the home directory ("" = home).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
}

// ---------------------------------------------------------------- paths

/// Folders below home that macOS guards with a permission prompt – a prompt on
/// a screen nobody looks at would block the request.
fn guarded(home: &Path) -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    [
        "Desktop",
        "Documents",
        "Downloads",
        "Movies",
        "Music",
        "Pictures",
        "Library/Containers",
        "Library/Group Containers",
        "Library/Mobile Documents",
        "Library/CloudStorage",
        "Library/Mail",
        "Library/Messages",
        "Library/Safari",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect()
}

/// Never handed out: devcmd's own config (tokens) and data (keys, vault
/// state), SSH/GPG keys and the macOS keychains.
pub(crate) fn secret(home: &Path, p: &Path) -> bool {
    let mut never: Vec<PathBuf> = vec![
        home.join(".ssh"),
        home.join(".gnupg"),
        home.join("Library/Keychains"),
        home.join(".config/devcmd"),
        home.join(".local/share/devcmd"),
    ];
    if let Some(d) = Config::path().parent() {
        never.push(d.to_path_buf());
    }
    if let Some(d) = dirs::data_dir() {
        never.push(d.join("devcmd"));
    }
    never
        .iter()
        .any(|n| p.starts_with(n) || fs::canonicalize(n).is_ok_and(|c| p.starts_with(c)))
}

/// What may be read here: `rel` (relative to `home`, `~/…` or absolute inside
/// it) resolved to a real path inside the home directory.
pub(crate) fn resolve(
    home: &Path,
    rel: &str,
    hidden: bool,
    allow_guarded: bool,
) -> Result<PathBuf> {
    let rel = rel.trim();
    let rel = rel
        .strip_prefix('~')
        .map(|r| r.trim_start_matches('/'))
        .unwrap_or(rel);
    let rel_path = Path::new(rel);
    let joined = if rel_path.is_absolute() {
        rel_path.to_path_buf()
    } else {
        home.join(rel_path)
    };
    // No "..": what is asked for must be what is read.
    if joined
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        bail!("'..' is not allowed – give a path inside the home directory");
    }
    let real_home = fs::canonicalize(home)?;
    let inside = joined
        .strip_prefix(home)
        .map(|r| r.to_path_buf())
        .or_else(|_| joined.strip_prefix(&real_home).map(|r| r.to_path_buf()))
        .map_err(|_| anyhow!("only the home directory can be browsed"))?;
    if !hidden
        && inside
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        bail!("hidden files are not shared here ([browse] hidden = true on that device)");
    }
    let real = fs::canonicalize(&joined).map_err(|e| anyhow!("{rel}: {e}"))?;
    // Symlinks must not lead out of the home directory.
    if !real.starts_with(&real_home) {
        bail!("{rel} points outside the home directory");
    }
    if secret(&real_home, &real) || secret(home, &joined) {
        bail!("{rel} is not shared (keys and tokens)");
    }
    if !allow_guarded
        && guarded(&real_home)
            .iter()
            .chain(guarded(home).iter())
            .any(|g| real.starts_with(g))
    {
        bail!(
            "macOS guards {rel} with a permission prompt – allow it there with [browse] guarded = true"
        );
    }
    Ok(real)
}

fn rel_of(home: &Path, p: &Path) -> String {
    let real_home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    p.strip_prefix(&real_home)
        .or_else(|_| p.strip_prefix(home))
        .map(|r| r.display().to_string())
        .unwrap_or_default()
}

/// The entries of `dir`, folders first.
pub(crate) fn list_dir(dir: &Path, hidden: bool) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        let link = meta.file_type().is_symlink();
        // A link counts as a folder if it points to one.
        let target = if link {
            fs::metadata(e.path()).ok()
        } else {
            Some(meta.clone())
        };
        let dir = target.as_ref().is_some_and(|m| m.is_dir());
        let size = if dir {
            0
        } else {
            target.as_ref().map(|m| m.len()).unwrap_or(0)
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(Entry {
            name,
            dir,
            link,
            size,
            modified,
        });
    }
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

/// Files below `root` for the archive (name relative to root's parent), without
/// following symlinks and without hidden or secret ones.
fn files_of(root: &Path, home: &Path, hidden: bool) -> Vec<(String, PathBuf, u64, bool)> {
    let parent = root.parent().unwrap_or(Path::new("/")).to_path_buf();
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if secret(home, &p) {
            continue;
        }
        if meta.is_dir() {
            for e in fs::read_dir(&p).into_iter().flatten().flatten() {
                if !hidden && e.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                stack.push(e.path());
            }
        } else if meta.is_file()
            && let Some(name) = build::rel_name(&parent, &p)
        {
            out.push((name, p, meta.len(), build::is_exec(&meta)));
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------- server side

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        kv.split_once('=')
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| crate::server::percent_decode(v))
    })
}

/// `GET /api/files/list?path=…` and `GET /api/files/get?path=…`.
pub fn serve(
    req: Request,
    path: &str,
    query: &str,
    own_token: Option<&str>,
    password: Option<String>,
    log: &dyn Fn(String),
) -> Result<()> {
    let Some(client) = build::requester(own_token, password.as_deref()) else {
        return reply(req, 403, "only for paired devices\n");
    };
    let cfg = Config::load().unwrap_or_default();
    if !cfg.allows(ShareKind::Browse, &client) {
        return reply(
            req,
            403,
            format!(
                "{} does not share its files – run `devcmd allow browse` there\n",
                cfg.device_name()
            ),
        );
    }
    let peer_name = cfg
        .peers
        .iter()
        .find(|p| p.id == client)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| cfg.device_name());
    let Some(home) = dirs::home_dir() else {
        return reply(req, 500, "no home directory\n");
    };
    let rel = query_param(query, "path").unwrap_or_default();
    let target = match resolve(&home, &rel, cfg.browse.hidden, cfg.browse.guarded) {
        Ok(t) => t,
        Err(e) => return reply(req, 403, format!("{e:#}\n")),
    };
    crate::audit::record(
        &client,
        "browse",
        &format!(
            "{} ~/{rel}",
            if path.ends_with("/get") {
                "fetch"
            } else {
                "list"
            }
        ),
    );
    match path {
        "/api/files/list" => {
            if !target.is_dir() {
                return reply(req, 400, format!("{rel} is not a folder\n"));
            }
            match list_dir(&target, cfg.browse.hidden) {
                Ok(mut entries) => {
                    entries.retain(|e| !secret(&home, &target.join(&e.name)));
                    let listing = Listing {
                        path: rel_of(&home, &target),
                        entries,
                    };
                    req.respond(Response::from_string(serde_json::to_string(&listing)?))?;
                    Ok(())
                }
                Err(e) => reply(req, 500, format!("{e}\n")),
            }
        }
        "/api/files/get" => {
            let files = files_of(&target, &home, cfg.browse.hidden);
            if files.is_empty() {
                return reply(req, 404, format!("no files in {rel}\n"));
            }
            let len: u64 = files.iter().map(|f| build::entry_len(&f.0, f.2)).sum();
            log(format!("{peer_name} fetched ~/{}", rel_of(&home, &target)));
            let (r, mut w) = io::pipe()?;
            std::thread::spawn(move || {
                let mut w = io::BufWriter::with_capacity(256 * 1024, &mut w);
                for (name, p, size, exec) in &files {
                    // A file that changed size meanwhile would break the archive: stop.
                    let Ok(f) = fs::File::open(p) else { return };
                    if build::write_entry(&mut w, name, *exec, *size, f.take(*size)).is_err() {
                        return;
                    }
                }
                let _ = w.flush();
            });
            let header = Header::from_bytes("Content-Type", "application/octet-stream")
                .expect("valid header");
            req.respond(Response::new(
                200.into(),
                vec![header],
                r,
                Some(len as usize),
                None,
            ))?;
            Ok(())
        }
        _ => reply(req, 404, "not found\n"),
    }
}

fn reply(req: Request, code: u16, text: impl Into<String>) -> Result<()> {
    req.respond(Response::from_string(text.into()).with_status_code(code))?;
    Ok(())
}

// ---------------------------------------------------------------- client side

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// `mac:Projects/x` → (device, path).
pub fn split_spec(spec: &str) -> Result<(String, String)> {
    match spec.split_once(':') {
        Some((d, p)) if !d.is_empty() => Ok((d.to_string(), p.to_string())),
        _ => bail!(
            "give the device and a path: <device>:<path>, e.g. mac:Projects (mac: is the home directory)"
        ),
    }
}

fn endpoint(device: &str) -> Result<(Peer, crate::tls::Endpoint)> {
    let mut cfg = Config::load()?;
    let peer = cfg
        .peer(device)
        .cloned()
        .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    if peer.addr.is_empty() {
        bail!("{} is not reachable", peer.name);
    }
    let ep = peers::endpoint(&cfg, Some(&peer));
    Ok((peer, ep))
}

fn status_error(peer: &Peer, status: u16, body: &str) -> anyhow::Error {
    match status {
        404 if body.trim() == "not found" || body.is_empty() => anyhow!(
            "{} runs an older devcmd without the file browser – update it (devcmd update --all)",
            peer.name
        ),
        _ => anyhow!("{}", body.trim()),
    }
}

/// The listing of `path` on `device`.
pub fn list(device: &str, path: &str) -> Result<Listing> {
    let (peer, ep) = endpoint(device)?;
    let (status, body) = crate::server::http(
        "GET",
        &ep,
        &format!("/api/files/list?path={}", url_encode(path)),
        None,
        Duration::from_secs(20),
    )
    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    if status != 200 {
        return Err(status_error(&peer, status, &body));
    }
    Ok(serde_json::from_str(&body)?)
}

/// Downloads `path` of `device` (a file or a whole folder) into `dest`; the
/// saved paths. `progress(bytes so far, 0)` is called while it runs.
pub fn fetch_into(
    device: &str,
    path: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<String>> {
    let (peer, ep) = endpoint(device)?;
    let http = Http { ep };
    let s = http.send(
        "GET",
        &format!("/api/files/get?path={}", url_encode(path)),
        "application/octet-stream",
        0,
    )?;
    let (status, mut body) = Http::receive(s, Duration::from_secs(300))?;
    if status != 200 {
        let mut text = String::new();
        body.read_to_string(&mut text)?;
        return Err(status_error(&peer, status, &text));
    }
    let mut counted = Counting {
        inner: body,
        done: 0,
        progress,
        last: Instant::now(),
    };
    let saved = crate::transfer::receive_files(&mut counted, dest)?;
    (counted.progress)(counted.done, 0);
    Ok(saved)
}

struct Counting<'a, R: Read> {
    inner: R,
    done: u64,
    progress: &'a mut dyn FnMut(u64, u64),
    last: Instant,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        if self.last.elapsed() > Duration::from_millis(200) {
            self.last = Instant::now();
            (self.progress)(self.done, 0);
        }
        Ok(n)
    }
}

// ---------------------------------------------------------------- CLI

/// `devcmd ls <device>:<path>`
pub fn ls(spec: &str) -> Result<()> {
    let (device, path) = split_spec(spec)?;
    let l = list(&device, &path)?;
    let color = io::stdout().is_terminal();
    for e in &l.entries {
        let name = if e.dir {
            format!("{}/", e.name)
        } else {
            e.name.clone()
        };
        let name = if color && e.dir {
            format!("\x1b[1;34m{name}\x1b[0m")
        } else {
            name
        };
        let size = if e.dir {
            String::new()
        } else {
            sysinfo::human_bytes(e.size)
        };
        println!(
            "{size:>10}  {name}{}",
            if e.link { " \x1b[2m→\x1b[0m" } else { "" }
        );
    }
    if l.entries.is_empty() {
        eprintln!("\x1b[2m(empty)\x1b[0m");
    }
    Ok(())
}

/// `devcmd fetch <device>:<path> [dest]`
pub fn fetch(spec: &str, dest: Option<PathBuf>) -> Result<()> {
    let (device, path) = split_spec(spec)?;
    let dest = match dest {
        Some(d) => d,
        None => crate::transfer::download_dir(&Config::load()?),
    };
    let show = io::stderr().is_terminal();
    eprintln!("\x1b[1;34m▶\x1b[0m Fetching \x1b[1m{path}\x1b[0m from \x1b[1m{device}\x1b[0m");
    let started = Instant::now();
    let mut last = 0;
    let saved = fetch_into(&device, &path, &dest, &mut |done, _| {
        last = done;
        if show {
            eprint!("\r\x1b[K  {}", sysinfo::human_bytes(done));
        }
    })?;
    if show {
        eprint!("\r\x1b[K");
    }
    let secs = started.elapsed().as_secs_f64().max(0.001);
    println!(
        "\x1b[32m✓\x1b[0m Fetched \x1b[2m({}/s)\x1b[0m",
        sysinfo::human_bytes((last as f64 / secs) as u64)
    );
    for s in saved {
        println!("  {s}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devcmd-browse-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn resolve_stays_in_home() {
        let base = tmp("resolve");
        let home = base.join("home");
        fs::create_dir_all(home.join("code/app")).unwrap();
        fs::create_dir_all(home.join(".secret")).unwrap();
        fs::create_dir_all(base.join("outside")).unwrap();
        fs::write(base.join("outside/x"), "x").unwrap();
        std::os::unix::fs::symlink(base.join("outside"), home.join("escape")).unwrap();
        std::os::unix::fs::symlink(home.join("code"), home.join("code-link")).unwrap();
        let real_home = fs::canonicalize(&home).unwrap();

        assert_eq!(resolve(&home, "", false, false).unwrap(), real_home);
        assert_eq!(resolve(&home, "~", false, false).unwrap(), real_home);
        assert_eq!(
            resolve(&home, "~/code/app", false, false).unwrap(),
            real_home.join("code/app")
        );
        assert_eq!(
            resolve(&home, "code-link/app", false, false).unwrap(),
            real_home.join("code/app")
        );
        assert!(resolve(&home, "../outside", false, false).is_err());
        assert!(resolve(&home, "code/../../outside", false, false).is_err());
        assert!(
            resolve(&home, "escape", false, false).is_err(),
            "symlink out of home"
        );
        assert!(resolve(&home, "escape/x", false, false).is_err());
        assert!(resolve(&home, "/etc", false, false).is_err());
        assert!(resolve(&home, ".secret", false, false).is_err(), "hidden");
        assert!(resolve(&home, ".secret", true, false).is_ok());
        assert!(resolve(&home, &format!("{}/code", home.display()), false, false).is_ok());
        assert!(resolve(&home, "missing", false, false).is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn listing_and_archive() {
        let home = tmp("list");
        fs::create_dir_all(home.join("b-dir/sub")).unwrap();
        fs::write(home.join("a.txt"), "hello").unwrap();
        fs::write(home.join(".hidden"), "x").unwrap();
        fs::write(home.join("b-dir/sub/f"), "12").unwrap();
        fs::write(home.join("b-dir/.env"), "SECRET=1").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", home.join("b-dir/link")).unwrap();
        let l = list_dir(&home, false).unwrap();
        assert_eq!(
            l.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["b-dir", "a.txt"]
        );
        assert!(l[0].dir && !l[1].dir && l[1].size == 5);
        assert_eq!(list_dir(&home, true).unwrap().len(), 3);
        let listing = Listing {
            path: "x".into(),
            entries: l,
        };
        let back: Listing =
            serde_json::from_str(&serde_json::to_string(&listing).unwrap()).unwrap();
        assert_eq!(back, listing);

        // Folders: no hidden files, symlinks are not followed.
        let files = files_of(&home.join("b-dir"), &home, false);
        assert_eq!(
            files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
            ["b-dir/sub/f"]
        );
        assert_eq!(files_of(&home.join("b-dir"), &home, true).len(), 2);

        // Round trip through the archive format.
        let mut archive = Vec::new();
        for (name, p, size, exec) in &files {
            build::write_entry(&mut archive, name, *exec, *size, fs::File::open(p).unwrap())
                .unwrap();
        }
        let dest = tmp("dest");
        let saved = crate::transfer::receive_files(&mut &archive[..], &dest).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(fs::read_to_string(dest.join("b-dir/sub/f")).unwrap(), "12");
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&dest);
    }

    #[test]
    fn specs_and_encoding() {
        assert_eq!(
            split_spec("mac:Projects/x").unwrap(),
            ("mac".into(), "Projects/x".into())
        );
        assert_eq!(split_spec("mac:").unwrap(), ("mac".into(), String::new()));
        assert!(split_spec("Projects").is_err());
        assert_eq!(url_encode("a b/ä&c"), "a%20b/%C3%A4%26c");
        assert_eq!(
            crate::server::percent_decode(&url_encode("a b/ä&c")),
            "a b/ä&c"
        );
    }
}
