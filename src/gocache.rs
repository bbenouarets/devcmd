//! `devcmd cache goprog`: Go's build cache through the shared build cache.
//!
//! The go command (1.24+) starts the program in GOCACHEPROG and talks JSON
//! lines with it over stdin/stdout (cmd/go/internal/cacheprog): after a
//! handshake listing the known commands, "get" asks for an ActionID, "put"
//! stores an OutputID with a body (a base64 JSON string on the next line) and
//! "close" ends it. Go reads the bodies from files, so every entry lives in a
//! local folder (`<cache dir>/devcmd/go`: `a/<action>`, `o/<output>`).
//!
//! When a shared cache is set up, misses are looked up and puts uploaded
//! through this device's service (`/cache/go/a/<action>` holds
//! "<output> <size> <time>", `/cache/go/o/<output>` the body). Downloads are
//! checked against their OutputID (the SHA-256 of the body). Any problem with
//! the service means local-only – a build never fails because of the cache.

use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::Config;

/// Parallel lookups and uploads.
const WORKERS: usize = 8;
/// Local entries unused for this long are deleted (Go's own cache: 5 days).
const KEEP: Duration = Duration::from_secs(5 * 86_400);

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// Local folder for the files Go reads.
pub fn dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("devcmd")
        .join("go")
}

/// GOCACHEPROG value that starts this program.
pub fn prog() -> String {
    let exe = crate::util::self_exe().display().to_string();
    let exe = if exe.contains(' ') {
        format!("\"{exe}\"")
    } else {
        exe
    };
    format!("{exe} cache goprog")
}

/// Entry point of `devcmd cache goprog`.
pub fn run() -> Result<()> {
    let remote = Config::load().ok().and_then(|cfg| Remote::new(&cfg));
    let out = Mutex::new(io::stdout());
    serve(io::stdin().lock(), &out, &dir(), remote.as_ref())?;
    trim(&dir(), KEEP);
    Ok(())
}

// ------------------------------------------------------------ protocol

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Request {
    #[serde(rename = "ID")]
    id: i64,
    #[serde(rename = "Command")]
    command: String,
    #[serde(rename = "ActionID")]
    action: Option<String>,
    #[serde(rename = "OutputID")]
    output: Option<String>,
    #[serde(rename = "BodySize")]
    body_size: u64,
}

enum Job {
    Get(i64, String),
    Upload(String, Entry),
}

/// What an ActionID maps to.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    output: String,
    size: u64,
    time: String,
}

impl Entry {
    fn parse(s: &str) -> Option<Entry> {
        let mut it = s.split_whitespace();
        let output = it.next().filter(|o| valid_hex(o))?.to_string();
        let size = it.next()?.parse().ok()?;
        let time = it.next().unwrap_or("").to_string();
        Some(Entry { output, size, time })
    }

    fn line(&self) -> String {
        format!("{} {} {}\n", self.output, self.size, self.time)
    }
}

fn send(out: &Mutex<impl Write>, v: Value) {
    let mut o = out.lock().unwrap();
    let _ = writeln!(o, "{v}");
    let _ = o.flush();
}

/// Answers the go command's requests from `input` on `out` until "close" or EOF.
fn serve<W: Write + Send>(
    mut input: impl BufRead,
    out: &Mutex<W>,
    root: &Path,
    remote: Option<&Remote>,
) -> Result<()> {
    send(
        out,
        json!({"ID": 0, "KnownCommands": ["get", "put", "close"]}),
    );
    let (tx, rx) = mpsc::channel::<Job>();
    let rx = Mutex::new(rx);
    std::thread::scope(|s| -> Result<()> {
        let workers: Vec<_> = (0..WORKERS)
            .map(|_| {
                s.spawn(|| {
                    while let Ok(job) = { rx.lock().unwrap().recv() } {
                        match job {
                            Job::Get(id, action) => send(out, match get(root, remote, &action) {
                                Some((e, path)) => json!({"ID": id, "OutputID": B64.encode(unhex(&e.output)), "Size": e.size, "Time": (!e.time.is_empty()).then_some(&e.time), "DiskPath": path}),
                                None => json!({"ID": id, "Miss": true}),
                            }),
                            Job::Upload(action, e) => {
                                if let Some(r) = remote {
                                    r.upload(root, &action, &e);
                                }
                            }
                        }
                    }
                })
            })
            .collect();
        let mut close = None;
        let mut line = Vec::new();
        let res = loop {
            line.clear();
            match input.read_until(b'\n', &mut line) {
                Ok(0) => break Ok(()),
                Ok(_) => {}
                Err(e) => break Err(e.into()),
            }
            if line.trim_ascii().is_empty() {
                continue;
            }
            let req: Request = match serde_json::from_slice(line.trim_ascii()) {
                Ok(r) => r,
                Err(e) => break Err(anyhow!("invalid request from go: {e}")),
            };
            let action = req.action.as_deref().and_then(id_hex);
            match req.command.as_str() {
                "get" => match action {
                    Some(a) => tx.send(Job::Get(req.id, a)).expect("workers run"),
                    None => send(out, json!({"ID": req.id, "Miss": true})),
                },
                "put" => {
                    let body = if req.body_size > 0 {
                        read_body(&mut input)
                    } else {
                        Ok(Vec::new())
                    };
                    let stored = body.and_then(|b| {
                        let (Some(a), Some(o)) = (action, req.output.as_deref().and_then(id_hex))
                        else {
                            bail!("put without ActionID or OutputID")
                        };
                        put(root, &a, &o, &b).map(|(e, path)| (a, e, path))
                    });
                    match stored {
                        Ok((a, e, path)) => {
                            send(out, json!({"ID": req.id, "DiskPath": path}));
                            if remote.is_some_and(Remote::up) {
                                tx.send(Job::Upload(a, e)).expect("workers run");
                            }
                        }
                        Err(e) => send(out, json!({"ID": req.id, "Err": format!("{e:#}")})),
                    }
                }
                "close" => {
                    close = Some(req.id);
                    break Ok(());
                }
                other => send(
                    out,
                    json!({"ID": req.id, "Err": format!("unknown command {other:?}")}),
                ),
            }
        };
        // Pending lookups and uploads finish before the answer to "close".
        drop(tx);
        for w in workers {
            let _ = w.join();
        }
        if let Some(id) = close {
            send(out, json!({"ID": id}));
        }
        res
    })
}

/// The body line after a "put": a JSON string with base64.
fn read_body(input: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    while line.trim_ascii().is_empty() {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            bail!("body missing");
        }
    }
    let s = line.trim_ascii();
    let s = s
        .strip_prefix(b"\"")
        .and_then(|s| s.strip_suffix(b"\""))
        .ok_or_else(|| anyhow!("body is not a JSON string"))?;
    Ok(B64.decode(s)?)
}

// ------------------------------------------------------------ local store

fn valid_hex(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok())
        .collect()
}

/// An ActionID/OutputID (base64 in JSON) as hex, if it has a sane length.
fn id_hex(b64: &str) -> Option<String> {
    let b = B64.decode(b64).ok()?;
    (!b.is_empty() && b.len() <= 64).then(|| hex(&b))
}

fn sha256_hex(b: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

fn now_rfc3339() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = crate::t3proxy::civil(s.div_euclid(86_400));
    let t = s.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

/// Writes `data` to `path` via a temporary file, so readers never see half of it.
fn write_atomic(path: &Path, data: &mut dyn Read) -> io::Result<u64> {
    let dir = path.parent().expect("file in a folder");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".tmp-{}", crate::util::random_token()));
    let res = (|| {
        let mut f = File::create(&tmp)?;
        let n = io::copy(data, &mut f)?;
        fs::rename(&tmp, path)?;
        Ok(n)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn touch(p: &Path) {
    if let Ok(f) = File::options().append(true).open(p) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Stores a "put" locally: the body under o/, the entry under a/.
fn put(root: &Path, action: &str, output: &str, body: &[u8]) -> Result<(Entry, PathBuf)> {
    if sha256_hex(body) != output {
        bail!("OutputID does not match the body");
    }
    let path = root.join("o").join(output);
    if fs::metadata(&path).map(|m| m.len()).ok() != Some(body.len() as u64) {
        write_atomic(&path, &mut &body[..])?;
    }
    let e = Entry {
        output: output.into(),
        size: body.len() as u64,
        time: now_rfc3339(),
    };
    write_atomic(&root.join("a").join(action), &mut e.line().as_bytes())?;
    Ok((e, path))
}

/// Local entry of `action` whose body file is present.
fn get_local(root: &Path, action: &str) -> Option<(Entry, PathBuf)> {
    let a = root.join("a").join(action);
    let e = Entry::parse(&fs::read_to_string(&a).ok()?)?;
    let path = root.join("o").join(&e.output);
    (fs::metadata(&path).ok()?.len() == e.size).then_some(())?;
    touch(&a);
    touch(&path);
    Some((e, path))
}

/// A "get": local first, then the shared cache.
fn get(root: &Path, remote: Option<&Remote>, action: &str) -> Option<(Entry, PathBuf)> {
    if let Some(hit) = get_local(root, action) {
        return Some(hit);
    }
    let r = remote.filter(|r| r.up())?;
    let e = Entry::parse(&String::from_utf8_lossy(
        &r.fetch(&format!("a/{action}"), 1024)?,
    ))?;
    let path = root.join("o").join(&e.output);
    if fs::metadata(&path).map(|m| m.len()).ok() != Some(e.size) {
        if e.size > 0 {
            r.fetch_object(&e, &path)?;
        } else {
            write_atomic(&path, &mut io::empty()).ok()?;
        }
    }
    write_atomic(&root.join("a").join(action), &mut e.line().as_bytes()).ok()?;
    Some((e, path))
}

/// Deletes entries unused for `keep`, at most once a day.
fn trim(root: &Path, keep: Duration) {
    let mark = root.join(".trimmed");
    let fresh = fs::metadata(&mark)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(86_400));
    if fresh || !root.exists() {
        return;
    }
    let _ = fs::write(&mark, "");
    for sub in ["a", "o"] {
        for e in fs::read_dir(root.join(sub)).into_iter().flatten().flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > keep);
            if old {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

// ------------------------------------------------------------ shared cache

/// This device's service, which forwards to the cache host.
struct Remote {
    addr: String,
    auth: String,
    down: AtomicBool,
}

impl Remote {
    fn new(cfg: &Config) -> Option<Remote> {
        let token = cfg
            .cache
            .token
            .clone()
            .filter(|t| !t.is_empty() && crate::cache::active(cfg))?;
        Some(Remote {
            addr: format!("127.0.0.1:{}", cfg.server.port),
            auth: B64.encode(format!("devcmd:{token}")),
            down: AtomicBool::new(false),
        })
    }

    fn up(&self) -> bool {
        !self.down.load(Ordering::Relaxed)
    }

    /// One request below /cache/go/; status, length and body. A failed
    /// connection turns the shared cache off for the rest of this run.
    fn request(
        &self,
        method: &str,
        key: &str,
        body: Option<(&mut dyn Read, u64)>,
    ) -> Option<(u16, Option<u64>, Box<dyn Read>)> {
        let res = (|| -> Result<(u16, Option<u64>, Box<dyn Read>)> {
            let addr = self.addr.parse()?;
            let mut conn = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
            conn.set_read_timeout(Some(Duration::from_secs(60)))?;
            conn.set_write_timeout(Some(Duration::from_secs(60)))?;
            let len = body.as_ref().map_or(0, |b| b.1);
            write!(
                conn,
                "{method} /cache/go/{key} HTTP/1.0\r\nHost: {}\r\nUser-Agent: devcmd\r\nAuthorization: Basic {}\r\nContent-Length: {len}\r\n\r\n",
                self.addr, self.auth
            )?;
            if let Some((b, n)) = body {
                io::copy(&mut b.take(n), &mut conn)?;
            }
            conn.flush()?;
            let (status, len, rest) = crate::cache::read_head(&mut conn)?;
            Ok((status, len, Box::new(io::Cursor::new(rest).chain(conn))))
        })();
        match res {
            Ok(r) => Some(r),
            Err(e) => {
                if self.up() {
                    eprintln!(
                        "devcmd cache: shared cache not reachable ({e:#}) – Go uses the local cache"
                    );
                }
                self.down.store(true, Ordering::Relaxed);
                None
            }
        }
    }

    /// Body of a small object (`max` bytes at most), None when absent.
    fn fetch(&self, key: &str, max: u64) -> Option<Vec<u8>> {
        let (status, _, body) = self.request("GET", key, None)?;
        if status != 200 {
            return None;
        }
        let mut v = Vec::new();
        body.take(max).read_to_end(&mut v).ok()?;
        Some(v)
    }

    /// Downloads the body of `e` to `path`; only kept when size and SHA-256 match.
    fn fetch_object(&self, e: &Entry, path: &Path) -> Option<()> {
        let (status, _, body) = self.request("GET", &format!("o/{}", e.output), None)?;
        if status != 200 {
            return None;
        }
        let mut data = Vec::new();
        body.take(e.size + 1).read_to_end(&mut data).ok()?;
        (data.len() as u64 == e.size && sha256_hex(&data) == e.output).then_some(())?;
        write_atomic(path, &mut &data[..]).ok().map(|_| ())
    }

    /// Uploads body (unless the host has it) and then the entry of `action`.
    fn upload(&self, root: &Path, action: &str, e: &Entry) {
        let key = format!("o/{}", e.output);
        let have = if e.size == 0 {
            Some(200)
        } else {
            self.request("HEAD", &key, None).map(|r| r.0)
        };
        if have.is_none() {
            return;
        }
        if have != Some(200) {
            let Ok(mut f) = File::open(root.join("o").join(&e.output)) else {
                return;
            };
            if !self
                .request("PUT", &key, Some((&mut f, e.size)))
                .is_some_and(|r| (200..300).contains(&r.0))
            {
                return;
            }
        }
        let line = e.line();
        let _ = self.request(
            "PUT",
            &format!("a/{action}"),
            Some((&mut line.as_bytes(), line.len() as u64)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("devcmd-goprog-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn put_req(id: i64, action: &[u8], body: &[u8]) -> String {
        let out = ring::digest::digest(&ring::digest::SHA256, body);
        let mut s = format!(
            "{}\n\n",
            json!({"ID": id, "Command": "put", "ActionID": B64.encode(action), "OutputID": B64.encode(out.as_ref()), "BodySize": body.len()})
        );
        if !body.is_empty() {
            s.push_str(&format!("\"{}\"\n", B64.encode(body)));
        }
        s
    }

    fn get_req(id: i64, action: &[u8]) -> String {
        format!(
            "{}\n\n",
            json!({"ID": id, "Command": "get", "ActionID": B64.encode(action)})
        )
    }

    /// Runs one go command session; answers by ID.
    fn session(input: &str, root: &Path, remote: Option<&Remote>) -> HashMap<i64, Value> {
        let out = Mutex::new(Vec::new());
        serve(
            io::Cursor::new(input.as_bytes().to_vec()),
            &out,
            root,
            remote,
        )
        .unwrap();
        let text = String::from_utf8(out.into_inner().unwrap()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines[0]["KnownCommands"],
            json!(["get", "put", "close"]),
            "handshake first"
        );
        lines
            .into_iter()
            .skip(1)
            .map(|v| (v["ID"].as_i64().unwrap(), v))
            .collect()
    }

    fn disk(v: &Value) -> Vec<u8> {
        fs::read(v["DiskPath"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn local_put_get_close() {
        let root = tmp("local");
        let a = [7u8; 32];
        let close = json!({"ID": 9, "Command": "close"});
        let input = format!(
            "{}{}{}{}{}{close}\n",
            put_req(1, &a, b"compiled"),
            get_req(2, &a),
            get_req(3, &[8u8; 32]),
            put_req(4, &[1u8; 32], b""),
            get_req(5, &[1u8; 32])
        );
        let r = session(&input, &root, None);
        assert!(r[&1]["Err"].is_null());
        assert_eq!(disk(&r[&1]), b"compiled");
        assert_eq!(disk(&r[&2]), b"compiled");
        assert_eq!(r[&2]["Size"], 8);
        assert_eq!(
            B64.decode(r[&2]["OutputID"].as_str().unwrap()).unwrap(),
            ring::digest::digest(&ring::digest::SHA256, b"compiled").as_ref()
        );
        assert!(r[&2]["Time"].as_str().unwrap().ends_with('Z'));
        assert_eq!(r[&3]["Miss"], true);
        assert_eq!(disk(&r[&5]), b"", "empty outputs work");
        assert!(r.contains_key(&9), "close is answered");
        // A body that does not match its OutputID is refused.
        let bad = format!(
            "{}\n\"{}\"\n",
            json!({"ID": 1, "Command": "put", "ActionID": B64.encode([2u8; 32]), "OutputID": B64.encode([0u8; 32]), "BodySize": 3}),
            B64.encode(b"abc")
        );
        assert!(
            session(&bad, &root, None)[&1]["Err"]
                .as_str()
                .unwrap()
                .contains("OutputID")
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// A stand-in for the service: GET/PUT/HEAD in memory, with request counts.
    fn fake_service(
        store: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    ) -> (Remote, Arc<tiny_http::Server>) {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let port = server.server_addr().to_ip().unwrap().port();
        let srv = server.clone();
        std::thread::spawn(move || {
            for mut req in srv.incoming_requests() {
                let key = req.url().trim_start_matches("/cache/go/").to_string();
                let auth = req.headers().iter().any(|h| {
                    h.field.equiv("Authorization")
                        && h.value.as_str() == format!("Basic {}", B64.encode("devcmd:tok"))
                });
                let resp = match (auth, req.method().clone()) {
                    (false, _) => tiny_http::Response::from_data(vec![]).with_status_code(401),
                    (_, tiny_http::Method::Put) => {
                        let mut v = Vec::new();
                        req.as_reader().read_to_end(&mut v).unwrap();
                        store.lock().unwrap().insert(key, v);
                        tiny_http::Response::from_data(vec![]).with_status_code(201)
                    }
                    (_, m) => match store.lock().unwrap().get(&key) {
                        Some(v) if m == tiny_http::Method::Get => {
                            tiny_http::Response::from_data(v.clone())
                        }
                        Some(_) => tiny_http::Response::from_data(vec![]),
                        None => tiny_http::Response::from_data(vec![]).with_status_code(404),
                    },
                };
                let _ = req.respond(resp);
            }
        });
        (
            Remote {
                addr: format!("127.0.0.1:{port}"),
                auth: B64.encode("devcmd:tok"),
                down: AtomicBool::new(false),
            },
            server,
        )
    }

    #[test]
    fn shared_between_devices() {
        let store = Arc::new(Mutex::new(HashMap::new()));
        let (remote, server) = fake_service(store.clone());
        let a = [3u8; 32];
        let body = vec![42u8; 100_000];
        // Device 1 builds: the put is uploaded before close is answered.
        let one = tmp("dev1");
        session(
            &format!(
                "{}{}\n",
                put_req(1, &a, &body),
                json!({"ID": 2, "Command": "close"})
            ),
            &one,
            Some(&remote),
        );
        let out = sha256_hex(&body);
        assert_eq!(store.lock().unwrap()[&format!("o/{out}")], body);
        assert!(
            String::from_utf8_lossy(&store.lock().unwrap()[&format!("a/{}", hex(&a))])
                .starts_with(&out)
        );
        // Device 2, empty local cache: a hit from the shared cache.
        let two = tmp("dev2");
        let r = session(&get_req(1, &a), &two, Some(&remote));
        assert_eq!(disk(&r[&1]), body);
        assert_eq!(r[&1]["Size"], 100_000);
        assert!(two.join("a").join(hex(&a)).is_file(), "kept locally");
        // A corrupted body in the shared cache is a miss, not a broken build.
        let three = tmp("dev3");
        store
            .lock()
            .unwrap()
            .insert(format!("o/{out}"), vec![0u8; 100_000]);
        assert_eq!(
            session(&get_req(1, &a), &three, Some(&remote))[&1]["Miss"],
            true
        );
        server.unblock();
        for d in [one, two, three] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn unreachable_service_means_local_only() {
        // A port nobody listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let remote = Remote {
            addr: format!("127.0.0.1:{port}"),
            auth: String::new(),
            down: AtomicBool::new(false),
        };
        let root = tmp("down");
        let a = [5u8; 32];
        // Lookups run on workers: the miss is checked in its own session, so a
        // put right after it cannot turn it into a hit.
        let r = session(&get_req(1, &a), &root, Some(&remote));
        assert_eq!(r[&1]["Miss"], true);
        assert!(!remote.up());
        let r = session(
            &format!("{}{}", put_req(2, &a, b"x"), get_req(3, &a)),
            &root,
            Some(&remote),
        );
        assert_eq!(disk(&r[&3]), b"x");
        assert!(!remote.up());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn entries_and_trim() {
        let e = Entry {
            output: "ab12".into(),
            size: 5,
            time: "2026-01-01T00:00:00Z".into(),
        };
        assert_eq!(Entry::parse(&e.line()), Some(e));
        assert!(Entry::parse("../x 5").is_none());
        assert!(Entry::parse("AB 5").is_none());
        assert_eq!(unhex("00ff10"), vec![0, 255, 16]);
        let root = tmp("trim");
        fs::create_dir_all(root.join("o")).unwrap();
        fs::write(root.join("o/old"), "x").unwrap();
        File::options()
            .append(true)
            .open(root.join("o/old"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(10 * 86_400))
            .unwrap();
        fs::write(root.join("o/new"), "x").unwrap();
        trim(&root, KEEP);
        assert!(!root.join("o/old").exists() && root.join("o/new").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
