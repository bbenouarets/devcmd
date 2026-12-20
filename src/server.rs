//! LAN git server: git's smart-HTTP protocol served through `git http-backend`.
//!
//! Every request for `/<name>.git/...` is handed to `git http-backend` (CGI),
//! so clients get the exact same protocol (v0/v1/v2, push, fetch, shallow…)
//! as with any other git hosting. On top of that devcmd adds:
//! * token authentication (HTTP basic auth, the password is the token)
//! * automatic creation of a bare repository on the first push
//! * a JSON API (`/api/info`) and a small HTML index
//! * mDNS announcement so other machines find the server without configuration

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, StatusCode};

use crate::util;

/// Bodies larger than this are spooled to a temporary file instead of memory.
const SPOOL_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub root: PathBuf,
    pub bind: IpAddr,
    pub port: u16,
    /// `None` disables authentication.
    pub token: Option<String>,
    pub read_only: bool,
    pub name: String,
    pub announce: bool,
    /// Log every fetch (noisy for sync clients polling regularly).
    pub log_fetches: bool,
    /// Also accept the tokens of paired devices and answer pairing requests.
    pub peers: bool,
    /// Device id announced via mDNS (lets peers find us after IP changes).
    pub device_id: Option<String>,
    /// Encrypt connections from other devices (TLS front on the public port,
    /// HTTP only on loopback). Off only for the legacy `devcmd serve`.
    pub tls: bool,
}

/// Where access logs go: stdout for `devcmd serve`, a ring buffer for the TUI.
#[derive(Clone)]
pub enum Logger {
    Stdout,
    Buffer(Arc<Mutex<VecDeque<String>>>),
}

impl Logger {
    pub fn log(&self, msg: impl Into<String>) {
        let msg = msg.into();
        match self {
            Logger::Stdout => println!("{} {msg}", timestamp()),
            Logger::Buffer(buf) => {
                let mut b = buf.lock().unwrap();
                if b.len() >= 200 {
                    b.pop_front();
                }
                b.push_back(format!("{} {msg}", timestamp()));
            }
        }
    }
}

pub fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Local time without a timezone database: good enough for a log column.
    let offset = local_utc_offset_secs();
    let t = (secs as i64 + offset).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60)
}

pub fn local_utc_offset_secs() -> i64 {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    crate::util::utc_offset_at(now as i64)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoInfo {
    pub name: String,
    pub head: Option<String>,
    pub last_commit: Option<String>,
    pub last_activity: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    /// Device id (empty for servers started with `devcmd serve`).
    #[serde(default)]
    pub id: String,
    pub version: String,
    pub read_only: bool,
    pub repos: Vec<RepoInfo>,
    /// Remote build support (devices paired with this one).
    #[serde(default)]
    pub build: Option<crate::build::BuildInfo>,
    /// What paired devices may use here (builds, Docker, ports).
    #[serde(default)]
    pub access: Option<crate::tunnel::Access>,
    /// Load, memory, disk (paired devices only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<crate::sysinfo::Stats>,
    /// MAC and interface addresses (paired devices only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<crate::sysinfo::Net>,
    /// Load of the last hour (paired devices only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<crate::health::Sample>,
}

pub struct ServerHandle {
    server: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
    mdns: Option<crate::discovery::Announcement>,
    front: Option<crate::tls::Front>,
    pub options: ServerOptions,
}

impl ServerHandle {
    pub fn urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        if self.options.bind.is_unspecified() {
            if let Some(ip) = util::primary_ip() {
                urls.push(format!("{ip}:{}", self.options.port));
            }
            urls.push(format!("{}.local:{}", util::hostname(), self.options.port));
        } else {
            urls.push(format!("{}:{}", self.options.bind, self.options.port));
        }
        let scheme = if self.options.tls {
            "https://"
        } else {
            "http://"
        };
        urls.into_iter().map(|u| format!("{scheme}{u}")).collect()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        drop(self.mdns.take());
        if let Some(mut f) = self.front.take() {
            f.stop();
        }
        self.server.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Blocks until the server stops (used by `devcmd serve`).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn start(options: ServerOptions, logger: Logger) -> Result<ServerHandle> {
    check_git_http_backend()?;
    fs::create_dir_all(&options.root)
        .with_context(|| format!("creating {}", options.root.display()))?;
    let addr = SocketAddr::new(options.bind, options.port);
    // With TLS the public port belongs to the TLS front; the HTTP server only
    // listens on loopback behind it.
    let (server, front) = if options.tls {
        let public = std::net::TcpListener::bind(addr)
            .map_err(|e| anyhow!("cannot listen on {addr}: {e}"))?;
        let inner = tiny_http::Server::http("127.0.0.1:0")
            .map_err(|e| anyhow!("cannot start the HTTP server: {e}"))?;
        let inner_addr = inner
            .server_addr()
            .to_ip()
            .ok_or_else(|| anyhow!("no inner address"))?;
        let log = logger.clone();
        let front = crate::tls::start_front(public, inner_addr, Arc::new(move |m| log.log(m)))?;
        (inner, Some(front))
    } else {
        (
            tiny_http::Server::http(addr).map_err(|e| anyhow!("cannot listen on {addr}: {e}"))?,
            None,
        )
    };
    let server = Arc::new(server);

    let mdns = if options.announce {
        match crate::discovery::announce(
            &options.name,
            options.port,
            options.token.is_some(),
            options.device_id.as_deref(),
        ) {
            Ok(d) => Some(d),
            Err(e) => {
                logger.log(format!("mDNS announcement disabled: {e}"));
                None
            }
        }
    } else {
        None
    };

    let ctx = Arc::new(Ctx {
        opts: options.clone(),
        logger,
    });
    let srv = server.clone();
    let thread = std::thread::Builder::new()
        .name("devcmd-http".into())
        .spawn(move || {
            for req in srv.incoming_requests() {
                let ctx = ctx.clone();
                let _ = std::thread::Builder::new()
                    .name("devcmd-req".into())
                    .spawn(move || handle(&ctx, req));
            }
        })?;

    Ok(ServerHandle {
        server,
        thread: Some(thread),
        mdns,
        front,
        options,
    })
}

/// git must run (`http-backend` ships with it). `git http-backend --help`
/// used to be the probe – it starts `man`, which cost ~30 ms per server start.
fn check_git_http_backend() -> Result<()> {
    let out = Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match out {
        Ok(_) => Ok(()),
        Err(e) => Err(anyhow!("git is not available: {e}")),
    }
}

struct Ctx {
    opts: ServerOptions,
    logger: Logger,
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn get_header<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn handle(ctx: &Ctx, mut req: Request) {
    let (origin, _encrypted) = crate::tls::origin(req.remote_addr().copied());
    let remote = origin
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "?".into());
    let from_here = origin.is_some_and(|ip| ip.is_loopback());
    let (path, query) = match req.url().split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (req.url().to_string(), String::new()),
    };
    let path = percent_decode(&path);

    // Pairing happens before the devices share a token; the code proves it.
    if ctx.opts.peers && *req.method() == Method::Post && path.starts_with("/api/pair") {
        let mut body = String::new();
        let _ = req.as_reader().take(64 * 1024).read_to_string(&mut body);
        let (code, text) = match path.as_str() {
            "/api/pair/start" if ctx.opts.tls => crate::peers::handle_pair_start(&body),
            "/api/pair/finish" if ctx.opts.tls => crate::peers::handle_pair_finish(&body, origin),
            _ => (
                410,
                "{\"error\":\"this device needs encrypted pairing – update devcmd\"}".to_string(),
            ),
        };
        if code == 200 && path == "/api/pair/finish" {
            ctx.logger.log(format!("{remote} paired"));
        }
        let _ = req.respond(
            Response::from_string(text)
                .with_status_code(code)
                .with_header(header("Content-Type", "application/json")),
        );
        return;
    }

    // The shared build cache checks its callers itself (build tools use a
    // cache-only credential).
    if ctx.opts.peers && (path == "/cache" || path.starts_with("/cache/")) {
        if let Err(e) =
            crate::cache::serve(req, &path, ctx.opts.token.as_deref(), from_here, &|m| {
                ctx.logger.log(m)
            })
        {
            ctx.logger.log(format!("{remote} cache: {e:#}"));
        }
        return;
    }

    if !authorized(ctx, &req) {
        let resp = Response::from_string("authentication required\n")
            .with_status_code(401)
            .with_header(header("WWW-Authenticate", "Basic realm=\"devcmd\""));
        let _ = req.respond(resp);
        return;
    }

    // Git on this device reaches paired devices through here (encrypted).
    if ctx.opts.peers && path.starts_with("/~peer/") {
        let own = ctx
            .opts
            .token
            .as_deref()
            .is_some_and(|t| basic_password(&req).is_some_and(|p| util::secure_eq(&p, t)));
        let result = if from_here && own {
            proxy_to_peer(ctx, req)
        } else {
            req.respond(Response::from_string("only for this device\n").with_status_code(403))
                .map_err(Into::into)
        };
        if let Err(e) = result {
            ctx.logger.log(format!("proxy: {e:#}"));
        }
        return;
    }

    let result = match (req.method(), path.as_str()) {
        (Method::Get, "/") => respond_index(ctx, req),
        (Method::Get, "/api/info") => respond_info(ctx, req),
        (Method::Post, "/api/unpair") if ctx.opts.peers => {
            let code = basic_password(&req)
                .map(|g| crate::peers::handle_unpair(&g))
                .unwrap_or(400);
            if code == 200 {
                ctx.logger.log(format!("{remote} unpaired"));
            }
            req.respond(Response::from_string("").with_status_code(code))
                .map_err(Into::into)
        }
        (_, p) if ctx.opts.peers && p.starts_with("/api/tunnel/") => {
            let password = basic_password(&req);
            crate::tunnel::serve(req, p, &query, ctx.opts.token.as_deref(), password, &|m| {
                ctx.logger.log(m)
            })
        }
        (
            Method::Post,
            "/api/update" | "/api/handoff" | "/api/handoff/done" | "/api/revoke" | "/api/rotate",
        ) if ctx.opts.peers => {
            let password = basic_password(&req);
            match crate::build::requester(ctx.opts.token.as_deref(), password.as_deref())
                .filter(|c| c != "local")
            {
                None => req
                    .respond(
                        Response::from_string("only for paired devices\n").with_status_code(403),
                    )
                    .map_err(Into::into),
                Some(peer) => {
                    let mut body = String::new();
                    let _ = req.as_reader().take(64 * 1024).read_to_string(&mut body);
                    let (code, text) = if path == "/api/revoke" {
                        crate::security::handle_revoke(&body, &peer, &|m| ctx.logger.log(m))
                    } else if path == "/api/rotate" {
                        crate::security::handle_rotate(&body, &peer, &|m| ctx.logger.log(m))
                    } else if path == "/api/update" {
                        crate::update::handle_remote(&|m| ctx.logger.log(m))
                    } else if path == "/api/handoff/done" {
                        crate::handoff::handle_done(&body, &peer, &|m| ctx.logger.log(m))
                    } else {
                        crate::handoff::handle(&body, &peer, &|m| ctx.logger.log(m))
                    };
                    req.respond(Response::from_string(text).with_status_code(code))
                        .map_err(Into::into)
                }
            }
        }
        (Method::Post, p)
            if ctx.opts.peers
                && (p.starts_with("/api/env/")
                    || p.starts_with("/api/stash/")
                    || p == "/api/mirror/request"
                    || p == "/api/mirror/snapshot") =>
        {
            let password = basic_password(&req);
            match crate::build::requester(ctx.opts.token.as_deref(), password.as_deref())
                .filter(|c| c != "local")
            {
                None => req
                    .respond(
                        Response::from_string("only for paired devices\n").with_status_code(403),
                    )
                    .map_err(Into::into),
                Some(peer) => {
                    // Stash bundles are base64 in JSON.
                    let limit = if p.starts_with("/api/stash/") {
                        (crate::stash::MAX_BUNDLE as u64) * 4 / 3 + 64 * 1024
                    } else {
                        16 * 1024 * 1024
                    };
                    let mut body = String::new();
                    let _ = req.as_reader().take(limit).read_to_string(&mut body);
                    let log = |m| ctx.logger.log(m);
                    let (code, text) = if p.starts_with("/api/env/") {
                        crate::envsync::handle(p, &body, &peer, &log)
                    } else if p.starts_with("/api/stash/") {
                        crate::stash::handle(p, &body, &peer, &log)
                    } else if p == "/api/mirror/snapshot" {
                        crate::backup::handle(&body, &peer, &log)
                    } else {
                        crate::mirror::handle_request(&body, &peer, &log)
                    };
                    req.respond(Response::from_string(text).with_status_code(code))
                        .map_err(Into::into)
                }
            }
        }
        (Method::Get, "/api/logs" | "/api/logs/sources") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::logs::serve(
                req,
                &path,
                &query,
                ctx.opts.token.as_deref(),
                password,
                &|m| ctx.logger.log(m),
            )
        }
        (Method::Get, "/api/overview") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::dashboard::serve(req, ctx.opts.token.as_deref(), password)
        }
        (Method::Get, "/api/space") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::space::serve(req, ctx.opts.token.as_deref(), password)
        }
        (Method::Get, "/api/skills") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::skills::serve(req, ctx.opts.token.as_deref(), password)
        }
        (Method::Get, "/api/top") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::top::serve(req, &query, ctx.opts.token.as_deref(), password)
        }
        (Method::Get, "/api/ports") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::ports::serve(req, ctx.opts.token.as_deref(), password)
        }
        (Method::Get, "/api/files/list" | "/api/files/get") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::browse::serve(
                req,
                &path,
                &query,
                ctx.opts.token.as_deref(),
                password,
                &|m| ctx.logger.log(m),
            )
        }
        (_, "/api/send" | "/api/clip") if ctx.opts.peers => {
            let password = basic_password(&req);
            crate::transfer::serve(
                req,
                &path,
                &query,
                ctx.opts.token.as_deref(),
                password,
                &|m| ctx.logger.log(m),
            )
        }
        (_, p) if ctx.opts.peers && p.starts_with("/api/t3/") => {
            let password = basic_password(&req);
            crate::t3::serve(req, p, ctx.opts.token.as_deref(), password, &|m| {
                ctx.logger.log(m)
            })
        }
        (_, p) if ctx.opts.peers && p.starts_with("/api/build/") => {
            let password = basic_password(&req);
            crate::build::serve(req, p, &query, ctx.opts.token.as_deref(), password, &|m| {
                ctx.logger.log(m)
            })
        }
        _ => match split_repo_path(&path) {
            Some((repo, rest)) => serve_git(ctx, &mut req, &repo, &rest, &query, &remote).and_then(
                |resp| match resp {
                    GitResponse::Cgi(r) => req.respond(r).map_err(Into::into),
                    GitResponse::Plain(code, msg) => req
                        .respond(Response::from_string(msg).with_status_code(code))
                        .map_err(Into::into),
                },
            ),
            None => req
                .respond(Response::from_string("not found\n").with_status_code(404))
                .map_err(Into::into),
        },
    };
    if let Err(e) = result {
        ctx.logger.log(format!("{remote} error: {e:#}"));
    }
}

fn basic_password(req: &Request) -> Option<String> {
    let auth = get_header(req, "Authorization")?;
    let b64 = auth
        .strip_prefix("Basic ")
        .or_else(|| auth.strip_prefix("basic "))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .ok()?;
    let raw = String::from_utf8_lossy(&raw);
    Some(
        raw.split_once(':')
            .map(|(_, p)| p.to_string())
            .unwrap_or_else(|| raw.to_string()),
    )
}

fn authorized(ctx: &Ctx, req: &Request) -> bool {
    let Some(token) = &ctx.opts.token else {
        return true;
    };
    let Some(auth) = get_header(req, "Authorization") else {
        return false;
    };
    let Some(b64) = auth
        .strip_prefix("Basic ")
        .or_else(|| auth.strip_prefix("basic "))
    else {
        return false;
    };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
        return false;
    };
    let raw = String::from_utf8_lossy(&raw);
    let (user, pass) = raw.split_once(':').unwrap_or((&raw, ""));
    if util::secure_eq(pass, token) || util::secure_eq(user, token) {
        return true;
    }
    ctx.opts.peers
        && crate::peers::grants()
            .iter()
            .any(|g| util::secure_eq(pass, g))
}

/// `/team/app.git/info/refs` → (`team/app.git`, `/info/refs`)
fn split_repo_path(path: &str) -> Option<(String, String)> {
    let trimmed = path.trim_start_matches('/');
    let idx = trimmed
        .find(".git/")
        .map(|i| i + 4)
        .or_else(|| trimmed.ends_with(".git").then_some(trimmed.len()))?;
    let repo = &trimmed[..idx];
    let rest = &trimmed[idx..];
    util::valid_repo_name(repo).then(|| {
        (
            repo.to_string(),
            if rest.is_empty() {
                "/".into()
            } else {
                rest.to_string()
            },
        )
    })
}

enum GitResponse {
    Cgi(Response<CgiBody>),
    Plain(u16, String),
}

fn serve_git(
    ctx: &Ctx,
    req: &mut Request,
    repo: &str,
    rest: &str,
    query: &str,
    remote: &str,
) -> Result<GitResponse> {
    let is_push = query.contains("service=git-receive-pack") || rest.ends_with("/git-receive-pack");
    if is_push && ctx.opts.read_only {
        return Ok(GitResponse::Plain(
            403,
            "this devcmd server is read-only\n".into(),
        ));
    }
    // The dotfiles store: only for this device and those it shares dotfiles with.
    if crate::dotfiles::is_repo(repo) {
        let cfg = crate::config::Config::load().unwrap_or_default();
        let who =
            crate::build::requester(ctx.opts.token.as_deref(), basic_password(req).as_deref());
        match who {
            Some(w) if cfg.allows(crate::config::ShareKind::Dotfiles, &w) => {
                if rest == "/git-receive-pack" {
                    crate::audit::record(&w, "dotfiles", "sent dotfile changes");
                }
            }
            _ if ctx.opts.root.join(crate::dotfiles::REPO).exists() => {
                return Ok(GitResponse::Plain(
                    403,
                    format!(
                        "{} does not share dotfiles with this device – run `devcmd allow dotfiles` there\n",
                        cfg.device_name()
                    ),
                ));
            }
            _ => {
                return Ok(GitResponse::Plain(
                    404,
                    format!("repository '{repo}' not found\n"),
                ));
            }
        }
    }
    let repo = if crate::dotfiles::is_repo(repo) {
        crate::dotfiles::REPO
    } else {
        repo
    };

    let repo_dir = ctx.opts.root.join(repo);
    if !repo_dir.exists() {
        if is_push && rest == "/info/refs" {
            init_bare(&repo_dir)?;
            ctx.logger.log(format!("{remote} created {repo}"));
        } else {
            return Ok(GitResponse::Plain(
                404,
                format!("repository '{repo}' not found\n"),
            ));
        }
    }

    if rest == "/git-receive-pack" {
        ctx.logger.log(format!("{remote} push  → {repo}"));
    } else if rest == "/git-upload-pack" && ctx.opts.log_fetches {
        ctx.logger.log(format!("{remote} fetch ← {repo}"));
    }

    let mut cmd = Command::new("git");
    cmd.arg("http-backend")
        .env("GIT_PROJECT_ROOT", &ctx.opts.root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("GATEWAY_INTERFACE", "CGI/1.1")
        .env("SERVER_PROTOCOL", "HTTP/1.1")
        .env("REQUEST_METHOD", req.method().as_str())
        .env("PATH_INFO", format!("/{repo}{rest}"))
        .env("QUERY_STRING", query)
        .env("REMOTE_ADDR", remote)
        // http-backend only enables receive-pack for authenticated users.
        .env("REMOTE_USER", "devcmd")
        .env_remove("GIT_DIR")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(ct) = get_header(req, "Content-Type") {
        cmd.env("CONTENT_TYPE", ct);
    }
    if let Some(enc) = get_header(req, "Content-Encoding") {
        cmd.env("HTTP_CONTENT_ENCODING", enc);
    }
    if let Some(proto) = get_header(req, "Git-Protocol") {
        cmd.env("GIT_PROTOCOL", proto);
    }

    // Read the request body first (spooling large pushes to disk) so the
    // backend can never block on a full pipe while we block on it.
    let body = spool_body(req)?;
    let mut tmp = None;
    match body {
        Body::Empty => {
            cmd.stdin(Stdio::null());
        }
        Body::Memory(ref data) => {
            cmd.env("CONTENT_LENGTH", data.len().to_string())
                .stdin(Stdio::piped());
        }
        Body::File(ref path, len) => {
            cmd.env("CONTENT_LENGTH", len.to_string())
                .stdin(Stdio::from(File::open(path)?));
            tmp = Some(path.clone());
        }
    }

    let mut child = cmd.spawn().context("spawning git http-backend")?;
    if let Body::Memory(data) = body {
        let mut stdin = child.stdin.take().expect("piped stdin");
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }

    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut status = 200u16;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            if k.eq_ignore_ascii_case("Status") {
                status = v
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(500);
            } else if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
                headers.push(h);
            }
        }
    }
    headers.push(header(
        "Server",
        concat!("devcmd/", env!("CARGO_PKG_VERSION")),
    ));

    let body = CgiBody { reader, child, tmp };
    Ok(GitResponse::Cgi(Response::new(
        StatusCode(status),
        headers,
        body,
        None,
        None,
    )))
}

fn init_bare(dir: &Path) -> Result<()> {
    let out = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(dir)
        .output()?;
    if !out.status.success() {
        return Err(anyhow!(
            "git init failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let _ = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["config", "http.receivepack", "true"])
        .status();
    Ok(())
}

enum Body {
    Empty,
    Memory(Vec<u8>),
    File(PathBuf, u64),
}

fn spool_body(req: &mut Request) -> Result<Body> {
    if matches!(req.method(), Method::Get | Method::Head) {
        return Ok(Body::Empty);
    }
    let reader = req.as_reader();
    let mut buf = Vec::new();
    let read = reader.take(SPOOL_LIMIT as u64 + 1).read_to_end(&mut buf)?;
    if read <= SPOOL_LIMIT {
        return Ok(Body::Memory(buf));
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "devcmd-{}-{}.body",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = File::create(&path)?;
    file.write_all(&buf)?;
    let rest = io::copy(reader, &mut file)?;
    file.flush()?;
    Ok(Body::File(path, buf.len() as u64 + rest))
}

/// Streams the CGI output and reaps the child (and temp file) afterwards.
struct CgiBody {
    reader: BufReader<ChildStdout>,
    child: Child,
    tmp: Option<PathBuf>,
}

impl Read for CgiBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Drop for CgiBody {
    fn drop(&mut self) {
        let _ = self.child.wait();
        if let Some(p) = self.tmp.take() {
            let _ = fs::remove_file(p);
        }
    }
}

pub fn list_repos(root: &Path) -> Vec<RepoInfo> {
    let mut repos = Vec::new();
    let mut visit = |dir: &Path, prefix: &str| -> Vec<PathBuf> {
        let mut groups = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else {
            return groups;
        };
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.ends_with(".git") {
                repos.push(repo_info(&p, format!("{prefix}{fname}")));
            } else if prefix.is_empty()
                && fname != "handoff"
                && fname != "mirrors"
                && fname != "devcmd"
            {
                groups.push(p);
            }
        }
        groups
    };
    for g in visit(root, "") {
        let prefix = format!("{}/", g.file_name().unwrap_or_default().to_string_lossy());
        visit(&g, &prefix);
    }
    repos.sort_by(|a, b| a.name.cmp(&b.name));
    repos
}

fn repo_info(dir: &Path, name: String) -> RepoInfo {
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("--git-dir")
            .arg(dir)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    // Branches and tags only: not the backups below refs/devcmd/.
    let last = git(&[
        "log",
        "-1",
        "--branches",
        "--tags",
        "--format=%ct\x1f%an: %s",
    ]);
    let (last_activity, last_commit) = match last.as_deref().and_then(|l| l.split_once('\x1f')) {
        Some((ts, msg)) => (ts.parse().ok(), Some(msg.to_string())),
        None => (None, None),
    };
    RepoInfo {
        name,
        head: git(&["symbolic-ref", "--short", "HEAD"]),
        last_commit,
        last_activity,
    }
}

fn respond_info(ctx: &Ctx, req: Request) -> Result<()> {
    // Sharing can be limited per device: answer for the asking one.
    let cfg = crate::config::Config::load().unwrap_or_default();
    let asking =
        crate::build::requester(ctx.opts.token.as_deref(), basic_password(&req).as_deref())
            .unwrap_or_default();
    let info = ServerInfo {
        name: ctx.opts.name.clone(),
        id: ctx.opts.device_id.clone().unwrap_or_default(),
        version: env!("CARGO_PKG_VERSION").into(),
        read_only: ctx.opts.read_only,
        repos: list_repos(&ctx.opts.root),
        build: ctx.opts.peers.then(|| {
            crate::build::local_info(cfg.allows(crate::config::ShareKind::Builds, &asking))
        }),
        access: ctx
            .opts
            .peers
            .then(|| crate::tunnel::access_for(&cfg, &asking)),
        stats: (ctx.opts.peers && !asking.is_empty()).then(crate::sysinfo::stats),
        history: if ctx.opts.peers && !asking.is_empty() {
            crate::health::history()
        } else {
            Vec::new()
        },
        net: (ctx.opts.peers && !asking.is_empty()).then(crate::sysinfo::net),
    };
    let json = serde_json::to_string(&info)?;
    req.respond(
        Response::from_string(json).with_header(header("Content-Type", "application/json")),
    )?;
    Ok(())
}

fn respond_index(ctx: &Ctx, req: Request) -> Result<()> {
    let host = get_header(&req, "Host").unwrap_or("localhost").to_string();
    let mut rows = String::new();
    for r in list_repos(&ctx.opts.root) {
        rows.push_str(&format!(
            "<tr><td><b>{}</b></td><td><code>git clone http://{}/{}</code></td><td>{}</td></tr>",
            html_escape(&r.name),
            html_escape(&host),
            html_escape(&r.name),
            html_escape(r.last_commit.as_deref().unwrap_or("—"))
        ));
    }
    if rows.is_empty() {
        rows =
            "<tr><td colspan=3>No repositories yet. Push one: <code>devcmd share</code></td></tr>"
                .into();
    }
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>devcmd · {name}</title>\
         <style>body{{font:14px ui-monospace,monospace;background:#1e1e2e;color:#cdd6f4;margin:2rem}}\
         h1{{color:#89b4fa}}table{{border-collapse:collapse}}td{{padding:.4rem 1rem;border-bottom:1px solid #45475a}}\
         code{{color:#a6e3a1}}</style><h1>devcmd · {name}</h1><table>{rows}</table>",
        name = html_escape(&ctx.opts.name)
    );
    req.respond(
        Response::from_string(html).with_header(header("Content-Type", "text/html; charset=utf-8")),
    )?;
    Ok(())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `/~peer/<slug>/<path>`: forwards a request of this device's git to the
/// paired device, encrypted and with its token, and streams the answer back.
fn proxy_to_peer(ctx: &Ctx, mut req: Request) -> Result<()> {
    let url = req.url().to_string();
    let rest = url.strip_prefix("/~peer/").unwrap_or_default();
    let (slug, path) = rest
        .split_once('/')
        .map(|(s, p)| (s.to_string(), format!("/{p}")))
        .unwrap_or((rest.to_string(), "/".into()));
    let cfg = crate::config::Config::load()?;
    let fail = |req: Request, code: u16, msg: String| -> Result<()> {
        ctx.logger.log(format!("proxy {slug}: {msg}"));
        req.respond(Response::from_string(format!("devcmd: {msg}\n")).with_status_code(code))
            .map_err(Into::into)
    };
    let Some(peer) = cfg.peer(&slug).cloned() else {
        return fail(req, 404, format!("'{slug}' is not paired"));
    };
    if peer.fp.is_empty() {
        return fail(
            req,
            502,
            format!(
                "{} was paired before encryption – pair again: devcmd pair",
                peer.name
            ),
        );
    }
    if peer.addr.is_empty() {
        return fail(
            req,
            502,
            format!("address of {} unknown – is it online?", peer.name),
        );
    }
    let body = spool_body(&mut req)?;
    let ep = crate::peers::endpoint(&cfg, Some(&peer));
    let (mut conn, _) = match crate::tls::connect(&ep, std::time::Duration::from_secs(600)) {
        Ok(c) => c,
        Err(e) => {
            if let Body::File(p, _) = &body {
                let _ = fs::remove_file(p);
            }
            return fail(req, 502, format!("{e:#}"));
        }
    };
    let len = match &body {
        Body::Empty => 0,
        Body::Memory(b) => b.len() as u64,
        Body::File(_, n) => *n,
    };
    let mut head = format!(
        "{} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {len}\r\n",
        req.method(),
        ep.addr
    );
    if let Some(t) = &ep.token {
        head.push_str(&format!(
            "Authorization: Basic {}\r\n",
            base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{t}"))
        ));
    }
    for h in req.headers() {
        let name = h.field.as_str().as_str();
        if [
            "content-type",
            "content-encoding",
            "accept",
            "accept-encoding",
            "git-protocol",
            "user-agent",
            "pragma",
        ]
        .contains(&name.to_ascii_lowercase().as_str())
        {
            head.push_str(&format!("{name}: {}\r\n", h.value.as_str()));
        }
    }
    head.push_str("\r\n");
    let sent = (|| -> io::Result<()> {
        conn.write_all(head.as_bytes())?;
        match &body {
            Body::Empty => {}
            Body::Memory(b) => conn.write_all(b)?,
            Body::File(p, _) => {
                io::copy(&mut File::open(p)?, &mut conn)?;
            }
        }
        conn.flush()
    })();
    if let Body::File(p, _) = &body {
        let _ = fs::remove_file(p);
    }
    if let Err(e) = sent {
        return fail(req, 502, format!("sending to {} failed: {e}", peer.name));
    }
    // Pass the answer through as it is (status, headers, body); the peer
    // closes the connection at the end.
    let mut out = req.into_writer();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match conn.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        out.write_all(&buf[..n])?;
        out.flush()?;
    }
    Ok(())
}

// ---------------------------------------------------------------- client side

/// Minimal HTTP/1.0 client for the devcmd API (no extra crates).
pub fn http(
    method: &str,
    ep: &crate::tls::Endpoint,
    path: &str,
    body: Option<&str>,
    timeout: std::time::Duration,
) -> Result<(u16, String)> {
    http_fp(method, ep, path, body, timeout).map(|(s, b, _)| (s, b))
}

/// Like `http`, also returns the certificate fingerprint the server presented.
pub fn http_fp(
    method: &str,
    ep: &crate::tls::Endpoint,
    path: &str,
    body: Option<&str>,
    timeout: std::time::Duration,
) -> Result<(u16, String, Option<String>)> {
    let host_port = &ep.addr;
    let started = std::time::Instant::now();
    let timeout = crate::latency::timeout(host_port, timeout);
    let (mut stream, fp) = crate::tls::connect(ep, timeout)?;
    let mut request =
        format!("{method} {path} HTTP/1.0\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\n");
    if let Some(t) = &ep.token {
        let cred = base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{t}"));
        request.push_str(&format!("Authorization: Basic {cred}\r\n"));
    }
    if let Some(b) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    request.push_str("\r\n");
    if let Some(b) = body {
        request.push_str(b);
    }
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow!("invalid response"))?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if path == "/api/info" || path == "/api/overview" {
        crate::latency::record(host_port, started.elapsed());
    }
    if status == 426 {
        return Err(anyhow!(
            "{host_port} only accepts encrypted connections – pair with it: devcmd pair"
        ));
    }
    Ok((status, body.to_string(), fp))
}

/// Fetches `/api/info` from a devcmd server.
pub fn fetch_info(ep: &crate::tls::Endpoint) -> Result<ServerInfo> {
    // A device that accepts the connection but answers slowly is busy, not asleep: wait longer once.
    let (status, body) = match http(
        "GET",
        ep,
        "/api/info",
        None,
        std::time::Duration::from_secs(10),
    ) {
        Err(e) if crate::latency::is_slow(&e) => {
            http("GET", ep, "/api/info", None, crate::latency::patient())?
        }
        r => r?,
    };
    match status {
        200 => Ok(
            serde_json::from_str(&body).context("unexpected response (not a devcmd server?)")?
        ),
        401 => Err(anyhow!(
            "not paired – run `devcmd pair` on that device and enter the code here"
        )),
        s => Err(anyhow!("server answered with HTTP {s}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_paths() {
        assert_eq!(
            split_repo_path("/app.git/info/refs"),
            Some(("app.git".into(), "/info/refs".into()))
        );
        assert_eq!(
            split_repo_path("/team/app.git/git-upload-pack"),
            Some(("team/app.git".into(), "/git-upload-pack".into()))
        );
        assert_eq!(split_repo_path("/../x.git/info/refs"), None);
        assert_eq!(split_repo_path("/app"), None);
    }

    #[test]
    fn decode() {
        assert_eq!(percent_decode("/a%20b.git"), "/a b.git");
        assert_eq!(percent_decode("/x%2"), "/x%2");
    }
}
