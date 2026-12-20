//! `devcmd top [--on device]`: the processes that use the most CPU on this or
//! another device – what makes a machine slow, without a shell there.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::config::Config;
use crate::peers;
use crate::sysinfo::human_bytes;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Process {
    pub pid: u32,
    /// CPU in percent of one core (can exceed 100 on several cores).
    pub cpu: f64,
    /// Share of memory in percent.
    pub mem: f64,
    /// Resident memory in bytes.
    pub rss: u64,
    pub user: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Top {
    pub device: String,
    pub cpus: u32,
    pub stats: Option<crate::sysinfo::Stats>,
    pub processes: Vec<Process>,
}

/// The `limit` processes with the highest CPU use, from `ps`.
pub fn processes(limit: usize) -> Vec<Process> {
    // Linux' ps truncates user names to 8 characters unless given a width.
    let fmt = if cfg!(target_os = "linux") {
        "pid=,pcpu=,pmem=,rss=,user:24=,comm="
    } else {
        "pid=,pcpu=,pmem=,rss=,user=,comm="
    };
    #[cfg(target_os = "linux")]
    let before = proc_ticks();
    #[cfg(target_os = "linux")]
    std::thread::sleep(Duration::from_millis(500));
    let out = std::process::Command::new("ps")
        .args(["-axo", fmt])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return Vec::new() };
    let own = std::process::id();
    let mut list: Vec<Process> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let cpu = it.next()?.replace(',', ".").parse().ok()?;
            let mem = it.next()?.replace(',', ".").parse().ok()?;
            let rss = it.next()?.parse::<u64>().ok()? * 1024;
            let user = it.next()?.to_string();
            let command = it.collect::<Vec<_>>().join(" ");
            Some(Process {
                pid,
                cpu,
                mem,
                rss,
                user,
                command,
            })
        })
        .filter(|p| p.pid != own && !p.command.ends_with("/ps") && p.command != "ps")
        .collect::<Vec<Process>>();
    // Linux' ps reports the average over the whole lifetime: measure the last half second instead.
    #[cfg(target_os = "linux")]
    {
        let after = proc_ticks();
        // SAFETY: sysconf has no preconditions.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        for p in &mut list {
            p.cpu = match (before.get(&p.pid), after.get(&p.pid)) {
                (Some(a), Some(b)) => b.saturating_sub(*a) as f64 / hz / 0.5 * 100.0,
                _ => 0.0,
            };
        }
    }
    list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.rss.cmp(&a.rss)));
    list.truncate(limit);
    list
}

/// utime + stime of every process, in clock ticks.
#[cfg(target_os = "linux")]
fn proc_ticks() -> std::collections::HashMap<u32, u64> {
    let mut m = std::collections::HashMap::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        // The command may contain spaces: fields start after the last ')'.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            continue;
        };
        let f: Vec<&str> = rest.split_whitespace().collect();
        // rest[0] is the state (field 3); utime and stime are fields 14 and 15.
        if let (Some(u), Some(s)) = (
            f.get(11).and_then(|v| v.parse::<u64>().ok()),
            f.get(12).and_then(|v| v.parse::<u64>().ok()),
        ) {
            m.insert(pid, u + s);
        }
    }
    m
}

pub fn local(limit: usize) -> Top {
    let st = crate::sysinfo::stats();
    Top {
        device: Config::load().map(|c| c.device_name()).unwrap_or_default(),
        cpus: st.cpus,
        stats: Some(st),
        processes: processes(limit),
    }
}

/// `GET /api/top?n=…` for paired devices.
pub fn serve(
    req: Request,
    query: &str,
    own_token: Option<&str>,
    password: Option<String>,
) -> Result<()> {
    if crate::build::requester(own_token, password.as_deref()).is_none() {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    }
    let n = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("n="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(15usize)
        .clamp(1, 100);
    req.respond(Response::from_string(serde_json::to_string(&local(n))?))
        .map_err(Into::into)
}

/// Processes of this device or of `on`.
pub fn fetch(on: Option<&str>, limit: usize) -> Result<Top> {
    let Some(spec) = on.filter(|s| *s != "local") else {
        return Ok(local(limit));
    };
    let mut cfg = Config::load()?;
    let peer = cfg
        .peer(spec)
        .cloned()
        .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    let ep = peers::endpoint(&cfg, Some(&peer));
    let (status, body) = crate::server::http(
        "GET",
        &ep,
        &format!("/api/top?n={limit}"),
        None,
        Duration::from_secs(10),
    )
    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    match status {
        200 => Ok(serde_json::from_str(&body)?),
        404 => bail!(
            "{} runs an older devcmd without `top` – update it (devcmd update --all)",
            peer.name
        ),
        s => bail!("{} answered with HTTP {s}: {}", peer.name, body.trim()),
    }
}

pub fn run(on: Option<String>, limit: usize, watch: bool, machine: bool) -> Result<()> {
    loop {
        let t = fetch(on.as_deref(), limit)?;
        if watch {
            print!("\x1b[2J\x1b[H");
        }
        print(&t, machine);
        if !watch {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn print(t: &Top, machine: bool) {
    if let Some(st) = &t.stats {
        println!(
            "\x1b[1m{}\x1b[0m  CPU {:.0} % (last second)  ·  memory {} / {}  ·  {}",
            t.device,
            st.cpu_share() * 100.0,
            human_bytes(st.mem_used()),
            human_bytes(st.mem_total),
            crate::sysinfo::load_text(st.load, st.cpus)
        );
    }
    println!(
        "\x1b[1m{:>7} {:>6} {:>6} {:>9}  {:<12} COMMAND\x1b[0m",
        "PID", "%CPU", "%MEM", "MEMORY", "USER"
    );
    let div = if machine { t.cpus.max(1) as f64 } else { 1.0 };
    for p in &t.processes {
        let cmd = p.command.rsplit('/').next().unwrap_or(&p.command);
        println!(
            "{:>7} {:>6.1} {:>6.1} {:>9}  {:<12} {}",
            p.pid,
            p.cpu / div,
            p.mem,
            human_bytes(p.rss),
            truncate(&p.user, 12),
            cmd
        );
    }
    if machine {
        println!(
            "\x1b[2m%CPU is the share of the whole device ({} cores), like a task manager\x1b[0m",
            t.cpus
        );
    } else {
        println!(
            "\x1b[2m%CPU is per core: {} cores = up to {} % (--machine: share of the whole device)\x1b[0m",
            t.cpus,
            t.cpus * 100
        );
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}
