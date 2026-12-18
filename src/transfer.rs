//! `devcmd send` (files and folders to another device's download folder) and
//! `devcmd clip` (clipboard between devices, optionally kept in sync).

use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use tiny_http::{Method, Request, Response};

use crate::build::{self, Http};
use crate::config::{Config, Peer, ShareKind};
use crate::{notify, peers, server, sysinfo, util};

const MAX_CLIP: u64 = 16 * 1024 * 1024;

/// The paired device to talk to: the named one, or the only one.
pub fn pick_peer(cfg: &Config, to: Option<&str>) -> Result<Peer> {
    match to {
        Some(s) => cfg.peer(s).cloned().ok_or_else(|| anyhow!("'{s}' is not paired – see `devcmd devices`")),
        None => match cfg.peers.as_slice() {
            [] => bail!("no paired device – run `devcmd pair` on the other device and `devcmd pair <code>` here"),
            [p] => Ok(p.clone()),
            ps => bail!("which device? --to {}", ps.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>().join(" | ")),
        },
    }
}

/// The peer's endpoint, looking for it at its other addresses when needed.
fn reach(cfg: &mut Config, p: &Peer) -> Result<crate::tls::Endpoint> {
    let current = cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone());
    if !current.addr.is_empty() && peers::info_at(cfg, &current, &current.addr, Duration::from_secs(4)).is_ok() {
        return Ok(peers::endpoint(cfg, Some(&current)));
    }
    peers::refresh(cfg);
    let current = cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone());
    if current.addr.is_empty() || peers::info_at(cfg, &current, &current.addr, Duration::from_secs(4)).is_err() {
        let hint = if current.mac.is_empty() { "" } else { " – asleep? devcmd wake " };
        bail!("{} is not reachable{hint}{}", current.name, if hint.is_empty() { "" } else { current.slug.as_str() });
    }
    Ok(peers::endpoint(cfg, Some(&current)))
}

// ---------------------------------------------------------------- send

/// `devcmd send <paths…> [--to device]`
pub fn send(paths: Vec<PathBuf>, to: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let peer = pick_peer(&cfg, to.as_deref())?;
    if paths.is_empty() {
        bail!("nothing to send");
    }
    // (archive name, path on disk, size, executable)
    let mut entries: Vec<(String, PathBuf, u64, bool)> = Vec::new();
    for p in &paths {
        let meta = fs::metadata(p).with_context(|| format!("{}", p.display()))?;
        let p = p.canonicalize()?;
        let base = p.file_name().map(|n| n.to_string_lossy().to_string()).ok_or_else(|| anyhow!("cannot send {}", p.display()))?;
        if meta.is_dir() {
            let parent = p.parent().unwrap_or(Path::new("/")).to_path_buf();
            let mut found = Vec::new();
            build::walk_files(&p, &|n| n == ".git", &mut found);
            found.sort();
            for f in found {
                let Some(name) = build::rel_name(&parent, &f) else { continue };
                let Ok(m) = fs::metadata(&f) else { continue };
                entries.push((name, f, m.len(), build::is_exec(&m)));
            }
        } else {
            entries.push((base, p.clone(), meta.len(), build::is_exec(&meta)));
        }
    }
    if entries.is_empty() {
        bail!("no files in {}", paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    }
    let total: u64 = entries.iter().map(|e| e.2).sum();
    let len: u64 = entries.iter().map(|e| build::entry_len(&e.0, e.2)).sum();
    let ep = reach(&mut cfg, &peer)?;
    let http = Http { ep };
    let what = if entries.len() == 1 { entries[0].0.clone() } else { format!("{} files", entries.len()) };
    eprintln!("\x1b[1;34m▶\x1b[0m Sending \x1b[1m{what}\x1b[0m ({}) to \x1b[1m{}\x1b[0m", sysinfo::human_bytes(total), peer.name);

    let started = Instant::now();
    let mut s = http.send("POST", "/api/send", "application/octet-stream", len)?;
    {
        let progress = io::stderr().is_terminal();
        let mut w = Progress { inner: io::BufWriter::with_capacity(256 * 1024, &mut s), done: 0, total: len, last: Instant::now(), show: progress };
        for (name, path, size, exec) in &entries {
            build::write_entry(&mut w, name, *exec, *size, File::open(path)?)?;
        }
        w.inner.flush()?;
        if progress {
            eprint!("\r\x1b[K");
        }
    }
    let (status, mut body) = Http::receive(s, Duration::from_secs(300))?;
    let mut text = Vec::new();
    body.read_to_end(&mut text)?;
    match status {
        200 => {}
        404 => bail!("{} runs an older devcmd without `send` – update it (devcmd update --all)", peer.name),
        403 => bail!("{}", String::from_utf8_lossy(&text).trim()),
        _ => bail!("{}", build::error_text(status, &text)),
    }
    let saved: Vec<String> = serde_json::from_slice(&text).unwrap_or_default();
    let secs = started.elapsed().as_secs_f64().max(0.001);
    println!("\x1b[32m✓\x1b[0m Sent to {} \x1b[2m({}/s)\x1b[0m", peer.name, sysinfo::human_bytes((total as f64 / secs) as u64));
    for s in saved {
        println!("  {s}");
    }
    Ok(())
}

struct Progress<W: Write> {
    inner: W,
    done: u64,
    total: u64,
    last: Instant,
    show: bool,
}

impl<W: Write> Write for Progress<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.done += n as u64;
        if self.show && self.last.elapsed() > Duration::from_millis(200) {
            self.last = Instant::now();
            eprint!("\r\x1b[K  {} / {} ({}%)", sysinfo::human_bytes(self.done), sysinfo::human_bytes(self.total), self.done * 100 / self.total.max(1));
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Where received files go.
pub fn download_dir(cfg: &Config) -> PathBuf {
    cfg.files.dir.clone().or_else(dirs::download_dir).or_else(|| dirs::home_dir().map(|h| h.join("Downloads"))).unwrap_or_else(|| PathBuf::from("."))
}

/// `name`, or `name (2)`, `name (3)` … whichever does not exist yet.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).expect("a free name")
}

fn receive_files(r: &mut impl Read, dir: &Path) -> Result<Vec<String>> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Unpack next to the target (same file system), then move into place.
    let tmp = dir.join(format!(".devcmd-incoming-{}", util::random_token().chars().take(8).collect::<String>()));
    fs::create_dir_all(&tmp)?;
    let result = (|| -> Result<Vec<String>> {
        let mut tops: Vec<String> = Vec::new();
        while let Some((name, exec, size)) = build::read_entry_header(r)? {
            build::extract_entry(r, &tmp, &name, exec, size)?;
            let top = name.split('/').next().unwrap_or(&name).to_string();
            if !tops.contains(&top) {
                tops.push(top);
            }
        }
        let mut saved = Vec::new();
        for top in tops {
            let to = unique(dir, &top);
            fs::rename(tmp.join(&top), &to)?;
            saved.push(to.display().to_string());
        }
        Ok(saved)
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

// ---------------------------------------------------------------- clipboard

/// The last text that crossed devices (set by sync or received), so that sync
/// does not send it straight back.
static LAST: Mutex<Option<u64>> = Mutex::new(None);

fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Services may start without the desktop session's variables.
fn session_env(c: &mut Command) {
    if cfg!(target_os = "linux") {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe_uid()));
        if std::env::var_os("WAYLAND_DISPLAY").is_none() && Path::new(&runtime).join("wayland-0").exists() {
            c.env("WAYLAND_DISPLAY", "wayland-0").env("XDG_RUNTIME_DIR", &runtime);
        }
        if std::env::var_os("DISPLAY").is_none() {
            c.env("DISPLAY", ":0");
        }
    }
}

fn unsafe_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid cannot fail.
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(format!("/run/user/{}", unsafe_uid()))).join("wayland-0").exists()
}

fn clip_tools(read: bool) -> Vec<(&'static str, &'static [&'static str])> {
    if cfg!(target_os = "macos") {
        return vec![if read { ("pbpaste", &[][..]) } else { ("pbcopy", &[][..]) }];
    }
    let mut t: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if wayland() {
        t.push(if read { ("wl-paste", &["--no-newline"][..]) } else { ("wl-copy", &[][..]) });
    }
    t.push(if read { ("xclip", &["-selection", "clipboard", "-o"][..]) } else { ("xclip", &["-selection", "clipboard"][..]) });
    t.push(if read { ("xsel", &["--clipboard", "--output"][..]) } else { ("xsel", &["--clipboard", "--input"][..]) });
    t
}

pub fn get_clipboard() -> Result<String> {
    for (cmd, args) in clip_tools(true) {
        let mut c = Command::new(cmd);
        c.args(args).stdin(Stdio::null()).stderr(Stdio::null());
        session_env(&mut c);
        if let Ok(out) = c.output() {
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).to_string());
            }
            // wl-paste: exit 1 with an empty clipboard.
            if cmd == "wl-paste" {
                return Ok(String::new());
            }
        }
    }
    bail!("no clipboard tool found – install wl-clipboard (Wayland) or xclip (X11)")
}

pub fn set_clipboard(text: &str) -> Result<()> {
    for (cmd, args) in clip_tools(false) {
        let mut c = Command::new(cmd);
        // wl-copy and xclip stay in the background to serve the clipboard.
        c.args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        session_env(&mut c);
        let Ok(mut child) = c.spawn() else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        if child.wait()?.success() {
            *LAST.lock().unwrap() = Some(hash(text));
            return Ok(());
        }
    }
    bail!("no clipboard tool found – install wl-clipboard (Wayland) or xclip (X11)")
}

/// `devcmd clip --to <device>` / `--from <device>`
pub fn clip(to: Option<String>, from: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    match (to, from) {
        (Some(_), Some(_)) => bail!("either --to or --from"),
        (None, None) => bail!("devcmd clip --to <device>   (this clipboard or stdin to the device)\n       devcmd clip --from <device> (its clipboard here, or to stdout when piped)"),
        (Some(to), None) => {
            let peer = pick_peer(&cfg, Some(&to))?;
            let text = if io::stdin().is_terminal() {
                get_clipboard()?
            } else {
                let mut t = String::new();
                io::stdin().take(MAX_CLIP).read_to_string(&mut t)?;
                t
            };
            if text.is_empty() {
                bail!("the clipboard is empty");
            }
            let ep = reach(&mut cfg, &peer)?;
            let (status, body) = server::http("POST", &ep, "/api/clip", Some(&serde_json::to_string(&text)?), Duration::from_secs(10))?;
            clip_status(&peer, status, &body)?;
            println!("\x1b[32m✓\x1b[0m Copied {} to the clipboard of {}.", chars(&text), peer.name);
        }
        (None, Some(from)) => {
            let peer = pick_peer(&cfg, Some(&from))?;
            let ep = reach(&mut cfg, &peer)?;
            let (status, body) = server::http("GET", &ep, "/api/clip", None, Duration::from_secs(10))?;
            clip_status(&peer, status, &body)?;
            let text: String = serde_json::from_str(&body)?;
            if !io::stdout().is_terminal() {
                io::stdout().write_all(text.as_bytes())?;
                return Ok(());
            }
            set_clipboard(&text)?;
            println!("\x1b[32m✓\x1b[0m Copied {} from {} to this clipboard.", chars(&text), peer.name);
        }
    }
    Ok(())
}

fn chars(t: &str) -> String {
    match t.chars().count() {
        1 => "1 character".into(),
        n => format!("{n} characters"),
    }
}

fn clip_status(peer: &Peer, status: u16, body: &str) -> Result<()> {
    match status {
        200 => Ok(()),
        404 => bail!("{} runs an older devcmd without `clip` – update it (devcmd update --all)", peer.name),
        _ => bail!("{}", build::error_text(status, body.as_bytes())),
    }
}

/// Background clipboard sync of the daemon: sends local changes to the paired
/// devices that accept them (`[clipboard] sync = true`).
pub fn sync_loop(log: impl Fn(String) + Send + 'static) {
    std::thread::spawn(move || {
        let mut cfg = Config::load().unwrap_or_default();
        let mut loaded = Instant::now();
        let mut prev: Option<u64> = None;
        let mut warned = false;
        loop {
            std::thread::sleep(Duration::from_millis(1500));
            if loaded.elapsed() > Duration::from_secs(10) {
                cfg = Config::load().unwrap_or(cfg);
                loaded = Instant::now();
            }
            if !cfg.clipboard.sync || cfg.peers.is_empty() {
                prev = None;
                continue;
            }
            let text = match get_clipboard() {
                Ok(t) => t,
                Err(e) => {
                    if !warned {
                        log(format!("clipboard sync: {e:#}"));
                        warned = true;
                    }
                    continue;
                }
            };
            let h = hash(&text);
            // First look, unchanged, empty or just received: nothing to send.
            let first = prev.is_none();
            if prev == Some(h) || text.is_empty() || text.len() as u64 > MAX_CLIP {
                prev = Some(h);
                continue;
            }
            prev = Some(h);
            if first || *LAST.lock().unwrap() == Some(h) {
                continue;
            }
            *LAST.lock().unwrap() = Some(h);
            let body = serde_json::to_string(&text).unwrap_or_default();
            for p in cfg.peers.iter().filter(|p| !p.addr.is_empty()) {
                let (cfg, body, p) = (cfg.clone(), body.clone(), p.clone());
                std::thread::spawn(move || {
                    let _ = server::http("POST", &peers::endpoint(&cfg, Some(&p)), "/api/clip?sync=1", Some(&body), Duration::from_secs(5));
                });
            }
        }
    });
}

// ---------------------------------------------------------------- server side

/// `/api/send` and `/api/clip` (the request is already authenticated).
pub fn serve(mut req: Request, path: &str, query: &str, own_token: Option<&str>, password: Option<String>, log: &dyn Fn(String)) -> Result<()> {
    let Some(client) = build::requester(own_token, password.as_deref()) else {
        return reply(req, 403, "only for paired devices\n");
    };
    let cfg = Config::load().unwrap_or_default();
    let peer_name = cfg.peers.iter().find(|p| p.id == client).map(|p| p.name.clone()).unwrap_or_else(|| cfg.device_name());
    match (req.method().clone(), path) {
        (Method::Post, "/api/send") => {
            if !cfg.allows(ShareKind::Files, &client) {
                return reply(req, 403, format!("{} does not accept files – run `devcmd allow files` there\n", cfg.device_name()));
            }
            let dir = download_dir(&cfg);
            match receive_files(&mut req.as_reader(), &dir) {
                Ok(saved) => {
                    let names: Vec<String> = saved.iter().map(|s| Path::new(s).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()).collect();
                    log(format!("{peer_name} sent {}", names.join(", ")));
                    crate::audit::record(&client, "files", &format!("received {}", names.join(", ")));
                    let body = match names.as_slice() {
                        [one] => format!("{one} → {}", dir.display()),
                        many => format!("{} items → {}", many.len(), dir.display()),
                    };
                    notify::send(&format!("devcmd · from {peer_name}"), &body);
                    req.respond(Response::from_string(serde_json::to_string(&saved)?))?;
                    Ok(())
                }
                Err(e) => reply(req, 400, format!("{e:#}\n")),
            }
        }
        (method, "/api/clip") => {
            let sync = query.split('&').any(|kv| kv == "sync=1");
            // Sync only reaches devices that keep their clipboard in sync themselves.
            if !cfg.allows(ShareKind::Clipboard, &client) || (sync && !cfg.clipboard.sync) {
                return reply(req, 403, format!("{} does not share its clipboard – run `devcmd allow clipboard` there\n", cfg.device_name()));
            }
            if method == Method::Get {
                return match get_clipboard() {
                    Ok(t) => {
                        log(format!("{peer_name} read the clipboard"));
                        crate::audit::record(&client, "clipboard", if sync { "read (sync)" } else { "read" });
                        req.respond(Response::from_string(serde_json::to_string(&t)?))?;
                        Ok(())
                    }
                    Err(e) => reply(req, 500, format!("{e:#}\n")),
                };
            }
            let mut body = String::new();
            req.as_reader().take(MAX_CLIP * 2).read_to_string(&mut body)?;
            let Ok(text) = serde_json::from_str::<String>(&body) else {
                return reply(req, 400, "invalid request\n");
            };
            match set_clipboard(&text) {
                Ok(()) => {
                    if !sync {
                        log(format!("{peer_name} set the clipboard"));
                    }
                    crate::audit::record(&client, "clipboard", if sync { "set (sync)" } else { "set" });
                    reply(req, 200, "")
                }
                Err(e) => reply(req, 500, format!("{e:#}\n")),
            }
        }
        _ => reply(req, 404, "not found\n"),
    }
}

fn reply(req: Request, code: u16, text: impl Into<String>) -> Result<()> {
    req.respond(Response::from_string(text.into()).with_status_code(code))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_and_receive() {
        let dir = std::env::temp_dir().join(format!("devcmd-recv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "old").unwrap();
        assert_eq!(unique(&dir, "a.txt"), dir.join("a (2).txt"));
        assert_eq!(unique(&dir, "b"), dir.join("b"));

        let mut archive = Vec::new();
        build::write_entry(&mut archive, "a.txt", false, 3, &b"new"[..]).unwrap();
        build::write_entry(&mut archive, "folder/x/y.txt", false, 2, &b"hi"[..]).unwrap();
        build::write_entry(&mut archive, "folder/z", true, 0, &b""[..]).unwrap();
        let saved = receive_files(&mut &archive[..], &dir).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(fs::read_to_string(dir.join("a (2).txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dir.join("folder/x/y.txt")).unwrap(), "hi");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "old");
        // Path escapes are refused.
        let mut bad = Vec::new();
        build::write_entry(&mut bad, "../evil", false, 1, &b"x"[..]).unwrap();
        assert!(receive_files(&mut &bad[..], &dir).is_err());
        assert!(!dir.parent().unwrap().join("evil").exists());
        assert!(fs::read_dir(&dir).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".devcmd-incoming")));
        let _ = fs::remove_dir_all(&dir);
    }
}
