//! `devcmd logs`: read logs of this or another device – the devcmd service,
//! Docker containers and (Linux) user services – also live (`-f`).

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::build::Http;
use crate::config::{Config, ShareKind};
use crate::peers;

/// A log source: `devcmd`, `docker:<container>`, `unit:<user service>`.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Devcmd,
    Docker(String),
    Unit(String),
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))
}

impl Source {
    pub fn parse(s: &str) -> Result<Source> {
        let src = match s.split_once(':') {
            None if s == "devcmd" || s.is_empty() => Source::Devcmd,
            Some(("docker", n)) => Source::Docker(n.to_string()),
            Some(("unit", n)) => Source::Unit(n.to_string()),
            // A bare name: a container.
            None => Source::Docker(s.to_string()),
            _ => bail!("unknown log source {s:?} – devcmd, docker:<container> or unit:<service>"),
        };
        match &src {
            Source::Docker(n) | Source::Unit(n) if !valid_name(n) => bail!("invalid name {n:?}"),
            _ => Ok(src),
        }
    }

    fn as_query(&self) -> String {
        match self {
            Source::Devcmd => "devcmd".into(),
            Source::Docker(n) => format!("docker:{n}"),
            Source::Unit(n) => format!("unit:{n}"),
        }
    }

    /// The command that prints (and with `follow` keeps printing) the log.
    fn command(&self, lines: u32, follow: bool) -> Result<Vec<String>> {
        let n = lines.to_string();
        let mut c: Vec<String> = match self {
            Source::Devcmd if cfg!(target_os = "macos") => {
                let path = dirs::home_dir()
                    .unwrap_or_default()
                    .join("Library/Logs/devcmd.log");
                let mut c = vec!["tail".into(), "-n".into(), n];
                if follow {
                    c.push("-F".into());
                }
                c.push(path.to_string_lossy().to_string());
                return Ok(c);
            }
            Source::Devcmd => vec![
                "journalctl".into(),
                "--user".into(),
                "-u".into(),
                "devcmd".into(),
                "-o".into(),
                "cat".into(),
                "--no-pager".into(),
                "-n".into(),
                n,
            ],
            Source::Unit(_) if cfg!(target_os = "macos") => {
                bail!("unit: logs are only available on Linux (systemd)")
            }
            Source::Unit(u) => vec![
                "journalctl".into(),
                "--user".into(),
                "-u".into(),
                u.clone(),
                "-o".into(),
                "short-iso".into(),
                "--no-pager".into(),
                "-n".into(),
                n,
            ],
            Source::Docker(name) => {
                let mut c = vec!["docker".into(), "logs".into(), "--tail".into(), n];
                if follow {
                    c.push("-f".into());
                }
                c.push("--".into());
                c.push(name.clone());
                return Ok(c);
            }
        };
        if follow {
            c.push("-f".into());
        }
        Ok(c)
    }
}

/// The running log command; killed when dropped (client gone).
struct LogProcess {
    child: Child,
}

impl LogProcess {
    fn spawn(cmd: &[String]) -> io::Result<LogProcess> {
        // stdout and stderr in one stream, without a shell interpreting names.
        let child = Command::new("sh")
            .arg("-c")
            .arg("exec \"$0\" \"$@\" 2>&1")
            .args(cmd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(LogProcess { child })
    }
}

impl Read for LogProcess {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.child.stdout.as_mut() {
            Some(o) => o.read(buf),
            None => Ok(0),
        }
    }
}

impl Drop for LogProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Sources {
    pub containers: Vec<String>,
    pub units: Vec<String>,
}

pub fn list_sources() -> Sources {
    let out = |cmd: &str, args: &[&str]| {
        Command::new(cmd)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default()
    };
    let containers = out(
        "docker",
        &["ps", "-a", "--format", "{{.Names}}\t{{.Status}}"],
    )
    .lines()
    .map(|l| l.replace('\t', "  "))
    .collect();
    let units = if cfg!(target_os = "linux") {
        out(
            "systemctl",
            &[
                "--user",
                "list-units",
                "--type=service",
                "--no-legend",
                "--plain",
            ],
        )
        .lines()
        .filter_map(|l| {
            l.split_whitespace()
                .next()
                .map(|u| u.trim_end_matches(".service").to_string())
        })
        .collect()
    } else {
        Vec::new()
    };
    Sources { containers, units }
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// `GET /api/logs?source=…&lines=N&follow=1` and `GET /api/logs/sources`.
pub fn serve(
    req: Request,
    path: &str,
    query: &str,
    own_token: Option<&str>,
    password: Option<String>,
    log: &dyn Fn(String),
) -> Result<()> {
    let Some(client) = crate::build::requester(own_token, password.as_deref()) else {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    };
    let cfg = Config::load().unwrap_or_default();
    if !cfg.allows(ShareKind::Logs, &client) {
        let msg = format!(
            "{} does not share its logs – run `devcmd allow logs` there\n",
            cfg.device_name()
        );
        return req
            .respond(Response::from_string(msg).with_status_code(403))
            .map_err(Into::into);
    }
    if path == "/api/logs/sources" {
        return req
            .respond(Response::from_string(serde_json::to_string(
                &list_sources(),
            )?))
            .map_err(Into::into);
    }
    let raw = query_param(query, "source")
        .unwrap_or("devcmd")
        .replace("%3A", ":")
        .replace("%3a", ":");
    crate::audit::record(&client, "logs", &raw);
    let source = match Source::parse(&raw) {
        Ok(s) => s,
        Err(e) => {
            return req
                .respond(Response::from_string(format!("{e}\n")).with_status_code(400))
                .map_err(Into::into);
        }
    };
    let lines = query_param(query, "lines")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(100)
        .min(100_000);
    let follow = query_param(query, "follow") == Some("1");
    let cmd = match source.command(lines, follow) {
        Ok(c) => c,
        Err(e) => {
            return req
                .respond(Response::from_string(format!("{e}\n")).with_status_code(400))
                .map_err(Into::into);
        }
    };
    let mut proc = match LogProcess::spawn(&cmd) {
        Ok(p) => p,
        Err(e) => {
            return req
                .respond(
                    Response::from_string(format!("cannot read the log: {e}\n"))
                        .with_status_code(500),
                )
                .map_err(Into::into);
        }
    };
    if follow && client != "local" {
        let who = cfg
            .peers
            .iter()
            .find(|p| p.id == client)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        log(format!("{who} follows the log {}", source.as_query()));
    }
    // Raw response without length: every line goes out right away.
    let mut out = req.into_writer();
    out.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
    out.flush()?;
    // The log process is read in its own thread; idle connections get a NUL
    // byte every 5 s, so a client that left is noticed and the process ends.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut stdout = proc.child.stdout.take();
    std::thread::spawn(move || {
        let Some(out) = stdout.as_mut() else { return };
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match out.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    loop {
        let data = match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(d) => d,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => vec![0],
            Err(_) => break, // log process ended
        };
        if out.write_all(&data).and_then(|_| out.flush()).is_err() {
            break; // client gone: the log process is killed on drop
        }
    }
    drop(proc);
    Ok(())
}

pub struct Opts {
    pub source: Option<String>,
    pub on: Option<String>,
    pub follow: bool,
    pub lines: u32,
    pub list: bool,
}

fn print_sources(device: &str, s: &Sources) {
    println!("\x1b[1m{device}\x1b[0m");
    println!("  devcmd");
    for c in &s.containers {
        println!("  docker:{c}");
    }
    for u in &s.units {
        println!("  unit:{u}");
    }
}

/// `devcmd logs [source] [--on device] [-f] [-n N] [--list]`
pub fn run(o: Opts) -> Result<()> {
    let mut cfg = Config::load()?;
    let source = Source::parse(o.source.as_deref().unwrap_or("devcmd"))?;
    let is_self = |s: &str| {
        ["self", "this", "local"].contains(&s) || s.eq_ignore_ascii_case(&cfg.device_name())
    };
    let peer = match o.on.as_deref() {
        None => None,
        Some(s) if is_self(s) => None,
        Some(s) => Some(
            cfg.peer(s)
                .cloned()
                .ok_or_else(|| anyhow!("'{s}' is not paired – see `devcmd devices`"))?,
        ),
    };
    let Some(peer) = peer else {
        // This device: run the command directly.
        if o.list {
            print_sources(
                &format!("{} (this device)", cfg.device_name()),
                &list_sources(),
            );
            return Ok(());
        }
        let cmd = source.command(o.lines, o.follow)?;
        let status = Command::new(&cmd[0])
            .args(&cmd[1..])
            .status()
            .map_err(|e| anyhow!("{}: {e}", cmd[0]))?;
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1));
        }
        return Ok(());
    };
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    let http = Http {
        ep: peers::endpoint(&cfg, Some(&peer)),
    };
    let path = if o.list {
        "/api/logs/sources".to_string()
    } else {
        format!(
            "/api/logs?source={}&lines={}&follow={}",
            source.as_query(),
            o.lines,
            o.follow as u8
        )
    };
    let s = http
        .send("GET", &path, "text/plain", 0)
        .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    let (status, mut body) = Http::receive(
        s,
        if o.follow {
            Duration::from_secs(365 * 86400)
        } else {
            Duration::from_secs(60)
        },
    )?;
    if status != 200 {
        let mut text = Vec::new();
        body.read_to_end(&mut text)?;
        match status {
            404 => bail!(
                "{} runs an older devcmd without `logs` – update it (devcmd update --all)",
                peer.name
            ),
            _ => bail!("{}", crate::build::error_text(status, &text)),
        }
    }
    if o.list {
        let mut text = Vec::new();
        body.read_to_end(&mut text)?;
        print_sources(&peer.name, &serde_json::from_slice(&text)?);
        return Ok(());
    }
    let mut stdout = io::stdout();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if o.follow => bail!("connection to {} lost: {e}", peer.name),
            Err(_) => break,
        };
        // NUL bytes are keepalives.
        let data: Vec<u8> = buf[..n].iter().copied().filter(|b| *b != 0).collect();
        stdout.write_all(&data)?;
        stdout.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        assert_eq!(Source::parse("devcmd").unwrap(), Source::Devcmd);
        assert_eq!(
            Source::parse("docker:db").unwrap(),
            Source::Docker("db".into())
        );
        assert_eq!(
            Source::parse("web-1").unwrap(),
            Source::Docker("web-1".into())
        );
        assert_eq!(
            Source::parse("unit:app.service").unwrap(),
            Source::Unit("app.service".into())
        );
        assert!(Source::parse("docker:-f").is_err());
        assert!(Source::parse("docker:a b").is_err());
        assert!(Source::parse("docker:$(x)").is_err());
        assert!(Source::parse("file:/etc/passwd").is_err());
        let c = Source::Docker("db".into()).command(10, true).unwrap();
        assert_eq!(c, ["docker", "logs", "--tail", "10", "-f", "--", "db"]);
        // The wrapper merges stderr and does not interpret names.
        let mut p = LogProcess::spawn(&["sh".into(), "-c".into(), "echo out; echo err >&2".into()])
            .unwrap();
        let mut s = String::new();
        p.read_to_string(&mut s).unwrap();
        assert!(s.contains("out") && s.contains("err"));
    }
}
