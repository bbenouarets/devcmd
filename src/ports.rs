//! `devcmd ports`: which dev servers listen on this or another device – port,
//! program, project folder, Docker container – and how to reach them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::config::{Config, ShareKind};
use crate::{peers, server};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Listener {
    pub port: u16,
    /// Only reachable on the device itself (bound to 127.0.0.1 / ::1).
    pub local_only: bool,
    pub pid: Option<u32>,
    /// Program name ("node", "python3", …); empty if not visible (other user).
    pub process: String,
    /// What it is, guessed from the command line ("Vite", "Next.js", …).
    pub kind: String,
    /// Working directory of the process (the project).
    pub dir: Option<String>,
    /// Docker container publishing the port.
    pub container: Option<String>,
    /// Looks like a development server (not a desktop app or system service).
    pub dev: bool,
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// "0.0.0.0:3000", "[::1]:5173", "*:8080", "127.0.0.53%lo:53" → (loopback?, port)
fn split_addr(a: &str) -> Option<(bool, u16)> {
    let (host, port) = a.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    let host = host.trim_matches(['[', ']']);
    let host = host.split('%').next().unwrap_or(host);
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    Some((loopback, port))
}

/// (port, loopback, pid, process) of all listening TCP sockets.
fn sockets() -> Vec<(u16, bool, Option<u32>, String)> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        // p<pid> c<command> n<address>
        let text = output(
            "lsof",
            &["-b", "-w", "-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"],
        )
        .unwrap_or_default();
        let (mut pid, mut cmd) = (None, String::new());
        for line in text.lines() {
            match line.split_at_checked(1) {
                Some(("p", v)) => pid = v.parse().ok(),
                Some(("c", v)) => cmd = v.to_string(),
                Some(("n", v)) => {
                    if let Some((lo, port)) = split_addr(v) {
                        out.push((port, lo, pid, cmd.clone()));
                    }
                }
                _ => {}
            }
        }
    } else {
        // LISTEN 0 511 0.0.0.0:3000 0.0.0.0:* users:(("node",pid=1234,fd=20))
        let text = output("ss", &["-ltnpH"]).unwrap_or_default();
        for line in text.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let Some((lo, port)) = cols.get(3).and_then(|a| split_addr(a)) else {
                continue;
            };
            let users = cols.get(5..).map(|c| c.join(" ")).unwrap_or_default();
            let process = users
                .split("((\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap_or("")
                .to_string();
            let pid = users
                .split("pid=")
                .nth(1)
                .and_then(|r| r.split([',', ')']).next()?.parse().ok());
            out.push((port, lo, pid, process));
        }
    }
    out
}

fn command_line(pid: u32) -> String {
    if cfg!(target_os = "linux") {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|b| {
                b.split(|c| *c == 0)
                    .filter(|p| !p.is_empty())
                    .map(|p| String::from_utf8_lossy(p).to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    } else {
        output("ps", &["-o", "command=", "-p", &pid.to_string()])
            .unwrap_or_default()
            .trim()
            .to_string()
    }
}

fn cwd(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    } else {
        let text = output(
            "lsof",
            &["-b", "-w", "-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"],
        )?;
        text.lines()
            .find_map(|l| l.strip_prefix('n'))
            .map(PathBuf::from)
    }
}

/// What a dev server is, from its command line.
fn guess_kind(process: &str, cmdline: &str) -> Option<&'static str> {
    let c = cmdline.to_lowercase();
    const KNOWN: &[(&str, &str)] = &[
        ("vite", "Vite"),
        ("next-server", "Next.js"),
        ("next dev", "Next.js"),
        ("nuxt", "Nuxt"),
        ("astro", "Astro"),
        ("remix", "Remix"),
        ("storybook", "Storybook"),
        ("webpack", "webpack"),
        ("parcel", "Parcel"),
        ("expo", "Expo"),
        ("jupyter", "Jupyter"),
        ("uvicorn", "Uvicorn"),
        ("gunicorn", "Gunicorn"),
        ("hypercorn", "Hypercorn"),
        ("flask", "Flask"),
        ("manage.py runserver", "Django"),
        ("streamlit", "Streamlit"),
        ("http.server", "Python http.server"),
        ("rails", "Rails"),
        ("puma", "Puma"),
        ("hugo", "Hugo"),
        ("jekyll", "Jekyll"),
        ("php -s", "PHP"),
        ("artisan serve", "Laravel"),
        ("spring", "Spring"),
        ("quarkus", "Quarkus"),
        ("dotnet", ".NET"),
        ("wrangler", "Wrangler"),
        ("firebase", "Firebase emulator"),
    ];
    if let Some((_, k)) = KNOWN.iter().find(|(needle, _)| c.contains(needle)) {
        return Some(k);
    }
    let p = process.to_lowercase();
    Some(match p.as_str() {
        "node" | "nodejs" => "Node.js",
        "bun" => "Bun",
        "deno" => "Deno",
        "ruby" => "Ruby",
        "php" | "php-fpm" => "PHP",
        "java" => "Java",
        "beam.smp" => "Erlang/Elixir",
        _ if p.starts_with("python") => "Python",
        "postgres" | "postgresql" => "PostgreSQL",
        "mysqld" | "mariadbd" => "MySQL",
        "redis-server" => "Redis",
        "mongod" => "MongoDB",
        _ => return None,
    })
}

/// Host ports published by Docker containers → container name.
fn docker_ports() -> BTreeMap<u16, String> {
    let mut map = BTreeMap::new();
    let Some(text) = output("docker", &["ps", "--format", "{{.Names}}\t{{.Ports}}"]) else {
        return map;
    };
    for line in text.lines() {
        let Some((name, ports)) = line.split_once('\t') else {
            continue;
        };
        // "0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp"
        for p in ports.split(", ") {
            if let Some(host) = p.split("->").next().filter(|_| p.contains("->"))
                && let Some((_, port)) = split_addr(host)
            {
                map.insert(port, name.to_string());
            }
        }
    }
    map
}

/// The listening ports of this device, one entry per port.
pub fn local() -> Vec<Listener> {
    let home = dirs::home_dir();
    let me = std::process::id();
    let docker = docker_ports();
    let mut by_port: BTreeMap<u16, Listener> = BTreeMap::new();
    for (port, lo, pid, process) in sockets() {
        let e = by_port.entry(port).or_insert_with(|| Listener {
            port,
            local_only: true,
            pid,
            process: process.clone(),
            ..Default::default()
        });
        // Bound to any non-loopback address: reachable from the network.
        e.local_only &= lo;
        if e.pid.is_none() {
            e.pid = pid;
            e.process = process;
        }
    }
    let mut out = Vec::new();
    for (_, mut l) in by_port {
        if let Some(pid) = l.pid {
            let cmdline = command_line(pid);
            l.kind = guess_kind(&l.process, &cmdline).unwrap_or("").to_string();
            let dir = cwd(pid);
            let in_project = dir
                .as_ref()
                .is_some_and(|d| d.as_os_str() != "/" && Some(d) != home.as_ref());
            l.dir = dir.map(
                |d| match home.as_ref().and_then(|h| d.strip_prefix(h).ok()) {
                    Some(rel) => format!("~/{}", rel.display()),
                    None => d.display().to_string(),
                },
            );
            // devcmd itself (service) is not a dev server.
            let devcmd = l.process == "devcmd" || pid == me;
            l.dev = !devcmd && (!l.kind.is_empty() || in_project);
        }
        if let Some(c) = docker.get(&l.port) {
            l.container = Some(c.clone());
            l.dev = true;
            if l.kind.is_empty() {
                l.kind = "Docker".into();
            }
        }
        out.push(l);
    }
    out
}

/// `GET /api/ports` (the request is already authenticated).
pub fn serve(req: Request, own_token: Option<&str>, password: Option<String>) -> Result<()> {
    let Some(client) = crate::build::requester(own_token, password.as_deref()) else {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    };
    let cfg = Config::load().unwrap_or_default();
    if !cfg.allows(ShareKind::Ports, &client) {
        let msg = format!(
            "{} does not share its ports – run `devcmd allow ports` there\n",
            cfg.device_name()
        );
        return req
            .respond(Response::from_string(msg).with_status_code(403))
            .map_err(Into::into);
    }
    crate::audit::record(&client, "ports", "list of services");
    req.respond(Response::from_string(serde_json::to_string(&local())?))
        .map_err(Into::into)
}

fn print(device: &str, host: Option<&str>, slug: Option<&str>, list: &[Listener], all: bool) {
    let shown: Vec<&Listener> = list.iter().filter(|l| all || l.dev).collect();
    println!("\x1b[1m{device}\x1b[0m");
    if shown.is_empty() {
        let hidden = list.len();
        println!(
            "  \x1b[2mno dev servers running{}\x1b[0m",
            if hidden > 0 && !all {
                format!(" ({hidden} other port(s): --all)")
            } else {
                String::new()
            }
        );
        return;
    }
    let what = |l: &Listener| match (&l.container, l.kind.as_str(), l.process.as_str()) {
        (Some(c), _, _) => format!("docker: {c}"),
        (None, "", "") => "?".to_string(),
        (None, "", p) => p.to_string(),
        (None, k, p) if p.is_empty() || k.eq_ignore_ascii_case(p) => k.to_string(),
        (None, k, p) => format!("{k} ({p})"),
    };
    let wl = shown
        .iter()
        .map(|l| what(l).chars().count())
        .max()
        .unwrap_or(4)
        .clamp(4, 28);
    let dl = shown
        .iter()
        .map(|l| l.dir.as_deref().unwrap_or("").chars().count())
        .max()
        .unwrap_or(0)
        .clamp(7, 40);
    println!(
        "  \x1b[2m{:<6} {:<wl$} {:<dl$} REACH\x1b[0m",
        "PORT", "WHAT", "PROJECT"
    );
    for l in shown {
        let w: String = what(l).chars().take(wl).collect();
        let d = l.dir.as_deref().unwrap_or("");
        let d = if d.chars().count() > dl {
            format!(
                "…{}",
                d.chars()
                    .rev()
                    .take(dl - 1)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>()
            )
        } else {
            d.to_string()
        };
        let reach = match (host, slug) {
            (None, _) => format!(
                "http://localhost:{}{}",
                l.port,
                if l.local_only {
                    ""
                } else {
                    "  \x1b[2m(also from the network)\x1b[0m"
                }
            ),
            (Some(h), _) if !l.local_only => format!("http://{h}:{}", l.port),
            (Some(_), Some(s)) => format!(
                "\x1b[2mlocalhost only →\x1b[0m devcmd forward --on {s} {}",
                l.port
            ),
            (Some(_), None) => "localhost only".into(),
        };
        println!("  {:<6} {w:<wl$} {d:<dl$} {reach}", l.port);
    }
}

/// `devcmd ports [--on device|all] [--all]`
pub fn run(on: Option<String>, all: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    let want_all = on.as_deref().is_some_and(|o| o.eq_ignore_ascii_case("all"));
    let is_self = |s: &str| {
        ["self", "this", "local"].contains(&s) || s.eq_ignore_ascii_case(&cfg.device_name())
    };
    if on.is_none() || want_all || on.as_deref().is_some_and(is_self) {
        print(
            &format!("{} (this device)", cfg.device_name()),
            None,
            None,
            &local(),
            all,
        );
        if !want_all {
            return Ok(());
        }
    }
    let peers_list: Vec<crate::config::Peer> = if want_all {
        cfg.peers.clone()
    } else {
        let s = on.as_deref().unwrap_or_default();
        vec![
            cfg.peer(s)
                .cloned()
                .ok_or_else(|| anyhow!("'{s}' is not paired – see `devcmd devices`"))?,
        ]
    };
    let fetch = |cfg: &Config, p: &crate::config::Peer| -> Result<Vec<Listener>> {
        if p.addr.is_empty() {
            bail!("offline");
        }
        let (status, body) = server::http(
            "GET",
            &peers::endpoint(cfg, Some(p)),
            "/api/ports",
            None,
            Duration::from_secs(10),
        )?;
        match status {
            200 => Ok(serde_json::from_str(&body)?),
            404 => bail!("runs an older devcmd – update it (devcmd update --all)"),
            _ => bail!("{}", body.trim()),
        }
    };
    let mut results: Vec<(crate::config::Peer, Result<Vec<Listener>>)> = std::thread::scope(|s| {
        let cfg = &cfg;
        let hs: Vec<_> = peers_list
            .iter()
            .map(|p| (p.clone(), s.spawn(move || fetch(cfg, p))))
            .collect();
        hs.into_iter()
            .map(|(p, h)| (p, h.join().unwrap_or_else(|_| Err(anyhow!("failed")))))
            .collect()
    });
    if results.iter().any(|(_, r)| {
        r.as_ref()
            .is_err_and(|e| e.to_string().contains("reach") || e.to_string() == "offline")
    }) {
        peers::refresh(&mut cfg);
        for (p, r) in results.iter_mut().filter(|(_, r)| r.is_err()) {
            if let Some(fresh) = cfg.peer(&p.id).cloned() {
                *r = fetch(&cfg, &fresh);
                *p = fresh;
            }
        }
    }
    let single = !want_all;
    for (p, r) in results {
        if want_all {
            println!();
        }
        match r {
            Ok(list) => {
                let host = p.addr.rsplit_once(':').map(|(h, _)| h.to_string());
                print(&p.name, host.as_deref(), Some(&p.slug), &list, all);
            }
            Err(e) if single => return Err(e.context(p.name.clone())),
            Err(e) => println!(
                "\x1b[1m{}\x1b[0m\n  \x1b[2m{}\x1b[0m",
                p.name,
                e.to_string().lines().next().unwrap_or("")
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        assert_eq!(split_addr("0.0.0.0:3000"), Some((false, 3000)));
        assert_eq!(split_addr("[::1]:5173"), Some((true, 5173)));
        assert_eq!(split_addr("127.0.0.53%lo:53"), Some((true, 53)));
        assert_eq!(split_addr("*:8080"), Some((false, 8080)));
        assert_eq!(
            guess_kind("node", "node /x/node_modules/.bin/vite"),
            Some("Vite")
        );
        assert_eq!(
            guess_kind("python3", "python3 -m http.server"),
            Some("Python http.server")
        );
        assert_eq!(
            guess_kind("python3.12", "python3.12 app.py"),
            Some("Python")
        );
        assert_eq!(guess_kind("spotify", "spotify"), None);
        // A real listener is found.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        if cfg!(target_os = "linux") && Command::new("ss").arg("-V").output().is_ok() {
            let found = local();
            let me = found
                .iter()
                .find(|x| x.port == port)
                .expect("own port listed");
            assert!(me.local_only);
            assert_eq!(me.pid, Some(std::process::id()));
        }
    }
}
