//! Data of the Docker and Ports tabs: containers of this device and of
//! connected Docker engines, and the listening ports of all devices.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::config::Config;
use crate::ports::Listener;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// Device name ("this device" for the local engine).
    pub device: String,
    /// Socket of a connected remote engine (`devcmd docker connect`); None: local.
    pub host: Option<PathBuf>,
    pub id: String,
    pub name: String,
    pub image: String,
    /// running, exited, paused, created, …
    pub state: String,
    pub status: String,
    pub ports: String,
}

impl Container {
    pub fn running(&self) -> bool {
        self.state == "running"
    }

    /// `docker` with `-H` for remote engines.
    pub fn docker(&self) -> Command {
        docker_cmd(self.host.as_ref())
    }
}

fn docker_cmd(host: Option<&PathBuf>) -> Command {
    let mut c = Command::new("docker");
    if let Some(h) = host {
        c.arg("-H").arg(format!("unix://{}", h.display()));
    }
    c.stdin(Stdio::null());
    c
}

/// Runs `cmd`, gives up after `timeout` (a remote engine may hang).
pub fn output_timeout(mut cmd: Command, timeout: Duration) -> Result<String, String> {
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).to_string()),
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim().to_string())
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            let _ = Command::new("kill").arg(pid.to_string()).status();
            Err("timed out".into())
        }
    }
}

fn parse_ps(out: &str, device: &str, host: Option<&PathBuf>) -> Vec<Container> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .map(|v| {
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
            Container {
                device: device.to_string(),
                host: host.cloned(),
                id: s("ID"),
                name: s("Names"),
                image: s("Image"),
                state: s("State").to_lowercase(),
                status: s("Status"),
                ports: s("Ports"),
            }
        })
        .collect()
}

pub fn docker_installed() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|d| d.join("docker").is_file())
}

/// All containers (also stopped ones); per engine an error if it failed.
pub fn containers(cfg: &Config) -> (Vec<Container>, Vec<String>) {
    if !docker_installed() {
        return (Vec::new(), vec!["Docker CLI not installed".into()]);
    }
    let mut engines: Vec<(String, Option<PathBuf>)> = vec![(format!("{} (this device)", cfg.device_name()), None)];
    for slug in &cfg.docker.connect {
        let name = cfg.peer(slug).map(|p| p.name.clone()).unwrap_or_else(|| slug.clone());
        engines.push((name, Some(crate::tunnel::docker_sock_path(slug))));
    }
    let results: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = engines
            .iter()
            .map(|(name, host)| {
                s.spawn(move || {
                    if host.as_ref().is_some_and(|h| !h.exists()) {
                        return Err("socket missing – is the devcmd service running?".to_string());
                    }
                    let mut c = docker_cmd(host.as_ref());
                    c.args(["ps", "-a", "--format", "{{json .}}"]);
                    output_timeout(c, Duration::from_secs(8)).map(|out| parse_ps(&out, name, host.as_ref()))
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("failed".into()))).collect()
    });
    let mut all = Vec::new();
    let mut errors = Vec::new();
    for ((name, _), r) in engines.iter().zip(results) {
        match r {
            Ok(mut list) => {
                list.sort_by(|a, b| b.running().cmp(&a.running()).then(a.name.cmp(&b.name)));
                all.extend(list);
            }
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    (all, errors)
}

/// Last lines of a container's log (stdout and stderr).
pub fn container_logs(c: &Container) -> Result<String, String> {
    let mut cmd = c.docker();
    cmd.args(["logs", "--tail", "300", "--timestamps", "--", &c.id]);
    // docker logs writes the container's stderr to stderr: merge both.
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
    if !child.status.success() {
        return Err(String::from_utf8_lossy(&child.stderr).trim().to_string());
    }
    let mut text = String::from_utf8_lossy(&child.stdout).to_string();
    let err = String::from_utf8_lossy(&child.stderr);
    if !err.is_empty() {
        // Interleave by timestamp so both streams read in order.
        let mut lines: Vec<&str> = text.lines().chain(err.lines()).collect();
        lines.sort_by(|a, b| a.split(' ').next().cmp(&b.split(' ').next()));
        text = lines.join("\n");
    }
    Ok(text)
}

#[derive(Debug, Clone)]
pub struct PortRow {
    pub device: String,
    /// Paired device (None: this device).
    pub slug: Option<String>,
    pub l: Listener,
}

impl PortRow {
    pub fn what(&self) -> String {
        self.l.container.as_ref().map(|c| format!("docker: {c}")).or_else(|| (!self.l.kind.is_empty()).then(|| self.l.kind.clone())).or_else(|| (!self.l.process.is_empty()).then(|| self.l.process.clone())).unwrap_or_else(|| "–".into())
    }
}

/// Listening ports of this device and of all paired devices that share them.
pub fn ports(cfg: &Config) -> (Vec<PortRow>, Vec<String>) {
    let mut rows: Vec<PortRow> = crate::ports::local().into_iter().map(|l| PortRow { device: cfg.device_name(), slug: None, l }).collect();
    let peers: Vec<_> = cfg.peers.iter().filter(|p| !p.addr.is_empty()).cloned().collect();
    let results: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = peers
            .iter()
            .map(|p| {
                s.spawn(move || -> Result<Vec<Listener>, String> {
                    let (status, body) = crate::server::http("GET", &crate::peers::endpoint(cfg, Some(p)), "/api/ports", None, Duration::from_secs(5)).map_err(|_| "not reachable".to_string())?;
                    match status {
                        200 => serde_json::from_str(&body).map_err(|e| e.to_string()),
                        404 => Err("runs an older devcmd".into()),
                        403 => Err("does not share ports (devcmd allow ports there)".into()),
                        _ => Err(body.trim().to_string()),
                    }
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("failed".into()))).collect()
    });
    let mut errors = Vec::new();
    for (p, r) in peers.iter().zip(results) {
        match r {
            Ok(list) => rows.extend(list.into_iter().map(|l| PortRow { device: p.name.clone(), slug: Some(p.slug.clone()), l })),
            Err(e) => errors.push(format!("{}: {e}", p.name)),
        }
    }
    (rows, errors)
}

/// Opens `url` in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    let cmd = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(cmd).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ()).map_err(|e| format!("{cmd}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_parsing() {
        let out = r#"{"Command":"\"docker-entrypoint.s…\"","ID":"abc123","Image":"postgres:16","Names":"db","Ports":"0.0.0.0:5432->5432/tcp","State":"running","Status":"Up 2 hours"}
{"ID":"def","Image":"redis","Names":"cache","Ports":"","State":"exited","Status":"Exited (0) 3 days ago"}"#;
        let list = parse_ps(out, "linux", None);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "db");
        assert!(list[0].running());
        assert!(!list[1].running());
    }
}
