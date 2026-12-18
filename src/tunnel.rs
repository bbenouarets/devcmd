//! Tunnels through devcmd: remote Docker and port forwarding.
//!
//! The Docker engine and local services of a device stay private (Docker keeps
//! listening on its unix socket only). A paired device reaches them through
//! devcmd's own port, authenticated with the pairing token, and only after the
//! owner allowed it (`devcmd allow docker` / `devcmd allow ports`).
//!
//! `tiny_http` cannot split one connection into independent read and write
//! halves, so a tunnel uses two HTTP connections:
//! * `POST /api/tunnel/open?kind=…` – the server connects to the target and
//!   streams target → client on this response (first line: tunnel id)
//! * `POST /api/tunnel/up?id=…` with `Connection: Upgrade` – the raw request
//!   body is streamed client → target
//!
//! Both directions support half-close, which Docker's hijacked connections
//! (`exec -it`, `attach`, `logs -f`) rely on.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tiny_http::{Method, Request, Response};

use crate::config::{Config, Peer};
use crate::{peers, server, util};

/// What a device lets its paired devices reach (part of `/api/info`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Access {
    pub builds: bool,
    pub docker: bool,
    /// A Docker engine socket was found.
    pub docker_engine: bool,
    pub ports: bool,
}

pub fn local_access(cfg: &Config) -> Access {
    Access { builds: cfg.build.accept, docker: cfg.docker.accept, docker_engine: docker_socket().is_some(), ports: cfg.ports.accept }
}

/// The local Docker engine socket.
pub fn docker_socket() -> Option<PathBuf> {
    if let Ok(h) = std::env::var("DOCKER_HOST")
        && let Some(p) = h.strip_prefix("unix://")
    {
        return Some(PathBuf::from(p)).filter(|p| p.exists());
    }
    let mut candidates = vec![PathBuf::from("/var/run/docker.sock")];
    if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR") {
        candidates.push(PathBuf::from(r).join("docker.sock"));
    }
    if let Some(h) = dirs::home_dir() {
        for p in [".docker/run/docker.sock", ".colima/default/docker.sock", ".orbstack/run/docker.sock", ".rd/docker.sock"] {
            candidates.push(h.join(p));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

// ---------------------------------------------------------------- server side

enum Target {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

impl Target {
    fn try_clone(&self) -> io::Result<Target> {
        Ok(match self {
            Target::Tcp(s) => Target::Tcp(s.try_clone()?),
            #[cfg(unix)]
            Target::Unix(s) => Target::Unix(s.try_clone()?),
        })
    }
    fn shutdown(&self, how: Shutdown) {
        let _ = match self {
            Target::Tcp(s) => s.shutdown(how),
            #[cfg(unix)]
            Target::Unix(s) => s.shutdown(how),
        };
    }
}

impl Read for Target {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Target::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Target::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Target {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Target::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Target::Unix(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Tunnels whose upload connection has not arrived yet: id → (client, target).
static PENDING: Mutex<Vec<(String, String, Target)>> = Mutex::new(Vec::new());

fn take_pending(id: &str, client: &str) -> Option<Target> {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let i = p.iter().position(|(pid, c, _)| util::secure_eq(pid, id) && c == client)?;
    Some(p.remove(i).2)
}

fn reply(req: Request, code: u16, text: impl Into<String>) -> Result<()> {
    req.respond(Response::from_string(text.into()).with_status_code(code))?;
    Ok(())
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// Copies until EOF, flushing every chunk (interactive streams).
fn pump(mut from: impl Read, mut to: impl Write) -> io::Result<u64> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0;
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        to.flush()?;
        total += n as u64;
    }
}

/// Entry point for `/api/tunnel/*` (the request is already authenticated).
pub fn serve(mut req: Request, path: &str, query: &str, own_token: Option<&str>, password: Option<String>, log: &dyn Fn(String)) -> Result<()> {
    let Some(client) = crate::build::requester(own_token, password.as_deref()) else {
        return reply(req, 403, "tunnels are only available to paired devices\n");
    };
    if *req.method() != Method::Post {
        return reply(req, 405, "method not allowed\n");
    }
    let cfg = Config::load().unwrap_or_default();
    let local = client == "local";
    match path {
        "/api/tunnel/open" => {
            let kind = query_param(query, "kind").unwrap_or_default();
            let target = match kind {
                "docker" => {
                    if !local && !cfg.docker.accept {
                        return reply(req, 403, format!("{} does not share Docker – run `devcmd allow docker` there\n", cfg.device_name()));
                    }
                    #[cfg(unix)]
                    {
                        let Some(sock) = docker_socket() else {
                            return reply(req, 503, format!("no Docker engine is running on {}\n", cfg.device_name()));
                        };
                        match std::os::unix::net::UnixStream::connect(&sock) {
                            Ok(s) => Target::Unix(s),
                            Err(e) => return reply(req, 503, format!("cannot reach Docker on {} ({}): {e}\n", cfg.device_name(), sock.display())),
                        }
                    }
                    #[cfg(not(unix))]
                    return reply(req, 501, "sharing Docker is not supported on this platform yet\n");
                }
                "tcp" => {
                    if !local && !cfg.ports.accept {
                        return reply(req, 403, format!("{} does not share its ports – run `devcmd allow ports` there\n", cfg.device_name()));
                    }
                    let Some(port) = query_param(query, "port").and_then(|p| p.parse::<u16>().ok()).filter(|p| *p > 0) else {
                        return reply(req, 400, "invalid port\n");
                    };
                    // Only services of this device; never a relay into the network.
                    let conn = TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(3))
                        .or_else(|_| TcpStream::connect_timeout(&(std::net::Ipv6Addr::LOCALHOST, port).into(), Duration::from_secs(3)));
                    match conn {
                        Ok(s) => {
                            s.set_nodelay(true).ok();
                            Target::Tcp(s)
                        }
                        Err(e) => return reply(req, 502, format!("nothing listens on port {port} on {} ({e})\n", cfg.device_name())),
                    }
                }
                _ => return reply(req, 400, "unknown tunnel kind\n"),
            };
            let mut reader = target.try_clone()?;
            let closer = target.try_clone()?;
            let id = util::random_token();
            PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((id.clone(), client.clone(), target));
            // The upload connection must follow quickly.
            let wid = id.clone();
            let wclient = client.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(15));
                if let Some(t) = take_pending(&wid, &wclient) {
                    t.shutdown(Shutdown::Both);
                }
            });
            let mut out = req.into_writer();
            out.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n{id}\n").as_bytes())?;
            out.flush()?;
            if let Err(e) = pump(&mut reader, &mut out)
                && e.kind() != io::ErrorKind::BrokenPipe
                && e.kind() != io::ErrorKind::ConnectionReset
            {
                log(format!("tunnel ({kind}): {e}"));
            }
            // Target finished (or the client is gone): end both directions.
            closer.shutdown(Shutdown::Both);
            let _ = take_pending(&id, &client);
            Ok(())
        }
        "/api/tunnel/up" => {
            let id = query_param(query, "id").unwrap_or_default().to_string();
            let Some(mut target) = take_pending(&id, &client) else {
                return reply(req, 404, "unknown tunnel\n");
            };
            let _ = pump(req.as_reader(), &mut target);
            target.shutdown(Shutdown::Write);
            let _ = reply(req, 200, "");
            Ok(())
        }
        _ => reply(req, 404, "not found\n"),
    }
}

// ---------------------------------------------------------------- client side

/// An open tunnel: read what the target sends from `down`, write to `up`.
pub struct Tunnel {
    down: BufReader<TcpStream>,
    up: TcpStream,
}

fn connect(host_port: &str) -> Result<TcpStream> {
    let addr = host_port.to_socket_addrs()?.next().ok_or_else(|| anyhow!("cannot resolve {host_port}"))?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).with_context(|| format!("cannot reach {host_port}"))?;
    s.set_nodelay(true).ok();
    Ok(s)
}

fn auth_header(token: &str) -> String {
    format!("Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{token}")))
}

/// Opens a tunnel to `kind` (`docker`, `tcp&port=N`) on the device at `host_port`.
pub fn open(host_port: &str, token: &str, query: &str) -> Result<Tunnel> {
    let mut a = connect(host_port)?;
    a.set_read_timeout(Some(Duration::from_secs(15)))?;
    a.write_all(
        format!(
            "POST /api/tunnel/open?{query} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n",
            auth_header(token)
        )
        .as_bytes(),
    )?;
    let mut down = BufReader::new(a);
    let mut line = String::new();
    down.read_line(&mut line)?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| anyhow!("invalid answer from {host_port}"))?;
    loop {
        line.clear();
        if down.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
    }
    if status != 200 {
        let mut text = String::new();
        let _ = down.take(4096).read_to_string(&mut text);
        let text = text.trim();
        bail!(
            "{}",
            match status {
                401 => "not paired with this device any more – pair again".to_string(),
                404 if text == "not found" => "the device runs an older devcmd without tunnels – update it".into(),
                _ if text.is_empty() => format!("HTTP {status}"),
                _ => text.to_string(),
            }
        );
    }
    line.clear();
    down.read_line(&mut line)?;
    let id = line.trim().to_string();
    if id.is_empty() {
        bail!("invalid tunnel answer");
    }
    down.get_ref().set_read_timeout(None)?;

    let mut up = connect(host_port)?;
    up.write_all(
        format!(
            "POST /api/tunnel/up?id={id} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\n{}Connection: Upgrade\r\nUpgrade: devcmd-tunnel\r\n\r\n",
            auth_header(token)
        )
        .as_bytes(),
    )?;
    Ok(Tunnel { down, up })
}

/// Joins a local connection with a tunnel until both sides are done.
fn relay(local_read: Box<dyn Read + Send>, local_write: Box<dyn Write + Send>, shut_local: Box<dyn Fn(Shutdown) + Send>, t: Tunnel) {
    let Tunnel { down, up } = t;
    let up_closer = up.try_clone().ok();
    let upload = std::thread::spawn(move || {
        let mut up = up;
        let _ = pump(local_read, &mut up);
        let _ = up.shutdown(Shutdown::Write);
    });
    let _ = pump(down, local_write);
    // The remote side is done: end the local connection, which ends the upload.
    shut_local(Shutdown::Both);
    if let Some(u) = up_closer {
        let _ = u.shutdown(Shutdown::Both);
    }
    let _ = upload.join();
}

fn relay_tcp(local: TcpStream, t: Tunnel) -> io::Result<()> {
    local.set_nodelay(true).ok();
    let r = local.try_clone()?;
    let w = local.try_clone()?;
    relay(Box::new(r), Box::new(w), Box::new(move |how| { let _ = local.shutdown(how); }), t);
    Ok(())
}

#[cfg(unix)]
fn relay_unix(local: std::os::unix::net::UnixStream, t: Tunnel) -> io::Result<()> {
    let r = local.try_clone()?;
    let w = local.try_clone()?;
    relay(Box::new(r), Box::new(w), Box::new(move |how| { let _ = local.shutdown(how); }), t);
    Ok(())
}

/// Current address and token of a paired device (read fresh: the service
/// keeps addresses up to date).
fn endpoint(slug: &str) -> Result<(String, String, String)> {
    let cfg = Config::load()?;
    let p = cfg.peer(slug).ok_or_else(|| anyhow!("'{slug}' is not paired"))?;
    if p.addr.is_empty() {
        bail!("address of {} unknown – is it online?", p.name);
    }
    Ok((p.addr.clone(), p.token.clone(), p.name.clone()))
}

/// The paired device to use: `on`, or the only online one that offers `what`.
fn pick(cfg: &mut Config, on: Option<&str>, what: &str, offers: fn(&Access) -> Result<(), String>) -> Result<Peer> {
    let probe = |cfg: &Config, p: &Peer| -> Result<Access> {
        if p.addr.is_empty() {
            bail!("address of {} unknown", p.name);
        }
        let (url, token) = peers::api(cfg, Some(p));
        let (status, body) = server::http("GET", &url, "/api/info", token.as_deref(), None, Duration::from_secs(3))?;
        match status {
            200 => {
                let info: server::ServerInfo = serde_json::from_str(&body)?;
                info.access.ok_or_else(|| anyhow!("{} runs an older devcmd without tunnels – update it", p.name))
            }
            401 => bail!("{} does not accept this device any more – pair again", p.name),
            s => bail!("{} answered HTTP {s}", p.name),
        }
    };
    let candidates: Vec<Peer> = match on {
        Some(s) => vec![cfg.peer(s).cloned().ok_or_else(|| anyhow!("'{s}' is not paired – run `devcmd pair` on it and enter the code here"))?],
        None if cfg.peers.is_empty() => bail!("no paired device – run `devcmd pair` on the other device and `devcmd pair <code>` here"),
        None => cfg.peers.clone(),
    };
    let mut results: Vec<(Peer, Result<Access>)> = candidates.iter().map(|p| (p.clone(), probe(cfg, p))).collect();
    if results.iter().any(|(_, r)| r.is_err()) {
        peers::refresh(cfg);
        for (p, r) in results.iter_mut() {
            if r.is_err() {
                let fresh = cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone());
                *r = probe(cfg, &fresh);
                *p = fresh;
            }
        }
    }
    if on.is_some() {
        let (p, r) = results.pop().expect("one candidate");
        let access = r.with_context(|| format!("{} is not reachable", p.name))?;
        offers(&access).map_err(|e| anyhow!("{} {e}", p.name))?;
        return Ok(p);
    }
    let online = results.iter().filter(|(_, r)| r.is_ok()).count();
    let mut ok: Vec<Peer> = results.into_iter().filter(|(_, r)| r.as_ref().is_ok_and(|a| offers(a).is_ok())).map(|(p, _)| p).collect();
    match ok.len() {
        1 => Ok(ok.pop().expect("one")),
        0 if online == 0 => bail!("no paired device is online"),
        0 => bail!("no online device shares {what} – run `devcmd allow {what}` on the device that should"),
        _ => bail!("several devices share {what} ({}) – choose one with --on <device>", ok.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>().join(", ")),
    }
}

fn offers_ports(a: &Access) -> Result<(), String> {
    if a.ports { Ok(()) } else { Err("does not share its ports – run `devcmd allow ports` there".into()) }
}

fn offers_docker(a: &Access) -> Result<(), String> {
    match (a.docker, a.docker_engine) {
        (false, _) => Err("does not share Docker – run `devcmd allow docker` there".into()),
        (true, false) => Err("shares Docker, but no Docker engine is running there".into()),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- port forwarding

/// `devcmd forward`: `5432` or `15432:5432` (local:remote).
pub fn parse_forward(spec: &str) -> Result<(u16, u16)> {
    let parse = |s: &str| s.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| anyhow!("invalid port '{s}' (use 5432 or 15432:5432)"));
    match spec.split_once(':') {
        Some((l, r)) => Ok((parse(l)?, parse(r)?)),
        None => {
            let p = parse(spec)?;
            Ok((p, p))
        }
    }
}

pub fn forward(on: Option<String>, specs: Vec<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let pairs = specs.iter().map(|s| parse_forward(s)).collect::<Result<Vec<_>>>()?;
    let peer = pick(&mut cfg, on.as_deref(), "ports", offers_ports)?;
    let mut listeners = Vec::new();
    for (local, remote) in &pairs {
        let l = TcpListener::bind(("127.0.0.1", *local)).with_context(|| format!("port {local} is already in use here – use other:{remote}"))?;
        listeners.push((l, *local, *remote));
    }
    for (_, local, remote) in &listeners {
        println!("\x1b[32m●\x1b[0m localhost:{local}  →  {} port {remote}", peer.name);
    }
    println!("\x1b[2mCtrl-C stops forwarding.\x1b[0m");
    let mut handles = Vec::new();
    for (l, local, remote) in listeners {
        let slug = peer.slug.clone();
        handles.push(std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let slug = slug.clone();
                std::thread::spawn(move || {
                    let res = endpoint(&slug).and_then(|(addr, token, _)| open(&addr, &token, &format!("kind=tcp&port={remote}")));
                    match res {
                        Ok(t) => {
                            let _ = relay_tcp(conn, t);
                        }
                        Err(e) => {
                            eprintln!("\x1b[33m!\x1b[0m localhost:{local}: {e:#}");
                            let _ = conn.shutdown(Shutdown::Both);
                        }
                    }
                });
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

// ---------------------------------------------------------------- remote docker

/// Where the local Docker socket for a device lives. Unix socket paths are
/// limited to ~100 bytes, so keep it short (and without spaces for DOCKER_HOST).
pub fn docker_sock_path(slug: &str) -> PathBuf {
    let dir = if let Some(d) = std::env::var_os("DEVCMD_RUNTIME_DIR") {
        PathBuf::from(d)
    } else if cfg!(target_os = "macos") {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".devcmd").join("run")
    } else if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(r).join("devcmd")
    } else {
        dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("devcmd").join("run")
    };
    dir.join(format!("docker-{slug}.sock"))
}

#[cfg(unix)]
fn socket_alive(path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

/// A local Docker socket that leads to a paired device's engine.
pub struct DockerProxy {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl DockerProxy {
    #[cfg(unix)]
    pub fn start(slug: &str) -> Result<DockerProxy> {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;
        let path = docker_sock_path(slug);
        if path.as_os_str().len() > 100 {
            bail!("socket path too long: {} (set DEVCMD_RUNTIME_DIR)", path.display());
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        if path.exists() {
            if socket_alive(&path) {
                bail!("{} is already served by another devcmd process", path.display());
            }
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path).with_context(|| format!("creating {}", path.display()))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let slug = slug.to_string();
        std::thread::Builder::new().name(format!("docker-{slug}")).spawn(move || {
            for conn in listener.incoming() {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let slug = slug.clone();
                std::thread::spawn(move || {
                    match endpoint(&slug).and_then(|(addr, token, _)| open(&addr, &token, "kind=docker")) {
                        Ok(t) => {
                            let _ = relay_unix(conn, t);
                        }
                        Err(e) => docker_error(conn, &format!("{e:#}")),
                    }
                });
            }
        })?;
        Ok(DockerProxy { path, stop })
    }

    #[cfg(not(unix))]
    pub fn start(_slug: &str) -> Result<DockerProxy> {
        bail!("remote Docker needs macOS or Linux on this side for now")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DockerProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        #[cfg(unix)]
        let _ = std::os::unix::net::UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
    }
}

/// Answers a Docker client with a readable error instead of a dropped connection.
#[cfg(unix)]
fn docker_error(mut conn: std::os::unix::net::UnixStream, msg: &str) {
    // Consume the request head so the client reads our answer.
    conn.set_read_timeout(Some(Duration::from_millis(500))).ok();
    let mut buf = [0u8; 8192];
    let _ = conn.read(&mut buf);
    let body = serde_json::json!({ "message": format!("devcmd: {msg}") }).to_string();
    let _ = conn.write_all(
        format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
    );
}

/// Docker proxies of the background service, following `[docker] connect`.
#[derive(Default)]
pub struct Proxies {
    running: HashMap<String, DockerProxy>,
    failed: HashMap<String, Instant>,
}

impl Proxies {
    pub fn reconcile(&mut self, cfg: &Config, log: &dyn Fn(String)) {
        let want = &cfg.docker.connect;
        self.running.retain(|slug, p| {
            let keep = want.contains(slug);
            if !keep {
                log(format!("docker: {} closed", p.path().display()));
            }
            keep
        });
        for slug in want {
            if self.running.contains_key(slug) || self.failed.get(slug).is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                continue;
            }
            match DockerProxy::start(slug) {
                Ok(p) => {
                    log(format!("docker: {} → {slug}", p.path().display()));
                    self.failed.remove(slug);
                    self.running.insert(slug.clone(), p);
                }
                Err(e) => {
                    log(format!("docker: cannot serve {slug}: {e:#}"));
                    self.failed.insert(slug.clone(), Instant::now());
                }
            }
        }
    }
}

fn docker_cli() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("docker")).find(|p| p.is_file())
}

/// Name of the Docker context for a device; avoids taking over foreign contexts.
fn context_name(docker: &Path, slug: &str, host: &str) -> String {
    let inspect = |name: &str| -> Option<String> {
        let out = Command::new(docker).args(["context", "inspect", name, "--format", "{{.Endpoints.docker.Host}}"]).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    match inspect(slug) {
        None => slug.to_string(),
        Some(h) if h == host => slug.to_string(),
        Some(_) => format!("devcmd-{slug}"),
    }
}

pub fn docker_connect(on: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    let peer = pick(&mut cfg, on.as_deref(), "docker", offers_docker)?;
    if !cfg.docker.connect.contains(&peer.slug) {
        cfg.docker.connect.push(peer.slug.clone());
        cfg.save()?;
    }
    let path = docker_sock_path(&peer.slug);
    let host = format!("unix://{}", path.display());
    println!("\x1b[32m✓\x1b[0m Docker of \x1b[1m{}\x1b[0m is available at {host}", peer.name);

    // The background service picks the new entry up within a few seconds.
    #[cfg(unix)]
    {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !socket_alive(&path) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(250));
        }
        if !socket_alive(&path) {
            println!(
                "\x1b[33m!\x1b[0m The background service does not serve the socket yet.\n  Check `devcmd service status`, or run it in the foreground: devcmd docker proxy {}",
                peer.slug
            );
        }
    }

    match docker_cli() {
        Some(docker) => {
            let name = context_name(&docker, &peer.slug, &host);
            let exists = Command::new(&docker).args(["context", "inspect", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
            let verb = if exists { "update" } else { "create" };
            let out = Command::new(&docker)
                .args(["context", verb, &name, "--description", &format!("devcmd: Docker of {}", peer.name), "--docker", &format!("host={host}")])
                .output()?;
            if !out.status.success() {
                bail!("docker context {verb} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            let version = Command::new(&docker)
                .args(["--context", &name, "version", "--format", "{{.Server.Version}} ({{.Server.Os}}/{{.Server.Arch}})"])
                .stderr(Stdio::piped())
                .output();
            match version {
                Ok(o) if o.status.success() => println!("\x1b[32m✓\x1b[0m Docker {} answers", String::from_utf8_lossy(&o.stdout).trim()),
                Ok(o) => println!("\x1b[33m!\x1b[0m test failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
                Err(e) => println!("\x1b[33m!\x1b[0m test failed: {e}"),
            }
            println!("\nUse it:\n  docker --context {name} ps          one command\n  docker context use {name}           as default (back: docker context use default)");
            println!("  devcmd compose --on {} up -d       compose with the project files sent along", peer.slug);
        }
        None => {
            println!("\nThe docker CLI is not installed here (macOS: brew install docker). Any Docker client works with:\n  export DOCKER_HOST={host}");
        }
    }
    Ok(())
}

pub fn docker_disconnect(device: &str) -> Result<()> {
    let mut cfg = Config::load()?;
    let slug = cfg.peer(device).map(|p| p.slug.clone()).unwrap_or_else(|| device.to_string());
    let before = cfg.docker.connect.len();
    cfg.docker.connect.retain(|s| *s != slug);
    if cfg.docker.connect.len() == before {
        bail!("Docker of '{device}' is not connected");
    }
    cfg.save()?;
    let host = format!("unix://{}", docker_sock_path(&slug).display());
    if let Some(docker) = docker_cli() {
        for name in [slug.clone(), format!("devcmd-{slug}")] {
            let out = Command::new(&docker).args(["context", "inspect", &name, "--format", "{{.Endpoints.docker.Host}}"]).stderr(Stdio::null()).output();
            if out.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == host) {
                let _ = Command::new(&docker).args(["context", "rm", "-f", &name]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
        }
    }
    println!("✓ Docker of {slug} disconnected");
    Ok(())
}

pub fn docker_status() -> Result<()> {
    let cfg = Config::load()?;
    let access = local_access(&cfg);
    match (access.docker, docker_socket()) {
        (true, Some(s)) => println!("\x1b[32m●\x1b[0m This device shares its Docker engine ({}) with paired devices", s.display()),
        (true, None) => println!("\x1b[33m●\x1b[0m Docker is shared, but no Docker engine runs here"),
        (false, Some(_)) => println!("○ This device does not share Docker – `devcmd allow docker` to share it"),
        (false, None) => println!("○ No Docker engine here"),
    }
    if cfg.docker.connect.is_empty() {
        println!("No remote Docker connected – `devcmd docker connect <device>`");
    }
    for slug in &cfg.docker.connect {
        let path = docker_sock_path(slug);
        #[cfg(unix)]
        let up = socket_alive(&path);
        #[cfg(not(unix))]
        let up = false;
        let name = cfg.peer(slug).map(|p| p.name.as_str()).unwrap_or(slug);
        println!(
            "  {} {name:<20} unix://{}  {}",
            if up { "\x1b[32m●\x1b[0m" } else { "\x1b[33m○\x1b[0m" },
            path.display(),
            if up { "ready" } else { "socket not served – is the service running?" }
        );
    }
    Ok(())
}

/// `devcmd docker proxy <device>`: serve the socket in the foreground.
pub fn docker_proxy(device: &str) -> Result<()> {
    let cfg = Config::load()?;
    let p = cfg.peer(device).ok_or_else(|| anyhow!("'{device}' is not paired"))?;
    let proxy = DockerProxy::start(&p.slug)?;
    println!("Docker of {} at unix://{} – Ctrl-C stops", p.name, proxy.path().display());
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_specs() {
        assert_eq!(parse_forward("5432").unwrap(), (5432, 5432));
        assert_eq!(parse_forward("15432:5432").unwrap(), (15432, 5432));
        assert!(parse_forward("0").is_err());
        assert!(parse_forward("a:1").is_err());
        assert!(parse_forward("70000").is_err());
    }
}
