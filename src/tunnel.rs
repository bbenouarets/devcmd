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
use std::net::{Shutdown, TcpListener, TcpStream};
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
use crate::tls::{Endpoint, Stream};
use crate::{peers, server, util};

/// What a device lets its paired devices reach (part of `/api/info`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Access {
    pub builds: bool,
    pub docker: bool,
    /// A Docker engine socket was found.
    pub docker_engine: bool,
    pub ports: bool,
    /// Interactive shells (`devcmd shell`).
    #[serde(default)]
    pub shell: bool,
    /// Receiving files (`devcmd send`).
    #[serde(default)]
    pub files: bool,
    /// Reading and setting the clipboard (`devcmd clip`).
    #[serde(default)]
    pub clipboard: bool,
    /// Reading logs (`devcmd logs`).
    #[serde(default)]
    pub logs: bool,
}

/// What `peer` (a paired device id, or `"local"`) may use here.
pub fn access_for(cfg: &Config, peer: &str) -> Access {
    use crate::config::ShareKind as K;
    Access {
        builds: cfg.allows(K::Builds, peer),
        docker: cfg.allows(K::Docker, peer),
        docker_engine: docker_socket().is_some(),
        ports: cfg.allows(K::Ports, peer),
        shell: cfg.allows(K::Shell, peer),
        files: cfg.allows(K::Files, peer),
        clipboard: cfg.allows(K::Clipboard, peer),
        logs: cfg.allows(K::Logs, peer),
    }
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
        for p in [
            ".docker/run/docker.sock",
            ".colima/default/docker.sock",
            ".orbstack/run/docker.sock",
            ".rd/docker.sock",
        ] {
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
    /// Master side of a pseudo terminal running a shell (process id).
    #[cfg(unix)]
    Pty(fs::File, i32),
}

impl Target {
    fn try_clone(&self) -> io::Result<Target> {
        Ok(match self {
            Target::Tcp(s) => Target::Tcp(s.try_clone()?),
            #[cfg(unix)]
            Target::Unix(s) => Target::Unix(s.try_clone()?),
            #[cfg(unix)]
            Target::Pty(f, pid) => Target::Pty(f.try_clone()?, *pid),
        })
    }
    fn shutdown(&self, how: Shutdown) {
        let _ = match self {
            Target::Tcp(s) => s.shutdown(how),
            #[cfg(unix)]
            Target::Unix(s) => s.shutdown(how),
            // The client is gone or the output ended: hang up the shell.
            #[cfg(unix)]
            Target::Pty(_, pid) => {
                // SAFETY: plain kill(2) on the process group the shell leads.
                unsafe { libc::kill(-*pid, libc::SIGHUP) };
                Ok(())
            }
        };
    }
}

impl Read for Target {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Target::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Target::Unix(s) => s.read(buf),
            #[cfg(unix)]
            Target::Pty(f, _) => match f.read(buf) {
                // Linux reports EIO once the shell has exited.
                Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
                r => r,
            },
        }
    }
}

impl Write for Target {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Target::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Target::Unix(s) => s.write(buf),
            #[cfg(unix)]
            Target::Pty(f, _) => f.write(buf),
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
    let i = p
        .iter()
        .position(|(pid, c, _)| util::secure_eq(pid, id) && c == client)?;
    Some(p.remove(i).2)
}

fn reply(req: Request, code: u16, text: impl Into<String>) -> Result<()> {
    req.respond(Response::from_string(text.into()).with_status_code(code))?;
    Ok(())
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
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
pub fn serve(
    mut req: Request,
    path: &str,
    query: &str,
    own_token: Option<&str>,
    password: Option<String>,
    log: &dyn Fn(String),
) -> Result<()> {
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
                    if !cfg.allows(crate::config::ShareKind::Docker, &client) {
                        return reply(
                            req,
                            403,
                            format!(
                                "{} does not share Docker – run `devcmd allow docker` there\n",
                                cfg.device_name()
                            ),
                        );
                    }
                    crate::audit::record(&client, "docker", "Docker engine");
                    #[cfg(unix)]
                    {
                        let Some(sock) = docker_socket() else {
                            return reply(
                                req,
                                503,
                                format!("no Docker engine is running on {}\n", cfg.device_name()),
                            );
                        };
                        match std::os::unix::net::UnixStream::connect(&sock) {
                            Ok(s) => Target::Unix(s),
                            Err(e) => {
                                return reply(
                                    req,
                                    503,
                                    format!(
                                        "cannot reach Docker on {} ({}): {e}\n",
                                        cfg.device_name(),
                                        sock.display()
                                    ),
                                );
                            }
                        }
                    }
                    #[cfg(not(unix))]
                    return reply(
                        req,
                        501,
                        "sharing Docker is not supported on this platform yet\n",
                    );
                }
                "tcp" => {
                    if !cfg.allows(crate::config::ShareKind::Ports, &client) {
                        return reply(
                            req,
                            403,
                            format!(
                                "{} does not share its ports – run `devcmd allow ports` there\n",
                                cfg.device_name()
                            ),
                        );
                    }
                    let Some(port) = query_param(query, "port")
                        .and_then(|p| p.parse::<u16>().ok())
                        .filter(|p| *p > 0)
                    else {
                        return reply(req, 400, "invalid port\n");
                    };
                    crate::audit::record(&client, "ports", &format!("port {port}"));
                    // Only services of this device; never a relay into the network.
                    let conn = TcpStream::connect_timeout(
                        &(std::net::Ipv4Addr::LOCALHOST, port).into(),
                        Duration::from_secs(3),
                    )
                    .or_else(|_| {
                        TcpStream::connect_timeout(
                            &(std::net::Ipv6Addr::LOCALHOST, port).into(),
                            Duration::from_secs(3),
                        )
                    });
                    match conn {
                        Ok(s) => {
                            s.set_nodelay(true).ok();
                            Target::Tcp(s)
                        }
                        Err(e) => {
                            return reply(
                                req,
                                502,
                                format!(
                                    "nothing listens on port {port} on {} ({e})\n",
                                    cfg.device_name()
                                ),
                            );
                        }
                    }
                }
                "t3" => {
                    // T3 Code's server here, for `devcmd t3 chat --on` (its ticket: /api/t3/ticket).
                    if !cfg.allows(crate::config::ShareKind::T3, &client) {
                        return reply(
                            req,
                            403,
                            format!(
                                "{} does not share T3 Code – run `devcmd allow t3` there\n",
                                cfg.device_name()
                            ),
                        );
                    }
                    let Some(port) = crate::t3::server_port() else {
                        return reply(
                            req,
                            503,
                            format!("T3 Code is not running on {}\n", cfg.device_name()),
                        );
                    };
                    match TcpStream::connect_timeout(
                        &(std::net::Ipv4Addr::LOCALHOST, port).into(),
                        Duration::from_secs(3),
                    ) {
                        Ok(s) => {
                            s.set_nodelay(true).ok();
                            Target::Tcp(s)
                        }
                        Err(e) => {
                            return reply(
                                req,
                                502,
                                format!("T3 Code does not answer on {} ({e})\n", cfg.device_name()),
                            );
                        }
                    }
                }
                "shell" => {
                    if !cfg.allows(crate::config::ShareKind::Shell, &client) {
                        return reply(
                            req,
                            403,
                            format!(
                                "{} does not share a shell – run `devcmd allow shell` there\n",
                                cfg.device_name()
                            ),
                        );
                    }
                    #[cfg(unix)]
                    {
                        let num = |k: &str, d: u16| {
                            query_param(query, k)
                                .and_then(|v| v.parse::<u16>().ok())
                                .filter(|v| *v > 0)
                                .unwrap_or(d)
                        };
                        let text = |k: &str| {
                            query_param(query, k)
                                .and_then(|v| {
                                    base64::engine::general_purpose::URL_SAFE_NO_PAD
                                        .decode(v)
                                        .ok()
                                })
                                .and_then(|b| String::from_utf8(b).ok())
                        };
                        match spawn_shell(
                            num("cols", 80),
                            num("rows", 24),
                            text("term"),
                            text("lang"),
                            text("cmd"),
                        ) {
                            Ok((f, pid)) => {
                                crate::audit::record(
                                    &client,
                                    "shell",
                                    &text("cmd")
                                        .map(|c| format!("command: {c}"))
                                        .unwrap_or_else(|| "interactive shell".into()),
                                );
                                log(format!(
                                    "shell for {} started",
                                    if local {
                                        "this device".to_string()
                                    } else {
                                        cfg.peers
                                            .iter()
                                            .find(|p| p.id == client)
                                            .map(|p| p.name.clone())
                                            .unwrap_or_default()
                                    }
                                ));
                                Target::Pty(f, pid)
                            }
                            Err(e) => {
                                return reply(
                                    req,
                                    500,
                                    format!("cannot start a shell on {}: {e}\n", cfg.device_name()),
                                );
                            }
                        }
                    }
                    #[cfg(not(unix))]
                    return reply(req, 501, "shells are not supported on this platform yet\n");
                }
                _ => return reply(req, 400, "unknown tunnel kind\n"),
            };
            let mut reader = target.try_clone()?;
            let closer = target.try_clone()?;
            // Shells from devcmd ≥ 0.3 get framed output with the exit code at the end.
            #[cfg(unix)]
            let shell_pid = match &target {
                Target::Pty(_, pid) if query_param(query, "frames") == Some("1") => Some(*pid),
                _ => None,
            };
            #[cfg(not(unix))]
            let shell_pid: Option<i32> = None;
            let id = util::random_token();
            PENDING.lock().unwrap_or_else(|e| e.into_inner()).push((
                id.clone(),
                client.clone(),
                target,
            ));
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
            let frames_header = if shell_pid.is_some() {
                "X-Devcmd-Frames: 1\r\n"
            } else {
                ""
            };
            out.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-cache\r\n{frames_header}Connection: close\r\n\r\n{id}\n").as_bytes())?;
            out.flush()?;
            let result = match shell_pid {
                Some(pid) => shell_output(&mut reader, &mut out, pid),
                None => pump(&mut reader, &mut out).map(|_| ()),
            };
            if let Err(e) = result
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
            #[cfg(unix)]
            if let Target::Pty(f, _) = &target {
                let master = f.try_clone()?;
                let _ = shell_input(req.as_reader(), master);
                target.shutdown(Shutdown::Both);
                let _ = reply(req, 200, "");
                return Ok(());
            }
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
    down: BufReader<Stream>,
    up: Stream,
    /// The device frames its output (shells: data + exit code).
    framed: bool,
}

fn auth_header(token: Option<&str>) -> String {
    token
        .map(|t| {
            format!(
                "Authorization: Basic {}\r\n",
                base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{t}"))
            )
        })
        .unwrap_or_default()
}

/// Opens a tunnel to `kind` (`docker`, `tcp&port=N`) on the device at `ep`.
pub fn open(ep: &Endpoint, query: &str) -> Result<Tunnel> {
    let host_port = &ep.addr;
    let (mut a, _) = crate::tls::connect(ep, Duration::from_secs(15))?;
    a.write_all(
        format!(
            "POST /api/tunnel/open?{query} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n",
            auth_header(ep.token.as_deref())
        )
        .as_bytes(),
    )?;
    a.flush()?;
    let mut down = BufReader::new(a);
    let mut line = String::new();
    down.read_line(&mut line)?;
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("invalid answer from {host_port}"))?;
    let mut framed = false;
    loop {
        line.clear();
        if down.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if line.to_ascii_lowercase().starts_with("x-devcmd-frames:") {
            framed = true;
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
                404 if text == "not found" =>
                    "the device runs an older devcmd without tunnels – update it".into(),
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
    down.get_ref().tcp().set_read_timeout(None)?;

    let (mut up, _) = crate::tls::connect(ep, Duration::from_secs(15))?;
    up.tcp().set_write_timeout(None)?;
    up.write_all(
        format!(
            "POST /api/tunnel/up?id={id} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\n{}Connection: Upgrade\r\nUpgrade: devcmd-tunnel\r\n\r\n",
            auth_header(ep.token.as_deref())
        )
        .as_bytes(),
    )?;
    up.flush()?;
    Ok(Tunnel { down, up, framed })
}

/// Joins a local connection with a tunnel until both sides are done.
fn relay(
    local_read: Box<dyn Read + Send>,
    local_write: Box<dyn Write + Send>,
    shut_local: Box<dyn Fn(Shutdown) + Send>,
    t: Tunnel,
) {
    let Tunnel { down, up, .. } = t;
    let up_closer = up.tcp().try_clone().ok();
    let upload = std::thread::spawn(move || {
        let mut up = up;
        let _ = pump(local_read, &mut up);
        up.close_write();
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
    relay(
        Box::new(r),
        Box::new(w),
        Box::new(move |how| {
            let _ = local.shutdown(how);
        }),
        t,
    );
    Ok(())
}

#[cfg(unix)]
fn relay_unix(local: std::os::unix::net::UnixStream, t: Tunnel) -> io::Result<()> {
    let r = local.try_clone()?;
    let w = local.try_clone()?;
    relay(
        Box::new(r),
        Box::new(w),
        Box::new(move |how| {
            let _ = local.shutdown(how);
        }),
        t,
    );
    Ok(())
}

/// Current address and token of a paired device (read fresh: the service
/// keeps addresses up to date).
fn endpoint(slug: &str) -> Result<Endpoint> {
    let cfg = Config::load()?;
    let p = cfg
        .peer(slug)
        .ok_or_else(|| anyhow!("'{slug}' is not paired"))?;
    if p.addr.is_empty() {
        bail!("address of {} unknown – is it online?", p.name);
    }
    Ok(peers::endpoint(&cfg, Some(p)))
}

/// The paired device to use: `on`, or the only online one that offers `what`.
fn pick(
    cfg: &mut Config,
    on: Option<&str>,
    what: &str,
    offers: fn(&Access) -> Result<(), String>,
) -> Result<Peer> {
    let probe = |cfg: &Config, p: &Peer| -> Result<Access> {
        if p.addr.is_empty() {
            bail!("address of {} unknown", p.name);
        }
        let (status, body) = server::http(
            "GET",
            &peers::endpoint(cfg, Some(p)),
            "/api/info",
            None,
            Duration::from_secs(3),
        )?;
        match status {
            200 => {
                let info: server::ServerInfo = serde_json::from_str(&body)?;
                info.access.ok_or_else(|| {
                    anyhow!(
                        "{} runs an older devcmd without tunnels – update it",
                        p.name
                    )
                })
            }
            401 => bail!(
                "{} does not accept this device any more – pair again",
                p.name
            ),
            s => bail!("{} answered HTTP {s}", p.name),
        }
    };
    let candidates: Vec<Peer> = match on {
        Some(s) => vec![cfg.peer(s).cloned().ok_or_else(|| {
            anyhow!("'{s}' is not paired – run `devcmd pair` on it and enter the code here")
        })?],
        None if cfg.peers.is_empty() => bail!(
            "no paired device – run `devcmd pair` on the other device and `devcmd pair <code>` here"
        ),
        None => cfg.peers.clone(),
    };
    let mut results: Vec<(Peer, Result<Access>)> = candidates
        .iter()
        .map(|p| (p.clone(), probe(cfg, p)))
        .collect();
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
    let mut ok: Vec<Peer> = results
        .into_iter()
        .filter(|(_, r)| r.as_ref().is_ok_and(|a| offers(a).is_ok()))
        .map(|(p, _)| p)
        .collect();
    match ok.len() {
        1 => Ok(ok.pop().expect("one")),
        0 if online == 0 => bail!("no paired device is online"),
        0 => bail!(
            "no online device shares {what} – run `devcmd allow {what}` on the device that should"
        ),
        _ => bail!(
            "several devices share {what} ({}) – choose one with --on <device>",
            ok.iter()
                .map(|p| p.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn offers_shell(a: &Access) -> Result<(), String> {
    if a.shell {
        Ok(())
    } else {
        Err("does not share a shell – run `devcmd allow shell` there".into())
    }
}

fn offers_ports(a: &Access) -> Result<(), String> {
    if a.ports {
        Ok(())
    } else {
        Err("does not share its ports – run `devcmd allow ports` there".into())
    }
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
    let parse = |s: &str| {
        s.parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| anyhow!("invalid port '{s}' (use 5432 or 15432:5432)"))
    };
    match spec.split_once(':') {
        Some((l, r)) => Ok((parse(l)?, parse(r)?)),
        None => {
            let p = parse(spec)?;
            Ok((p, p))
        }
    }
}

/// Accepts connections on `l` and tunnels each to `remote` on the device
/// `slug`, until `stop` is set.
fn serve_forward(
    l: TcpListener,
    slug: String,
    local: u16,
    query: String,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = l.set_nonblocking(true);
        while !stop.load(Ordering::SeqCst) {
            let conn = match l.accept() {
                Ok((c, _)) => c,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                Err(_) => break,
            };
            let _ = conn.set_nonblocking(false);
            let (slug, query) = (slug.clone(), query.clone());
            std::thread::spawn(move || {
                let res = endpoint(&slug).and_then(|ep| open(&ep, &query));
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
    })
}

/// A port forwarding that runs in the background (TUI, `devcmd debug`).
pub struct Forwarding {
    pub local: u16,
    stop: Arc<AtomicBool>,
}

impl Forwarding {
    /// Forwards `localhost:local` (or the next free port) to `remote` on `slug`.
    pub fn start(slug: &str, local: u16, remote: u16) -> Result<Forwarding> {
        let (l, local) =
            bind_near(local).ok_or_else(|| anyhow!("no free local port near {local}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        serve_forward(
            l,
            slug.to_string(),
            local,
            format!("kind=tcp&port={remote}"),
            stop.clone(),
        );
        Ok(Forwarding { local, stop })
    }

    /// Forwards exactly `localhost:local` to `remote` on `slug` (no other port).
    pub fn start_exact(slug: &str, local: u16, remote: u16) -> Result<Forwarding> {
        let l = TcpListener::bind(("127.0.0.1", local))
            .with_context(|| format!("port {local} is taken here"))?;
        let stop = Arc::new(AtomicBool::new(false));
        serve_forward(
            l,
            slug.to_string(),
            local,
            format!("kind=tcp&port={remote}"),
            stop.clone(),
        );
        Ok(Forwarding { local, stop })
    }
}

impl Forwarding {
    /// Forwards an ephemeral `localhost` port to T3 Code's server on `slug`
    /// (tunnel kind `t3`, needs `allow t3` there).
    pub fn start_t3(slug: &str) -> Result<Forwarding> {
        let l = TcpListener::bind(("127.0.0.1", 0))?;
        let local = l.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        serve_forward(l, slug.to_string(), local, "kind=t3".into(), stop.clone());
        Ok(Forwarding { local, stop })
    }
}

impl Drop for Forwarding {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Binds `127.0.0.1:port`, or – taken – port+10000, +20000, … (same last digits).
fn bind_near(port: u16) -> Option<(TcpListener, u16)> {
    std::iter::once(port as u32)
        .chain((1..=5).map(|i| port as u32 + i * 10000))
        .filter(|p| *p <= 65535)
        .find_map(|p| {
            TcpListener::bind(("127.0.0.1", p as u16))
                .ok()
                .map(|l| (l, p as u16))
        })
}

/// Starts forwarding `specs` from `on` in the background (for `devcmd up`);
/// the threads run until the process ends.
pub fn start_forwards(
    on: Option<String>,
    specs: &[String],
) -> Result<Vec<std::thread::JoinHandle<()>>> {
    let mut cfg = Config::load()?;
    let pairs = specs
        .iter()
        .map(|s| parse_forward(s))
        .collect::<Result<Vec<_>>>()?;
    let peer = pick(&mut cfg, on.as_deref(), "ports", offers_ports)?;
    let mut listeners = Vec::new();
    for (local, remote) in &pairs {
        let l = TcpListener::bind(("127.0.0.1", *local)).with_context(|| {
            format!("port {local} is already in use here – use other:{remote} in .devcmd.toml")
        })?;
        listeners.push((l, *local, *remote));
    }
    let never = Arc::new(AtomicBool::new(false));
    Ok(listeners
        .into_iter()
        .map(|(l, local, remote)| {
            println!(
                "\x1b[32m●\x1b[0m localhost:{local}  →  {} port {remote}",
                peer.name
            );
            serve_forward(
                l,
                peer.slug.clone(),
                local,
                format!("kind=tcp&port={remote}"),
                never.clone(),
            )
        })
        .collect())
}

pub fn forward(on: Option<String>, specs: Vec<String>, auto: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let pairs = specs
        .iter()
        .map(|s| parse_forward(s))
        .collect::<Result<Vec<_>>>()?;
    let peer = pick(&mut cfg, on.as_deref(), "ports", offers_ports)?;
    let mut listeners = Vec::new();
    for (local, remote) in &pairs {
        let l = TcpListener::bind(("127.0.0.1", *local))
            .with_context(|| format!("port {local} is already in use here – use other:{remote}"))?;
        listeners.push((l, *local, *remote));
    }
    for (_, local, remote) in &listeners {
        println!(
            "\x1b[32m●\x1b[0m localhost:{local}  →  {} port {remote}",
            peer.name
        );
    }
    let never = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for (l, local, remote) in listeners {
        handles.push(serve_forward(
            l,
            peer.slug.clone(),
            local,
            format!("kind=tcp&port={remote}"),
            never.clone(),
        ));
    }
    if auto {
        println!(
            "\x1b[2mWatching {} for dev servers – new ones are forwarded automatically. Ctrl-C stops.\x1b[0m",
            peer.name
        );
        return auto_forward(&cfg, &peer, pairs.iter().map(|p| p.1).collect());
    }
    println!("\x1b[2mCtrl-C stops forwarding.\x1b[0m");
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

/// `devcmd forward --auto`: follows the dev servers of `peer` (`/api/ports`).
fn auto_forward(cfg: &Config, peer: &Peer, fixed: Vec<u16>) -> Result<()> {
    let mut active: HashMap<u16, (Forwarding, String)> = HashMap::new();
    let mut warned = false;
    loop {
        let p = Config::load()
            .ok()
            .and_then(|c| c.peer(&peer.id).cloned())
            .unwrap_or_else(|| peer.clone());
        let list = server::http("GET", &peers::endpoint(cfg, Some(&p)), "/api/ports", None, Duration::from_secs(5)).ok().and_then(|(status, body)| {
            if status == 404 && !warned {
                eprintln!("\x1b[33m!\x1b[0m {} runs an older devcmd without `ports` – update it (devcmd update --all)", p.name);
            }
            (status == 200).then(|| serde_json::from_str::<Vec<crate::ports::Listener>>(&body).ok()).flatten()
        });
        match list {
            Some(list) => {
                warned = false;
                let dev: Vec<&crate::ports::Listener> = list
                    .iter()
                    .filter(|l| l.dev && !fixed.contains(&l.port))
                    .collect();
                for l in &dev {
                    if active.contains_key(&l.port) {
                        continue;
                    }
                    let what = l
                        .container
                        .as_ref()
                        .map(|c| format!("docker: {c}"))
                        .or_else(|| (!l.kind.is_empty()).then(|| l.kind.clone()))
                        .unwrap_or_else(|| l.process.clone());
                    match Forwarding::start(&p.slug, l.port, l.port) {
                        Ok(f) => {
                            println!(
                                "\x1b[32m+\x1b[0m http://localhost:{:<6} → {} port {} \x1b[2m({what})\x1b[0m",
                                f.local, p.name, l.port
                            );
                            active.insert(l.port, (f, what));
                        }
                        Err(e) => eprintln!("\x1b[33m!\x1b[0m port {}: {e:#}", l.port),
                    }
                }
                let gone: Vec<u16> = active
                    .keys()
                    .filter(|port| !dev.iter().any(|l| l.port == **port))
                    .copied()
                    .collect();
                for port in gone {
                    if let Some((f, what)) = active.remove(&port) {
                        println!(
                            "\x1b[31m-\x1b[0m localhost:{:<6} \x1b[2m({what} stopped on {})\x1b[0m",
                            f.local, p.name
                        );
                    }
                }
            }
            None => {
                if !warned {
                    eprintln!("\x1b[2m{} not reachable – waiting …\x1b[0m", p.name);
                    warned = true;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

// ---------------------------------------------------------------- remote shell
//
// Client → device frames on the upload connection:
//   0, u32 length, bytes      keyboard input
//   1, u16 cols, u16 rows     terminal size changed
// Device → client: the raw terminal output.

const FRAME_INPUT: u8 = 0;
const FRAME_RESIZE: u8 = 1;
// Device → client (framed shells): 0 output, 2 exit code (i32).
const FRAME_OUTPUT: u8 = 0;
const FRAME_EXIT: u8 = 2;

/// Exit codes of finished shells by process id.
#[cfg(unix)]
static SHELL_EXITS: Mutex<Vec<(i32, i32)>> = Mutex::new(Vec::new());

/// Terminal output as frames, then the shell's exit code.
#[cfg(unix)]
fn shell_output(from: &mut impl Read, out: &mut impl Write, pid: i32) -> io::Result<()> {
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        out.write_all(&[FRAME_OUTPUT])?;
        out.write_all(&(n as u32).to_be_bytes())?;
        out.write_all(&buf[..n])?;
        out.flush()?;
    }
    // The terminal closed; the exit status follows right after.
    let until = Instant::now() + Duration::from_secs(5);
    let code = loop {
        let found = {
            let mut e = SHELL_EXITS.lock().unwrap_or_else(|e| e.into_inner());
            e.iter().position(|(p, _)| *p == pid).map(|i| e.remove(i).1)
        };
        if let Some(c) = found {
            break c;
        }
        if Instant::now() > until {
            break 0;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    out.write_all(&[FRAME_EXIT])?;
    out.write_all(&4u32.to_be_bytes())?;
    out.write_all(&code.to_be_bytes())?;
    out.flush()
}

#[cfg(unix)]
fn login_shell() -> String {
    if let Ok(s) = std::env::var("SHELL")
        && !s.is_empty()
    {
        return s;
    }
    // SAFETY: getpwuid returns a pointer into static storage (or null).
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_shell)
                .to_string_lossy()
                .to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    "/bin/sh".into()
}

#[cfg(unix)]
fn set_winsize(fd: i32, cols: u16, rows: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads a winsize struct.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
}

/// Starts the user's login shell (or `sh -lc cmd`) on a new pseudo terminal.
#[cfg(unix)]
fn spawn_shell(
    cols: u16,
    rows: u16,
    term: Option<String>,
    lang: Option<String>,
    command: Option<String>,
) -> io::Result<(fs::File, i32)> {
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    let (mut master, mut slave) = (0, 0);
    let mut ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty fills in two new descriptors. (macOS declares the
    // size argument as mutable, Linux as const.)
    #[allow(clippy::unnecessary_mut_passed)]
    if unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned from here on.
    let (master, slave) = unsafe {
        libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
    };
    let shell = login_shell();
    let mut cmd = Command::new(&shell);
    match &command {
        Some(c) => cmd.arg("-l").arg("-c").arg(c),
        None => cmd.arg("-l"),
    };
    cmd.stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    cmd.env(
        "TERM",
        term.filter(|t| !t.is_empty() && t.len() < 64)
            .unwrap_or_else(|| "xterm-256color".into()),
    );
    cmd.env("SHELL", &shell).env_remove("DEVCMD_NO_SERVICE");
    if let Some(l) = lang.filter(|l| !l.is_empty() && l.len() < 64) {
        cmd.env("LANG", l);
    }
    if let Some(h) = dirs::home_dir() {
        cmd.current_dir(h);
    }
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let pid = child.id() as i32;
    // Reap the shell when it exits and keep its exit code for the client.
    std::thread::spawn(move || {
        use std::os::unix::process::ExitStatusExt;
        if let Ok(st) = child.wait() {
            let code = st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(1));
            let mut e = SHELL_EXITS.lock().unwrap_or_else(|e| e.into_inner());
            if e.len() > 256 {
                e.remove(0);
            }
            e.push((pid, code));
        }
    });
    Ok((master, pid))
}

/// Feeds client frames into the terminal until the client closes.
#[cfg(unix)]
fn shell_input(mut from: impl Read, mut master: fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut kind = [0u8; 1];
    loop {
        if from.read(&mut kind)? == 0 {
            return Ok(());
        }
        match kind[0] {
            FRAME_INPUT => {
                let mut len = [0u8; 4];
                from.read_exact(&mut len)?;
                let len = u32::from_be_bytes(len) as usize;
                if len > 1 << 20 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "frame too large",
                    ));
                }
                let mut data = vec![0u8; len];
                from.read_exact(&mut data)?;
                master.write_all(&data)?;
            }
            FRAME_RESIZE => {
                let mut size = [0u8; 4];
                from.read_exact(&mut size)?;
                let cols = u16::from_be_bytes([size[0], size[1]]);
                let rows = u16::from_be_bytes([size[2], size[3]]);
                if cols > 0 && rows > 0 {
                    set_winsize(master.as_raw_fd(), cols, rows);
                }
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown frame")),
        }
    }
}

/// Restores the terminal when the shell ends (also on errors).
struct RawMode(bool);

impl Drop for RawMode {
    fn drop(&mut self) {
        if self.0 {
            let _ = ratatui::crossterm::terminal::disable_raw_mode();
        }
    }
}

/// `devcmd shell [--on device] [-- command]`
pub fn shell(on: Option<String>, command: Vec<String>) -> Result<i32> {
    use std::io::IsTerminal;
    let mut cfg = Config::load()?;
    let peer = pick(&mut cfg, on.as_deref(), "shell", offers_shell)?;
    let ep = endpoint(&peer.slug)?;
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let (cols, rows) = if tty {
        ratatui::crossterm::terminal::size().unwrap_or((80, 24))
    } else {
        (80, 24)
    };
    let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
    let mut query = format!("kind=shell&frames=1&cols={cols}&rows={rows}");
    if let Ok(t) = std::env::var("TERM") {
        query.push_str(&format!("&term={}", b64(&t)));
    }
    if let Ok(l) = std::env::var("LANG") {
        query.push_str(&format!("&lang={}", b64(&l)));
    }
    // Input from a pipe: no echo, and without a command a plain `sh -s` that
    // ends at the end of the input (a line editor would ignore it).
    let piped = !std::io::stdin().is_terminal();
    let command = match (command.is_empty(), piped) {
        (true, false) => None,
        (true, true) => Some("stty -echo 2>/dev/null; PS1= PS2= exec /bin/sh -s".to_string()),
        (false, false) => Some(command.join(" ")),
        (false, true) => Some(format!("stty -echo 2>/dev/null; {}", command.join(" "))),
    };
    if let Some(c) = &command {
        query.push_str(&format!("&cmd={}", b64(c)));
    }
    let Tunnel {
        mut down,
        up,
        framed,
    } = open(&ep, &query)?;
    if tty && command.is_none() {
        eprintln!(
            "\x1b[2mShell on {} – exit with `exit` or Ctrl-D.\x1b[0m",
            peer.name
        );
    }
    let _raw = RawMode(tty && ratatui::crossterm::terminal::enable_raw_mode().is_ok());
    let up = Arc::new(Mutex::new(up));
    let done = Arc::new(AtomicBool::new(false));

    // Keyboard → device.
    let input_up = up.clone();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 4096];
        let send = |data: &[u8]| {
            let mut frame = Vec::with_capacity(data.len() + 5);
            frame.push(FRAME_INPUT);
            frame.extend_from_slice(&(data.len() as u32).to_be_bytes());
            frame.extend_from_slice(data);
            let mut u = input_up.lock().unwrap_or_else(|e| e.into_inner());
            u.write_all(&frame).and_then(|_| u.flush()).is_ok()
        };
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => {
                    // End of input (e.g. piped): like Ctrl-D in a terminal. The
                    // connection stays open – closing it hangs up the shell.
                    send(&[0x04]);
                    break;
                }
                Ok(n) => {
                    if !send(&buf[..n]) {
                        break;
                    }
                }
            }
        }
    });
    // Window size → device.
    if tty {
        let size_up = up.clone();
        let size_done = done.clone();
        std::thread::spawn(move || {
            let mut last = (cols, rows);
            while !size_done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250));
                let Ok(now) = ratatui::crossterm::terminal::size() else {
                    continue;
                };
                if now != last {
                    last = now;
                    let mut frame = vec![FRAME_RESIZE];
                    frame.extend_from_slice(&now.0.to_be_bytes());
                    frame.extend_from_slice(&now.1.to_be_bytes());
                    let mut u = size_up.lock().unwrap_or_else(|e| e.into_inner());
                    if u.write_all(&frame).and_then(|_| u.flush()).is_err() {
                        break;
                    }
                }
            }
        });
    }
    // Device → screen.
    let mut code = 0;
    if framed {
        let mut stdout = std::io::stdout().lock();
        let mut head = [0u8; 5];
        while down.read_exact(&mut head).is_ok() {
            let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            if len > 1 << 20 {
                break;
            }
            let mut data = vec![0u8; len];
            if down.read_exact(&mut data).is_err() {
                break;
            }
            match head[0] {
                FRAME_OUTPUT => {
                    if stdout
                        .write_all(&data)
                        .and_then(|_| stdout.flush())
                        .is_err()
                    {
                        break;
                    }
                }
                FRAME_EXIT if len == 4 => {
                    code = i32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    break;
                }
                _ => {}
            }
        }
    } else {
        let _ = pump(&mut down, std::io::stdout().lock());
    }
    done.store(true, Ordering::SeqCst);
    drop(_raw);
    if let Ok(u) = up.lock() {
        let _ = u.tcp().shutdown(Shutdown::Both);
    }
    Ok(code)
}

// ---------------------------------------------------------------- remote docker

/// Where the local Docker socket for a device lives. Unix socket paths are
/// limited to ~100 bytes, so keep it short (and without spaces for DOCKER_HOST).
pub fn docker_sock_path(slug: &str) -> PathBuf {
    let dir = if let Some(d) = std::env::var_os("DEVCMD_RUNTIME_DIR") {
        PathBuf::from(d)
    } else if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".devcmd")
            .join("run")
    } else if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(r).join("devcmd")
    } else {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("devcmd")
            .join("run")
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
            bail!(
                "socket path too long: {} (set DEVCMD_RUNTIME_DIR)",
                path.display()
            );
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        if path.exists() {
            if socket_alive(&path) {
                bail!(
                    "{} is already served by another devcmd process",
                    path.display()
                );
            }
            fs::remove_file(&path)?;
        }
        let listener =
            UnixListener::bind(&path).with_context(|| format!("creating {}", path.display()))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let slug = slug.to_string();
        std::thread::Builder::new()
            .name(format!("docker-{slug}"))
            .spawn(move || {
                for conn in listener.incoming() {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    let slug = slug.clone();
                    std::thread::spawn(move || {
                        match endpoint(&slug).and_then(|ep| open(&ep, "kind=docker")) {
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
            if self.running.contains_key(slug)
                || self
                    .failed
                    .get(slug)
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
            {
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
    std::env::split_paths(&path)
        .map(|d| d.join("docker"))
        .find(|p| p.is_file())
}

/// Name of the Docker context for a device; avoids taking over foreign contexts.
fn context_name(docker: &Path, slug: &str, host: &str) -> String {
    let inspect = |name: &str| -> Option<String> {
        let out = Command::new(docker)
            .args([
                "context",
                "inspect",
                name,
                "--format",
                "{{.Endpoints.docker.Host}}",
            ])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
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
    println!(
        "\x1b[32m✓\x1b[0m Docker of \x1b[1m{}\x1b[0m is available at {host}",
        peer.name
    );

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
            let exists = Command::new(&docker)
                .args(["context", "inspect", &name])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            let verb = if exists { "update" } else { "create" };
            let out = Command::new(&docker)
                .args([
                    "context",
                    verb,
                    &name,
                    "--description",
                    &format!("devcmd: Docker of {}", peer.name),
                    "--docker",
                    &format!("host={host}"),
                ])
                .output()?;
            if !out.status.success() {
                bail!(
                    "docker context {verb} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let version = Command::new(&docker)
                .args([
                    "--context",
                    &name,
                    "version",
                    "--format",
                    "{{.Server.Version}} ({{.Server.Os}}/{{.Server.Arch}})",
                ])
                .stderr(Stdio::piped())
                .output();
            match version {
                Ok(o) if o.status.success() => println!(
                    "\x1b[32m✓\x1b[0m Docker {} answers",
                    String::from_utf8_lossy(&o.stdout).trim()
                ),
                Ok(o) => println!(
                    "\x1b[33m!\x1b[0m test failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
                Err(e) => println!("\x1b[33m!\x1b[0m test failed: {e}"),
            }
            println!(
                "\nUse it:\n  docker --context {name} ps          one command\n  docker context use {name}           as default (back: docker context use default)"
            );
            println!(
                "  devcmd compose --on {} up -d       compose with the project files sent along",
                peer.slug
            );
        }
        None => {
            println!(
                "\nThe docker CLI is not installed here (macOS: brew install docker). Any Docker client works with:\n  export DOCKER_HOST={host}"
            );
        }
    }
    Ok(())
}

pub fn docker_disconnect(device: &str) -> Result<()> {
    let mut cfg = Config::load()?;
    let slug = cfg
        .peer(device)
        .map(|p| p.slug.clone())
        .unwrap_or_else(|| device.to_string());
    let before = cfg.docker.connect.len();
    cfg.docker.connect.retain(|s| *s != slug);
    if cfg.docker.connect.len() == before {
        bail!("Docker of '{device}' is not connected");
    }
    cfg.save()?;
    let host = format!("unix://{}", docker_sock_path(&slug).display());
    if let Some(docker) = docker_cli() {
        for name in [slug.clone(), format!("devcmd-{slug}")] {
            let out = Command::new(&docker)
                .args([
                    "context",
                    "inspect",
                    &name,
                    "--format",
                    "{{.Endpoints.docker.Host}}",
                ])
                .stderr(Stdio::null())
                .output();
            if out.is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == host
            }) {
                let _ = Command::new(&docker)
                    .args(["context", "rm", "-f", &name])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
    println!("✓ Docker of {slug} disconnected");
    Ok(())
}

pub fn docker_status() -> Result<()> {
    let cfg = Config::load()?;
    match (cfg.docker.accept, docker_socket()) {
        (true, Some(s)) => println!(
            "\x1b[32m●\x1b[0m This device shares its Docker engine ({}) with paired devices",
            s.display()
        ),
        (true, None) => {
            println!("\x1b[33m●\x1b[0m Docker is shared, but no Docker engine runs here")
        }
        (false, Some(_)) => {
            println!("○ This device does not share Docker – `devcmd allow docker` to share it")
        }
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
            if up {
                "\x1b[32m●\x1b[0m"
            } else {
                "\x1b[33m○\x1b[0m"
            },
            path.display(),
            if up {
                "ready"
            } else {
                "socket not served – is the service running?"
            }
        );
    }
    Ok(())
}

/// `devcmd docker proxy <device>`: serve the socket in the foreground.
pub fn docker_proxy(device: &str) -> Result<()> {
    let cfg = Config::load()?;
    let p = cfg
        .peer(device)
        .ok_or_else(|| anyhow!("'{device}' is not paired"))?;
    let proxy = DockerProxy::start(&p.slug)?;
    println!(
        "Docker of {} at unix://{} – Ctrl-C stops",
        p.name,
        proxy.path().display()
    );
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
