//! `devcmd t3 proxy`: T3 Code over HTTPS on this machine.
//!
//! T3 Code's server only speaks plain HTTP (`http://127.0.0.1:3773`). The proxy
//! listens on `https://0.0.0.0:13773` and hands every connection to it, so other
//! devices reach T3 Code encrypted, directly over the network (no tunnel).
//!
//! T3 Code's app is a browser (Electron / Chromium): it only accepts a
//! certificate that the system trusts and that names the address it uses. So
//! every device has its own small certificate authority for this
//! (`t3-ca-*.der` next to the config), limited by name constraints to local
//! addresses (private, Tailscale and loopback IPs; `localhost`, the host name,
//! `*.local`, `*.lan`, `*.home.arpa`, `*.internal`, `*.ts.net`) – trusting it
//! can't be used for anything on the internet. The server certificate it signs
//! is made in memory at start and renewed when an address changes.
//! `devcmd t3 proxy trust <device>` fetches a device's CA certificate over the
//! paired (pinned) connection and adds it to the trust store here.
//!
//! The proxy tells T3 Code who is connecting: it sets `X-Forwarded-For` (T3 Code
//! takes it from loopback peers, i.e. from the proxy) and `X-Forwarded-Proto:
//! https`, and drops such headers sent by clients.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, SanType, SerialNumber,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::config::{Config, Peer, T3Proxy};
use crate::peers;

pub const DEFAULT_PORT: u16 = 13773;
pub const DEFAULT_UPSTREAM: u16 = 3773;

/// Domains the CA may sign for (plus the host name itself).
const LOCAL_DOMAINS: &[&str] = &[
    "localhost",
    "local",
    "lan",
    "home.arpa",
    "internal",
    "ts.net",
];

/// Address ranges the CA may sign for: private, CGNAT/Tailscale, link-local, loopback.
fn local_ranges() -> Vec<(IpAddr, u8)> {
    vec![
        (IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 8),
        (IpAddr::V4(Ipv4Addr::new(172, 16, 0, 0)), 12),
        (IpAddr::V4(Ipv4Addr::new(192, 168, 0, 0)), 16),
        (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
        (IpAddr::V4(Ipv4Addr::new(169, 254, 0, 0)), 16),
        (IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)), 8),
        (IpAddr::V6(Ipv6Addr::LOCALHOST), 128),
        (IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), 7),
    ]
}

fn in_range(ip: &IpAddr, (net, bits): &(IpAddr, u8)) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let mask = if *bits == 0 {
                0
            } else {
                u32::MAX << (32 - *bits as u32)
            };
            u32::from(*a) & mask == u32::from(*n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let mask = if *bits == 0 {
                0
            } else {
                u128::MAX << (128 - *bits as u32)
            };
            u128::from(*a) & mask == u128::from(*n) & mask
        }
        _ => false,
    }
}

pub fn is_local_ip(ip: &IpAddr) -> bool {
    local_ranges().iter().any(|r| in_range(ip, r))
}

/// `name` is under one of the permitted DNS subtrees.
fn permitted(name: &str, subtrees: &[String]) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    subtrees
        .iter()
        .any(|s| name == *s || name.ends_with(&format!(".{s}")))
}

fn valid_dns(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 254
        && name.split('.').all(|l| {
            !l.is_empty()
                && l.len() < 64
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
        })
}

// ---------------------------------------------------------------- names and addresses

/// This machine's host name (`gethostname`), lower case.
fn host_name() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length; gethostname NUL-terminates
        // within it (the last byte stays 0 when it is truncated).
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0 {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(0);
            let h = String::from_utf8_lossy(&buf[..end])
                .trim()
                .to_ascii_lowercase();
            if !h.is_empty() {
                return h;
            }
        }
    }
    crate::util::hostname().to_ascii_lowercase()
}

/// This machine's addresses (all interfaces).
fn interface_ips() -> Vec<IpAddr> {
    let mut out = vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    #[cfg(unix)]
    // SAFETY: getifaddrs' list is only read while it lives and freed once; each
    // address is read as the struct its family says it is.
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) == 0 {
            let mut p = ifap;
            while !p.is_null() {
                let a = (*p).ifa_addr;
                if !a.is_null() {
                    match (*a).sa_family as i32 {
                        libc::AF_INET => {
                            let sin = a as *const libc::sockaddr_in;
                            out.push(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                                (*sin).sin_addr.s_addr,
                            ))));
                        }
                        libc::AF_INET6 => {
                            let sin6 = a as *const libc::sockaddr_in6;
                            out.push(IpAddr::V6(Ipv6Addr::from((*sin6).sin6_addr.s6_addr)));
                        }
                        _ => {}
                    }
                }
                p = (*p).ifa_next;
            }
            libc::freeifaddrs(ifap);
        }
    }
    if let Some(ip) = crate::util::primary_ip() {
        out.push(ip);
    }
    out.sort();
    out.dedup();
    out
}

/// Tailscale's MagicDNS name of this machine, when Tailscale runs.
fn tailscale_name() -> Option<String> {
    let out = std::process::Command::new("tailscale")
        .args(["status", "--self", "--json", "--peers=false"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let n = v["Self"]["DNSName"]
        .as_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    valid_dns(&n).then_some(n)
}

/// Names and addresses for the server certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub dns: Vec<String>,
    pub ips: Vec<IpAddr>,
}

fn names(p: &T3Proxy, meta: &CaMeta) -> Names {
    let host = host_name();
    let short = host.split('.').next().unwrap_or(&host).to_string();
    let mut dns = vec![
        "localhost".to_string(),
        host.clone(),
        short.clone(),
        format!("{short}.local"),
    ];
    dns.extend(tailscale_name());
    dns.extend(
        p.names
            .iter()
            .map(|n| n.trim().trim_end_matches('.').to_ascii_lowercase()),
    );
    dns.retain(|n| valid_dns(n) && permitted(n, &meta.dns));
    dns.sort();
    dns.dedup();
    let ips = interface_ips().into_iter().filter(is_local_ip).collect();
    Names { dns, ips }
}

// ---------------------------------------------------------------- certificate authority

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaMeta {
    /// Format: below [`CA_VERSION`] the CA is replaced.
    #[serde(default)]
    v: u32,
    /// Common name (the issuer name of every server certificate).
    cn: String,
    /// Permitted DNS subtrees.
    dns: Vec<String>,
}

struct Ca {
    cert: Vec<u8>,
    key: KeyPair,
    meta: CaMeta,
}

fn ca_paths() -> (PathBuf, PathBuf, PathBuf) {
    let base = Config::path();
    (
        base.with_file_name("t3-ca-cert.der"),
        base.with_file_name("t3-ca-key.der"),
        base.with_file_name("t3-ca.json"),
    )
}

/// Days since 1970 → (year, month, day).
pub(crate) fn civil(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        (yoe + era * 400 + i64::from(m <= 2)) as i32,
        m as u8,
        d as u8,
    )
}

/// Valid from `from` to `to` days around today.
fn validity(p: &mut CertificateParams, from: i64, to: i64) {
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64 / 86_400)
        .unwrap_or(20_000);
    let (y, m, d) = civil(today + from);
    p.not_before = rcgen::date_time_ymd(y, m, d);
    let (y, m, d) = civil(today + to);
    p.not_after = rcgen::date_time_ymd(y, m, d);
}

fn random_serial() -> SerialNumber {
    let mut b = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b[0] &= 0x7f;
    SerialNumber::from_slice(&b)
}

/// Version 1 constrained IP addresses too, which BoringSSL (the Node in T3 Code's
/// Electron) rejects with "unsupported name constraint type".
pub(crate) const CA_VERSION: u32 = 2;

/// The name constraints: DNS names only. BoringSSL does not support IP address
/// constraints; IP addresses in server certificates are limited to private ones
/// by [`names`] instead.
fn constraints(dns: &[String]) -> NameConstraints {
    NameConstraints {
        permitted_subtrees: dns
            .iter()
            .map(|d| GeneralSubtree::DnsName(d.clone()))
            .collect(),
        excluded_subtrees: vec![],
    }
}

/// The CA's parameters; the issuer of server certificates is rebuilt from them.
fn ca_params(meta: &CaMeta) -> CertificateParams {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, meta.cn.clone());
    dn.push(DnType::OrganizationName, "devcmd");
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    p
}

fn create_ca() -> Result<Ca> {
    let cfg = Config::load()?;
    let host = host_name();
    let short = host.split('.').next().unwrap_or(&host).to_string();
    let mut dns: Vec<String> = LOCAL_DOMAINS.iter().map(|s| s.to_string()).collect();
    dns.extend([host, short].into_iter().filter(|n| valid_dns(n)));
    dns.extend(
        cfg.t3
            .proxy
            .iter()
            .flat_map(|p| p.names.iter())
            .map(|n| n.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|n| valid_dns(n)),
    );
    dns.sort();
    dns.dedup();
    let meta = CaMeta {
        v: CA_VERSION,
        cn: format!("devcmd T3 Code proxy – {}", cfg.device_name()),
        dns,
    };
    let mut p = ca_params(&meta);
    p.serial_number = Some(random_serial());
    validity(&mut p, -2, 3650);
    p.name_constraints = Some(constraints(&meta.dns));
    let key = KeyPair::generate().context("creating the T3 proxy key")?;
    let cert = p
        .self_signed(&key)
        .context("creating the T3 proxy CA")?
        .der()
        .to_vec();
    let (cert_path, key_path, meta_path) = ca_paths();
    if let Some(d) = cert_path.parent() {
        fs::create_dir_all(d)?;
    }
    crate::tls::write_private(&key_path, &key.serialize_der())?;
    fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;
    fs::write(&cert_path, &cert)?;
    Ok(Ca { cert, key, meta })
}

/// This device's T3 proxy CA, created on first use.
fn ca() -> Result<Ca> {
    let (cert_path, key_path, meta_path) = ca_paths();
    match (
        fs::read(&cert_path),
        fs::read(&key_path),
        fs::read_to_string(&meta_path),
    ) {
        (Ok(cert), Ok(key), Ok(meta)) => {
            let key = KeyPair::try_from(key.as_slice()).context("reading the T3 proxy key")?;
            let meta: CaMeta = serde_json::from_str(&meta).context("reading t3-ca.json")?;
            if meta.v < CA_VERSION {
                return create_ca();
            }
            Ok(Ca { cert, key, meta })
        }
        _ => create_ca(),
    }
}

fn pem(der: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let body: Vec<&str> = b64
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap_or_default())
        .collect();
    format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        body.join("\n")
    )
}

/// The CA certificate (PEM) – what other devices trust (`GET /api/t3/ca`).
pub fn ca_pem() -> Result<String> {
    Ok(pem(&ca()?.cert))
}

/// A server certificate for `names`, signed by the CA (key and chain for rustls).
fn leaf(ca: &Ca, names: &Names) -> Result<Arc<CertifiedKey>> {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(
        DnType::CommonName,
        names
            .dns
            .first()
            .cloned()
            .unwrap_or_else(|| "localhost".into()),
    );
    p.distinguished_name = dn;
    p.subject_alt_names = names
        .dns
        .iter()
        .filter_map(|d| d.clone().try_into().ok().map(SanType::DnsName))
        .chain(names.ips.iter().map(|ip| SanType::IpAddress(*ip)))
        .collect();
    p.is_ca = IsCa::ExplicitNoCa;
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.use_authority_key_identifier_extension = true;
    p.serial_number = Some(random_serial());
    // Apple accepts at most 825 days for server certificates.
    validity(&mut p, -1, 365);
    let key = KeyPair::generate()?;
    let issuer = Issuer::new(ca_params(&ca.meta), &ca.key);
    let cert = p.signed_by(&key, &issuer)?.der().to_vec();
    let signer = rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(
        PrivatePkcs8KeyDer::from(key.serialize_der()),
    ))
    .map_err(|e| anyhow!("T3 proxy key: {e}"))?;
    Ok(Arc::new(CertifiedKey::new(
        vec![
            CertificateDer::from(cert),
            CertificateDer::from(ca.cert.clone()),
        ],
        signer,
    )))
}

// ---------------------------------------------------------------- proxy

#[derive(Debug)]
struct Current(Mutex<Arc<CertifiedKey>>);

impl rustls::server::ResolvesServerCert for Current {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
}

/// A running proxy; stops when dropped.
pub struct Proxy {
    pub port: u16,
    settings: T3Proxy,
    names: Names,
    /// The CA that signed the current certificate.
    ca_cert: Vec<u8>,
    cert: Arc<Current>,
    rt: Option<tokio::runtime::Runtime>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// Where the proxy forwards to: the configured port, else T3 Code's (when it
/// runs on another one), else 3773.
fn upstream(p: &T3Proxy) -> u16 {
    p.upstream
        .or_else(crate::t3::server_port)
        .unwrap_or(DEFAULT_UPSTREAM)
}

impl Proxy {
    pub fn start(settings: &T3Proxy, log: fn(String)) -> Result<Proxy> {
        let ca = ca()?;
        let names = names(settings, &ca.meta);
        let cert = Arc::new(Current(Mutex::new(leaf(&ca, &names)?)));
        let mut cfg = ServerConfig::builder_with_provider(crate::tls::provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(cert.clone());
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let listener = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, settings.port))
            .with_context(|| format!("port {} is already in use", settings.port))?;
        listener.set_nonblocking(true)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("devcmd-t3proxy")
            .enable_io()
            .enable_time()
            .build()?;
        let settings_c = settings.clone();
        rt.spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                return;
            };
            loop {
                let (sock, peer) = match listener.accept().await {
                    Ok(c) => c,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let up = upstream(&settings_c);
                tokio::spawn(async move {
                    if let Err(e) = conn(sock, peer, up, acceptor).await
                        && !matches!(
                            e.kind(),
                            std::io::ErrorKind::UnexpectedEof
                                | std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::BrokenPipe
                                | std::io::ErrorKind::TimedOut
                        )
                    {
                        log(format!("t3 proxy: {}: {e}", peer.ip()));
                    }
                });
            }
        });
        Ok(Proxy {
            port: settings.port,
            settings: settings.clone(),
            names,
            ca_cert: ca.cert,
            cert,
            rt: Some(rt),
        })
    }

    /// Renews the certificate when this machine's names or addresses, or the CA, changed.
    fn refresh(&mut self, log: fn(String)) {
        let Ok(ca) = ca() else { return };
        let names = names(&self.settings, &ca.meta);
        if names == self.names && ca.cert == self.ca_cert {
            return;
        }
        match leaf(&ca, &names) {
            Ok(k) => {
                *self.cert.0.lock().unwrap_or_else(|e| e.into_inner()) = k;
                log(format!(
                    "t3 proxy: certificate renewed for {}",
                    describe(&names)
                ));
                self.names = names;
                self.ca_cert = ca.cert;
            }
            Err(e) => log(format!("t3 proxy: renewing the certificate: {e:#}")),
        }
    }
}

fn describe(n: &Names) -> String {
    n.dns
        .iter()
        .cloned()
        .chain(n.ips.iter().map(|ip| ip.to_string()))
        .collect::<Vec<_>>()
        .join(", ")
}

const MAX_HEAD: usize = 64 * 1024;

fn find_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// What follows a request head.
#[derive(Debug, PartialEq)]
enum Body {
    None,
    Length(u64),
    /// Chunked body or a protocol switch (WebSocket): the rest is passed as is.
    Raw,
}

/// The head for T3 Code: client-sent forwarding headers dropped, ours added.
fn rewrite_head(head: &str, client: IpAddr) -> (String, Body) {
    let mut lines = head.split("\r\n");
    let mut out = String::with_capacity(head.len() + 64);
    out.push_str(lines.next().unwrap_or_default());
    out.push_str("\r\n");
    let mut body = Body::None;
    for line in lines.filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let lname = name.trim().to_ascii_lowercase();
        match lname.as_str() {
            "x-forwarded-for" | "x-forwarded-proto" | "x-forwarded-host" | "x-forwarded-port"
            | "x-real-ip" | "forwarded" => continue,
            "content-length" => {
                if body == Body::None {
                    body = value.trim().parse().map(Body::Length).unwrap_or(Body::Raw);
                }
            }
            "transfer-encoding" if !value.trim().eq_ignore_ascii_case("identity") => {
                body = Body::Raw
            }
            "upgrade" => body = Body::Raw,
            _ => {}
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(&format!(
        "X-Forwarded-For: {client}\r\nX-Forwarded-Proto: https\r\n\r\n"
    ));
    (out, body)
}

const BAD_GATEWAY: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: 39\r\n\r\nT3 Code is not running on this device.\n";

async fn conn(
    sock: tokio::net::TcpStream,
    peer: SocketAddr,
    upstream: u16,
    acceptor: tokio_rustls::TlsAcceptor,
) -> std::io::Result<()> {
    sock.set_nodelay(true).ok();
    let mut tls = tokio::time::timeout(Duration::from_secs(15), acceptor.accept(sock))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    let up = match tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, upstream)).await {
        Ok(s) => s,
        Err(_) => {
            tls.write_all(BAD_GATEWAY).await?;
            return tls.shutdown().await;
        }
    };
    up.set_nodelay(true).ok();
    let (ur, uw) = up.into_split();
    let (cr, cw) = tokio::io::split(tls);
    let responses = tokio::spawn(async move {
        let (mut ur, mut cw) = (ur, cw);
        let r = tokio::io::copy(&mut ur, &mut cw).await;
        let _ = cw.shutdown().await;
        r.map(|_| ())
    });
    let requests = tokio::spawn(requests(cr, uw, peer.ip()));
    // Ends when T3 Code closes; a client that is done sending closes T3 Code's
    // side first (the answers still come).
    let r = responses.await.unwrap_or(Ok(()));
    requests.abort();
    r
}

/// Client → T3 Code: rewrites every request head (keep-alive included).
async fn requests<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut cr: R,
    mut uw: W,
    client: IpAddr,
) -> std::io::Result<()> {
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    loop {
        let end = loop {
            if let Some(e) = find_end(&buf) {
                break e;
            }
            if buf.len() > MAX_HEAD {
                uw.shutdown().await.ok();
                return Err(std::io::Error::other("request head too large"));
            }
            if cr.read_buf(&mut buf).await? == 0 {
                return uw.shutdown().await;
            }
        };
        let Ok(head) = std::str::from_utf8(&buf[..end]) else {
            // Not HTTP as we know it: pass everything through untouched.
            uw.write_all(&buf).await?;
            tokio::io::copy(&mut cr, &mut uw).await?;
            return uw.shutdown().await;
        };
        let (head, body) = rewrite_head(head, client);
        uw.write_all(head.as_bytes()).await?;
        buf.drain(..end);
        match body {
            Body::None => {}
            Body::Length(n) => {
                let have = (buf.len() as u64).min(n) as usize;
                uw.write_all(&buf[..have]).await?;
                buf.drain(..have);
                let rest = n - have as u64;
                if rest > 0 {
                    let copied = tokio::io::copy(&mut (&mut cr).take(rest), &mut uw).await?;
                    if copied < rest {
                        return uw.shutdown().await;
                    }
                }
            }
            Body::Raw => {
                uw.write_all(&buf).await?;
                tokio::io::copy(&mut cr, &mut uw).await?;
                return uw.shutdown().await;
            }
        }
    }
}

/// The service: runs the proxy while `[t3.proxy]` is configured.
pub fn run_loop(log: fn(String)) {
    std::thread::spawn(move || {
        let mut running: Option<Proxy> = None;
        let mut failed: Option<String> = None;
        let mut checked = Instant::now();
        loop {
            let want = Config::load().ok().and_then(|c| c.t3.proxy);
            match (&mut running, want) {
                (Some(p), Some(w)) if p.settings == w => {
                    if checked.elapsed() > Duration::from_secs(60) {
                        p.refresh(log);
                        checked = Instant::now();
                    }
                }
                (_, None) => {
                    if running.take().is_some() {
                        log("t3 proxy: stopped".into());
                    }
                    failed = None;
                }
                (_, Some(w)) => {
                    running = None;
                    match Proxy::start(&w, log) {
                        Ok(p) => {
                            log(format!(
                                "t3 proxy: https://0.0.0.0:{} → http://127.0.0.1:{} ({})",
                                p.port,
                                upstream(&w),
                                describe(&p.names)
                            ));
                            running = Some(p);
                            failed = None;
                            checked = Instant::now();
                        }
                        Err(e) => {
                            let msg = format!("{e:#}");
                            if failed.as_deref() != Some(msg.as_str()) {
                                log(format!("t3 proxy: {msg} – retrying"));
                            }
                            failed = Some(msg);
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

// ---------------------------------------------------------------- CLI

fn listening(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// The addresses other devices reach the proxy at: its names, the LAN address
/// and Tailscale's (the certificate has every address).
pub fn urls(p: &T3Proxy) -> Result<Vec<String>> {
    let ca = ca()?;
    let n = names(p, &ca.meta);
    let primary = crate::util::primary_ip();
    let tailnet = (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10);
    let hosts = n
        .dns
        .iter()
        .filter(|d| *d != "localhost")
        .map(|d| d.to_string())
        .chain(
            n.ips
                .iter()
                .filter(|ip| Some(**ip) == primary || in_range(ip, &tailnet))
                .map(|ip| match ip {
                    IpAddr::V6(v6) => format!("[{v6}]"),
                    v4 => v4.to_string(),
                }),
        );
    Ok(hosts.map(|h| format!("https://{h}:{}", p.port)).collect())
}

fn print_urls(p: &T3Proxy) -> Result<()> {
    for u in urls(p)? {
        println!("    {u}");
    }
    Ok(())
}

/// Turns the proxy on with the default settings, unless it is on. `true`: turned on.
pub fn enable() -> Result<bool> {
    let mut cfg = Config::load_raw()?;
    if cfg.t3.proxy.is_some() {
        return Ok(false);
    }
    cfg.t3.proxy = Some(T3Proxy::default());
    cfg.save()?;
    Ok(true)
}

/// Waits up to `secs` for the proxy port to answer.
pub fn wait_listening(port: u16, secs: u64) -> bool {
    (0..secs * 4).any(|_| {
        std::thread::sleep(Duration::from_millis(250));
        listening(port)
    })
}

pub fn status() -> Result<()> {
    let cfg = Config::load()?;
    let Some(p) = cfg.t3.proxy.clone() else {
        println!("T3 Code proxy is off – devcmd t3 proxy on");
        return Ok(());
    };
    let up = upstream(&p);
    let state = if listening(p.port) {
        "\x1b[32m●\x1b[0m running"
    } else {
        "\x1b[33m○\x1b[0m not running (background service: devcmd service status)"
    };
    println!("T3 Code proxy: {state}");
    println!(
        "  https://0.0.0.0:{} → http://127.0.0.1:{up}{}",
        p.port,
        if listening(up) {
            ""
        } else {
            "  \x1b[2m(T3 Code does not answer there)\x1b[0m"
        }
    );
    println!("  Reachable as:");
    print_urls(&p)?;
    println!(
        "  \x1b[2mOn another device: devcmd t3 proxy trust {} – then add one of these addresses in T3 Code there.\x1b[0m",
        crate::util::slug(&cfg.device_name())
    );
    Ok(())
}

pub struct OnOpts {
    pub port: Option<u16>,
    pub upstream: Option<u16>,
    pub names: Vec<String>,
}

pub fn on(o: OnOpts) -> Result<()> {
    let mut cfg = Config::load_raw()?;
    let mut p = cfg.t3.proxy.clone().unwrap_or_default();
    if let Some(port) = o.port {
        p.port = port;
    }
    if o.upstream.is_some() {
        p.upstream = o.upstream;
    }
    for n in o.names {
        let n = n.trim().trim_end_matches('.').to_ascii_lowercase();
        if !valid_dns(&n) {
            bail!("'{n}' is not a valid host name");
        }
        if !p.names.contains(&n) {
            p.names.push(n);
        }
    }
    cfg.t3.proxy = Some(p.clone());
    cfg.save()?;
    let ca = ca()?;
    for n in &p.names {
        if !permitted(n, &ca.meta.dns) {
            println!(
                "\x1b[33m!\x1b[0m {n} is not covered by this device's T3 proxy CA (allowed: {}) – it is left out of the certificate",
                ca.meta.dns.join(", ")
            );
        }
    }
    if crate::sync::service::running() {
        if !wait_listening(p.port, 10) {
            bail!(
                "the background service did not open port {} – see its log (devcmd service status)",
                p.port
            );
        }
        println!(
            "\x1b[32m✓\x1b[0m T3 Code over HTTPS: https://0.0.0.0:{} → http://127.0.0.1:{}",
            p.port,
            upstream(&p)
        );
        print_urls(&p)?;
        println!(
            "  \x1b[2mOther devices trust it with: devcmd t3 proxy trust {}\x1b[0m",
            crate::util::slug(&cfg.device_name())
        );
        return Ok(());
    }
    let _proxy = Proxy::start(&p, |m| eprintln!("{m}"))?;
    println!(
        "\x1b[32m✓\x1b[0m T3 Code over HTTPS: https://0.0.0.0:{} → http://127.0.0.1:{}",
        p.port,
        upstream(&p)
    );
    print_urls(&p)?;
    println!(
        "  \x1b[2mNo background service: the proxy runs while this does (Ctrl-C ends it) – devcmd service install keeps it.\x1b[0m"
    );
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

pub fn off() -> Result<()> {
    let mut cfg = Config::load_raw()?;
    if cfg.t3.proxy.take().is_none() {
        println!("T3 Code proxy is already off.");
        return Ok(());
    }
    cfg.save()?;
    println!(
        "\x1b[32m✓\x1b[0m T3 Code proxy off – the background service closes the port within seconds."
    );
    Ok(())
}

/// Prints this device's CA certificate (PEM).
pub fn print_ca() -> Result<()> {
    print!("{}", ca_pem()?);
    Ok(())
}

fn run(cmd: &str, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .output()
        .with_context(|| format!("{cmd} is missing"))?;
    if !out.status.success() {
        bail!(
            "{cmd} {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn has(cmd: &str) -> bool {
    std::process::Command::new(cmd)
        .arg("--help")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

/// A paired device, with its address looked up when none is known.
pub(crate) fn paired(device: &str) -> Result<(Config, Peer)> {
    let mut cfg = Config::load()?;
    let peer = cfg
        .peer(device)
        .cloned()
        .ok_or_else(|| anyhow!("'{device}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    Ok((cfg, peer))
}

/// `peer`'s CA certificate (PEM), over the paired connection – certificate-pinned,
/// so it can't be swapped on the way.
pub(crate) fn fetch_ca(cfg: &Config, peer: &Peer, timeout: Duration) -> Result<String> {
    let (status, body) = crate::server::http(
        "GET",
        &peers::endpoint(cfg, Some(peer)),
        "/api/t3/ca",
        None,
        timeout,
    )
    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    match status {
        200 if body.starts_with("-----BEGIN CERTIFICATE-----")
            && body.trim_end().ends_with("-----END CERTIFICATE-----") =>
        {
            Ok(body)
        }
        404 => bail!(
            "{} runs an older devcmd without the T3 proxy – update it (devcmd update --all)",
            peer.name
        ),
        _ => bail!("{}: {}", peer.name, body.trim()),
    }
}

/// Where the CA of the device with `slug` is kept once trusted here.
fn peer_pem(slug: &str) -> PathBuf {
    Config::path().with_file_name(format!("t3-ca-{slug}.pem"))
}

/// The CA certificate of `peer` trusted here, if any.
pub(crate) fn trusted_pem(peer: &Peer) -> Option<String> {
    fs::read_to_string(peer_pem(&peer.slug)).ok()
}

/// One thing trusting did (or could not do).
pub(crate) struct Note {
    pub ok: bool,
    pub text: String,
}

impl Note {
    fn ok(text: String) -> Note {
        Note { ok: true, text }
    }
    fn warn(text: String) -> Note {
        Note { ok: false, text }
    }
    pub fn line(&self) -> String {
        format!(
            "{} {}",
            if self.ok {
                "\x1b[32m✓\x1b[0m"
            } else {
                "\x1b[33m!\x1b[0m"
            },
            self.text
        )
    }
}

/// Trusts `pem`, the proxy CA of `peer`, for T3 Code here: its server (Node,
/// `NODE_EXTRA_CA_CERTS`) and its window (Chromium: the login keychain on macOS
/// – only with `keychain`, as macOS asks for the password –, NSS on Linux).
pub(crate) fn install(peer: &Peer, pem: &str, keychain: bool) -> Result<Vec<Note>> {
    let file = peer_pem(&peer.slug);
    fs::write(&file, pem)?;
    let name = format!("devcmd T3 Code proxy – {}", peer.name);
    let path = file.to_string_lossy().to_string();
    let mut notes = Vec::new();
    // T3 Code's server (Node) links machines and reads only NODE_EXTRA_CA_CERTS.
    notes.push(match node_trust() {
        Ok(msg) => Note::ok(msg),
        Err(e) => Note::warn(format!("T3 Code's server: {e:#}")),
    });
    // T3 Code's window (Chromium) reads the system's trust store.
    if cfg!(target_os = "macos") {
        if !keychain {
            notes.push(Note::warn(format!("T3 Code's window: run devcmd t3 proxy trust {} on this Mac (macOS asks for your password)", peer.slug)));
            return Ok(notes);
        }
        let keychain = dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Keychains/login.keychain-db");
        println!("macOS asks for your password to trust the certificate …");
        // An older CA of that device (same name) goes first.
        for _ in 0..5 {
            if run(
                "security",
                &[
                    "delete-certificate",
                    "-t",
                    "-c",
                    &name,
                    &keychain.to_string_lossy(),
                ],
            )
            .is_err()
            {
                break;
            }
        }
        run(
            "security",
            &[
                "add-trusted-cert",
                "-r",
                "trustRoot",
                "-p",
                "ssl",
                "-k",
                &keychain.to_string_lossy(),
                &path,
            ],
        )?;
        notes.push(Note::ok(format!(
            "T3 Code's window: trusted in your login keychain ({name})"
        )));
    } else if cfg!(target_os = "linux") {
        if has("certutil") {
            let db = dirs::home_dir().unwrap_or_default().join(".pki/nssdb");
            let db_arg = format!("sql:{}", db.display());
            if !db.join("cert9.db").exists() {
                fs::create_dir_all(&db)?;
                run("certutil", &["-d", &db_arg, "-N", "--empty-password"])?;
            }
            let _ = run("certutil", &["-d", &db_arg, "-D", "-n", &name]);
            run(
                "certutil",
                &["-d", &db_arg, "-A", "-t", "C,,", "-n", &name, "-i", &path],
            )?;
            notes.push(Note::ok(format!(
                "T3 Code's window: trusted in ~/.pki/nssdb ({name})"
            )));
        } else {
            notes.push(Note::warn(
                "T3 Code's window: certutil is missing – install it (Debian/Ubuntu: sudo apt install libnss3-tools; Fedora: sudo dnf install nss-tools) and run this again.".into(),
            ));
        }
    } else {
        notes.push(Note::warn(format!(
            "Add {path} to the trusted root certificates of this system."
        )));
    }
    Ok(notes)
}

/// Fetches `device`'s CA certificate over the paired connection and trusts it here.
pub fn trust(device: &str, print_only: bool) -> Result<()> {
    let (cfg, peer) = paired(device)?;
    let pem = fetch_ca(&cfg, &peer, Duration::from_secs(30))?;
    if print_only {
        fs::write(peer_pem(&peer.slug), &pem)?;
        println!("{}", peer_pem(&peer.slug).display());
        return Ok(());
    }
    for n in install(&peer, &pem, true)? {
        println!("{}", n.line());
    }
    if cfg!(target_os = "linux") {
        println!(
            "  \x1b[2mFor curl and other tools as well: sudo cp {} /usr/local/share/ca-certificates/devcmd-t3-{}.crt && sudo update-ca-certificates\x1b[0m",
            peer_pem(&peer.slug).display(),
            peer.slug
        );
    }
    crate::t3::offer_restart(false);
    println!(
        "  Link T3 Code here with {}: devcmd t3 link {} – or add it in T3 Code with https://<its address>:13773 (there: devcmd t3 proxy).",
        peer.name, peer.slug
    );
    if cfg!(target_os = "macos") {
        println!(
            "  \x1b[2mT3 Code's window reads the keychain at start: quit and reopen it to connect to {}.\x1b[0m",
            peer.name
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- trust refresh

/// How often the service checks the CAs of trusted devices.
const TRUST_EVERY: Duration = Duration::from_secs(30 * 60);

/// Re-trusts the CA of every device trusted here (`t3-ca-<slug>.pem`) that
/// changed – e.g. a new CA after an update there. `true`: one changed.
fn refresh_trust(log: fn(String)) -> bool {
    let Ok(cfg) = Config::load() else {
        return false;
    };
    let mut changed = false;
    for peer in &cfg.peers {
        let Some(old) = trusted_pem(peer) else {
            continue;
        };
        // Not reachable now: next time.
        let Ok(pem) = fetch_ca(&cfg, peer, Duration::from_secs(15)) else {
            continue;
        };
        if pem.trim() == old.trim() {
            continue;
        }
        changed = true;
        log(format!(
            "t3 proxy: the certificate authority of {} changed – trusting the new one",
            peer.name
        ));
        match install(peer, &pem, false) {
            Ok(notes) => {
                for n in &notes {
                    log(format!("t3 proxy: {}", n.text));
                }
                if cfg!(target_os = "macos") {
                    crate::notify::send(
                        &format!("T3 Code: new certificate from {}", peer.name),
                        &format!(
                            "T3 Code's server trusts it. For its window, run: devcmd t3 proxy trust {} (macOS asks for your password)",
                            peer.slug
                        ),
                    );
                }
            }
            Err(e) => log(format!(
                "t3 proxy: trusting the new certificate of {}: {e:#}",
                peer.name
            )),
        }
    }
    changed
}

/// After a trusted certificate changed: restarts T3 Code when allowed
/// (`[t3] auto_restart`) and idle, else says it is needed. `true`: still to do.
fn restart_for_trust(log: fn(String), first: bool) -> bool {
    if crate::t3::restart_needed() != Some(true) {
        return false;
    }
    let auto = Config::load().map(|c| c.t3.auto_restart).unwrap_or(false);
    if !auto {
        if first {
            crate::notify::send(
                "T3 Code needs a restart",
                "A trusted device's certificate changed – T3 Code reads it at start. Run: devcmd t3 restart --when-idle",
            );
        }
        return false;
    }
    match crate::t3::restart_now(&|m| log(m)) {
        crate::t3::Restarted::Yes => {
            log("t3 proxy: T3 Code restarted for the new certificates".into());
            false
        }
        crate::t3::Restarted::Busy => true,
        crate::t3::Restarted::NotRunning => false,
        crate::t3::Restarted::No(why) => {
            log(format!("t3 proxy: T3 Code not restarted: {why}"));
            crate::notify::send(
                "T3 Code needs a restart",
                "A trusted device's certificate changed – T3 Code reads it at start.",
            );
            false
        }
    }
}

/// The service: keeps the trust in paired devices' proxies current.
pub fn trust_loop(log: fn(String)) {
    std::thread::spawn(move || {
        let mut next = Instant::now() + Duration::from_secs(120);
        let mut pending = false;
        loop {
            std::thread::sleep(Duration::from_secs(60));
            if Instant::now() >= next {
                next = Instant::now() + TRUST_EVERY;
                if refresh_trust(log) {
                    pending = restart_for_trust(log, true);
                    continue;
                }
            }
            if pending {
                pending = restart_for_trust(log, false);
            }
        }
    });
}

/// All trusted proxy CAs in one file, for NODE_EXTRA_CA_CERTS.
pub fn bundle_path() -> PathBuf {
    Config::path().with_file_name("t3-trusted.pem")
}

/// Writes [`bundle_path`] from the trusted CAs (only when it changes: its time
/// tells whether T3 Code must restart).
fn node_bundle() -> Result<PathBuf> {
    let dir = Config::path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("t3-ca-") && n.ends_with(".pem"))
        })
        .collect();
    files.sort();
    let mut out = String::new();
    for f in files {
        out.push_str(&fs::read_to_string(f)?);
    }
    let bundle = bundle_path();
    if fs::read_to_string(&bundle).ok().as_deref() != Some(out.as_str()) {
        fs::write(&bundle, out)?;
    }
    Ok(bundle)
}

const BLOCK_START: &str = "# >>> devcmd t3 proxy >>>";
const BLOCK_END: &str = "# <<< devcmd t3 proxy <<<";

/// Puts our block into `file` (replacing an older one).
fn set_block(file: &std::path::Path, body: &str) -> Result<bool> {
    let old = fs::read_to_string(file).unwrap_or_default();
    let mut kept = String::new();
    let mut inside = false;
    for line in old.lines() {
        if line.trim() == BLOCK_START {
            inside = true;
        } else if line.trim() == BLOCK_END {
            inside = false;
        } else if !inside {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    let new = format!(
        "{}{}{BLOCK_START}\n{body}\n{BLOCK_END}\n",
        kept,
        if kept.is_empty() || kept.ends_with("\n\n") {
            ""
        } else {
            "\n"
        }
    );
    if new == old {
        return Ok(false);
    }
    if let Some(d) = file.parent() {
        fs::create_dir_all(d)?;
    }
    fs::write(file, new)?;
    Ok(true)
}

/// The user's shell: `$SHELL`, else the login shell of the account (the
/// background service may run without `$SHELL`).
fn login_shell() -> String {
    if let Ok(s) = std::env::var("SHELL")
        && !s.is_empty()
    {
        return s;
    }
    #[cfg(unix)]
    // SAFETY: getpwuid returns a pointer into static storage or null; pw_shell is a C string.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            return std::ffi::CStr::from_ptr((*pw).pw_shell)
                .to_string_lossy()
                .into_owned();
        }
    }
    String::new()
}

/// Makes T3 Code's server trust the proxies: T3 Code takes NODE_EXTRA_CA_CERTS
/// from your login shell (`$SHELL -ilc`), so it goes into the shell's startup file.
fn node_trust() -> Result<String> {
    let bundle = node_bundle()?;
    let b = bundle.to_string_lossy();
    if let Ok(cur) = std::env::var("NODE_EXTRA_CA_CERTS")
        && !cur.is_empty()
        && cur != b
    {
        bail!(
            "NODE_EXTRA_CA_CERTS is already set to {cur} – add the certificates from {b} to that file"
        );
    }
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home folder"))?;
    let shell = login_shell();
    let shell = shell.rsplit('/').next().unwrap_or_default();
    let posix = format!("[ -z \"$NODE_EXTRA_CA_CERTS\" ] && export NODE_EXTRA_CA_CERTS=\"{b}\"");
    let files: Vec<(PathBuf, String)> = match shell {
        "fish" => vec![(
            home.join(".config/fish/conf.d/devcmd-t3.fish"),
            format!("set -q NODE_EXTRA_CA_CERTS; or set -gx NODE_EXTRA_CA_CERTS \"{b}\""),
        )],
        "bash" => {
            let login = [".bash_profile", ".bash_login"]
                .iter()
                .map(|f| home.join(f))
                .find(|p| p.exists())
                .unwrap_or_else(|| home.join(".profile"));
            vec![(login, posix.clone()), (home.join(".bashrc"), posix)]
        }
        // zsh reads .zshenv for every shell, also `zsh -ilc`.
        _ => vec![(home.join(".zshenv"), posix)],
    };
    let mut changed = Vec::new();
    for (f, body) in &files {
        if set_block(f, body)? {
            changed.push(f.display().to_string());
        }
    }
    Ok(if changed.is_empty() {
        format!("T3 Code's server: trusts {b} (NODE_EXTRA_CA_CERTS)")
    } else {
        format!(
            "T3 Code's server: NODE_EXTRA_CA_CERTS={b} set in {}",
            changed.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_454), (2026, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
    }

    #[test]
    fn ranges_and_names() {
        assert!(is_local_ip(&"192.168.1.20".parse().unwrap()));
        assert!(is_local_ip(&"100.101.1.2".parse().unwrap()));
        assert!(is_local_ip(&"fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!is_local_ip(&"8.8.8.8".parse().unwrap()));
        assert!(!is_local_ip(&"172.32.0.1".parse().unwrap()));
        let sub: Vec<String> = ["local", "ts.net", "box"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(permitted("Mac.local", &sub));
        assert!(permitted("box", &sub));
        assert!(!permitted("evil-local", &sub));
        assert!(!permitted("example.com", &sub));
    }

    #[test]
    fn heads() {
        let ip: IpAddr = "192.168.1.5".parse().unwrap();
        let (h, b) = rewrite_head(
            "GET / HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 1.2.3.4\r\nforwarded: for=1\r\n\r\n",
            ip,
        );
        assert_eq!(
            h,
            "GET / HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: 192.168.1.5\r\nX-Forwarded-Proto: https\r\n\r\n"
        );
        assert_eq!(b, Body::None);
        assert_eq!(
            rewrite_head("POST /a HTTP/1.1\r\nContent-Length: 12\r\n\r\n", ip).1,
            Body::Length(12)
        );
        assert_eq!(
            rewrite_head(
                "GET /ws HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                ip
            )
            .1,
            Body::Raw
        );
        assert_eq!(
            rewrite_head("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", ip).1,
            Body::Raw
        );
    }

    #[test]
    fn shell_block() {
        let dir = std::env::temp_dir().join(format!("devcmd-t3-block-{}", std::process::id()));
        let f = dir.join("rc");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&f, "export A=1\n").unwrap();
        assert!(set_block(&f, "X=1").unwrap());
        assert!(!set_block(&f, "X=1").unwrap());
        assert!(set_block(&f, "X=2").unwrap());
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            format!("export A=1\n\n{BLOCK_START}\nX=2\n{BLOCK_END}\n")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn certificates() {
        let meta = CaMeta {
            v: CA_VERSION,
            cn: "test".into(),
            dns: vec!["localhost".into(), "local".into()],
        };
        let mut p = ca_params(&meta);
        validity(&mut p, -2, 3650);
        let key = KeyPair::generate().unwrap();
        let cert = p.self_signed(&key).unwrap().der().to_vec();
        let ca = Ca { cert, key, meta };
        let k = leaf(
            &ca,
            &Names {
                dns: vec!["localhost".into(), "mac.local".into()],
                ips: vec!["192.168.1.2".parse().unwrap()],
            },
        )
        .unwrap();
        assert_eq!(k.cert.len(), 2);
        // BoringSSL (T3 Code's Node) rejects IP address constraints.
        assert!(
            constraints(&["local".into()])
                .permitted_subtrees
                .iter()
                .all(|t| matches!(t, GeneralSubtree::DnsName(_)))
        );
        assert_eq!(
            serde_json::from_str::<CaMeta>(r#"{"cn":"x","dns":[]}"#)
                .unwrap()
                .v,
            0
        );
    }
}
