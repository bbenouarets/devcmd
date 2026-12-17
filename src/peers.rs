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
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Peer};
use crate::discovery::Discovered;
use crate::util;

/// How long a pairing code is valid.
pub const PAIR_SECS: u64 = 300;
/// Wrong codes allowed before pairing mode ends.
const MAX_ATTEMPTS: u32 = 5;
pub const SCHEME: &str = "devcmd://";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------- pairing mode

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PairingState {
    code: String,
    expires: u64,
    attempts: u32,
}

fn state_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("devcmd").join("pairing.json")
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
    write_state(&PairingState { code: code.clone(), expires: now() + PAIR_SECS, attempts: 0 })?;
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
    if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.to_string() }
}

#[derive(Debug, Serialize, Deserialize)]
struct PairRequest {
    code: String,
    id: String,
    name: String,
    port: u16,
    /// Token the receiving device shall use for the requester's server.
    token: String,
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

/// Server side of `POST /api/pair`.
pub fn handle_pair_request(body: &str, peer_ip: Option<IpAddr>) -> (u16, String) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut state) = read_state() else { return (404, json_error("not in pairing mode")) };
    let Ok(req) = serde_json::from_str::<PairRequest>(body) else { return (400, json_error("invalid request")) };
    if !util::secure_eq(&normalize_code(&req.code), &state.code) {
        state.attempts += 1;
        if state.attempts >= MAX_ATTEMPTS {
            cancel_pairing();
        } else {
            let _ = write_state(&state);
        }
        return (403, json_error("wrong code"));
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
        let addr = format!("{ip}:{}", req.port);
        upsert(&mut cfg, Peer { id: req.id, name: req.name, slug: String::new(), token: req.token, grant: grant.clone(), addr });
        cfg.save()?;
        let _ = write_gitconfig(&cfg);
        Ok(PairResponse { id: my_id, name: cfg.device_name(), token: grant })
    })();
    match result {
        Ok(r) => (200, serde_json::to_string(&r).unwrap_or_default()),
        Err(e) => (500, json_error(&e.to_string())),
    }
}

pub fn normalize_code(code: &str) -> String {
    code.chars().filter(char::is_ascii_digit).collect()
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
    let candidates: Vec<String> = match host {
        Some(h) => vec![util::server_base_url(h)],
        None => {
            let own_port = cfg.server.port;
            crate::discovery::discover(Duration::from_millis(2500))?
                .into_iter()
                .filter(|d| d.id != my_id && !(util::is_local_host(&d.addr) && d.port == own_port))
                .map(|d| d.url())
                .collect()
        }
    };
    if candidates.is_empty() {
        bail!("no other devcmd device found in the network – is devcmd running there? (else: devcmd pair <code> --host <ip>)");
    }
    let grant = util::random_token();
    let body = serde_json::to_string(&PairRequest { code, id: my_id, name: cfg.device_name(), port: cfg.server.port, token: grant.clone() })?;
    let mut wrong = false;
    for url in &candidates {
        let Ok((status, text)) = crate::server::http("POST", url, "/api/pair", None, Some(&body), Duration::from_secs(10)) else { continue };
        match status {
            200 => {
                let r: PairResponse = serde_json::from_str(&text).context("unexpected pairing response")?;
                let addr = util::host_port(url).unwrap_or_default();
                let peer = upsert(&mut cfg, Peer { id: r.id, name: r.name, slug: String::new(), token: r.token, grant, addr });
                cfg.save()?;
                write_gitconfig(&cfg)?;
                return Ok(peer);
            }
            403 => wrong = true,
            404 => {}
            s => bail!("{url}: pairing failed (HTTP {s}): {text}"),
        }
    }
    if wrong {
        bail!("wrong code – check the code shown on the other device");
    }
    bail!("no device is waiting for pairing – run `devcmd pair` on the other device first (codes expire after 5 minutes)")
}

/// Adds or updates a peer (matched by id) and returns the stored entry.
fn upsert(cfg: &mut Config, mut peer: Peer) -> Peer {
    if let Some(old) = cfg.peers.iter().find(|p| p.id == peer.id) {
        peer.slug = old.slug.clone();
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
    cfg.peers.retain(|p| p.id != peer.id);
    cfg.peers.push(peer.clone());
    peer
}

/// Removes a peer here and asks it to forget us as well.
pub fn unpair(spec: &str) -> Result<Peer> {
    let mut cfg = Config::load()?;
    let peer = cfg.peer(spec).cloned().ok_or_else(|| anyhow!("no paired device '{spec}' – see `devcmd devices`"))?;
    let _ = crate::server::http("POST", &format!("http://{}", peer.addr), "/api/unpair", Some(&peer.token), Some("{}"), Duration::from_secs(3));
    cfg.peers.retain(|p| p.id != peer.id);
    cfg.save()?;
    write_gitconfig(&cfg)?;
    Ok(peer)
}

/// Server side of `POST /api/unpair`: the peer authenticated with `grant` leaves.
pub fn handle_unpair(grant: &str) -> u16 {
    let Ok(mut cfg) = Config::load() else { return 500 };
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
        c.1 = Config::load().map(|cfg| cfg.peers.into_iter().map(|p| p.grant).filter(|g| !g.is_empty()).collect()).unwrap_or_default();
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
    found
}

pub fn gitconfig_path() -> PathBuf {
    Config::path().with_file_name("peers.gitconfig")
}

fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Writes the git config that maps `devcmd://<peer>/` to the peers' current
/// addresses and supplies their tokens. Included by every linked repository.
pub fn write_gitconfig(cfg: &Config) -> Result<()> {
    let exe = std::env::current_exe()?.to_string_lossy().replace('\'', "'\\''");
    let mut text = String::from("# Generated by devcmd – links to paired devices. Do not edit.\n");
    for p in cfg.peers.iter().filter(|p| !p.addr.is_empty()) {
        text.push_str(&format!("[url \"http://{}/\"]\n\tinsteadOf = {SCHEME}{}/\n", p.addr, p.slug));
        text.push_str(&format!("[credential \"http://{}\"]\n\thelper =\n\thelper = {}\n\tusername = devcmd\n", p.addr, quote(&format!("!'{exe}' credential"))));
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
            let p = cfg.peer(d).ok_or_else(|| anyhow!("'{d}' is not paired – run `devcmd pair` on it and enter the code here"))?;
            Ok(format!("{SCHEME}{}/{repo}", p.slug))
        }
    }
}

fn is_self(cfg: &Config, spec: &str) -> bool {
    spec.eq_ignore_ascii_case(&cfg.device_name()) || util::slug(&cfg.device_name()).eq_ignore_ascii_case(spec) || spec == "self" || spec == "this"
}

/// `devcmd://peer/x.git` → `http://<addr>/x.git` (other URLs unchanged).
pub fn http_url(cfg: &Config, url: &str) -> Result<String> {
    let Some(rest) = url.strip_prefix(SCHEME) else { return Ok(url.to_string()) };
    let (slug, path) = rest.split_once('/').unwrap_or((rest, ""));
    let p = cfg.peers.iter().find(|p| p.slug == slug).ok_or_else(|| anyhow!("unknown device '{slug}'"))?;
    if p.addr.is_empty() {
        bail!("address of '{}' unknown – is it online?", p.name);
    }
    Ok(format!("http://{}/{path}", p.addr))
}

/// Base URL and token of a device's server (`None`: this device).
pub fn api(cfg: &Config, device: Option<&Peer>) -> (String, Option<String>) {
    match device {
        Some(p) => (format!("http://{}", p.addr), Some(p.token.clone())),
        None => (cfg.self_url(), cfg.server.token.clone()),
    }
}

/// Makes `dir` use `url`: `devcmd://` remotes include the peers config,
/// plain HTTP remotes get the credential helper.
pub fn link_repo(dir: &Path, url: &str) -> Result<()> {
    if url.starts_with(SCHEME) {
        let inc = gitconfig_path().to_string_lossy().to_string();
        let present = crate::git::run(dir, &["config", "--get-all", "include.path"]).unwrap_or_default();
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

    #[test]
    fn codes() {
        assert_eq!(normalize_code("123 456"), "123456");
        assert_eq!(normalize_code("12-34-56"), "123456");
        assert_eq!(format_code("123456"), "123 456");
    }

    #[test]
    fn slugs_are_unique() {
        let mut cfg = Config::default();
        let a = upsert(&mut cfg, Peer { id: "a".into(), name: "Laptop".into(), ..Default::default() });
        let b = upsert(&mut cfg, Peer { id: "b".into(), name: "laptop".into(), ..Default::default() });
        let a2 = upsert(&mut cfg, Peer { id: "a".into(), name: "Laptop neu".into(), ..Default::default() });
        assert_eq!(a.slug, "laptop");
        assert_eq!(b.slug, "laptop-2");
        assert_eq!(a2.slug, "laptop");
        assert_eq!(cfg.peers.len(), 2);
    }
}
