//! Shared build cache between paired devices (`devcmd cache`).
//!
//! One device hosts the cache (`devcmd cache host on`): it keeps blobs below
//! data_dir/devcmd/cache/<namespace>/<key> with a size limit (least recently
//! used first out). The other devices point their builds at it
//! (`devcmd cache use <device>`).
//!
//! Every device answers `http://127.0.0.1:<port>/cache/<namespace>/<key>` on
//! loopback with plain GET/PUT/HEAD – the protocol of sccache's WebDAV backend,
//! Gradle's HTTP build cache and Bazel's HTTP remote cache; Go reaches it
//! through `devcmd cache goprog` (GOCACHEPROG, see gocache.rs). On the host the
//! request goes to the local store; elsewhere devcmd forwards it encrypted to
//! the host. If the host cannot be reached, a local store stands in, so builds
//! never fail because of the cache.
//!
//! Tools authenticate with a cache-only credential (`[cache] token`), which
//! opens nothing but `/cache/` and only from this machine.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response};

use crate::config::Config;
use crate::sysinfo::human_bytes;
use crate::util;

/// Default size limit of the store.
pub const DEFAULT_MAX_GB: u32 = 20;
/// Largest single object accepted.
const MAX_OBJECT: u64 = 4 * 1024 * 1024 * 1024;
/// sccache server port for builds devcmd runs, so a running sccache with another
/// configuration is not reused.
const SCCACHE_PORT: &str = "4227";

static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
/// Bytes in the store as far as known (None: not counted yet).
static SIZE: Mutex<Option<u64>> = Mutex::new(None);
/// When the host last failed; requests go to the local store for a while.
static HOST_DOWN: Mutex<Option<Instant>> = Mutex::new(None);

pub fn dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("cache")
}

// ------------------------------------------------------------ store

/// `ns` and `key` of a request path below `/cache/`, validated: no `..`, no
/// absolute paths, only plain file name characters.
pub fn parse_path(rest: &str) -> Option<(String, Vec<String>)> {
    let mut parts = rest.split('/');
    let ns = parts.next()?;
    if ns.is_empty()
        || ns.len() > 32
        || !ns
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return None;
    }
    let key: Vec<String> = parts
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if key.is_empty() || key.len() > 8 {
        return None;
    }
    for seg in &key {
        if seg == "."
            || seg == ".."
            || seg.len() > 200
            || seg.starts_with(".tmp-")
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return None;
        }
    }
    Some((ns.to_string(), key))
}

fn object_path(root: &Path, ns: &str, key: &[String]) -> PathBuf {
    let mut p = root.join(ns);
    for seg in key {
        p.push(seg);
    }
    p
}

/// Files of the store with size and last use, oldest first.
fn objects(root: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else if m.is_file() {
                out.push((
                    e.path(),
                    m.len(),
                    m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ));
            }
        }
    }
    out.sort_by_key(|(_, _, t)| *t);
    out
}

/// Deletes the least recently used objects until the store is below 90 % of `max`.
fn evict(root: &Path, max: u64) -> u64 {
    let list = objects(root);
    let mut total: u64 = list.iter().map(|(_, s, _)| s).sum();
    let target = max / 10 * 9;
    let mut freed = 0;
    for (p, s, _) in list {
        if total <= target {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total -= s;
            freed += s;
        }
    }
    *SIZE.lock().unwrap() = Some(total);
    freed
}

fn add_size(root: &Path, n: u64, max: u64) {
    let over = {
        let mut s = SIZE.lock().unwrap();
        let v = s.get_or_insert_with(|| objects(root).iter().map(|(_, s, _)| s).sum());
        *v += n;
        *v > max
    };
    if over {
        evict(root, max);
    }
}

fn max_bytes(cfg: &Config) -> u64 {
    cfg.cache.max_gb.unwrap_or(DEFAULT_MAX_GB).max(1) as u64 * 1_000_000_000
}

/// Stores `body` (of length `len`) atomically under `ns/key`.
fn put_local(
    root: &Path,
    ns: &str,
    key: &[String],
    body: &mut dyn Read,
    len: u64,
    max: u64,
) -> io::Result<()> {
    let path = object_path(root, ns, key);
    let dir = path.parent().unwrap_or(root);
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".tmp-{}", util::random_token()));
    let written = (|| {
        let mut f = File::create(&tmp)?;
        let n = io::copy(&mut body.take(len), &mut f)?;
        if n != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "body shorter than announced",
            ));
        }
        f.sync_all().ok();
        fs::rename(&tmp, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    WRITES.fetch_add(1, Ordering::Relaxed);
    add_size(root, len, max);
    Ok(())
}

/// Opens `ns/key` and marks it as used.
fn get_local(root: &Path, ns: &str, key: &[String]) -> Option<(File, u64)> {
    let path = object_path(root, ns, key);
    let f = File::open(&path).ok()?;
    let len = f.metadata().ok()?.len();
    let _ = f.set_modified(SystemTime::now());
    Some((f, len))
}

// ------------------------------------------------------------ server side

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn reply(req: Request, code: u16, text: &str) -> Result<()> {
    req.respond(Response::from_string(text).with_status_code(code))
        .map_err(Into::into)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub host: bool,
    pub size: u64,
    pub max: u64,
    pub objects: u64,
    pub hits: u64,
    pub misses: u64,
    pub writes: u64,
}

fn stats(cfg: &Config) -> Stats {
    let list = objects(&dir());
    let size = list.iter().map(|(_, s, _)| s).sum();
    Stats {
        host: cfg.cache.host,
        size,
        max: max_bytes(cfg),
        objects: list.len() as u64,
        hits: HITS.load(Ordering::Relaxed),
        misses: MISSES.load(Ordering::Relaxed),
        writes: WRITES.load(Ordering::Relaxed),
    }
}

/// Who may use `/cache/`: tools on this machine with the cache token or the own
/// token (`local`), and paired devices when this device hosts the cache.
fn caller(
    cfg: &Config,
    own_token: Option<&str>,
    password: Option<&str>,
    from_here: bool,
) -> Option<String> {
    let pass = password?;
    if from_here
        && cfg
            .cache
            .token
            .as_deref()
            .is_some_and(|t| !t.is_empty() && util::secure_eq(t, pass))
    {
        return Some("local".into());
    }
    match crate::build::requester(own_token, Some(pass))? {
        local if local == "local" => from_here.then_some(local),
        peer => Some(peer),
    }
}

fn basic_password(req: &Request) -> Option<String> {
    let auth = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .map(|h| h.value.as_str())?;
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

/// Entry point for `/cache/...` (before the server's own authentication: the
/// cache token is not a server token).
pub fn serve(
    req: Request,
    path: &str,
    own_token: Option<&str>,
    from_here: bool,
    log: &dyn Fn(String),
) -> Result<()> {
    let cfg = Config::load().unwrap_or_default();
    let Some(who) = caller(&cfg, own_token, basic_password(&req).as_deref(), from_here) else {
        let resp = Response::from_string("authentication required\n")
            .with_status_code(401)
            .with_header(header("WWW-Authenticate", "Basic realm=\"devcmd cache\""));
        return req.respond(resp).map_err(Into::into);
    };
    let rest = path.trim_start_matches("/cache").trim_start_matches('/');
    if who != "local" && !cfg.cache.host {
        return reply(
            req,
            404,
            "this device does not host a build cache (devcmd cache host on)\n",
        );
    }
    if rest.is_empty() {
        let s = serde_json::to_string(&stats(&cfg))?;
        return req
            .respond(
                Response::from_string(s).with_header(header("Content-Type", "application/json")),
            )
            .map_err(Into::into);
    }
    // WebDAV clients that create folders first (older sccache): folders are implicit.
    match req.method() {
        Method::NonStandard(m) if m.as_str().eq_ignore_ascii_case("MKCOL") => {
            return reply(req, 201, "");
        }
        Method::NonStandard(m) if m.as_str().eq_ignore_ascii_case("PROPFIND") => {
            let href = format!("/cache/{rest}");
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"
            );
            return req
                .respond(
                    Response::from_string(xml)
                        .with_status_code(207)
                        .with_header(header("Content-Type", "application/xml; charset=utf-8")),
                )
                .map_err(Into::into);
        }
        _ => {}
    }
    let Some((ns, key)) = parse_path(rest) else {
        return reply(req, 400, "invalid cache key\n");
    };
    // Builds on this device: to the host, unless this is the host.
    if who == "local"
        && !cfg.cache.host
        && let Some(host) = cfg.cache.use_.as_deref().filter(|h| !h.is_empty())
        && host_up()
    {
        match forward(&cfg, host, req, rest) {
            Ok(()) => return Ok(()),
            Err((req, e)) => {
                let name = cfg
                    .peer(host)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| host.to_string());
                log(format!(
                    "build cache: {name} not reachable ({e:#}) – using the local cache for a while"
                ));
                *HOST_DOWN.lock().unwrap() = Some(Instant::now());
                return local(req, &cfg, &ns, &key);
            }
        }
    }
    local(req, &cfg, &ns, &key)
}

fn host_up() -> bool {
    HOST_DOWN
        .lock()
        .unwrap()
        .is_none_or(|t| t.elapsed() > Duration::from_secs(60))
}

/// GET/HEAD/PUT/DELETE against the store of this device.
fn local(mut req: Request, cfg: &Config, ns: &str, key: &[String]) -> Result<()> {
    let root = dir();
    match req.method() {
        Method::Get | Method::Head => match get_local(&root, ns, key) {
            Some((f, len)) => {
                HITS.fetch_add(1, Ordering::Relaxed);
                let head = *req.method() == Method::Head;
                let body: Box<dyn Read + Send> = if head {
                    Box::new(io::empty())
                } else {
                    Box::new(f)
                };
                let resp = Response::new(
                    200.into(),
                    vec![header("Content-Type", "application/octet-stream")],
                    body,
                    Some(len as usize),
                    None,
                );
                req.respond(resp).map_err(Into::into)
            }
            None => {
                MISSES.fetch_add(1, Ordering::Relaxed);
                reply(req, 404, "")
            }
        },
        Method::Put => {
            let Some(len) = req.body_length().map(|l| l as u64) else {
                return reply(req, 411, "length required\n");
            };
            if len > MAX_OBJECT {
                return reply(req, 413, "object too large\n");
            }
            let res = put_local(&root, ns, key, req.as_reader(), len, max_bytes(cfg));
            match res {
                Ok(()) => reply(req, 201, ""),
                Err(e) => reply(req, 500, &format!("{e}\n")),
            }
        }
        Method::Delete => {
            let _ = fs::remove_file(object_path(&root, ns, key));
            *SIZE.lock().unwrap() = None;
            reply(req, 204, "")
        }
        _ => reply(req, 405, "GET, HEAD, PUT, DELETE\n"),
    }
}

/// Sends the request to the cache host and passes the answer back. A GET the
/// host does not know is also tried in the local store (written while the host
/// was away). On a connection error the request comes back for the local store.
/// The request comes back when the host cannot be reached.
#[allow(clippy::result_large_err)]
fn forward(
    cfg: &Config,
    host: &str,
    mut req: Request,
    rest: &str,
) -> std::result::Result<(), (Request, anyhow::Error)> {
    let Some(peer) = cfg.peer(host).cloned() else {
        return Err((req, anyhow!("'{host}' is not paired")));
    };
    if peer.addr.is_empty() || peer.fp.is_empty() {
        return Err((req, anyhow!("address of {} unknown", peer.name)));
    }
    let ep = crate::peers::endpoint(cfg, Some(&peer));
    let method = req.method().as_str().to_string();
    let len = if *req.method() == Method::Put {
        req.body_length().unwrap_or(0) as u64
    } else {
        0
    };
    let connected = crate::tls::connect(
        &ep,
        crate::latency::timeout(&ep.addr, Duration::from_secs(3)),
    );
    let (mut conn, _) = match connected {
        Ok(c) => c,
        Err(e) => return Err((req, e)),
    };
    let mut head = format!(
        "{method} /cache/{rest} HTTP/1.0\r\nHost: {}\r\nUser-Agent: devcmd\r\nContent-Length: {len}\r\n",
        ep.addr
    );
    if let Some(t) = &ep.token {
        head.push_str(&format!(
            "Authorization: Basic {}\r\n",
            base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{t}"))
        ));
    }
    head.push_str("\r\n");
    let sent = (|| -> io::Result<()> {
        conn.write_all(head.as_bytes())?;
        if len > 0 {
            io::copy(&mut req.as_reader().take(len), &mut conn)?;
        }
        conn.flush()
    })();
    if let Err(e) = sent {
        // A PUT whose body is gone cannot be retried locally; tell the tool.
        if len > 0 {
            let _ = reply(req, 502, "cache host failed\n");
            return Ok(());
        }
        return Err((req, e.into()));
    }
    let (status, body_len, rest_bytes) = match read_head(&mut conn) {
        Ok(h) => h,
        Err(e) => {
            if len > 0 {
                let _ = reply(req, 502, "cache host failed\n");
                return Ok(());
            }
            return Err((req, e));
        }
    };
    let get = matches!(req.method(), Method::Get | Method::Head);
    if status == 404 && get {
        let (ns, key) = parse_path(rest).unwrap_or_default();
        if !key.is_empty() && object_path(&dir(), &ns, &key).is_file() {
            let _ = local(req, cfg, &ns, &key);
            return Ok(());
        }
    }
    if get {
        if status == 200 {
            HITS.fetch_add(1, Ordering::Relaxed)
        } else {
            MISSES.fetch_add(1, Ordering::Relaxed)
        };
    } else if (200..300).contains(&status) {
        WRITES.fetch_add(1, Ordering::Relaxed);
    }
    let body: Box<dyn Read + Send> = Box::new(io::Cursor::new(rest_bytes).chain(conn));
    let head_req = *req.method() == Method::Head;
    let body: Box<dyn Read + Send> = if head_req {
        Box::new(io::empty())
    } else {
        body
    };
    let resp = Response::new(
        status.into(),
        vec![header("Content-Type", "application/octet-stream")],
        body,
        body_len.map(|l| l as usize),
        None,
    );
    let _ = req.respond(resp);
    Ok(())
}

/// Reads an HTTP response head: status, Content-Length and body bytes read past it.
pub(crate) fn read_head(conn: &mut dyn Read) -> Result<(u16, Option<u64>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let rest = buf[i + 4..].to_vec();
            let status = head
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| anyhow!("invalid answer"))?;
            let len = head.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse().ok())
                    .flatten()
            });
            return Ok((status, len, rest));
        }
        if buf.len() > 64 * 1024 {
            bail!("answer head too large");
        }
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            bail!("connection closed");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

// ------------------------------------------------------------ builds

/// Whether builds on this device use a shared cache.
pub fn active(cfg: &Config) -> bool {
    cfg.cache.host || cfg.cache.use_.as_deref().is_some_and(|h| !h.is_empty())
}

fn endpoint(cfg: &Config, ns: &str) -> String {
    format!("{}/cache/{ns}", cfg.self_url())
}

/// Environment for builds devcmd runs: sccache through the shared cache.
pub fn build_env(sccache: Option<&Path>) -> Vec<(String, String)> {
    let Ok(cfg) = Config::load() else {
        return Vec::new();
    };
    let (Some(token), Some(sccache)) = (cfg.cache.token.clone().filter(|_| active(&cfg)), sccache)
    else {
        return Vec::new();
    };
    vec![
        ("RUSTC_WRAPPER".into(), sccache.display().to_string()),
        ("SCCACHE_WEBDAV_ENDPOINT".into(), endpoint(&cfg, "sccache")),
        ("SCCACHE_WEBDAV_USERNAME".into(), "devcmd".into()),
        ("SCCACHE_WEBDAV_PASSWORD".into(), token),
        ("SCCACHE_WEBDAV_DISABLE_CREATE_DIR".into(), "true".into()),
        ("SCCACHE_SERVER_PORT".into(), SCCACHE_PORT.into()),
    ]
}

/// GOCACHEPROG for builds devcmd runs: Go's cache through the shared cache.
pub fn go_prog() -> Option<String> {
    let cfg = Config::load().ok()?;
    (active(&cfg) && cfg.cache.token.as_deref().is_some_and(|t| !t.is_empty()))
        .then(crate::gocache::prog)
}

/// GRADLE_OPTS for builds devcmd runs: turns Gradle's build cache on, whose
/// remote part the init script points at the shared cache.
pub fn gradle_opts() -> Option<String> {
    let cfg = Config::load().ok()?;
    if !active(&cfg) || !gradle_init()?.exists() {
        return None;
    }
    let old = std::env::var("GRADLE_OPTS").unwrap_or_default();
    if old.contains("org.gradle.caching") {
        return None;
    }
    Some(
        format!("{old} -Dorg.gradle.caching=true")
            .trim()
            .to_string(),
    )
}

fn gradle_init() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".gradle/init.d/devcmd-cache.gradle"))
}

fn gradle_script(cfg: &Config, token: &str) -> String {
    format!(
        "// Written by devcmd (devcmd cache use / host): Gradle's build cache shared between\n\
         // paired devices through the local devcmd service. Removed with `devcmd cache use off`.\n\
         // Gradle uses it in builds with the build cache on (--build-cache or org.gradle.caching=true).\n\
         gradle.settingsEvaluated {{ settings ->\n    \
             settings.buildCache {{\n        \
                 remote(HttpBuildCache) {{\n            \
                     url = '{}/'\n            \
                     allowInsecureProtocol = true\n            \
                     push = true\n            \
                     credentials {{\n                \
                         username = 'devcmd'\n                \
                         password = '{token}'\n            \
                     }}\n        \
                 }}\n    \
             }}\n\
         }}\n",
        endpoint(cfg, "gradle")
    )
}

/// Writes or removes Gradle's init script to match the configuration.
fn sync_gradle(cfg: &Config) -> Result<()> {
    let Some(path) = gradle_init() else {
        return Ok(());
    };
    match cfg.cache.token.as_deref().filter(|_| active(cfg)) {
        Some(token) => {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, gradle_script(cfg, token))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            }
        }
        None => {
            if path.exists() {
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------ CLI

/// "20G", "500M", "1T", "20" (GB) → whole GB (at least 1).
pub fn parse_gb(s: &str) -> Result<u32> {
    let s = s.trim().to_ascii_uppercase();
    let s = s.trim_end_matches('B');
    let (num, mult) = match s.chars().last() {
        Some('T') => (&s[..s.len() - 1], 1000.0),
        Some('G') => (&s[..s.len() - 1], 1.0),
        Some('M') => (&s[..s.len() - 1], 0.001),
        _ => (s, 1.0),
    };
    let n: f64 = num
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid size {s:?} – e.g. 20G or 500M"))?;
    Ok(((n * mult).ceil() as u32).max(1))
}

fn ensure_token(cfg: &mut Config) -> String {
    match cfg.cache.token.clone().filter(|t| !t.is_empty()) {
        Some(t) => t,
        None => {
            let t = util::random_token();
            cfg.cache.token = Some(t.clone());
            t
        }
    }
}

pub fn host(on: bool, max: Option<String>) -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.cache.host = on;
    if let Some(m) = max {
        cfg.cache.max_gb = Some(parse_gb(&m)?);
    }
    if on {
        cfg.cache.use_ = None;
        ensure_token(&mut cfg);
    }
    cfg.save()?;
    sync_gradle(&cfg)?;
    if on {
        println!(
            "\x1b[32m✓\x1b[0m This device hosts the build cache (up to {} GB) for all paired devices.",
            cfg.cache.max_gb.unwrap_or(DEFAULT_MAX_GB)
        );
        println!(
            "  On the other devices: devcmd cache use {}",
            cfg.device_name()
        );
        hints(&cfg);
    } else {
        println!(
            "This device no longer hosts the build cache (its contents stay until devcmd cache clear)."
        );
    }
    Ok(())
}

pub fn use_host(device: &str) -> Result<()> {
    let mut cfg = Config::load()?;
    if matches!(device, "off" | "none" | "") {
        cfg.cache.use_ = None;
        cfg.save()?;
        sync_gradle(&cfg)?;
        println!(
            "Builds here no longer use a shared cache{}.",
            if cfg.cache.host {
                " of another device (this device still hosts one)"
            } else {
                ""
            }
        );
        return Ok(());
    }
    let peer = cfg
        .peer(device)
        .cloned()
        .ok_or_else(|| anyhow!("'{device}' is not paired – see devcmd devices"))?;
    // The id: names change (mDNS renames, devcmd rename), ids do not.
    cfg.cache.use_ = Some(peer.id.clone());
    cfg.cache.host = false;
    ensure_token(&mut cfg);
    cfg.save()?;
    sync_gradle(&cfg)?;
    // Is it a host?
    let ep = crate::peers::endpoint(&cfg, Some(&peer));
    match crate::server::http("GET", &ep, "/cache/", None, Duration::from_secs(10)) {
        Ok((200, _)) => println!(
            "\x1b[32m✓\x1b[0m Builds here use the build cache on {}.",
            peer.name
        ),
        Ok((404, body)) if body.contains("does not host") => println!(
            "\x1b[33m!\x1b[0m Set up – but {} does not host a cache yet: devcmd cache host on (there)",
            peer.name
        ),
        Ok((404, _)) => println!(
            "\x1b[33m!\x1b[0m Set up – but {} runs an older devcmd without the build cache: devcmd update --all",
            peer.name
        ),
        Ok((s, body)) => println!(
            "\x1b[33m!\x1b[0m Set up – {} answered HTTP {s}: {}",
            peer.name,
            body.trim()
        ),
        Err(e) => println!(
            "\x1b[33m!\x1b[0m Set up – {} is not reachable right now ({e:#}); until it is, a local cache stands in.",
            peer.name
        ),
    }
    hints(&cfg);
    Ok(())
}

fn hints(cfg: &Config) {
    let sccache = which("sccache");
    match sccache {
        Some(_) => println!("  Rust: builds devcmd runs use sccache with the shared cache."),
        None => println!(
            "  Rust: install sccache to share compiled crates (cargo install sccache / brew install sccache)."
        ),
    }
    if which("go").is_some() {
        println!("  Go: builds devcmd runs use the shared cache (GOCACHEPROG, Go 1.24 or newer).");
    }
    if let Some(p) = gradle_init().filter(|p| p.exists()) {
        println!("  Gradle: {} enables the shared build cache.", p.display());
    }
    if !crate::sync::service::installed() {
        println!(
            "  \x1b[33m!\x1b[0m The cache is served by the background service: devcmd service install"
        );
    }
    let _ = cfg;
    println!("  \x1b[2mYour own shell (sccache, Go), Bazel: devcmd cache env\x1b[0m");
}

fn which(tool: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(tool))
            .find(|p| p.is_file())
    })
}

/// `devcmd cache env`: shell lines to use the cache outside devcmd builds.
pub fn env() -> Result<()> {
    let cfg = Config::load()?;
    if !active(&cfg) {
        bail!("no build cache set up – devcmd cache host on, or devcmd cache use <device>");
    }
    let token = cfg.cache.token.clone().unwrap_or_default();
    let sccache = which("sccache")
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "sccache".into());
    for (k, v) in build_env(Some(Path::new(&sccache))) {
        println!("export {k}={}", shell_quote(&v));
    }
    if which("go").is_some() {
        println!(
            "export GOCACHEPROG={}",
            shell_quote(&crate::gocache::prog())
        );
    }
    let base = cfg
        .self_url()
        .replacen("http://", &format!("http://devcmd:{token}@"), 1);
    println!("# Bazel: build --remote_cache={base}/cache/bazel");
    println!(
        "# Gradle: {}",
        gradle_init()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    Ok(())
}

fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-:".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub fn status() -> Result<()> {
    let cfg = Config::load()?;
    let local = stats(&cfg);
    if cfg.cache.host {
        println!(
            "\x1b[1mThis device hosts the build cache\x1b[0m: {} in {} object(s), limit {}",
            human_bytes(local.size),
            local.objects,
            human_bytes(local.max)
        );
    } else if let Some(id) = cfg.cache.use_.as_deref().filter(|h| !h.is_empty()) {
        let h = cfg
            .peer(id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| id.to_string());
        println!("\x1b[1mBuilds use the build cache on {h}\x1b[0m");
        match cfg.peer(id).cloned() {
            Some(peer) => {
                let ep = crate::peers::endpoint(&cfg, Some(&peer));
                match crate::server::http("GET", &ep, "/cache/", None, Duration::from_secs(10)) {
                    Ok((200, body)) => {
                        let s: Stats = serde_json::from_str(&body).unwrap_or_default();
                        println!(
                            "  {}: {} in {} object(s), limit {} · since its start {} hits, {} misses, {} writes",
                            peer.name,
                            human_bytes(s.size),
                            s.objects,
                            human_bytes(s.max),
                            s.hits,
                            s.misses,
                            s.writes
                        );
                    }
                    Ok((s, body)) => println!(
                        "  \x1b[33m!\x1b[0m {} answered HTTP {s}: {}",
                        peer.name,
                        body.trim()
                    ),
                    Err(e) => println!("  \x1b[33m!\x1b[0m {} is not reachable: {e:#}", peer.name),
                }
            }
            None => {
                println!("  \x1b[33m!\x1b[0m '{h}' is not paired any more – devcmd cache use off")
            }
        }
        if local.objects > 0 {
            println!(
                "  Local stand-in (while {h} was away): {} in {} object(s)",
                human_bytes(local.size),
                local.objects
            );
        }
    } else {
        println!(
            "No shared build cache. Set one up: devcmd cache host on (on the device that keeps it), devcmd cache use <device> (on the others)"
        );
        return Ok(());
    }
    // Counters of this device's service (requests of its builds).
    let me = crate::tls::Endpoint::plain(
        cfg.self_url().trim_start_matches("http://"),
        cfg.cache.token.clone(),
    );
    if let Ok((200, body)) =
        crate::server::http("GET", &me, "/cache/", None, Duration::from_secs(5))
    {
        let s: Stats = serde_json::from_str(&body).unwrap_or_default();
        println!(
            "  This device's service since its start: {} hits, {} misses, {} writes",
            s.hits, s.misses, s.writes
        );
    }
    println!(
        "  sccache: {}  ·  Go: {}  ·  Gradle init script: {}",
        if which("sccache").is_some() {
            "installed"
        } else {
            "not installed"
        },
        if which("go").is_some() {
            "GOCACHEPROG in devcmd builds"
        } else {
            "not installed"
        },
        if gradle_init().is_some_and(|p| p.exists()) {
            "yes"
        } else {
            "no"
        }
    );
    Ok(())
}

pub fn clear() -> Result<()> {
    let root = dir();
    let list = objects(&root);
    let size: u64 = list.iter().map(|(_, s, _)| s).sum();
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    *SIZE.lock().unwrap() = Some(0);
    println!(
        "Removed {} ({} object(s)) from the build cache on this device.",
        human_bytes(size),
        list.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_validated() {
        assert_eq!(
            parse_path("sccache/2/b/5/2b5a69").unwrap(),
            (
                "sccache".into(),
                vec!["2".into(), "b".into(), "5".into(), "2b5a69".into()]
            )
        );
        assert_eq!(
            parse_path("sccache/.sccache_check").unwrap().1,
            vec![".sccache_check".to_string()]
        );
        assert_eq!(parse_path("bazel/ac/0123abcd").unwrap().1.len(), 2);
        assert!(parse_path("sccache/../etc/passwd").is_none());
        assert!(parse_path("sccache/a/../../x").is_none());
        assert!(parse_path("../x").is_none());
        assert!(parse_path("Sccache/x").is_none());
        assert!(parse_path("sccache/").is_none());
        assert!(parse_path("sccache/a b").is_none());
        assert!(parse_path("sccache/.tmp-abc").is_none());
        assert!(parse_path("sccache/a\\b").is_none());
    }

    #[test]
    fn store_put_get_and_evict() {
        let root = std::env::temp_dir().join(format!("devcmd-cache-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let key = |s: &str| vec![s.to_string()];
        put_local(&root, "t", &key("a"), &mut &[1u8; 400][..], 400, 1_000).unwrap();
        // Short bodies are rejected and leave nothing behind.
        assert!(put_local(&root, "t", &key("short"), &mut &[1u8; 10][..], 400, 1_000).is_err());
        assert!(get_local(&root, "t", &key("short")).is_none());
        std::thread::sleep(Duration::from_millis(20));
        put_local(&root, "t", &key("b"), &mut &[2u8; 400][..], 400, 1_000).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        // Using "a" makes "b" the least recently used one.
        let (mut f, len) = get_local(&root, "t", &key("a")).unwrap();
        assert_eq!(len, 400);
        let mut v = Vec::new();
        f.read_to_end(&mut v).unwrap();
        assert_eq!(v, vec![1u8; 400]);
        std::thread::sleep(Duration::from_millis(20));
        *SIZE.lock().unwrap() = None;
        put_local(&root, "t", &key("c"), &mut &[3u8; 400][..], 400, 1_000).unwrap();
        assert!(
            get_local(&root, "t", &key("b")).is_none(),
            "least recently used evicted"
        );
        assert!(get_local(&root, "t", &key("a")).is_some());
        assert!(get_local(&root, "t", &key("c")).is_some());
        let left: Vec<_> = objects(&root)
            .into_iter()
            .map(|(p, _, _)| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(!left.iter().any(|n| n.starts_with(".tmp-")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn response_heads() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: x\r\nContent-Length: 5\r\n\r\nhel";
        let (status, len, rest) = read_head(&mut &raw[..]).unwrap();
        assert_eq!((status, len, rest), (200, Some(5), b"hel".to_vec()));
        let raw = b"HTTP/1.0 404 Not Found\r\n\r\n";
        assert_eq!(read_head(&mut &raw[..]).unwrap().0, 404);
        assert!(read_head(&mut &b"HTTP/1.1 200"[..]).is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_gb("20G").unwrap(), 20);
        assert_eq!(parse_gb("20gb").unwrap(), 20);
        assert_eq!(parse_gb("500M").unwrap(), 1);
        assert_eq!(parse_gb("1.5T").unwrap(), 1500);
        assert_eq!(parse_gb("30").unwrap(), 30);
        assert!(parse_gb("lots").is_err());
    }
}
