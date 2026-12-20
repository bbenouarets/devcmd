//! Docker management on this device's engine and the connected ones
//! (`devcmd docker connect`): listings and parsers for the TUI's Docker tool,
//! and `devcmd docker stats|df|prune|volume` for engines of paired devices
//! without a docker context (`--on <device>`).

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::build::sh_quote;
use crate::config::Config;
use crate::dockerx::Engine;

/// Image of the helper containers for volume backups, restores and listings.
pub const HELPER: &str = "alpine";
/// Label of the helper containers (they are started with `--rm`).
pub const HELPER_LABEL: &str = "devcmd-helper=1";

/// A Docker engine as the TUI reaches it: this device's, or a connected one
/// served on a local socket by the background service.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Eng {
    pub name: String,
    /// Paired device (None: this device).
    pub slug: Option<String>,
    /// Socket of a connected engine (None: the local engine).
    pub host: Option<PathBuf>,
}

impl Eng {
    /// This device's engine and every connected one.
    pub fn all(cfg: &Config) -> Vec<Eng> {
        let mut out = vec![Eng {
            name: format!("{} (this device)", cfg.device_name()),
            slug: None,
            host: None,
        }];
        for slug in &cfg.docker.connect {
            let name = cfg
                .peer(slug)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| slug.clone());
            out.push(Eng {
                name,
                slug: Some(slug.clone()),
                host: Some(crate::tunnel::docker_sock_path(slug)),
            });
        }
        out
    }

    pub fn is_local(&self) -> bool {
        self.host.is_none()
    }

    /// `docker` (with `-H` for a connected engine), stdin closed.
    pub fn docker(&self) -> Command {
        let mut c = Command::new("docker");
        if let Some(h) = &self.host {
            c.arg("-H").arg(format!("unix://{}", h.display()));
        }
        c.stdin(Stdio::null());
        c
    }

    /// The same as a shell command line prefix (for `sh -c`).
    pub fn shell(&self) -> String {
        match &self.host {
            Some(h) => format!("docker -H {}", sh_quote(&format!("unix://{}", h.display()))),
            None => "docker".into(),
        }
    }

    /// `docker args…` as argv for running in the terminal.
    pub fn argv(&self, args: &[&str]) -> Vec<String> {
        let mut v = vec!["docker".to_string()];
        if let Some(h) = &self.host {
            v.extend(["-H".to_string(), format!("unix://{}", h.display())]);
        }
        v.extend(args.iter().map(|a| a.to_string()));
        v
    }

    /// `docker args…` with a timeout: stdout, or the first line of stderr.
    pub fn run(&self, args: &[&str], secs: u64) -> Result<String, String> {
        if self.host.as_ref().is_some_and(|h| !h.exists()) {
            return Err("socket missing – is the devcmd service running?".into());
        }
        let mut c = self.docker();
        c.args(args);
        output_timeout(c, Duration::from_secs(secs))
    }
}

/// Runs `cmd`, gives up after `timeout` (a remote engine may hang): stdout,
/// or the first line of stderr.
pub fn output_timeout(cmd: Command, timeout: Duration) -> Result<String, String> {
    output_both(cmd, timeout).map(|(out, _)| out)
}

/// Like [`output_timeout`], with stdout and stderr (`docker logs` writes both).
pub fn output_both(mut cmd: Command, timeout: Duration) -> Result<(String, String), String> {
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(out)) if out.status.success() => Ok((
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )),
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("failed")
                .trim();
            Err(line
                .trim_start_matches("Error response from daemon: ")
                .to_string())
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            // SAFETY: plain kill(2) of our own child.
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            Err("timed out".into())
        }
    }
}

/// Runs `f` for every engine in parallel; rows of all, and one error per failed engine.
pub fn per_engine<T: Send>(
    engines: &[Eng],
    f: impl Fn(&Eng) -> Result<Vec<T>, String> + Sync,
) -> (Vec<T>, Vec<String>) {
    let results: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = engines.iter().map(|e| s.spawn(|| f(e))).collect();
        hs.into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("failed".into())))
            .collect()
    });
    let mut all = Vec::new();
    let mut errors = Vec::new();
    for (e, r) in engines.iter().zip(results) {
        match r {
            Ok(v) => all.extend(v),
            Err(err) => errors.push(format!("{}: {err}", e.name)),
        }
    }
    (all, errors)
}

fn json_lines(out: &str) -> impl Iterator<Item = Value> + '_ {
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(x) => x.to_string(),
    }
}

// ---------------------------------------------------------------- images

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Image {
    pub eng: Eng,
    pub id: String,
    pub repo: String,
    pub tag: String,
    pub size: String,
    pub created: String,
    /// Containers using it (`docker image ls` counts them).
    pub containers: u32,
}

impl Image {
    pub fn dangling(&self) -> bool {
        self.repo == "<none>"
    }

    /// `repo:tag`, or the id for dangling images.
    pub fn name(&self) -> String {
        match (self.dangling(), self.tag.as_str()) {
            (true, _) => self.id.clone(),
            (false, "<none>") => self.repo.clone(),
            _ => format!("{}:{}", self.repo, self.tag),
        }
    }
}

pub fn parse_images(out: &str, eng: &Eng) -> Vec<Image> {
    json_lines(out)
        .map(|v| Image {
            eng: eng.clone(),
            id: s(&v, "ID")
                .trim_start_matches("sha256:")
                .chars()
                .take(12)
                .collect(),
            repo: s(&v, "Repository"),
            tag: s(&v, "Tag"),
            size: s(&v, "Size"),
            created: s(&v, "CreatedSince"),
            containers: s(&v, "Containers").parse().unwrap_or(0),
        })
        .collect()
}

pub fn images(e: &Eng) -> Result<Vec<Image>, String> {
    e.run(&["image", "ls", "--format", "{{json .}}"], 15)
        .map(|o| parse_images(&o, e))
}

// ---------------------------------------------------------------- volumes

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Volume {
    pub eng: Eng,
    pub name: String,
    pub driver: String,
    /// "1.2GB", or "" if unknown.
    pub size: String,
    /// Containers using it.
    pub links: u32,
    pub mountpoint: String,
    pub labels: String,
}

impl Volume {
    pub fn anonymous(&self) -> bool {
        self.labels.contains("com.docker.volume.anonymous")
            || (self.name.len() == 64 && self.name.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

fn volume_of(v: &Value, eng: &Eng) -> Volume {
    let na = |x: String| if x == "N/A" { String::new() } else { x };
    Volume {
        eng: eng.clone(),
        name: s(v, "Name"),
        driver: s(v, "Driver"),
        size: na(s(v, "Size")),
        links: s(v, "Links").parse().unwrap_or(0),
        mountpoint: s(v, "Mountpoint"),
        labels: s(v, "Labels"),
    }
}

/// The volumes of `docker system df -v --format json` (with sizes and links).
pub fn parse_df_volumes(out: &str, eng: &Eng) -> Vec<Volume> {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let mut list: Vec<Volume> = v
        .get("Volumes")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().map(|x| volume_of(x, eng)).collect())
        .unwrap_or_default();
    list.sort_by(|a, b| a.anonymous().cmp(&b.anonymous()).then(a.name.cmp(&b.name)));
    list
}

pub fn volumes(e: &Eng) -> Result<Vec<Volume>, String> {
    match e.run(&["system", "df", "-v", "--format", "{{json .}}"], 30) {
        Ok(o) => Ok(parse_df_volumes(&o, e)),
        // Older engines: without sizes.
        Err(_) => e
            .run(&["volume", "ls", "--format", "{{json .}}"], 15)
            .map(|o| json_lines(&o).map(|v| volume_of(&v, e)).collect()),
    }
}

// ---------------------------------------------------------------- networks

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Network {
    pub eng: Eng,
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub internal: bool,
    pub subnet: String,
    pub gateway: String,
    /// Connected containers: (name, IPv4 address).
    pub containers: Vec<(String, String)>,
}

impl Network {
    /// bridge, host and none cannot be removed.
    pub fn builtin(&self) -> bool {
        ["bridge", "host", "none"].contains(&self.name.as_str())
    }
}

/// `docker network inspect` output (an array).
pub fn parse_networks(out: &str, eng: &Eng) -> Vec<Network> {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let mut list: Vec<Network> = v
        .as_array()
        .map(|a| {
            a.iter()
                .map(|n| {
                    let ipam = n.pointer("/IPAM/Config/0").cloned().unwrap_or(Value::Null);
                    let mut containers: Vec<(String, String)> = n
                        .get("Containers")
                        .and_then(|c| c.as_object())
                        .map(|m| {
                            m.values()
                                .map(|c| (s(c, "Name"), s(c, "IPv4Address")))
                                .collect()
                        })
                        .unwrap_or_default();
                    containers.sort();
                    Network {
                        eng: eng.clone(),
                        id: s(n, "Id").chars().take(12).collect(),
                        name: s(n, "Name"),
                        driver: s(n, "Driver"),
                        scope: s(n, "Scope"),
                        internal: n.get("Internal").and_then(|x| x.as_bool()).unwrap_or(false),
                        subnet: s(&ipam, "Subnet"),
                        gateway: s(&ipam, "Gateway"),
                        containers,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by(|a, b| b.builtin().cmp(&a.builtin()).then(a.name.cmp(&b.name)));
    list
}

pub fn networks(e: &Eng) -> Result<Vec<Network>, String> {
    let ids = e.run(&["network", "ls", "-q"], 15)?;
    let mut args = vec!["network", "inspect"];
    args.extend(ids.split_whitespace());
    if args.len() == 2 {
        return Ok(Vec::new());
    }
    e.run(&args, 15).map(|o| parse_networks(&o, e))
}

// ---------------------------------------------------------------- system

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DfRow {
    pub kind: String,
    pub total: String,
    pub active: String,
    pub size: String,
    pub reclaimable: String,
}

pub fn parse_df(out: &str) -> Vec<DfRow> {
    json_lines(out)
        .map(|v| DfRow {
            kind: s(&v, "Type"),
            total: s(&v, "TotalCount"),
            active: s(&v, "Active"),
            size: s(&v, "Size"),
            reclaimable: s(&v, "Reclaimable"),
        })
        .collect()
}

/// Disk usage and facts of one engine.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct System {
    pub eng: Eng,
    pub df: Vec<DfRow>,
    /// (label, value) from `docker info`.
    pub info: Vec<(String, String)>,
}

pub fn parse_info(out: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let mem = v
        .get("MemTotal")
        .and_then(|m| m.as_u64())
        .map(crate::sysinfo::human_bytes)
        .unwrap_or_default();
    [
        ("Name", s(&v, "Name")),
        ("Version", s(&v, "ServerVersion")),
        ("OS", s(&v, "OperatingSystem")),
        ("Kernel", s(&v, "KernelVersion")),
        ("Arch", s(&v, "Architecture")),
        ("CPUs", s(&v, "NCPU")),
        ("Memory", mem),
        ("Storage", s(&v, "Driver")),
        ("Root dir", s(&v, "DockerRootDir")),
        (
            "Containers",
            format!(
                "{} ({} running, {} paused, {} stopped)",
                s(&v, "Containers"),
                s(&v, "ContainersRunning"),
                s(&v, "ContainersPaused"),
                s(&v, "ContainersStopped")
            ),
        ),
        ("Images", s(&v, "Images")),
    ]
    .into_iter()
    .filter(|(_, x)| !x.is_empty())
    .map(|(k, x)| (k.to_string(), x))
    .collect()
}

pub fn system(e: &Eng) -> Result<Vec<System>, String> {
    let df = parse_df(&e.run(&["system", "df", "--format", "{{json .}}"], 30)?);
    let info = e
        .run(&["info", "--format", "{{json .}}"], 15)
        .map(|o| parse_info(&o))
        .unwrap_or_default();
    Ok(vec![System {
        eng: e.clone(),
        df,
        info,
    }])
}

// ---------------------------------------------------------------- stats

/// One `docker stats --no-stream` sample of a container.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stat {
    /// Short id (12 characters).
    pub id: String,
    pub name: String,
    pub cpu: f64,
    pub mem: u64,
    pub mem_limit: u64,
    pub mem_pct: f64,
    pub net_rx: u64,
    pub net_tx: u64,
    pub blk_read: u64,
    pub blk_write: u64,
    pub pids: u32,
}

/// "66.72MiB", "1.33GB", "512B", "0B" → bytes.
pub fn parse_size(t: &str) -> u64 {
    let t = t.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (n, unit) = t.split_at(split);
    let n: f64 = n.parse().unwrap_or(0.0);
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024f64.powi(4),
        _ => 1.0,
    };
    (n * mult) as u64
}

fn pair(t: &str) -> (u64, u64) {
    let (a, b) = t.split_once('/').unwrap_or((t, ""));
    (parse_size(a), parse_size(b))
}

pub fn parse_stats(out: &str) -> Vec<Stat> {
    json_lines(out)
        .map(|v| {
            let pct = |k: &str| s(&v, k).trim_end_matches('%').parse().unwrap_or(0.0);
            let (mem, mem_limit) = pair(&s(&v, "MemUsage"));
            let (net_rx, net_tx) = pair(&s(&v, "NetIO"));
            let (blk_read, blk_write) = pair(&s(&v, "BlockIO"));
            Stat {
                id: s(&v, "ID").chars().take(12).collect(),
                name: s(&v, "Name"),
                cpu: pct("CPUPerc"),
                mem,
                mem_limit,
                mem_pct: pct("MemPerc"),
                net_rx,
                net_tx,
                blk_read,
                blk_write,
                pids: s(&v, "PIDs").parse().unwrap_or(0),
            }
        })
        .collect()
}

pub fn stats(e: &Eng) -> Result<Vec<Stat>, String> {
    e.run(&["stats", "--no-stream", "--format", "{{json .}}"], 15)
        .map(|o| parse_stats(&o))
}

/// `values` as a line of block characters, scaled to `max` (or their maximum).
pub fn sparkline(values: &[f64], width: usize, max: Option<f64>) -> String {
    const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let vals = &values[values.len().saturating_sub(width)..];
    let top = max
        .unwrap_or_else(|| vals.iter().cloned().fold(0.0, f64::max))
        .max(f64::EPSILON);
    let mut out: String = vals
        .iter()
        .map(|v| BARS[((v / top).clamp(0.0, 1.0) * 8.0).round() as usize])
        .collect();
    if vals.iter().all(|v| *v <= 0.0) {
        out = "▁".repeat(vals.len());
    }
    out
}

// ---------------------------------------------------------------- inspect

/// Environment variables whose names suggest a secret.
pub fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    [
        "PASS",
        "SECRET",
        "TOKEN",
        "KEY",
        "CREDENTIAL",
        "AUTH",
        "PRIVATE",
        "DSN",
        "COOKIE",
        "SALT",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// `NAME=value` with the value masked if the name looks like a secret.
pub fn mask_env(kv: &str) -> String {
    match kv.split_once('=') {
        Some((k, v)) if secret_name(k) && !v.is_empty() => format!("{k}=••••••"),
        _ => kv.to_string(),
    }
}

/// `docker inspect` JSON with secret environment values masked, pretty-printed.
pub fn masked_json(out: &str) -> String {
    let mut v: Value = match serde_json::from_str(out.trim()) {
        Ok(v) => v,
        Err(_) => return out.to_string(),
    };
    if let Some(arr) = v.as_array_mut() {
        for item in arr {
            if let Some(Value::Array(env)) = item.pointer_mut("/Config/Env") {
                for e in env.iter_mut() {
                    if let Value::String(kv) = e {
                        *kv = mask_env(kv);
                    }
                }
            }
        }
    }
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| out.to_string())
}

/// Key facts of `docker inspect <container>`: "# heading" and "key\tvalue" lines.
pub fn container_facts(out: &str) -> String {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let c = v.get(0).unwrap_or(&Value::Null);
    let p = |ptr: &str| {
        c.pointer(ptr).map(|x| match x {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            x => x.to_string(),
        })
    };
    let mut o = String::new();
    let mut f = |k: &str, v: String| {
        if !v.is_empty() {
            o.push_str(&format!("{k}\t{v}\n"));
        }
    };
    f(
        "name",
        p("/Name")
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_string(),
    );
    f(
        "id",
        p("/Id").unwrap_or_default().chars().take(12).collect(),
    );
    f("image", p("/Config/Image").unwrap_or_default());
    f("state", p("/State/Status").unwrap_or_default());
    f("health", p("/State/Health/Status").unwrap_or_default());
    f(
        "started",
        p("/State/StartedAt")
            .unwrap_or_default()
            .chars()
            .take(19)
            .collect::<String>()
            .replace('T', " "),
    );
    f(
        "exit code",
        p("/State/ExitCode")
            .filter(|x| x != "0")
            .unwrap_or_default(),
    );
    f("restart", {
        let name = p("/HostConfig/RestartPolicy/Name").unwrap_or_default();
        let n = p("/HostConfig/RestartPolicy/MaximumRetryCount").unwrap_or_default();
        if name == "on-failure" && n != "0" {
            format!("{name}:{n}")
        } else {
            name
        }
    });
    f(
        "restarts",
        p("/RestartCount").filter(|x| x != "0").unwrap_or_default(),
    );
    let cmd = |ptr: &str| {
        c.pointer(ptr)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .map(|x| x.as_str().unwrap_or_default().to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    };
    f("entrypoint", cmd("/Config/Entrypoint"));
    f("command", cmd("/Config/Cmd"));
    f("workdir", p("/Config/WorkingDir").unwrap_or_default());
    f("user", p("/Config/User").unwrap_or_default());
    f(
        "project",
        p("/Config/Labels/com.docker.compose.project").unwrap_or_default(),
    );
    f(
        "service",
        p("/Config/Labels/com.docker.compose.service").unwrap_or_default(),
    );
    o.push_str("# ports\n");
    if let Some(ports) = c
        .pointer("/NetworkSettings/Ports")
        .and_then(|x| x.as_object())
    {
        for (cport, binds) in ports {
            let hosts: Vec<String> = binds
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|b| format!("{}:{}", s(b, "HostIp"), s(b, "HostPort")))
                        .collect()
                })
                .unwrap_or_default();
            o.push_str(&format!(
                "{cport}\t{}\n",
                if hosts.is_empty() {
                    "not published".into()
                } else {
                    hosts.join(", ")
                }
            ));
        }
    }
    o.push_str("# mounts\n");
    for m in c
        .get("Mounts")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        let src = if s(m, "Type") == "volume" {
            s(m, "Name")
        } else {
            s(m, "Source")
        };
        let rw = if m.get("RW").and_then(|x| x.as_bool()).unwrap_or(true) {
            ""
        } else {
            " (read-only)"
        };
        o.push_str(&format!(
            "{}\t{src} → {}{rw}\n",
            s(m, "Type"),
            s(m, "Destination")
        ));
    }
    o.push_str("# networks\n");
    if let Some(nets) = c
        .pointer("/NetworkSettings/Networks")
        .and_then(|x| x.as_object())
    {
        for (name, n) in nets {
            o.push_str(&format!("{name}\t{}\n", s(n, "IPAddress")));
        }
    }
    o.push_str("# environment\n");
    for e in c
        .pointer("/Config/Env")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        let kv = mask_env(e.as_str().unwrap_or_default());
        let (k, v) = kv.split_once('=').unwrap_or((&kv, ""));
        o.push_str(&format!("{k}\t{v}\n"));
    }
    o
}

/// Key facts of `docker image inspect`.
pub fn image_facts(out: &str) -> String {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
    let c = v.get(0).unwrap_or(&Value::Null);
    let mut o = String::new();
    let list = |ptr: &str| {
        c.pointer(ptr)
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .map(|x| x.as_str().unwrap_or_default().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let mut f = |k: &str, v: String| {
        if !v.is_empty() {
            o.push_str(&format!("{k}\t{v}\n"));
        }
    };
    f(
        "id",
        s(c, "Id")
            .trim_start_matches("sha256:")
            .chars()
            .take(12)
            .collect(),
    );
    f("tags", list("/RepoTags").join(", "));
    f("digests", list("/RepoDigests").join(", "));
    f(
        "size",
        c.get("Size")
            .and_then(|x| x.as_u64())
            .map(crate::sysinfo::human_bytes)
            .unwrap_or_default(),
    );
    f(
        "created",
        s(c, "Created")
            .chars()
            .take(19)
            .collect::<String>()
            .replace('T', " "),
    );
    f(
        "platform",
        format!("{}/{}", s(c, "Os"), s(c, "Architecture"))
            .trim_matches('/')
            .to_string(),
    );
    f("entrypoint", list("/Config/Entrypoint").join(" "));
    f("command", list("/Config/Cmd").join(" "));
    f(
        "workdir",
        c.pointer("/Config/WorkingDir")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
    );
    f(
        "ports",
        c.pointer("/Config/ExposedPorts")
            .and_then(|x| x.as_object())
            .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
            .unwrap_or_default(),
    );
    f(
        "layers",
        c.pointer("/RootFS/Layers")
            .and_then(|x| x.as_array())
            .map(|a| a.len().to_string())
            .unwrap_or_default(),
    );
    o.push_str("# environment\n");
    for e in list("/Config/Env") {
        let kv = mask_env(&e);
        let (k, v) = kv.split_once('=').unwrap_or((&kv, ""));
        o.push_str(&format!("{k}\t{v}\n"));
    }
    if let Some(labels) = c
        .pointer("/Config/Labels")
        .and_then(|x| x.as_object())
        .filter(|m| !m.is_empty())
    {
        o.push_str("# labels\n");
        for (k, v) in labels {
            o.push_str(&format!("{k}\t{}\n", v.as_str().unwrap_or_default()));
        }
    }
    o
}

/// `docker image history --format json` as a table: size, age, instruction.
pub fn history_table(out: &str) -> String {
    let mut o = String::new();
    for v in json_lines(out) {
        let by = s(&v, "CreatedBy")
            .replace("/bin/sh -c #(nop) ", "")
            .replace("/bin/sh -c ", "RUN ");
        o.push_str(&format!(
            "{:>9}  {:<14}  {}\n",
            s(&v, "Size"),
            s(&v, "CreatedSince"),
            by.trim()
        ));
    }
    o
}

/// A table whose columns are separated by runs of spaces (`docker top`), with
/// columns as wide as their widest cell; the last column keeps its spaces.
pub fn realign(out: &str) -> String {
    let header = out.lines().next().unwrap_or_default();
    // Column starts: where the header's words begin.
    let starts: Vec<usize> = header
        .char_indices()
        .filter(|(i, c)| !c.is_whitespace() && (*i == 0 || header[..*i].ends_with("  ")))
        .map(|(i, _)| i)
        .collect();
    let rows: Vec<Vec<String>> = out
        .lines()
        .map(|l| {
            starts
                .iter()
                .enumerate()
                .map(|(k, &a)| {
                    let b = starts.get(k + 1).copied().unwrap_or(l.len()).min(l.len());
                    l.get(a.min(l.len())..b)
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                })
                .collect()
        })
        .collect();
    let widths: Vec<usize> = (0..starts.len())
        .map(|k| rows.iter().map(|r| r[k].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(k, c)| {
                    if k + 1 == r.len() {
                        c.clone()
                    } else {
                        format!("{c:<w$}", w = widths[k])
                    }
                })
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Published ports of `docker ps`' Ports column: (host port, container port/proto), unique.
pub fn published_ports(ports: &str) -> Vec<(u16, String)> {
    let mut out: Vec<(u16, String)> = Vec::new();
    for p in ports.split(", ") {
        if let Some((host, cport)) = p.split_once("->")
            && let Some((_, hp)) = host.rsplit_once(':')
            && let Ok(hp) = hp.parse::<u16>()
            && !out.iter().any(|(h, _)| *h == hp)
        {
            out.push((hp, cport.to_string()));
        }
    }
    out
}

// ---------------------------------------------------------------- prune

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Prune {
    /// Stopped containers
    Containers,
    /// Dangling images (with --unused: every image no container uses)
    Images,
    /// Unused anonymous volumes (with --unused: named ones too)
    Volumes,
    /// Networks no container uses
    Networks,
    /// Build cache (with --unused: all of it)
    Cache,
    /// docker system prune: containers, networks, dangling images, build cache (volumes are kept)
    All,
}

impl Prune {
    pub fn describe(self, unused: bool) -> &'static str {
        match (self, unused) {
            (Prune::Containers, _) => "all stopped containers",
            (Prune::Images, false) => "dangling images",
            (Prune::Images, true) => "every image no container uses",
            (Prune::Volumes, false) => "unused anonymous volumes",
            (Prune::Volumes, true) => "every unused volume, named ones too – their data is lost",
            (Prune::Networks, _) => "networks no container uses",
            (Prune::Cache, false) => "dangling build cache",
            (Prune::Cache, true) => "the whole build cache",
            (Prune::All, false) => {
                "stopped containers, unused networks, dangling images and dangling build cache"
            }
            (Prune::All, true) => {
                "stopped containers, unused networks, every unused image and the whole build cache"
            }
        }
    }
}

/// Arguments of `docker … prune` (always `-f`: devcmd asks itself).
pub fn prune_args(what: Prune, unused: bool, filters: &[String]) -> Vec<String> {
    let mut a: Vec<String> = match what {
        Prune::Containers => vec!["container".into(), "prune".into()],
        Prune::Images => vec!["image".into(), "prune".into()],
        Prune::Volumes => vec!["volume".into(), "prune".into()],
        Prune::Networks => vec!["network".into(), "prune".into()],
        Prune::Cache => vec!["builder".into(), "prune".into()],
        Prune::All => vec!["system".into(), "prune".into()],
    };
    a.push("-f".into());
    if unused
        && matches!(
            what,
            Prune::Images | Prune::Volumes | Prune::Cache | Prune::All
        )
    {
        a.push("-a".into());
    }
    for f in filters {
        a.extend(["--filter".into(), f.clone()]);
    }
    a
}

// ---------------------------------------------------------------- volume helpers

/// `docker run` arguments that write a volume as tar.gz to stdout.
pub fn backup_args(volume: &str) -> Vec<String> {
    let mut a = helper_run(&format!("{volume}:/data:ro"), false);
    a.extend(["tar", "czf", "-", "-C", "/data", "."].map(String::from));
    a
}

/// `docker run` arguments that unpack a tar.gz from stdin into a volume
/// (`replace`: empty it first).
pub fn restore_args(volume: &str, replace: bool) -> Vec<String> {
    let mut a = helper_run(&format!("{volume}:/data"), true);
    let script = if replace {
        "find /data -mindepth 1 -delete && tar xzf - -C /data"
    } else {
        "tar xzf - -C /data"
    };
    a.extend(["sh".to_string(), "-c".into(), script.into()]);
    a
}

/// `docker run` arguments that list a volume's files with sizes (two levels).
pub fn files_args(volume: &str) -> Vec<String> {
    let mut a = helper_run(&format!("{volume}:/data:ro"), false);
    a.extend([
        "sh".to_string(),
        "-c".into(),
        "cd /data && du -ah -d 2 . 2>/dev/null | sort -k2 | head -500".into(),
    ]);
    a
}

fn helper_run(mount: &str, stdin: bool) -> Vec<String> {
    let mut a: Vec<String> = vec!["run".into(), "--rm".into()];
    if stdin {
        a.push("-i".into());
    }
    a.extend([
        "--label".into(),
        HELPER_LABEL.into(),
        "--network".into(),
        "none".into(),
        "-v".into(),
        mount.into(),
        HELPER.into(),
    ]);
    a
}

// ---------------------------------------------------------------- CLI

/// Engines for `--on`: none → this device; "all" → this device and every connected engine.
fn open_engines(cfg: &Config, on: &[String]) -> Result<Vec<Engine>> {
    if on.is_empty() {
        return Ok(vec![Engine::open(cfg, None)?]);
    }
    let mut out = Vec::new();
    for d in on {
        if d == "all" {
            out.push(Engine::open(cfg, None)?);
            for slug in &cfg.docker.connect {
                out.push(Engine::open(cfg, Some(slug))?);
            }
        } else {
            out.push(Engine::open(cfg, Some(d))?);
        }
    }
    Ok(out)
}

/// `devcmd docker stats [--on D…] [--watch]`: CPU, memory, network and disk I/O of the running containers.
pub fn stats_cli(on: Vec<String>, watch: bool) -> Result<()> {
    let cfg = Config::load()?;
    let engines = open_engines(&cfg, &on)?;
    loop {
        let mut rows: Vec<(String, Stat)> = Vec::new();
        let mut errors = Vec::new();
        for e in &engines {
            match e.output(&["stats", "--no-stream", "--format", "{{json .}}"]) {
                Ok(o) => rows.extend(parse_stats(&o).into_iter().map(|s| (e.name.clone(), s))),
                Err(err) => errors.push(format!("{err:#}")),
            }
        }
        if watch {
            print!("\x1b[2J\x1b[H");
        }
        let multi = engines.len() > 1;
        let hb = crate::sysinfo::human_bytes;
        println!(
            "{}{:<28} {:>7} {:>21} {:>6} {:>19} {:>19} {:>5}",
            if multi {
                format!("{:<14} ", "DEVICE")
            } else {
                String::new()
            },
            "CONTAINER",
            "CPU",
            "MEMORY",
            "MEM",
            "NET rx/tx",
            "BLOCK r/w",
            "PIDS"
        );
        for (dev, s) in &rows {
            println!(
                "{}{:<28} {:>6.1}% {:>21} {:>5.1}% {:>19} {:>19} {:>5}",
                if multi {
                    format!("{:<14} ", truncate(dev, 14))
                } else {
                    String::new()
                },
                truncate(&s.name, 28),
                s.cpu,
                format!("{} / {}", hb(s.mem), hb(s.mem_limit)),
                s.mem_pct,
                format!("{} / {}", hb(s.net_rx), hb(s.net_tx)),
                format!("{} / {}", hb(s.blk_read), hb(s.blk_write)),
                s.pids
            );
        }
        if rows.is_empty() {
            println!("no running containers");
        }
        for e in &errors {
            eprintln!("\x1b[33m!\x1b[0m {e}");
        }
        if !watch {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// `devcmd docker df [--on D…]`: disk usage per engine.
pub fn df_cli(on: Vec<String>) -> Result<()> {
    let cfg = Config::load()?;
    for e in open_engines(&cfg, &on)? {
        println!("\x1b[1m{}\x1b[0m", e.name);
        let rows = parse_df(&e.output(&["system", "df", "--format", "{{json .}}"])?);
        println!(
            "  {:<14} {:>7} {:>7} {:>10} {:>18}",
            "TYPE", "TOTAL", "ACTIVE", "SIZE", "RECLAIMABLE"
        );
        for r in rows {
            println!(
                "  {:<14} {:>7} {:>7} {:>10} {:>18}",
                r.kind, r.total, r.active, r.size, r.reclaimable
            );
        }
    }
    Ok(())
}

/// `devcmd docker prune <what…> [--unused] [--filter F] [--on D] [--yes]`.
pub fn prune_cli(
    on: Option<String>,
    what: Vec<Prune>,
    unused: bool,
    filters: Vec<String>,
    yes: bool,
) -> Result<()> {
    let cfg = Config::load()?;
    let e = Engine::open(&cfg, on.as_deref())?;
    let what = if what.is_empty() {
        vec![Prune::All]
    } else {
        what
    };
    let list: Vec<&str> = what.iter().map(|w| w.describe(unused)).collect();
    let filter = if filters.is_empty() {
        String::new()
    } else {
        format!(" matching {}", filters.join(", "))
    };
    crate::dockerx::confirm(
        &format!("This removes {}{filter} on {}", list.join("; "), e.name),
        yes,
    )?;
    for w in what {
        let args = prune_args(w, unused, &filters);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = e.output(&refs)?;
        let last = out
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("nothing to remove");
        println!("\x1b[32m✓\x1b[0m {}: {last}", args[..2].join(" "));
    }
    Ok(())
}

fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (d, h) = crate::util::local_datetime(now);
    format!("{}-{}", d.replace('-', ""), h.replace(':', ""))
}

/// `devcmd docker volume backup <volume> [-o file] [--on D]`: the volume as tar.gz here.
pub fn volume_backup(on: Option<String>, volume: String, out: Option<PathBuf>) -> Result<()> {
    let cfg = Config::load()?;
    let e = Engine::open(&cfg, on.as_deref())?;
    e.output(&["volume", "inspect", "--format", "{{.Name}}", &volume])
        .map_err(|_| anyhow!("no volume {volume} on {}", e.name))?;
    let path = out.unwrap_or_else(|| PathBuf::from(format!("{volume}-{}.tar.gz", stamp())));
    let mut f = File::create(&path).with_context(|| path.display().to_string())?;
    let mut child = e
        .docker()
        .args(backup_args(&volume))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("docker is not installed here")?;
    let mut src = child.stdout.take().unwrap();
    let n = std::io::copy(&mut src, &mut f);
    let res = child.wait_with_output()?;
    if !res.status.success() || n.is_err() {
        let _ = std::fs::remove_file(&path);
        bail!(
            "backup of {volume} on {} failed: {}",
            e.name,
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    f.flush()?;
    eprintln!(
        "\x1b[32m✓\x1b[0m {volume} on {} → {} \x1b[2m({})\x1b[0m",
        e.name,
        path.display(),
        crate::sysinfo::human_bytes(n.unwrap_or(0))
    );
    Ok(())
}

/// `devcmd docker volume restore <volume> <file> [--replace] [--on D] [--yes]`.
pub fn volume_restore(
    on: Option<String>,
    volume: String,
    file: PathBuf,
    replace: bool,
    yes: bool,
) -> Result<()> {
    let cfg = Config::load()?;
    let e = Engine::open(&cfg, on.as_deref())?;
    let mut f = File::open(&file).with_context(|| file.display().to_string())?;
    let exists = e
        .output(&["volume", "inspect", "--format", "{{.Name}}", &volume])
        .is_ok();
    let what = match (exists, replace) {
        (false, _) => format!(
            "This creates the volume {volume} on {} from {}",
            e.name,
            file.display()
        ),
        (true, true) => format!(
            "This REPLACES the contents of {volume} on {} with {}",
            e.name,
            file.display()
        ),
        (true, false) => format!(
            "This unpacks {} into {volume} on {} (files with the same name are overwritten)",
            file.display(),
            e.name
        ),
    };
    crate::dockerx::confirm(&what, yes)?;
    let mut child = e
        .docker()
        .args(restore_args(&volume, replace))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("docker is not installed here")?;
    let mut input = child.stdin.take().unwrap();
    std::io::copy(&mut f, &mut input).context("the helper container stopped reading")?;
    drop(input);
    let res = child.wait_with_output()?;
    if !res.status.success() {
        bail!(
            "restore into {volume} on {} failed: {}",
            e.name,
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    eprintln!(
        "\x1b[32m✓\x1b[0m {} restored into {volume} on {}",
        file.display(),
        e.name
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_stats() {
        assert_eq!(parse_size("512B"), 512);
        assert_eq!(parse_size("1.5kB"), 1500);
        assert_eq!(parse_size("66.72MiB"), (66.72 * 1048576.0) as u64);
        assert_eq!(parse_size("2GiB"), 2 << 30);
        assert_eq!(parse_size("0B"), 0);
        let out = r#"{"BlockIO":"50.9MB / 1.33GB","CPUPerc":"12.50%","Container":"7f45","ID":"7f45359f03df","MemPerc":"0.21%","MemUsage":"66.72MiB / 30.49GiB","Name":"db","NetIO":"82.3MB / 61.3MB","PIDs":"6"}"#;
        let s = &parse_stats(out)[0];
        assert_eq!(
            (s.name.as_str(), s.id.as_str(), s.pids),
            ("db", "7f45359f03df", 6)
        );
        assert!(
            (s.cpu - 12.5).abs() < 1e-9 && s.net_rx == 82_300_000 && s.blk_write == 1_330_000_000
        );
        assert_eq!(sparkline(&[0.0, 50.0, 100.0], 10, Some(100.0)), " ▄█");
        assert_eq!(sparkline(&[0.0, 0.0], 10, None), "▁▁");
        assert_eq!(sparkline(&[1.0, 2.0, 3.0, 4.0], 2, None).chars().count(), 2);
    }

    #[test]
    fn listings_parse() {
        let e = Eng {
            name: "x".into(),
            ..Default::default()
        };
        let imgs = parse_images(
            r#"{"Containers":"1","CreatedSince":"3 days ago","ID":"84962f84a57f","Repository":"postgres","Size":"439MB","Tag":"17-alpine"}
{"Containers":"0","CreatedSince":"1 day ago","ID":"sha256:abcdef1234567890","Repository":"<none>","Size":"1MB","Tag":"<none>"}"#,
            &e,
        );
        assert_eq!(imgs[0].name(), "postgres:17-alpine");
        assert_eq!(imgs[0].containers, 1);
        assert!(imgs[1].dangling() && imgs[1].name() == "abcdef123456");

        let vols = parse_df_volumes(
            r#"{"Images":[],"Volumes":[{"Driver":"local","Labels":"com.docker.volume.anonymous=","Links":"0","Name":"62d82e2618df23303970bfff79935d8ec06910e227153f36a9599c7ae8bfc1e3","Size":"10kB"},{"Driver":"local","Labels":"","Links":"2","Name":"pgdata","Size":"1.083GB"}]}"#,
            &e,
        );
        assert_eq!(vols[0].name, "pgdata");
        assert_eq!((vols[0].links, vols[0].size.as_str()), (2, "1.083GB"));
        assert!(vols[1].anonymous());

        let nets = parse_networks(
            r#"[{"Name":"app_default","Id":"d6fd36b50f2e1111","Driver":"bridge","Scope":"local","Internal":false,"IPAM":{"Config":[{"Subnet":"172.18.0.0/16","Gateway":"172.18.0.1"}]},"Containers":{"abc":{"Name":"web","IPv4Address":"172.18.0.2/16"}}},
               {"Name":"bridge","Id":"1","Driver":"bridge","Scope":"local","Internal":false,"IPAM":{"Config":[]},"Containers":{}}]"#,
            &e,
        );
        assert_eq!(nets[0].name, "bridge");
        assert!(nets[0].builtin());
        assert_eq!(nets[1].subnet, "172.18.0.0/16");
        assert_eq!(
            nets[1].containers,
            vec![("web".to_string(), "172.18.0.2/16".to_string())]
        );

        let df = parse_df(
            r#"{"Active":"2","Reclaimable":"10.16GB (67%)","Size":"15.08GB","TotalCount":"47","Type":"Images"}"#,
        );
        assert_eq!(
            (df[0].kind.as_str(), df[0].reclaimable.as_str()),
            ("Images", "10.16GB (67%)")
        );
        let info = parse_info(
            r#"{"Name":"box","ServerVersion":"29.1","NCPU":20,"MemTotal":32742281216,"Containers":2,"ContainersRunning":1,"ContainersPaused":0,"ContainersStopped":1}"#,
        );
        assert!(
            info.contains(&("CPUs".into(), "20".into()))
                && info.iter().any(|(k, v)| k == "Memory" && v.contains("GB"))
        );
        let top = "PID                 USER                COMMAND\n2863077             root                nginx: master process nginx -g daemon off;";
        assert_eq!(
            realign(top),
            "PID      USER  COMMAND\n2863077  root  nginx: master process nginx -g daemon off;"
        );
        assert_eq!(
            published_ports(
                "0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp, 127.0.0.1:8080->80/tcp, 9000/tcp"
            ),
            vec![(5432, "5432/tcp".into()), (8080, "80/tcp".into())]
        );
    }

    #[test]
    fn secrets_are_masked() {
        assert_eq!(
            mask_env("POSTGRES_PASSWORD=hunter2"),
            "POSTGRES_PASSWORD=••••••"
        );
        assert_eq!(mask_env("API_TOKEN=x"), "API_TOKEN=••••••");
        assert_eq!(mask_env("PATH=/usr/bin"), "PATH=/usr/bin");
        let inspect = r#"[{"Name":"/db","Id":"0123456789abcdef","Config":{"Image":"postgres:17","Env":["POSTGRES_PASSWORD=hunter2","LANG=C"],"Cmd":["postgres"]},"State":{"Status":"running","Health":{"Status":"healthy"}},"HostConfig":{"RestartPolicy":{"Name":"unless-stopped","MaximumRetryCount":0}},"NetworkSettings":{"Ports":{"5432/tcp":[{"HostIp":"0.0.0.0","HostPort":"5432"}]},"Networks":{"bridge":{"IPAddress":"172.17.0.2"}}},"Mounts":[{"Type":"volume","Name":"pgdata","Destination":"/var/lib/postgresql/data","RW":true}]}]"#;
        let facts = container_facts(inspect);
        for want in [
            "name\tdb",
            "image\tpostgres:17",
            "health\thealthy",
            "restart\tunless-stopped",
            "5432/tcp\t0.0.0.0:5432",
            "volume\tpgdata → /var/lib/postgresql/data",
            "POSTGRES_PASSWORD\t••••••",
            "LANG\tC",
        ] {
            assert!(facts.contains(want), "{want}: {facts}");
        }
        assert!(!facts.contains("hunter2") && !masked_json(inspect).contains("hunter2"));
        assert!(masked_json(inspect).contains("LANG=C"));
    }

    #[test]
    fn command_lines() {
        assert_eq!(
            prune_args(Prune::Containers, true, &[]),
            ["container", "prune", "-f"]
        );
        assert_eq!(
            prune_args(Prune::Images, true, &["label=devcmd-test=1".into()]),
            [
                "image",
                "prune",
                "-f",
                "-a",
                "--filter",
                "label=devcmd-test=1"
            ]
        );
        assert_eq!(
            prune_args(Prune::Volumes, false, &[]),
            ["volume", "prune", "-f"]
        );
        assert_eq!(
            prune_args(Prune::All, false, &[]),
            ["system", "prune", "-f"]
        );
        assert!(
            !prune_args(Prune::All, true, &[]).contains(&"--volumes".to_string()),
            "system prune never removes volumes"
        );
        let b = backup_args("pg");
        assert!(
            b.starts_with(&["run".into(), "--rm".into()])
                && b.contains(&"pg:/data:ro".to_string())
                && b.ends_with(&["-C".into(), "/data".into(), ".".into()])
        );
        let r = restore_args("pg", true);
        assert!(
            r.contains(&"-i".to_string())
                && r.contains(&"pg:/data".to_string())
                && r.last()
                    .unwrap()
                    .starts_with("find /data -mindepth 1 -delete")
        );
        assert_eq!(
            restore_args("pg", false).last().unwrap(),
            "tar xzf - -C /data"
        );
        let e = Eng {
            name: "mac".into(),
            slug: Some("mac".into()),
            host: Some("/run/d s/mac.sock".into()),
        };
        assert_eq!(e.shell(), "docker -H 'unix:///run/d s/mac.sock'");
        assert_eq!(
            e.argv(&["ps"]),
            ["docker", "-H", "unix:///run/d s/mac.sock", "ps"]
        );
    }
}
