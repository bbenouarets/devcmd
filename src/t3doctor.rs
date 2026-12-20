//! `devcmd t3 doctor`: everything T3 Code across devices needs, in one overview.
//!
//! Each line is ✓ (fine), ! (works, but not fully) or ✗ (broken), with the
//! command that fixes it. This device is checked locally; every paired device
//! answers `GET /api/t3/status` ([`Status`], read-only and without secrets) over
//! the paired connection, and its T3 proxy is probed from here with the CA
//! this device trusts for it. Devices are asked in parallel with short timeouts.

use std::fs;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::config::{Config, Peer, ShareKind};
use crate::update::{VERSION, newer};
use crate::{peers, t3, t3proxy, util};

/// What a device reports about its T3 setup (`GET /api/t3/status`), for the
/// device asking. Nothing in it is secret.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// devcmd's version.
    pub version: String,
    /// It accepts T3 threads from the asking device (`devcmd allow t3`).
    pub allowed: bool,
    /// T3 Code was opened once (its database exists).
    pub t3_installed: bool,
    pub t3_running: bool,
    /// T3 Code's server version (empty: unknown).
    pub t3_version: String,
    /// The running T3 Code started before the trusted proxy CAs last changed.
    pub restart_needed: bool,
    /// The proxy's port when it is on.
    pub proxy_port: Option<u16>,
    pub proxy_listening: bool,
    /// Format of its proxy CA (`None`: no CA yet).
    pub ca_version: Option<u32>,
    /// SHA-256 of its proxy CA certificate (DER).
    pub ca_sha256: Option<String>,
    /// The asking device's name there (for `devcmd t3 proxy trust <it>`).
    pub you: String,
    /// SHA-256 of the asking device's CA it trusts (`None`: not trusted).
    pub trusts_you: Option<String>,
    /// `NODE_EXTRA_CA_CERTS` is set up for T3 Code's server (`None`: no CA trusted, not needed).
    pub node_trust: Option<bool>,
}

fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The DER of the first certificate in a PEM text.
fn pem_der(pem: &str) -> Option<Vec<u8>> {
    let body = pem
        .split("-----BEGIN CERTIFICATE-----")
        .nth(1)?
        .split("-----END CERTIFICATE-----")
        .next()?;
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

fn config_file(name: &str) -> PathBuf {
    Config::path().with_file_name(name)
}

/// This device's proxy CA, read as it is (never created or renewed here): format, SHA-256.
fn own_ca() -> (Option<u32>, Option<String>) {
    let v = fs::read_to_string(config_file("t3-ca.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .map(|v| v["v"].as_u64().unwrap_or(0) as u32);
    (
        v,
        fs::read(config_file("t3-ca-cert.der"))
            .ok()
            .map(|d| sha256_hex(&d)),
    )
}

/// SHA-256 of the CA of the device `slug` trusted here (`t3-ca-<slug>.pem`).
fn trusted_ca(slug: &str) -> Option<String> {
    fs::read_to_string(config_file(&format!("t3-ca-{slug}.pem")))
        .ok()
        .and_then(|p| pem_der(&p))
        .map(|d| sha256_hex(&d))
}

fn trusted_any() -> bool {
    let dir = Config::path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.starts_with("t3-ca-") && n.ends_with(".pem"))
    })
}

/// Seconds since 1970 of an ISO 8601 UTC time (`2026-12-19T10:30:46.673Z`).
fn iso_secs(s: &str) -> Option<i64> {
    let (date, time) = s.trim().trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':');
    let (h, min) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let sec = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + min * 60 + sec)
}

/// When the running T3 Code server started (seconds since 1970).
fn t3_started() -> Option<i64> {
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(t3::t3_home().join("userdata").join("server-runtime.json")).ok()?,
    )
    .ok()?;
    iso_secs(v["startedAt"].as_str()?)
}

fn mtime_secs(p: &std::path::Path) -> Option<i64> {
    Some(
        fs::metadata(p)
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs() as i64,
    )
}

/// The shell startup files `devcmd t3 proxy trust` writes NODE_EXTRA_CA_CERTS
/// to (kept in step with `t3proxy::node_trust`).
fn shell_files() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let shell = std::env::var("SHELL").unwrap_or_default();
    match shell.rsplit('/').next().unwrap_or_default() {
        "fish" => vec![home.join(".config/fish/conf.d/devcmd-t3.fish")],
        "bash" => {
            let login = [".bash_profile", ".bash_login"]
                .iter()
                .map(|f| home.join(f))
                .find(|p| p.exists())
                .unwrap_or_else(|| home.join(".profile"));
            vec![login, home.join(".bashrc")]
        }
        _ => vec![home.join(".zshenv")],
    }
}

/// T3 Code's server gets NODE_EXTRA_CA_CERTS = t3-trusted.pem from the login shell.
fn node_trust_ok() -> bool {
    let bundle = config_file("t3-trusted.pem");
    let b = bundle.to_string_lossy();
    if let Ok(cur) = std::env::var("NODE_EXTRA_CA_CERTS")
        && !cur.is_empty()
    {
        return cur == b;
    }
    shell_files().iter().all(|f| {
        fs::read_to_string(f)
            .is_ok_and(|s| s.contains("# >>> devcmd t3 proxy >>>") && s.contains(b.as_ref()))
    })
}

/// The bundle T3 Code's server reads holds every trusted CA.
fn bundle_complete() -> bool {
    let dir = Config::path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    let bundle = fs::read_to_string(dir.join("t3-trusted.pem")).unwrap_or_default();
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("t3-ca-") && n.ends_with(".pem"))
        })
        .all(|e| fs::read_to_string(e.path()).is_ok_and(|p| bundle.contains(p.trim())))
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// This device's status, for `client` (a peer id, or `"local"`).
pub fn local_status(cfg: &Config, client: &str) -> Status {
    let (ca_version, ca_sha256) = own_ca();
    let running = t3::running_server().is_some();
    let bundle = config_file("t3-trusted.pem");
    let restart_needed =
        running && matches!((t3_started(), mtime_secs(&bundle)), (Some(s), Some(m)) if s < m);
    let you = cfg.peers.iter().find(|p| p.id == client);
    let proxy = cfg.t3.proxy.as_ref();
    Status {
        version: VERSION.into(),
        allowed: cfg.allows(ShareKind::T3, client),
        t3_installed: t3::t3_home()
            .join("userdata")
            .join("statev2.sqlite")
            .exists(),
        t3_running: running,
        t3_version: if running {
            t3::server_version()
        } else {
            String::new()
        },
        restart_needed,
        proxy_port: proxy.map(|p| p.port),
        proxy_listening: proxy.is_some_and(|p| listening(p.port)),
        ca_version,
        ca_sha256,
        you: you.map(|p| p.slug.clone()).unwrap_or_default(),
        trusts_you: you.and_then(|p| trusted_ca(&p.slug)),
        node_trust: trusted_any().then(|| node_trust_ok() && bundle_complete()),
    }
}

// ---------------------------------------------------------------- checks

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub level: Level,
    pub text: String,
    /// The command (or step) that fixes it.
    pub fix: Option<String>,
}

fn ok(text: impl Into<String>) -> Check {
    Check {
        level: Level::Ok,
        text: text.into(),
        fix: None,
    }
}

fn warn(text: impl Into<String>, fix: impl Into<String>) -> Check {
    Check {
        level: Level::Warn,
        text: text.into(),
        fix: Some(fix.into()),
    }
}

fn fail(text: impl Into<String>, fix: impl Into<String>) -> Check {
    Check {
        level: Level::Fail,
        text: text.into(),
        fix: Some(fix.into()),
    }
}

/// How a device's T3 proxy answered from here.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// Not tried (proxy off, or no address).
    Skipped,
    /// TLS handshake succeeded with the CA trusted here.
    Verified,
    /// Reachable; not verified, no CA of it is trusted here.
    Reachable,
    /// Reachable, but the certificate does not verify with the CA trusted here.
    Untrusted(String),
    Unreachable(String),
}

/// What this device's own checks are about (beyond [`Status`]).
pub struct Here {
    /// Devices it accepts T3 threads from (`None`: nobody; empty: all).
    pub accepts: Option<Vec<String>>,
    pub other_env: Option<String>,
}

/// The checks of this device.
pub fn local_checks(s: &Status, here: &Here, me: &str) -> Vec<Check> {
    let mut out = vec![ok(format!("devcmd {}", s.version))];
    out.push(match (s.t3_installed, s.t3_running) {
        (_, true) => ok(format!(
            "T3 Code {}runs",
            if s.t3_version.is_empty() {
                String::new()
            } else {
                format!("{} ", s.t3_version)
            }
        )),
        (true, false) => warn(
            "T3 Code is not running – threads moved here appear when it starts",
            "start T3 Code",
        ),
        (false, false) => warn(
            "T3 Code was never opened here (no ~/.t3/userdata)",
            "open T3 Code once",
        ),
    });
    out.push(match &here.accepts {
        None => warn(
            "does not accept T3 threads from other devices",
            "devcmd allow t3",
        ),
        Some(d) if d.is_empty() => ok("accepts T3 threads from all paired devices"),
        Some(d) => ok(format!("accepts T3 threads from {}", d.join(", "))),
    });
    match (s.proxy_port, s.proxy_listening) {
        (None, _) => out.push(warn(
            "T3 proxy is off – other devices can't link T3 Code here over HTTPS",
            "devcmd t3 proxy on",
        )),
        (Some(p), true) => out.push(ok(format!("T3 proxy listens on https://0.0.0.0:{p}"))),
        (Some(p), false) => out.push(fail(
            format!("T3 proxy is on but nothing listens on port {p}"),
            "devcmd service status (the background service runs it; devcmd service install)",
        )),
    }
    match s.ca_version {
        Some(v) if v < t3proxy::CA_VERSION => out.push(fail(
            "T3 proxy CA in the old format (devcmd 0.5.1 and older) – T3 Code's Node rejects it",
            format!("devcmd t3 proxy ca > /dev/null (renews it), then on the other devices: devcmd t3 proxy trust {me}"),
        )),
        Some(_) => out.push(ok("T3 proxy CA is current")),
        None if s.proxy_port.is_some() => out.push(warn("no T3 proxy CA yet", "devcmd t3 proxy ca > /dev/null")),
        None => {}
    }
    if let Some(cur) = &here.other_env {
        out.push(warn(format!("NODE_EXTRA_CA_CERTS points to {cur} – T3 Code's server does not read devcmd's trusted CAs"), "add the certificates of t3-trusted.pem (next to devcmd's config) to that file"));
    } else {
        match s.node_trust {
            Some(true) => out.push(ok("NODE_EXTRA_CA_CERTS is set up for T3 Code's server (login shell)")),
            Some(false) => out.push(fail("NODE_EXTRA_CA_CERTS block missing in the login shell, or t3-trusted.pem incomplete", "devcmd t3 proxy trust <device> (any trusted device)")),
            None => {}
        }
    }
    if s.restart_needed {
        out.push(warn(
            "T3 Code started before the trusted CAs changed – it does not trust them yet",
            "quit and reopen T3 Code",
        ));
    }
    out
}

/// The checks of a paired device: what it reports (`Err`: unreachable or too
/// old, with its version if known), and what this device knows about it.
pub fn peer_checks(
    me: &Status,
    name: &str,
    slug: &str,
    remote: std::result::Result<&Status, (String, Option<String>)>,
    trusted: Option<&str>,
    probe: &Probe,
) -> Vec<Check> {
    let s = match remote {
        Ok(s) => s,
        Err((e, Some(v))) => {
            return vec![fail(
                format!("devcmd {v} there has no T3 status ({e})"),
                "devcmd update --all",
            )];
        }
        Err((e, None)) => {
            return vec![fail(
                format!("not reachable: {e}"),
                format!("devcmd wake {slug} / devcmd devices"),
            )];
        }
    };
    let mut out = Vec::new();
    if s.version == me.version {
        out.push(ok(format!("devcmd {}", s.version)));
    } else if newer(&me.version, &s.version) {
        out.push(warn(
            format!("devcmd {} there, {} here", s.version, me.version),
            "devcmd update --all",
        ));
    } else {
        out.push(warn(
            format!("devcmd {} there, {} here", s.version, me.version),
            "devcmd update",
        ));
    }
    out.push(if s.allowed {
        ok("accepts T3 threads from this device")
    } else {
        fail(
            "does not accept T3 threads from this device (moves get 403)",
            format!("on {name}: devcmd allow t3"),
        )
    });
    out.push(match (s.t3_installed, s.t3_running) {
        (_, true) if !me.t3_version.is_empty() && !s.t3_version.is_empty() && s.t3_version != me.t3_version => warn(
            format!("T3 Code {} there, {} here – the import works, a 1:1 copy (--full) needs the same version", s.t3_version, me.t3_version),
            "update T3 Code on the older device",
        ),
        (_, true) => ok(format!("T3 Code {}runs", if s.t3_version.is_empty() { String::new() } else { format!("{} ", s.t3_version) })),
        (true, false) => warn("T3 Code is not running there – a moved thread appears when it starts", format!("start T3 Code on {name}")),
        (false, false) => warn("T3 Code was never opened there", format!("open T3 Code on {name} once")),
    });
    if s.restart_needed {
        out.push(warn(
            "T3 Code there started before its trusted CAs changed",
            format!("quit and reopen T3 Code on {name}"),
        ));
    }
    if s.node_trust == Some(false) {
        out.push(fail(
            "NODE_EXTRA_CA_CERTS is not set up there",
            format!("on {name}: devcmd t3 proxy trust <device>"),
        ));
    }
    // Its proxy, as seen from here.
    let trust = format!("devcmd t3 proxy trust {slug}");
    match (s.proxy_port, s.proxy_listening) {
        (None, _) => out.push(warn(
            "T3 proxy is off there – T3 Code here can't link it over HTTPS",
            format!("on {name}: devcmd t3 proxy on"),
        )),
        (Some(p), false) => out.push(fail(
            format!("T3 proxy is on there but nothing listens on port {p}"),
            format!("on {name}: devcmd service status"),
        )),
        (Some(p), true) => match probe {
            Probe::Verified => out.push(ok(format!(
                "T3 proxy reachable on port {p}, its certificate verifies with the CA trusted here"
            ))),
            Probe::Reachable => out.push(ok(format!("T3 proxy reachable on port {p}"))),
            Probe::Untrusted(e) => out.push(warn(
                format!(
                    "T3 proxy reachable on port {p}, but its certificate is not trusted here ({e})"
                ),
                trust.clone(),
            )),
            Probe::Unreachable(e) => out.push(fail(
                format!("T3 proxy on port {p} not reachable from here ({e})"),
                format!("allow port {p} in the firewall on {name}"),
            )),
            Probe::Skipped => {}
        },
    }
    if s.ca_version.is_some_and(|v| v < t3proxy::CA_VERSION) {
        out.push(fail(
            "its T3 proxy CA is in the old format",
            format!("on {name}: devcmd t3 proxy ca > /dev/null, then here: {trust}"),
        ));
    }
    match (trusted, &s.ca_sha256) {
        (Some(t), Some(c)) if t == c => out.push(ok("its CA is trusted here")),
        (Some(_), Some(_)) => out.push(fail(
            "the CA trusted here is outdated (it has a new one)",
            trust,
        )),
        (None, Some(_)) if s.proxy_port.is_some() => {
            out.push(warn("its CA is not trusted here", trust))
        }
        _ => {}
    }
    if me.proxy_port.is_some() {
        match (&s.trusts_you, &me.ca_sha256) {
            (Some(t), Some(c)) if t == c => out.push(ok("trusts this device's CA")),
            (Some(_), Some(_)) => out.push(fail(
                "trusts an outdated CA of this device",
                format!("on {name}: devcmd t3 proxy trust {}", s.you),
            )),
            (None, _) => out.push(warn(
                "does not trust this device's CA",
                format!("on {name}: devcmd t3 proxy trust {}", s.you),
            )),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------- remote

/// TLS handshake with a device's T3 proxy, verified with the CA trusted here.
fn probe(host: &str, port: u16, slug: &str) -> Probe {
    let addr = match (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    {
        Some(a) => a,
        None => return Probe::Unreachable(format!("cannot resolve {host}")),
    };
    let sock = match TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
        Ok(s) => s,
        Err(e) => return Probe::Unreachable(e.to_string()),
    };
    let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = sock.set_write_timeout(Some(Duration::from_secs(3)));
    let Some(der) = fs::read_to_string(config_file(&format!("t3-ca-{slug}.pem")))
        .ok()
        .and_then(|p| pem_der(&p))
    else {
        return Probe::Reachable;
    };
    let mut roots = rustls::RootCertStore::empty();
    if roots
        .add(rustls::pki_types::CertificateDer::from(der))
        .is_err()
    {
        return Probe::Untrusted("the CA trusted here is unreadable".into());
    }
    let Ok(builder) = rustls::ClientConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()
    else {
        return Probe::Skipped;
    };
    let cfg = builder.with_root_certificates(roots).with_no_client_auth();
    let Ok(name) =
        rustls::pki_types::ServerName::try_from(host.trim_matches(['[', ']']).to_string())
    else {
        return Probe::Untrusted(format!("{host} is not a valid name"));
    };
    let Ok(conn) = rustls::ClientConnection::new(Arc::new(cfg), name) else {
        return Probe::Skipped;
    };
    let mut tls = rustls::StreamOwned::new(conn, sock);
    while tls.conn.is_handshaking() {
        if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
            return match e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
                Some(r @ rustls::Error::InvalidCertificate(_)) => Probe::Untrusted(r.to_string()),
                _ => Probe::Unreachable(e.to_string()),
            };
        }
    }
    Probe::Verified
}

/// A paired device's status, its CA trusted here and its proxy probe.
fn check_peer(
    cfg: &Config,
    p: &Peer,
) -> (std::result::Result<Status, (String, Option<String>)>, Probe) {
    if p.addr.is_empty() {
        return (Err(("no known address".into(), None)), Probe::Skipped);
    }
    let ep = peers::endpoint(cfg, Some(p));
    let remote =
        match crate::server::http("GET", &ep, "/api/t3/status", None, Duration::from_secs(4)) {
            Ok((200, body)) => {
                serde_json::from_str::<Status>(&body).map_err(|e| (e.to_string(), None))
            }
            Ok((status, body)) => {
                // An older devcmd: its version, from /api/info.
                let v = crate::server::http("GET", &ep, "/api/info", None, Duration::from_secs(3))
                    .ok()
                    .and_then(|(_, b)| serde_json::from_str::<crate::server::ServerInfo>(&b).ok())
                    .map(|i| i.version);
                Err((format!("HTTP {status}: {}", body.trim()), v))
            }
            Err(e) => Err((format!("{e:#}"), None)),
        };
    let probe = match &remote {
        Ok(Status {
            proxy_port: Some(port),
            proxy_listening: true,
            ..
        }) => {
            let host = p.addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(&p.addr);
            probe(host, *port, &p.slug)
        }
        _ => Probe::Skipped,
    };
    (remote, probe)
}

fn print_checks(title: &str, checks: &[Check]) -> (usize, usize) {
    println!("\x1b[1m{title}\x1b[0m");
    let (mut warns, mut fails) = (0, 0);
    for c in checks {
        let mark = match c.level {
            Level::Ok => "\x1b[32m✓\x1b[0m",
            Level::Warn => {
                warns += 1;
                "\x1b[33m!\x1b[0m"
            }
            Level::Fail => {
                fails += 1;
                "\x1b[31m✗\x1b[0m"
            }
        };
        println!("  {mark} {}", c.text);
        if let Some(f) = &c.fix {
            println!("      \x1b[2m→ {f}\x1b[0m");
        }
    }
    (warns, fails)
}

/// The checks of this device and of the paired devices (`on`: only that
/// one), each with a heading – what `devcmd t3 doctor` prints.
pub fn gather(on: Option<&str>) -> Result<Vec<(String, Vec<Check>)>> {
    let mut cfg = Config::load()?;
    let me = local_status(&cfg, "local");
    let (accept, devices) = cfg.share(ShareKind::T3);
    let names: Vec<String> = devices
        .iter()
        .map(|id| {
            cfg.peers
                .iter()
                .find(|p| &p.id == id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| id.clone())
        })
        .collect();
    let here = Here {
        accepts: accept.then_some(names),
        other_env: std::env::var("NODE_EXTRA_CA_CERTS")
            .ok()
            .filter(|v| !v.is_empty() && *v != config_file("t3-trusted.pem").to_string_lossy()),
    };
    let my_slug = util::slug(&cfg.device_name());
    let peers: Vec<Peer> = match on.filter(|o| *o != "all") {
        Some(spec) => vec![
            cfg.peer(spec)
                .cloned()
                .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?,
        ],
        None => cfg.peers.clone(),
    };
    if peers.iter().any(|p| p.addr.is_empty()) {
        peers::refresh(&mut cfg);
    }
    let peers: Vec<Peer> = peers
        .iter()
        .map(|p| cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone()))
        .collect();
    let results = std::thread::scope(|s| {
        let cfg = &cfg;
        let hs: Vec<_> = peers
            .iter()
            .map(|p| s.spawn(move || check_peer(cfg, p)))
            .collect();
        hs.into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or((Err(("check failed".into(), None)), Probe::Skipped))
            })
            .collect::<Vec<_>>()
    });
    let mut out = vec![(
        format!("{} (this device)", cfg.device_name()),
        local_checks(&me, &here, &my_slug),
    )];
    for (p, (remote, probe)) in peers.iter().zip(results) {
        out.push((
            p.name.clone(),
            peer_checks(
                &me,
                &p.name,
                &p.slug,
                remote.as_ref().map_err(|e| e.clone()),
                trusted_ca(&p.slug).as_deref(),
                &probe,
            ),
        ));
    }
    Ok(out)
}

pub fn run(on: Option<&str>) -> Result<()> {
    let sections = gather(on)?;
    let (mut warns, mut fails) = (0, 0);
    for (i, (title, checks)) in sections.iter().enumerate() {
        if i > 0 {
            println!();
        }
        let (w, f) = print_checks(title, checks);
        warns += w;
        fails += f;
    }
    if sections.len() == 1 {
        println!("\nNo paired devices – pair one: devcmd pair");
    }
    println!();
    match (warns, fails) {
        (0, 0) => {
            println!("\x1b[32m✓\x1b[0m Everything T3 Code needs across your devices is set up.")
        }
        _ => println!("{fails} problem(s), {warns} warning(s) – the → lines say what fixes them."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Status {
        Status {
            version: VERSION.into(),
            allowed: true,
            t3_installed: true,
            t3_running: true,
            t3_version: "0.1.16".into(),
            proxy_port: Some(13773),
            proxy_listening: true,
            ca_version: Some(t3proxy::CA_VERSION),
            ca_sha256: Some("aa".into()),
            you: "box".into(),
            trusts_you: Some("aa".into()),
            node_trust: Some(true),
            ..Default::default()
        }
    }

    fn levels(c: &[Check]) -> Vec<Level> {
        c.iter().map(|c| c.level).collect()
    }

    #[test]
    fn times() {
        assert_eq!(iso_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_secs("2026-12-19T10:30:46.673Z"), Some(1_797_676_246));
        assert_eq!(iso_secs("2000-03-01T00:00:01Z"), Some(951_868_801));
        assert_eq!(iso_secs("garbage"), None);
    }

    #[test]
    fn pem() {
        let der = vec![1u8, 2, 3, 250];
        let text = format!(
            "x\n-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64::engine::general_purpose::STANDARD.encode(&der)
        );
        assert_eq!(pem_der(&text), Some(der));
        assert_eq!(pem_der("nothing"), None);
    }

    #[test]
    fn all_good() {
        let me = good();
        let mut there = good();
        there.ca_sha256 = Some("bb".into());
        let c = peer_checks(&me, "Box", "box", Ok(&there), Some("bb"), &Probe::Verified);
        assert!(c.iter().all(|c| c.level == Level::Ok), "{c:?}");
        let here = Here {
            accepts: Some(vec![]),
            other_env: None,
        };
        assert!(
            local_checks(&me, &here, "me")
                .iter()
                .all(|c| c.level == Level::Ok)
        );
        // The status round-trips, and older/newer fields default.
        assert_eq!(
            serde_json::from_str::<Status>(&serde_json::to_string(&there).unwrap()).unwrap(),
            there
        );
        assert_eq!(
            serde_json::from_str::<Status>(r#"{"version":"0.5.3"}"#)
                .unwrap()
                .proxy_port,
            None
        );
    }

    #[test]
    fn problems() {
        let me = good();
        let mut there = good();
        there.version = "0.5.0".into();
        there.allowed = false;
        there.restart_needed = true;
        there.trusts_you = Some("old".into());
        let c = peer_checks(
            &me,
            "Box",
            "box",
            Ok(&there),
            Some("stale"),
            &Probe::Untrusted("unknown issuer".into()),
        );
        let fixes: Vec<&str> = c.iter().filter_map(|c| c.fix.as_deref()).collect();
        assert!(fixes.contains(&"devcmd update --all"));
        assert!(fixes.contains(&"on Box: devcmd allow t3"));
        assert!(fixes.contains(&"devcmd t3 proxy trust box"));
        assert!(fixes.contains(&"on Box: devcmd t3 proxy trust box"));
        assert!(fixes.iter().any(|f| f.contains("reopen T3 Code on Box")));
        there.t3_version = "0.1.15".into();
        assert!(
            peer_checks(&me, "Box", "box", Ok(&there), None, &Probe::Reachable)
                .iter()
                .any(|c| c.text.contains("1:1 copy"))
        );
        // A newer devcmd there: update here.
        there.version = "99.0.0".into();
        assert!(
            peer_checks(&me, "Box", "box", Ok(&there), None, &Probe::Skipped)
                .iter()
                .any(|c| c.fix.as_deref() == Some("devcmd update"))
        );
        // Unreachable, or too old for the status.
        assert_eq!(
            levels(&peer_checks(
                &me,
                "Box",
                "box",
                Err(("timeout".into(), None)),
                None,
                &Probe::Skipped
            )),
            vec![Level::Fail]
        );
        let old = peer_checks(
            &me,
            "Box",
            "box",
            Err(("HTTP 404".into(), Some("0.5.2".into()))),
            None,
            &Probe::Skipped,
        );
        assert_eq!(old[0].fix.as_deref(), Some("devcmd update --all"));
        // Here: old CA, proxy not listening, restart needed.
        let mut s = good();
        s.ca_version = Some(1);
        s.proxy_listening = false;
        s.restart_needed = true;
        s.node_trust = Some(false);
        let l = local_checks(
            &s,
            &Here {
                accepts: None,
                other_env: None,
            },
            "me",
        );
        assert_eq!(
            l.iter().filter(|c| c.level == Level::Fail).count(),
            3,
            "{l:?}"
        );
        assert!(
            l.iter()
                .any(|c| c.fix.as_deref() == Some("devcmd allow t3"))
        );
        assert!(
            l.iter()
                .any(|c| c.fix.as_deref() == Some("quit and reopen T3 Code"))
        );
    }
}
