//! Linked devices: pairing with a short code and stable `devcmd://` remotes.
//!
//! Every installation runs a server and is a client of its peers. Pairing
//! exchanges one token in each direction: each device hands the other a token
//! of its own (`grant`) and stores the one it received (`token`). Unpairing
//! removes the entry and with it the access.
//!
//! Remotes point at `devcmd://<peer>/<repo>.git`. Git rewrites that prefix to
//! the peer's current address through `peers.gitconfig`, a file included by
//! every linked repository and kept up to date by the background service
//! (mDNS), so links survive changing IP addresses.

use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::config::{Config, Peer};
use crate::discovery::Discovered;
use crate::tls::{Endpoint, Trust};
use crate::util;

/// How long a pairing code is valid.
pub const PAIR_SECS: u64 = 300;
/// Wrong codes allowed before pairing mode ends.
const MAX_ATTEMPTS: u32 = 5;
pub const SCHEME: &str = "devcmd://";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- pairing mode

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PairingState {
    code: String,
    expires: u64,
    attempts: u32,
}

fn state_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("pairing.json")
}

fn read_state() -> Option<PairingState> {
    let s: PairingState = serde_json::from_str(&fs::read_to_string(state_path()).ok()?).ok()?;
    (s.expires > now()).then_some(s)
}

fn write_state(s: &PairingState) -> Result<()> {
    let p = state_path();
    if let Some(d) = p.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&p, serde_json::to_string(s)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Puts this device into pairing mode and returns the 6-digit code.
/// The server (background service, TUI or `devcmd pair`) answers with it.
pub fn start_pairing() -> Result<String> {
    let n = u64::from_str_radix(&util::random_token()[..12], 16).unwrap_or(0) % 1_000_000;
    let code = format!("{n:06}");
    write_state(&PairingState {
        code: code.clone(),
        expires: now() + PAIR_SECS,
        attempts: 0,
    })?;
    Ok(code)
}

pub fn cancel_pairing() {
    let _ = fs::remove_file(state_path());
}

/// Seconds left while this device waits for a pairing request.
pub fn pairing_secs_left() -> Option<u64> {
    read_state().map(|s| s.expires.saturating_sub(now()))
}

/// `123456` → `123 456`
pub fn format_code(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

// Pairing protocol (SPAKE2, so the 6-digit code cannot be guessed offline):
//
// 1. `POST /api/pair/start {msg}`: both sides run SPAKE2 with the code as
//    password and get the same key K only if they used the same code. The
//    server answers with its SPAKE2 message and MAC_K("server", S), S being
//    the fingerprint of its TLS certificate.
// 2. The joiner checks that MAC against the certificate it actually sees.
//    Someone intercepting the connection would present a different
//    certificate and cannot produce a matching MAC without the code.
// 3. `POST /api/pair/finish`: the joiner proves the code the same way over
//    (S, its own fingerprint C) and sends its token; the server answers with
//    its token. Both pin each other's certificate from then on.

const SPAKE_ID: &[u8] = b"devcmd pairing v1";

#[derive(Debug, Serialize, Deserialize)]
struct PairStart {
    /// SPAKE2 message, base64.
    msg: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PairStartReply {
    session: String,
    msg: String,
    /// MAC_K("server", S), hex.
    confirm: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PairFinish {
    session: String,
    /// MAC_K("client", S, C), hex.
    confirm: String,
    id: String,
    name: String,
    port: u16,
    /// Token the receiving device shall use for the requester's server.
    token: String,
    /// Fingerprint of the requester's certificate (C).
    fp: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PairResponse {
    id: String,
    name: String,
    /// Token the requester shall use for the responder's server.
    token: String,
}

fn json_error(msg: &str) -> String {
    serde_json::json!({ "error": msg }).to_string()
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn mac_key(key: &[u8]) -> ring::hmac::Key {
    ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key)
}

fn mac_input(label: &str, a: &str, b: &str) -> Vec<u8> {
    [label.as_bytes(), b"\0", a.as_bytes(), b"\0", b.as_bytes()].concat()
}

fn mac(key: &[u8], label: &str, a: &str, b: &str) -> String {
    ring::hmac::sign(&mac_key(key), &mac_input(label, a, b))
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn mac_ok(key: &[u8], label: &str, a: &str, b: &str, hex: &str) -> bool {
    let Some(tag) = (0..hex.len())
        .step_by(2)
        .map(|i| {
            hex.get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        })
        .collect::<Option<Vec<u8>>>()
    else {
        return false;
    };
    ring::hmac::verify(&mac_key(key), &mac_input(label, a, b), &tag).is_ok()
}

fn spake(code: &str) -> (spake2::Spake2<spake2::Ed25519Group>, Vec<u8>) {
    spake2::Spake2::<spake2::Ed25519Group>::start_symmetric(
        &spake2::Password::new(code.as_bytes()),
        &spake2::Identity::new(SPAKE_ID),
    )
}

/// Pairing sessions between step 1 and 3: (id, key, expires).
static SESSIONS: Mutex<Vec<(String, Vec<u8>, u64)>> = Mutex::new(Vec::new());
static PAIR_LOCK: Mutex<()> = Mutex::new(());

/// Server side of `POST /api/pair/start`.
pub fn handle_pair_start(body: &str) -> (u16, String) {
    let _guard = PAIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut state) = read_state() else {
        return (404, json_error("not in pairing mode"));
    };
    let Ok(req) = serde_json::from_str::<PairStart>(body) else {
        return (400, json_error("invalid request"));
    };
    let Ok(msg) = b64().decode(req.msg.trim()) else {
        return (400, json_error("invalid request"));
    };
    // Every attempt is one guess of the code.
    state.attempts += 1;
    if state.attempts > MAX_ATTEMPTS {
        cancel_pairing();
        return (403, json_error("too many attempts – pairing stopped"));
    }
    let _ = write_state(&state);
    let (spake, own_msg) = spake(&state.code);
    let Ok(key) = spake.finish(&msg) else {
        return (400, json_error("invalid pairing message"));
    };
    let own_fp = match crate::tls::identity() {
        Ok(id) => id.fp.clone(),
        Err(e) => return (500, json_error(&e.to_string())),
    };
    let session = util::random_token();
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|(_, _, exp)| *exp > now());
    sessions.push((session.clone(), key.clone(), now() + 60));
    let reply = PairStartReply {
        session,
        msg: b64().encode(own_msg),
        confirm: mac(&key, "server", &own_fp, ""),
    };
    (200, serde_json::to_string(&reply).unwrap_or_default())
}

/// Server side of `POST /api/pair/finish`.
pub fn handle_pair_finish(body: &str, peer_ip: Option<IpAddr>) -> (u16, String) {
    let _guard = PAIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(req) = serde_json::from_str::<PairFinish>(body) else {
        return (400, json_error("invalid request"));
    };
    let key = {
        let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = sessions
            .iter()
            .position(|(id, _, exp)| util::secure_eq(id, &req.session) && *exp > now())
        else {
            return (404, json_error("pairing session expired – try again"));
        };
        sessions.remove(i).1
    };
    let own_fp = match crate::tls::identity() {
        Ok(id) => id.fp.clone(),
        Err(e) => return (500, json_error(&e.to_string())),
    };
    if !mac_ok(&key, "client", &own_fp, &req.fp, &req.confirm) {
        return (403, json_error("wrong code"));
    }
    if read_state().is_none() {
        return (404, json_error("not in pairing mode"));
    }
    if req.fp.len() != 64 {
        return (400, json_error("invalid certificate fingerprint"));
    }
    cancel_pairing();
    let result = (|| -> Result<PairResponse> {
        let mut cfg = Config::load()?;
        let my_id = cfg.ensure_device_id()?;
        if req.id == my_id {
            bail!("a device cannot pair with itself");
        }
        let ip = peer_ip.ok_or_else(|| anyhow!("unknown peer address"))?;
        let grant = util::random_token();
        let addr = SocketAddr::new(ip, req.port).to_string();
        upsert(
            &mut cfg,
            Peer {
                id: req.id,
                name: req.name,
                slug: String::new(),
                token: req.token,
                grant: grant.clone(),
                addr,
                fp: req.fp,
                ..Default::default()
            },
        );
        cfg.save()?;
        let _ = write_gitconfig(&cfg);
        Ok(PairResponse {
            id: my_id,
            name: cfg.device_name(),
            token: grant,
        })
    })();
    match result {
        Ok(r) => (200, serde_json::to_string(&r).unwrap_or_default()),
        Err(e) => (500, json_error(&e.to_string())),
    }
}

pub fn normalize_code(code: &str) -> String {
    code.chars().filter(char::is_ascii_digit).collect()
}

fn error_of(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v["error"].as_str().map(String::from))
        .unwrap_or_else(|| text.trim().to_string())
}

enum Attempt {
    Paired(Box<Peer>),
    WrongCode,
    NotWaiting,
    Old,
    Failed(String),
}

/// One pairing attempt with the device at `addr` (`host:port`).
fn try_pair(cfg: &mut Config, addr: &str, code: &str, my_id: &str, my_fp: &str) -> Result<Attempt> {
    let timeout = Duration::from_secs(10);
    let (spake, msg) = spake(code);
    let body = serde_json::to_string(&PairStart {
        msg: b64().encode(msg),
    })?;
    let ep = Endpoint {
        addr: addr.to_string(),
        token: None,
        trust: Trust::Any,
    };
    let (status, text, seen) =
        match crate::server::http_fp("POST", &ep, "/api/pair/start", Some(&body), timeout) {
            Ok(r) => r,
            Err(e) if format!("{e:#}").contains("older devcmd") => return Ok(Attempt::Old),
            Err(e) => return Ok(Attempt::Failed(format!("{e:#}"))),
        };
    match status {
        200 => {}
        404 if text.contains("pairing") => return Ok(Attempt::NotWaiting),
        404 => return Ok(Attempt::Old),
        403 => return Ok(Attempt::Failed(error_of(&text))),
        s => return Ok(Attempt::Failed(format!("HTTP {s}: {}", error_of(&text)))),
    }
    let Some(server_fp) = seen else {
        return Ok(Attempt::Failed("no certificate".into()));
    };
    let reply: PairStartReply = serde_json::from_str(&text).context("unexpected pairing answer")?;
    let Ok(other) = b64().decode(reply.msg.trim()) else {
        return Ok(Attempt::Failed("invalid pairing answer".into()));
    };
    let Ok(key) = spake.finish(&other) else {
        return Ok(Attempt::Failed("invalid pairing answer".into()));
    };
    // Wrong code – or someone between us presenting another certificate.
    if !mac_ok(&key, "server", &server_fp, "", &reply.confirm) {
        return Ok(Attempt::WrongCode);
    }
    let grant = util::random_token();
    let finish = PairFinish {
        session: reply.session,
        confirm: mac(&key, "client", &server_fp, my_fp),
        id: my_id.to_string(),
        name: cfg.device_name(),
        port: cfg.server.port,
        token: grant.clone(),
        fp: my_fp.to_string(),
    };
    let ep = Endpoint {
        addr: addr.to_string(),
        token: None,
        trust: Trust::Pinned(server_fp.clone()),
    };
    let (status, text, _) = crate::server::http_fp(
        "POST",
        &ep,
        "/api/pair/finish",
        Some(&serde_json::to_string(&finish)?),
        timeout,
    )?;
    match status {
        200 => {
            let r: PairResponse =
                serde_json::from_str(&text).context("unexpected pairing answer")?;
            let peer = upsert(
                cfg,
                Peer {
                    id: r.id,
                    name: r.name,
                    slug: String::new(),
                    token: r.token,
                    grant,
                    addr: addr.to_string(),
                    fp: server_fp,
                    ..Default::default()
                },
            );
            cfg.save()?;
            write_gitconfig(cfg)?;
            Ok(Attempt::Paired(Box::new(peer)))
        }
        403 => Ok(Attempt::WrongCode),
        s => Ok(Attempt::Failed(format!("HTTP {s}: {}", error_of(&text)))),
    }
}

/// Client side: finds the device that shows `code` and links both devices.
/// `host` skips discovery (host, host:port or URL of the other device).
pub fn join(code: &str, host: Option<&str>) -> Result<Peer> {
    let code = normalize_code(code);
    if code.len() != 6 {
        bail!("the pairing code has 6 digits");
    }
    let mut cfg = Config::load()?;
    let my_id = cfg.ensure_device_id()?;
    let my_fp = crate::tls::identity()?.fp.clone();
    let candidates: Vec<String> = match host {
        Some(h) => {
            vec![util::host_port(&util::server_base_url(h)).unwrap_or_else(|| h.to_string())]
        }
        None => {
            let own_port = cfg.server.port;
            crate::discovery::discover(Duration::from_millis(2500))?
                .into_iter()
                .filter(|d| d.id != my_id && !(util::is_local_host(&d.addr) && d.port == own_port))
                .map(|d| format!("{}:{}", d.addr, d.port))
                .collect()
        }
    };
    if candidates.is_empty() {
        bail!(
            "no other devcmd device found in the network – is devcmd running there? (else: devcmd pair <code> --host <ip>)"
        );
    }
    let (mut wrong, mut old, mut errors) = (false, false, Vec::new());
    for addr in &candidates {
        match try_pair(&mut cfg, addr, &code, &my_id, &my_fp)? {
            Attempt::Paired(p) => return Ok(*p),
            Attempt::WrongCode => wrong = true,
            Attempt::NotWaiting => {}
            Attempt::Old => old = true,
            Attempt::Failed(e) => errors.push(format!("{addr}: {e}")),
        }
    }
    if wrong {
        bail!(
            "wrong code – check the code shown on the other device (after 5 wrong codes it has to show a new one)"
        );
    }
    if let Some(e) = errors.first() {
        bail!("pairing failed – {e}");
    }
    if old {
        bail!("the other device runs an older devcmd without encryption – update it there first");
    }
    bail!(
        "no device is waiting for pairing – run `devcmd pair` on the other device first (codes expire after 5 minutes)"
    )
}

/// Adds or updates a peer (matched by id) and returns the stored entry.
fn upsert(cfg: &mut Config, mut peer: Peer) -> Peer {
    if let Some(old) = cfg.peers.iter().find(|p| p.id == peer.id) {
        peer.slug = old.slug.clone();
        // Re-pairing keeps what is known about the device's network.
        peer.mac = old.mac.clone();
        peer.seen = old.seen.clone();
        peer.extra = old.extra.clone();
    }
    if peer.slug.is_empty() {
        let base = match util::slug(&peer.name) {
            s if s.is_empty() => "device".to_string(),
            s => s.to_lowercase(),
        };
        let mut slug = base.clone();
        let mut n = 2;
        while cfg.peers.iter().any(|p| p.slug == slug && p.id != peer.id) {
            slug = format!("{base}-{n}");
            n += 1;
        }
        peer.slug = slug;
    }
    crate::security::forget_revoked(cfg, &peer.id);
    cfg.peers.retain(|p| p.id != peer.id);
    cfg.peers.push(peer.clone());
    peer
}

/// Removes a peer here and asks it to forget us as well.
pub fn unpair(spec: &str) -> Result<Peer> {
    let mut cfg = Config::load()?;
    let peer = cfg
        .peer(spec)
        .cloned()
        .ok_or_else(|| anyhow!("no paired device '{spec}' – see `devcmd devices`"))?;
    let _ = crate::server::http(
        "POST",
        &endpoint(&cfg, Some(&peer)),
        "/api/unpair",
        Some("{}"),
        Duration::from_secs(3),
    );
    cfg.peers.retain(|p| p.id != peer.id);
    cfg.save()?;
    write_gitconfig(&cfg)?;
    Ok(peer)
}

/// Server side of `POST /api/unpair`: the peer authenticated with `grant` leaves.
pub fn handle_unpair(grant: &str) -> u16 {
    let Ok(mut cfg) = Config::load() else {
        return 500;
    };
    let before = cfg.peers.len();
    cfg.peers.retain(|p| !util::secure_eq(&p.grant, grant));
    if cfg.peers.len() == before {
        return 404;
    }
    if cfg.save().is_err() {
        return 500;
    }
    let _ = write_gitconfig(&cfg);
    200
}

/// Tokens our server accepts from paired devices (cached by config mtime).
pub fn grants() -> Vec<String> {
    static CACHE: Mutex<(Option<SystemTime>, Vec<String>)> = Mutex::new((None, Vec::new()));
    let mtime = fs::metadata(Config::path()).and_then(|m| m.modified()).ok();
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.0 != mtime || mtime.is_none() {
        c.1 = Config::load()
            .map(|cfg| {
                cfg.peers
                    .into_iter()
                    .map(|p| p.grant)
                    .filter(|g| !g.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        c.0 = mtime;
    }
    c.1.clone()
}

// ---------------------------------------------------------------- addresses

/// Updates peer addresses (and names) from mDNS announcements. Returns true if
/// anything changed; the caller saves the config.
pub fn apply_discovered(cfg: &mut Config, found: &[Discovered]) -> bool {
    let mut changed = false;
    for d in found.iter().filter(|d| !d.id.is_empty()) {
        if let Some(p) = cfg.peers.iter_mut().find(|p| p.id == d.id) {
            let addr = format!("{}:{}", d.addr, d.port);
            if p.addr != addr {
                p.addr = addr;
                changed = true;
            }
            if p.name != d.name {
                p.name = d.name.clone();
                changed = true;
            }
        }
    }
    changed
}

/// Looks for peers in the network once (for CLI commands; the background
/// service does this continuously). Returns the devices found.
pub fn refresh(cfg: &mut Config) -> Vec<Discovered> {
    let found = crate::discovery::discover(Duration::from_millis(1500)).unwrap_or_default();
    if apply_discovered(cfg, &found) {
        let _ = cfg.save();
        let _ = write_gitconfig(cfg);
    }
    // Not announced (other network, VPN, mDNS blocked): try the other addresses.
    let seen: Vec<String> = found.iter().map(|d| d.id.clone()).collect();
    probe_all(cfg, &seen);
    found
}

/// Addresses to try for a peer: the last known one, then those set with
/// `devcmd address`, then the other addresses it reported.
pub fn candidates(p: &Peer) -> Vec<String> {
    let port = p
        .addr
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(crate::config::DEFAULT_PORT);
    let with_port = |a: &str| -> String {
        let has_port = a.rsplit_once(':').is_some_and(|(h, port)| {
            !h.is_empty() && !h.ends_with(':') && port.parse::<u16>().is_ok()
        });
        if has_port {
            a.to_string()
        } else {
            format!("{a}:{port}")
        }
    };
    let mut out: Vec<String> = Vec::new();
    for a in std::iter::once(p.addr.as_str())
        .chain(p.extra.iter().map(String::as_str))
        .chain(p.seen.iter().map(String::as_str))
    {
        if a.is_empty() {
            continue;
        }
        let a = with_port(a);
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// `/api/info` of a peer at a given address (its certificate stays pinned).
pub fn info_at(
    cfg: &Config,
    p: &Peer,
    addr: &str,
    timeout: Duration,
) -> Result<crate::server::ServerInfo> {
    let mut ep = endpoint(cfg, Some(p));
    ep.addr = addr.to_string();
    let (status, body) = crate::server::http("GET", &ep, "/api/info", None, timeout)?;
    if status != 200 {
        bail!("HTTP {status}");
    }
    let info: crate::server::ServerInfo = serde_json::from_str(&body)?;
    if !info.id.is_empty() && info.id != p.id {
        bail!("another device answers at {addr}");
    }
    Ok(info)
}

/// Remembers what a peer reported about its network (MAC, other addresses).
pub fn learn(cfg: &mut Config, id: &str, info: &crate::server::ServerInfo) -> bool {
    let Some(net) = &info.net else { return false };
    let Some(p) = cfg.peers.iter_mut().find(|p| p.id == id) else {
        return false;
    };
    let mut changed = false;
    if let Some(mac) = &net.mac
        && &p.mac != mac
    {
        p.mac = mac.clone();
        changed = true;
    }
    if !net.addrs.is_empty() && p.seen != net.addrs {
        p.seen = net.addrs.clone();
        changed = true;
    }
    changed
}

/// Finds a peer at any of its known addresses (all tried at once). Updates
/// its address and what it reported; the caller saves the config.
pub fn locate(cfg: &mut Config, id: &str, timeout: Duration) -> Option<crate::server::ServerInfo> {
    let p = cfg.peers.iter().find(|p| p.id == id)?.clone();
    let cands = candidates(&p);
    let found = std::thread::scope(|s| {
        let cfg = &*cfg;
        let handles: Vec<_> = cands
            .iter()
            .map(|a| (a.clone(), s.spawn(|| info_at(cfg, &p, a, timeout))))
            .collect();
        // In order of preference: the first candidate that answered.
        handles
            .into_iter()
            .find_map(|(a, h)| h.join().ok().and_then(|r| r.ok()).map(|i| (a, i)))
    });
    let (addr, info) = found?;
    let peer = cfg.peers.iter_mut().find(|p| p.id == id)?;
    peer.addr = addr;
    learn(cfg, id, &info);
    Some(info)
}

/// Runs `f` for every peer in `ids` at the same time (each on its own copy of
/// the config) and copies what it learned about the peer – address, MAC, other
/// addresses – back. Returns the ids for which `f` returned true. A slow or
/// unreachable device costs one timeout instead of one per device.
pub fn each_peer(
    cfg: &mut Config,
    ids: &[String],
    f: impl Fn(&mut Config, &str) -> bool + Sync,
) -> Vec<String> {
    let results: Vec<(String, bool, Option<Peer>)> = std::thread::scope(|s| {
        let (cfg, f) = (&*cfg, &f);
        let handles: Vec<_> = ids
            .iter()
            .map(|id| {
                s.spawn(move || {
                    let mut own = cfg.clone();
                    let hit = f(&mut own, id);
                    (id.clone(), hit, own.peers.into_iter().find(|p| p.id == *id))
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut hits = Vec::new();
    for (id, hit, peer) in results {
        if let (Some(new), Some(p)) = (peer, cfg.peers.iter_mut().find(|p| p.id == id)) {
            p.addr = new.addr;
            p.mac = new.mac;
            p.seen = new.seen;
        }
        if hit {
            hits.push(id);
        }
    }
    hits
}

/// Looks for every peer at its other addresses (devices outside the local
/// network, without mDNS). Saves the config if anything changed.
pub fn probe_all(cfg: &mut Config, skip: &[String]) {
    let before = serde_json::to_string(&cfg.peers).unwrap_or_default();
    let ids: Vec<String> = cfg
        .peers
        .iter()
        .map(|p| p.id.clone())
        .filter(|id| !skip.contains(id))
        .collect();
    each_peer(cfg, &ids, |cfg, id| {
        locate(cfg, id, Duration::from_secs(3)).is_some()
    });
    if serde_json::to_string(&cfg.peers).unwrap_or_default() != before {
        let _ = cfg.save();
        let _ = write_gitconfig(cfg);
    }
}

/// Waits until a peer answers (after a wake-up packet).
pub fn wait_online(cfg: &mut Config, id: &str, max: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < max {
        if locate(cfg, id, Duration::from_secs(2)).is_some() {
            let _ = cfg.save();
            let _ = write_gitconfig(cfg);
            return true;
        }
        if start.elapsed() > Duration::from_secs(10) {
            let found = crate::discovery::discover(Duration::from_millis(1500)).unwrap_or_default();
            if apply_discovered(cfg, &found) && found.iter().any(|d| d.id == id) {
                let _ = cfg.save();
                let _ = write_gitconfig(cfg);
                return true;
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    false
}

/// Wakes a sleeping peer with a known MAC address and waits for it (builds,
/// shell, … on a device that is not reachable). False if it cannot be woken.
pub fn wake(cfg: &mut Config, id: &str) -> bool {
    let Some(p) = cfg.peers.iter().find(|p| p.id == id).cloned() else {
        return false;
    };
    if p.mac.is_empty() {
        return false;
    }
    let last_ip = p.addr.rsplit_once(':').and_then(|(h, _)| h.parse().ok());
    if crate::sysinfo::send_magic(&p.mac, last_ip).is_err() {
        return false;
    }
    eprintln!("\x1b[2m{} is not reachable – waking it up …\x1b[0m", p.name);
    wait_online(cfg, id, Duration::from_secs(60))
}

pub fn gitconfig_path() -> PathBuf {
    Config::path().with_file_name("peers.gitconfig")
}

fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Base of the local proxy route to a paired device. Git talks plain HTTP to
/// this device's own server, which forwards encrypted to the peer.
fn proxy_base(cfg: &Config, slug: &str) -> String {
    format!("{}/~peer/{slug}/", cfg.self_url())
}

/// Writes the git config that maps `devcmd://<peer>/` to the local proxy
/// route of each paired device and supplies the token. Included by every
/// linked repository.
pub fn write_gitconfig(cfg: &Config) -> Result<()> {
    let exe = std::env::current_exe()?
        .to_string_lossy()
        .replace('\'', "'\\''");
    let mut text = String::from("# Generated by devcmd – links to paired devices. Do not edit.\n");
    for p in &cfg.peers {
        text.push_str(&format!(
            "[url \"{}\"]\n\tinsteadOf = {SCHEME}{}/\n",
            proxy_base(cfg, &p.slug),
            p.slug
        ));
    }
    if !cfg.peers.is_empty() {
        text.push_str(&format!(
            "[credential \"{}\"]\n\thelper =\n\thelper = {}\n\tusername = devcmd\n",
            cfg.self_url(),
            quote(&format!("!'{exe}' credential"))
        ));
    }
    let path = gitconfig_path();
    if fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(&path, text)?;
    Ok(())
}

// ---------------------------------------------------------------- remotes

/// Remote URL for `repo` on `device` (`None`: this device).
pub fn remote_url(cfg: &Config, device: Option<&str>, repo: &str) -> Result<String> {
    match device {
        None => Ok(format!("{}/{repo}", cfg.self_url())),
        Some(d) if is_self(cfg, d) => Ok(format!("{}/{repo}", cfg.self_url())),
        Some(d) => {
            let p = cfg.peer(d).ok_or_else(|| {
                anyhow!("'{d}' is not paired – run `devcmd pair` on it and enter the code here")
            })?;
            Ok(format!("{SCHEME}{}/{repo}", p.slug))
        }
    }
}

fn is_self(cfg: &Config, spec: &str) -> bool {
    spec.eq_ignore_ascii_case(&cfg.device_name())
        || util::slug(&cfg.device_name()).eq_ignore_ascii_case(spec)
        || spec == "self"
        || spec == "this"
}

/// `devcmd://peer/x.git` → URL git can use: the local proxy route to the
/// peer (other URLs unchanged). Needs this device's server running.
pub fn http_url(cfg: &Config, url: &str) -> Result<String> {
    let Some(rest) = url.strip_prefix(SCHEME) else {
        return Ok(url.to_string());
    };
    let (slug, path) = rest.split_once('/').unwrap_or((rest, ""));
    let p = cfg
        .peers
        .iter()
        .find(|p| p.slug == slug)
        .ok_or_else(|| anyhow!("unknown device '{slug}'"))?;
    Ok(format!("{}{path}", proxy_base(cfg, &p.slug)))
}

/// How to reach a device's server (`None`: this device, over loopback).
pub fn endpoint(cfg: &Config, device: Option<&Peer>) -> Endpoint {
    match device {
        Some(p) => Endpoint {
            addr: p.addr.clone(),
            token: Some(p.token.clone()),
            // Paired before encryption existed: refused with a hint to pair again.
            trust: if p.fp.is_empty() {
                Trust::Plain
            } else {
                Trust::Pinned(p.fp.clone())
            },
        },
        None => Endpoint::plain(
            format!("127.0.0.1:{}", cfg.server.port),
            cfg.server.token.clone(),
        ),
    }
}

/// Endpoint for a server URL: paired devices by address, else plain with a
/// stored token (this device, legacy logins).
pub fn endpoint_for_url(cfg: &Config, url: &str) -> Option<Endpoint> {
    let hp = util::host_port(url)?;
    if let Some(p) = cfg.peers.iter().find(|p| p.addr == hp) {
        return Some(endpoint(cfg, Some(p)));
    }
    Some(Endpoint::plain(hp.clone(), cfg.token_for(&hp)))
}

/// Makes `dir` use `url`: `devcmd://` remotes include the peers config,
/// plain HTTP remotes get the credential helper.
pub fn link_repo(dir: &Path, url: &str) -> Result<()> {
    if url.starts_with(SCHEME) {
        let inc = gitconfig_path().to_string_lossy().to_string();
        let present =
            crate::git::run(dir, &["config", "--get-all", "include.path"]).unwrap_or_default();
        if !present.lines().any(|l| l.trim() == inc) {
            crate::git::run(dir, &["config", "--add", "include.path", &inc])?;
        }
        Ok(())
    } else {
        crate::git::install_credential_helper(dir, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every peer is asked at once; what each learned is merged back.
    #[test]
    fn each_peer_runs_in_parallel() {
        let mut cfg = Config::default();
        for id in ["a", "b", "c"] {
            cfg.peers.push(Peer {
                id: id.into(),
                addr: "old:1".into(),
                ..Default::default()
            });
        }
        let ids: Vec<String> = cfg.peers.iter().map(|p| p.id.clone()).collect();
        let t = std::time::Instant::now();
        let hits = each_peer(&mut cfg, &ids, |cfg, id| {
            std::thread::sleep(Duration::from_millis(200));
            let p = cfg.peers.iter_mut().find(|p| p.id == id).unwrap();
            p.addr = format!("{id}:2");
            id != "b"
        });
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(hits, ["a", "c"]);
        assert_eq!(
            cfg.peers
                .iter()
                .map(|p| p.addr.as_str())
                .collect::<Vec<_>>(),
            ["a:2", "b:2", "c:2"]
        );
    }

    #[test]
    fn codes() {
        assert_eq!(normalize_code("123 456"), "123456");
        assert_eq!(normalize_code("12-34-56"), "123456");
        assert_eq!(format_code("123456"), "123 456");
    }

    #[test]
    fn slugs_are_unique() {
        let mut cfg = Config::default();
        let a = upsert(
            &mut cfg,
            Peer {
                id: "a".into(),
                name: "Laptop".into(),
                ..Default::default()
            },
        );
        let b = upsert(
            &mut cfg,
            Peer {
                id: "b".into(),
                name: "laptop".into(),
                ..Default::default()
            },
        );
        let a2 = upsert(
            &mut cfg,
            Peer {
                id: "a".into(),
                name: "Laptop neu".into(),
                ..Default::default()
            },
        );
        assert_eq!(a.slug, "laptop");
        assert_eq!(b.slug, "laptop-2");
        assert_eq!(a2.slug, "laptop");
        assert_eq!(cfg.peers.len(), 2);
    }
}
