//! Encryption between devices.
//!
//! Every installation has its own self-signed certificate (created on first
//! use, stored next to the config). Pairing exchanges the certificate
//! fingerprints, protected by the pairing code (see `pair.rs`), and every later
//! connection checks that the other side still presents exactly that
//! certificate. No certificate authority is involved, and a changing IP
//! address does not matter.
//!
//! Server side: a small TLS front owns the public port. It decrypts and hands
//! the bytes to the HTTP server, which only listens on loopback. Plain HTTP is
//! accepted from this machine only (git and the CLI talk to their own device
//! unencrypted); other devices get `426 Upgrade Required`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, SignatureScheme,
    StreamOwned,
};

use crate::config::Config;

/// Name in every devcmd certificate; identity comes from the fingerprint.
const CERT_NAME: &str = "devcmd";

// ring is used because it builds everywhere without extra tools (X25519,
// AES-GCM, ChaCha20); rustls flags it only for lacking post-quantum key exchange.
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// SHA-256 of a certificate, lowercase hex.
pub fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `ab12cd34…` → `AB12 CD34 EF56` (for showing to people).
pub fn short_fp(fp: &str) -> String {
    let up = fp.to_uppercase();
    let chunks: Vec<&str> = (0..3).filter_map(|i| up.get(i * 4..i * 4 + 4)).collect();
    chunks.join(" ")
}

// ---------------------------------------------------------------- own identity

pub struct Identity {
    cert: Vec<u8>,
    key: Vec<u8>,
    pub fp: String,
}

fn identity_paths() -> (PathBuf, PathBuf) {
    let base = Config::path();
    (
        base.with_file_name("tls-cert.der"),
        base.with_file_name("tls-key.der"),
    )
}

/// A new certificate and key (DER) with its fingerprint.
pub fn generate() -> Result<(Vec<u8>, Vec<u8>, String)> {
    let generated = rcgen::generate_simple_self_signed(vec![CERT_NAME.to_string()])
        .context("creating the TLS certificate")?;
    let cert = generated.cert.der().to_vec();
    let key = generated.signing_key.serialize_der();
    let fp = fingerprint(&cert);
    Ok((cert, key, fp))
}

/// Replaces this device's certificate (`devcmd rotate`). The running service
/// picks it up with the next connection.
pub fn install_identity(cert: &[u8], key: &[u8]) -> Result<()> {
    let (cert_path, key_path) = identity_paths();
    if let Some(d) = cert_path.parent() {
        fs::create_dir_all(d)?;
    }
    write_private(&key_path, key)?;
    let tmp = cert_path.with_extension("der.new");
    fs::write(&tmp, cert)?;
    fs::rename(&tmp, &cert_path)?;
    Ok(())
}

/// This device's certificate, created on first use (re-read when it changes).
pub fn identity() -> Result<Arc<Identity>> {
    type Cached = (PathBuf, Option<std::time::SystemTime>, Arc<Identity>);
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let (cert_path, key_path) = identity_paths();
    let mtime = fs::metadata(&cert_path).and_then(|m| m.modified()).ok();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, t, id)) = cache.as_ref()
        && *p == cert_path
        && *t == mtime
        && mtime.is_some()
    {
        return Ok(id.clone());
    }
    let (cert, key) = match (fs::read(&cert_path), fs::read(&key_path)) {
        (Ok(c), Ok(k)) => (c, k),
        _ => {
            let (cert, key, _) = generate()?;
            install_identity(&cert, &key)?;
            (cert, key)
        }
    };
    let mtime = fs::metadata(&cert_path).and_then(|m| m.modified()).ok();
    let id = Arc::new(Identity {
        fp: fingerprint(&cert),
        cert,
        key,
    });
    *cache = Some((cert_path, mtime, id.clone()));
    Ok(id)
}

pub(crate) fn write_private(path: &PathBuf, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    fs::write(path, data)?;
    Ok(())
}

/// Serves the current certificate; follows `devcmd rotate` without a restart.
#[derive(Debug)]
struct CurrentCert {
    provider: Arc<CryptoProvider>,
    cache: Mutex<Option<(String, Arc<rustls::sign::CertifiedKey>)>>,
}

impl rustls::server::ResolvesServerCert for CurrentCert {
    fn resolve(
        &self,
        _hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let id = identity().ok()?;
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((fp, k)) = c.as_ref()
            && *fp == id.fp
        {
            return Some(k.clone());
        }
        let key = self
            .provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                id.key.clone(),
            )))
            .ok()?;
        let ck = Arc::new(rustls::sign::CertifiedKey::new(
            vec![CertificateDer::from(id.cert.clone())],
            key,
        ));
        *c = Some((id.fp.clone(), ck.clone()));
        Some(ck)
    }
}

pub fn server_config() -> Result<Arc<ServerConfig>> {
    identity()?;
    let p = provider();
    let cfg = ServerConfig::builder_with_provider(p.clone())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(CurrentCert {
            provider: p,
            cache: Mutex::new(None),
        }));
    Ok(Arc::new(cfg))
}

// ---------------------------------------------------------------- client side

/// How to trust the other side of a connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Trust {
    /// Unencrypted – only for this machine (loopback).
    Plain,
    /// Encrypted; the certificate must have this fingerprint.
    Pinned(String),
    /// Encrypted, any certificate (pairing only; the fingerprint is checked
    /// with the pairing code afterwards).
    Any,
}

/// Where and how to reach a devcmd server.
#[derive(Debug, Clone)]
pub struct Endpoint {
    /// `host:port`
    pub addr: String,
    pub token: Option<String>,
    pub trust: Trust,
}

impl Endpoint {
    pub fn plain(addr: impl Into<String>, token: Option<String>) -> Self {
        Self {
            addr: addr.into(),
            token,
            trust: Trust::Plain,
        }
    }
}

#[derive(Debug)]
struct Verifier {
    expect: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp.clone());
        match &self.expect {
            Some(want) if *want != fp => Err(rustls::Error::General("certificate mismatch".into())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// A client connection, encrypted or (to this machine) plain.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Stream {
    pub fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => &s.sock,
        }
    }

    /// Ends our sending direction; the other side reads EOF, we can still read.
    pub fn close_write(&mut self) {
        if let Stream::Tls(s) = self {
            s.conn.send_close_notify();
            while s.conn.wants_write() {
                if s.conn.write_tls(&mut s.sock).is_err() {
                    break;
                }
            }
        }
        let _ = self.tcp().shutdown(Shutdown::Write);
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            // A peer that closes without close_notify still just ended.
            Stream::Tls(s) => match s.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn is_this_machine(host: &str) -> bool {
    crate::util::is_local_host(host)
}

/// Connects to `ep`. Returns the stream and the server's certificate
/// fingerprint (encrypted connections).
pub fn connect(ep: &Endpoint, timeout: Duration) -> Result<(Stream, Option<String>)> {
    let host = ep.addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(&ep.addr);
    if ep.trust == Trust::Plain && !is_this_machine(host.trim_matches(['[', ']'])) {
        bail!(
            "{} needs an encrypted connection, but it is not paired with this device (or was paired before encryption) – pair again: devcmd pair",
            ep.addr
        );
    }
    let addr: SocketAddr = ep
        .addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow!("cannot resolve {}", ep.addr))?;
    let sock = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(3)))
        .with_context(|| format!("cannot reach {}", ep.addr))?;
    sock.set_nodelay(true).ok();
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    let expect = match &ep.trust {
        Trust::Plain => return Ok((Stream::Plain(sock), None)),
        Trust::Pinned(fp) => Some(fp.clone()),
        Trust::Any => None,
    };
    let seen = Arc::new(Mutex::new(None));
    let p = provider();
    let verifier = Verifier {
        expect,
        seen: seen.clone(),
        algs: p.signature_verification_algorithms,
    };
    let cfg = ClientConfig::builder_with_provider(p)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let conn = ClientConnection::new(Arc::new(cfg), ServerName::try_from(CERT_NAME)?)?;
    let mut tls = StreamOwned::new(conn, sock);
    while tls.conn.is_handshaking() {
        if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
            let mismatch = e
                .get_ref()
                .and_then(|i| i.downcast_ref::<rustls::Error>())
                .is_some_and(
                    |r| matches!(r, rustls::Error::General(m) if m == "certificate mismatch"),
                );
            if mismatch {
                bail!(
                    "{} presented a different certificate than at pairing – someone may be intercepting the connection, or devcmd was reinstalled there (then pair again: devcmd pair)",
                    ep.addr
                );
            }
            if e.kind() == io::ErrorKind::InvalidData || e.kind() == io::ErrorKind::UnexpectedEof {
                bail!(
                    "{}: encrypted connection failed ({e}) – does it run an older devcmd? Update it.",
                    ep.addr
                );
            }
            return Err(e).with_context(|| format!("connecting to {}", ep.addr));
        }
    }
    let fp = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok((Stream::Tls(Box::new(tls)), fp))
}

// ---------------------------------------------------------------- server front

/// Connections passed from the front to the HTTP server: local port of the
/// inner connection → (real peer address, encrypted).
static ORIGINS: Mutex<Option<HashMap<u16, (IpAddr, bool)>>> = Mutex::new(None);

fn set_origin(port: u16, v: Option<(IpAddr, bool)>) {
    let mut m = ORIGINS.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(HashMap::new);
    match v {
        Some(v) => {
            m.insert(port, v);
        }
        None => {
            m.remove(&port);
        }
    }
}

/// The real peer of a request the HTTP server received: `(ip, encrypted)`.
pub fn origin(remote: Option<SocketAddr>) -> (Option<IpAddr>, bool) {
    let Some(r) = remote else {
        return (None, false);
    };
    if r.ip().is_loopback()
        && let Some(v) = ORIGINS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|m| m.get(&r.port()).copied())
    {
        return (Some(v.0), v.1);
    }
    (Some(r.ip()), false)
}

/// The TLS front of a server; stops with `stop()` or when dropped.
pub struct Front {
    rt: Option<tokio::runtime::Runtime>,
}

impl Front {
    pub fn stop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        self.stop();
    }
}

const UPGRADE_REQUIRED: &[u8] = b"HTTP/1.1 426 Upgrade Required\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: 87\r\n\r\nThis device only accepts encrypted connections. Update devcmd on your device and pair.\n";

pub fn start_front(
    listener: std::net::TcpListener,
    inner: SocketAddr,
    log: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<Front> {
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config()?);
    let own_ip = crate::util::primary_ip();
    listener.set_nonblocking(true)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("devcmd-tls")
        .enable_io()
        .enable_time()
        .build()?;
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
            let log = log.clone();
            tokio::spawn(async move {
                if let Err(e) = front_conn(sock, peer, inner, acceptor, own_ip).await
                    && !matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::TimedOut
                    )
                {
                    log(format!("{}: {e}", peer.ip()));
                }
            });
        }
    });
    Ok(Front { rt: Some(rt) })
}

async fn front_conn(
    sock: tokio::net::TcpStream,
    peer: SocketAddr,
    inner: SocketAddr,
    acceptor: tokio_rustls::TlsAcceptor,
    own_ip: Option<IpAddr>,
) -> io::Result<()> {
    use tokio::io::AsyncWriteExt;
    sock.set_nodelay(true).ok();
    let mut first = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(30), sock.peek(&mut first))
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    if n == 0 {
        return Ok(());
    }
    let local = peer.ip().is_loopback() || Some(peer.ip()) == own_ip;
    // 0x16: TLS handshake record.
    if first[0] == 0x16 {
        let mut tls = tokio::time::timeout(Duration::from_secs(15), acceptor.accept(sock))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        let mut up = tokio::net::TcpStream::connect(inner).await?;
        up.set_nodelay(true).ok();
        let port = up.local_addr()?.port();
        set_origin(port, Some((peer.ip(), true)));
        let r = tokio::io::copy_bidirectional(&mut tls, &mut up).await;
        set_origin(port, None);
        r.map(|_| ())
    } else if local {
        let mut sock = sock;
        let mut up = tokio::net::TcpStream::connect(inner).await?;
        up.set_nodelay(true).ok();
        let port = up.local_addr()?.port();
        set_origin(port, Some((peer.ip(), false)));
        let r = tokio::io::copy_bidirectional(&mut sock, &mut up).await;
        set_origin(port, None);
        r.map(|_| ())
    } else {
        let mut sock = sock;
        sock.write_all(UPGRADE_REQUIRED).await?;
        sock.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_answer_length() {
        let text = std::str::from_utf8(UPGRADE_REQUIRED).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let len: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(len, body.len());
    }

    #[test]
    fn fingerprints() {
        assert_eq!(fingerprint(b"").len(), 64);
        assert_eq!(short_fp("ab12cd34ef56aa"), "AB12 CD34 EF56");
    }
}
