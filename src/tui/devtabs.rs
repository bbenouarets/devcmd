//! Data of the Docker and Ports tabs: containers of this device and of
//! connected Docker engines, and the listening ports of all devices.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// Compose project (label com.docker.compose.project); empty if none.
    pub project: String,
    /// Compose files of the project (for `up`), as seen by its engine.
    pub compose_files: String,
    pub compose_dir: String,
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

/// Value of `key` in docker's "a=1,b=2" label list.
fn label(labels: &str, key: &str) -> String {
    labels.split(',').find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('='))).unwrap_or_default().to_string()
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
                project: label(&s("Labels"), "com.docker.compose.project"),
                compose_files: label(&s("Labels"), "com.docker.compose.project.config_files"),
                compose_dir: label(&s("Labels"), "com.docker.compose.project.working_dir"),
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
                // Compose projects together, loose containers last.
                list.sort_by(|a, b| a.project.is_empty().cmp(&b.project.is_empty()).then(a.project.cmp(&b.project)).then(b.running().cmp(&a.running())).then(a.name.cmp(&b.name)));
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

// ---------------------------------------------------------------- Run tab

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcKind {
    Build,
    Test,
    Debug,
    Logs,
    Up,
    /// `devcmd dev`: remote dev server with live sync.
    Dev,
    /// A project action (hooks, env, stash, cache).
    Task,
}

impl ProcKind {
    pub fn label(self) -> &'static str {
        match self {
            ProcKind::Build => "build",
            ProcKind::Test => "test",
            ProcKind::Debug => "debug",
            ProcKind::Logs => "logs",
            ProcKind::Up => "up",
            ProcKind::Dev => "dev",
            ProcKind::Task => "task",
        }
    }
}

/// A devcmd command started from the TUI, with its output.
pub struct Proc {
    pub kind: ProcKind,
    pub title: String,
    pub lines: Arc<Mutex<Vec<String>>>,
    /// Set once it ended: the exit code (None: killed by a signal).
    pub exit: Arc<Mutex<Option<Option<i32>>>>,
    pid: u32,
    pub started: Instant,
    pub ended: Arc<Mutex<Option<Instant>>>,
    stops: u8,
    /// `RunFinished` was sent for it (init.lua autocommands).
    pub announced: bool,
}

const MAX_LINES: usize = 20_000;

impl Proc {
    /// Runs this devcmd binary with `args` in `dir`, in its own process group.
    pub fn start(kind: ProcKind, title: String, dir: &Path, args: &[String]) -> Result<Proc, String> {
        let mut cmd = Command::new(crate::util::self_exe());
        cmd.args(args);
        Self::spawn(kind, title, dir, cmd, format!("$ devcmd {}", args.join(" ")))
    }

    /// Runs a shell command (`sh -c`) in `dir` (init.lua: `devcmd.api.shell`).
    pub fn shell(title: String, dir: &Path, command: &str) -> Result<Proc, String> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        Self::spawn(ProcKind::Task, title, dir, cmd, format!("$ {command}"))
    }

    fn spawn(kind: ProcKind, title: String, dir: &Path, mut cmd: Command, first: String) -> Result<Proc, String> {
        use std::os::unix::process::CommandExt;
        let mut child = cmd
            .current_dir(dir)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| e.to_string())?;
        let lines = Arc::new(Mutex::new(vec![first]));
        let exit = Arc::new(Mutex::new(None));
        let ended = Arc::new(Mutex::new(None));
        for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
            let lines = lines.clone();
            std::thread::spawn(move || {
                for chunk in BufReader::new(stream).split(b'\n').map_while(|r| r.ok()) {
                    let text = String::from_utf8_lossy(&chunk);
                    // Progress lines redraw with \r: keep what is shown last.
                    let last = text.rsplit('\r').find(|p| !p.trim().is_empty()).unwrap_or("");
                    let line = crate::util::strip_ansi(last).replace('\t', "    ");
                    if let Ok(mut l) = lines.lock() {
                        l.push(line);
                        if l.len() > MAX_LINES {
                            l.drain(..MAX_LINES / 10);
                        }
                    }
                }
            });
        }
        let pid = child.id();
        let (e2, d2, l2) = (exit.clone(), ended.clone(), lines.clone());
        std::thread::spawn(move || {
            let status = child.wait();
            let code = status.as_ref().ok().and_then(|s| s.code());
            // Let the readers drain first.
            std::thread::sleep(Duration::from_millis(150));
            if let Ok(mut l) = l2.lock() {
                l.push(match code {
                    Some(0) => "✓ done".into(),
                    Some(c) => format!("✗ exit code {c}"),
                    None => "■ stopped".into(),
                });
            }
            *d2.lock().unwrap() = Some(Instant::now());
            *e2.lock().unwrap() = Some(code);
        });
        Ok(Proc { kind, title, lines, exit, pid, started: Instant::now(), ended, stops: 0, announced: false })
    }

    pub fn running(&self) -> bool {
        self.exit.lock().map(|e| e.is_none()).unwrap_or(false)
    }

    pub fn exit_code(&self) -> Option<Option<i32>> {
        *self.exit.lock().unwrap()
    }

    pub fn len(&self) -> usize {
        self.lines.lock().map(|l| l.len()).unwrap_or(0)
    }

    pub fn elapsed(&self) -> Duration {
        self.ended.lock().ok().and_then(|e| *e).unwrap_or_else(Instant::now).duration_since(self.started)
    }

    /// Ctrl-C to the whole group (stops the remote job too); again: kill.
    pub fn stop(&mut self) {
        if !self.running() {
            return;
        }
        let sig = if self.stops == 0 { libc::SIGINT } else { libc::SIGKILL };
        self.stops += 1;
        // SAFETY: plain kill(2) on our own child's process group.
        unsafe {
            libc::kill(-(self.pid as i32), sig);
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if self.running() {
            // SAFETY: see stop().
            unsafe {
                libc::kill(-(self.pid as i32), libc::SIGTERM);
            }
        }
    }
}

/// Log sources of a device: (label, source argument).
pub fn log_sources(cfg: &Config, slug: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let s: crate::logs::Sources = match slug {
        None => crate::logs::list_sources(),
        Some(slug) => {
            let p = cfg.peer(slug).ok_or("not paired")?;
            let (status, body) = crate::server::http("GET", &crate::peers::endpoint(cfg, Some(p)), "/api/logs/sources", None, Duration::from_secs(10)).map_err(|_| format!("{} is not reachable", p.name))?;
            match status {
                200 => serde_json::from_str(&body).map_err(|e| e.to_string())?,
                403 => return Err(format!("{} does not share logs – run `devcmd allow logs` there", p.name)),
                404 => return Err(format!("{} runs an older devcmd – devcmd update --all", p.name)),
                _ => return Err(body.trim().to_string()),
            }
        }
    };
    let mut out = vec![("devcmd service".to_string(), "devcmd".to_string())];
    for c in s.containers {
        let name = c.split_whitespace().next().unwrap_or_default().to_string();
        out.push((format!("docker: {c}"), format!("docker:{name}")));
    }
    for u in s.units {
        out.push((format!("unit: {u}"), format!("unit:{u}")));
    }
    Ok(out)
}

// ---------------------------------------------------------------- Clean tab

/// Folders the Clean tab scans: `[clean] paths`, else usual project folders.
pub fn clean_roots(cfg: &Config, cwd: &Path) -> Vec<PathBuf> {
    if !cfg.clean.paths.is_empty() {
        return cfg.clean.paths.clone();
    }
    let home = dirs::home_dir().unwrap_or_default();
    let found: Vec<PathBuf> = ["Projects", "projects", "code", "Code", "src", "dev", "Developer", "workspace", "Workspace", "repos", "git", "GitHub", "github", "Sites", "work", "Work"].iter().map(|d| home.join(d)).filter(|p| p.is_dir()).collect();
    if found.is_empty() { vec![cwd.to_path_buf()] } else { found }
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
        assert_eq!(list[0].project, "");
        assert_eq!(label("com.docker.compose.project=web,com.docker.compose.service=db", "com.docker.compose.project"), "web");
        assert_eq!(label("com.docker.compose.project.working_dir=/x,com.docker.compose.project=web", "com.docker.compose.project"), "web");
    }
}
