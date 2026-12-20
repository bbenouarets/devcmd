//! Processes devcmd runs for a while (remote jobs, dev servers): each one
//! leads its own process group, recorded in a small file, so a service that
//! was killed or restarted (`devcmd update`) ends what it left behind before
//! starting again – and a memory guard that restarts a dev server that grew
//! too big (`next dev`).

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

/// A process group devcmd started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Leader and process group id.
    pub pid: u32,
    /// Start time of the leader (`ps -o lstart`), against pid reuse.
    pub started: String,
    pub command: String,
}

fn ps(args: &[&str]) -> String {
    Command::new("ps")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

/// When `pid` started, as `ps` shows it; None: not running.
pub fn start_time(pid: u32) -> Option<String> {
    Some(
        ps(&["-o", "lstart=", "-p", &pid.to_string()])
            .trim()
            .to_string(),
    )
    .filter(|s| !s.is_empty())
}

/// (pid, pgid, rss in bytes) of every living process (zombies left out:
/// they are gone, only not collected yet).
fn table() -> Vec<(u32, u32, u64)> {
    parse_table(&ps(&["-A", "-o", "pid=,pgid=,rss=,stat="]))
}

fn parse_table(out: &str) -> Vec<(u32, u32, u64)> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.get(3).is_some_and(|s| s.starts_with('Z')) {
                return None;
            }
            let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
            Some((n(0)? as u32, n(1)? as u32, n(2).unwrap_or(0) * 1024))
        })
        .collect()
}

/// Processes in group `pgid`.
pub fn members(pgid: u32) -> Vec<u32> {
    table()
        .into_iter()
        .filter(|(_, g, _)| *g == pgid)
        .map(|(p, _, _)| p)
        .collect()
}

/// Resident memory of the whole group (the dev server and its workers).
pub fn group_rss(pgid: u32) -> u64 {
    table()
        .into_iter()
        .filter(|(_, g, _)| *g == pgid)
        .map(|(_, _, r)| r)
        .sum()
}

/// SIGTERM to the group, SIGKILL after `grace`.
pub fn kill_group(pgid: u32, grace: Duration) {
    #[cfg(unix)]
    {
        let send = |sig| unsafe {
            // SAFETY: plain kill(2) on a process group devcmd started.
            libc::kill(-(pgid as i32), sig);
        };
        send(libc::SIGTERM);
        let until = Instant::now() + grace;
        while Instant::now() < until && !members(pgid).is_empty() {
            std::thread::sleep(Duration::from_millis(200));
        }
        send(libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = grace;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pgid.to_string()])
            .output();
    }
}

/// Remembers the group `pid` leads in `path`.
pub fn record(path: &Path, pid: u32, command: &str) {
    let r = Record {
        pid,
        started: start_time(pid).unwrap_or_default(),
        command: command.to_string(),
    };
    if let Ok(b) = serde_json::to_vec(&r) {
        let _ = fs::write(path, b);
    }
}

/// Ends the group recorded in `path` if it still runs, and forgets it.
/// Returns what was ended. A pid that now belongs to another process (other
/// start time) is left alone; a group whose leader is gone is still ours –
/// its id cannot be reused while it has members.
pub fn reap(path: &Path) -> Option<Record> {
    let r: Record = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())?;
    let _ = fs::remove_file(path);
    if r.pid <= 1 || members(r.pid).is_empty() {
        return None;
    }
    if let Some(now) = start_time(r.pid)
        && now != r.started
    {
        return None;
    }
    kill_group(r.pid, Duration::from_secs(5));
    Some(r)
}

/// Linux: the direct child gets SIGTERM when the thread that started it ends
/// with the service (a `kill -9` included). The recorded group covers the rest.
pub fn die_with_parent(cmd: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl and getppid are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                if libc::getppid() == 1 {
                    libc::raise(libc::SIGTERM);
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cmd;
}

// ---------------------------------------------------------------- memory

/// `3G`, `512M`, `3.5GB`, `2048` (MB) → bytes.
pub fn parse_size(s: &str) -> Result<u64> {
    let t = s.trim().to_ascii_uppercase();
    let t = t.trim_end_matches('B').trim_end_matches('I');
    let (num, mul) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        Some('T') => (&t[..t.len() - 1], 1 << 40),
        _ => (t, 1 << 20),
    };
    let v: f64 = num
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid size '{s}' (use e.g. 3G or 512M)"))?;
    if v <= 0.0 {
        return Err(anyhow!("invalid size '{s}'"));
    }
    Ok((v * mul as f64) as u64)
}

/// The limit for `spec` on this machine: `auto` is a quarter of the RAM, 2–8 GB.
pub fn resolve_limit(spec: &str) -> Option<u64> {
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("off") || spec == "0" || spec.is_empty() {
        return None;
    }
    if spec.eq_ignore_ascii_case("auto") {
        return Some(auto_limit(crate::sysinfo::stats().mem_total));
    }
    parse_size(spec).ok()
}

pub fn auto_limit(total: u64) -> u64 {
    (total / 4).clamp(2 << 30, 8 << 30)
}

/// NODE_OPTIONS with a V8 heap limit matching `limit` (¾, so the garbage
/// collector works harder before the guard has to step in). None: the user
/// set one already.
pub fn node_options(existing: Option<&str>, script: &str, limit: u64) -> Option<String> {
    if existing.is_some_and(|e| e.contains("max-old-space-size"))
        || script.contains("max-old-space-size")
    {
        return None;
    }
    let flag = format!("--max-old-space-size={}", (limit / 4 * 3) >> 20);
    Some(match existing.map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => format!("{e} {flag}"),
        None => flag,
    })
}

/// After a memory restart: drops Next.js's webpack cache when it grew past
/// 1 GB (a pure cache, rebuilt on demand; the dev server is stopped then).
pub fn trim_next_cache(dir: &Path) -> Option<u64> {
    let cache = dir.join(".next").join("cache").join("webpack");
    let size = crate::build::dir_size(&cache);
    if size < 1 << 30 {
        return None;
    }
    fs::remove_dir_all(&cache).ok()?;
    Some(size)
}

/// Checks a group's memory now and then; tells when it is over the limit.
pub struct MemGuard {
    pub limit: u64,
    pub rss: u64,
    last: Option<Instant>,
}

impl MemGuard {
    pub fn new(limit: u64) -> MemGuard {
        MemGuard {
            limit,
            rss: 0,
            last: None,
        }
    }

    /// Every 3 s: Some(true) over the limit, Some(false) measured, None not yet.
    pub fn check(&mut self, pgid: u32) -> Option<bool> {
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return None;
        }
        self.last = Some(Instant::now());
        self.rss = group_rss(pgid);
        Some(self.rss > self.limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("3G").unwrap(), 3 << 30);
        assert_eq!(parse_size("512m").unwrap(), 512 << 20);
        assert_eq!(parse_size("1.5GB").unwrap(), 3 << 29);
        assert_eq!(parse_size("2048").unwrap(), 2 << 30);
        assert_eq!(parse_size("4GiB").unwrap(), 4 << 30);
        assert!(parse_size("lots").is_err() && parse_size("0").is_err());
        assert_eq!(resolve_limit("off"), None);
        assert_eq!(resolve_limit("1G"), Some(1 << 30));
        assert_eq!(auto_limit(8 << 30), 2 << 30);
        assert_eq!(auto_limit(24 << 30), 6 << 30);
        assert_eq!(auto_limit(128 << 30), 8 << 30);
    }

    #[test]
    fn node_flags() {
        assert_eq!(
            node_options(None, "next dev", 4 << 30).as_deref(),
            Some("--max-old-space-size=3072")
        );
        assert_eq!(
            node_options(Some("--enable-source-maps"), "x", 4 << 30).as_deref(),
            Some("--enable-source-maps --max-old-space-size=3072")
        );
        assert_eq!(
            node_options(Some("--max-old-space-size=8000"), "x", 4 << 30),
            None
        );
        assert_eq!(
            node_options(
                None,
                "NODE_OPTIONS=--max-old-space-size=1 next dev",
                4 << 30
            ),
            None
        );
    }

    #[test]
    fn ps_table() {
        let t = parse_table("  10   10  2048 S\n 11 10 1024 Rs\n 12 10 0 Z\nbad\n");
        assert_eq!(t, vec![(10, 10, 2 << 20), (11, 10, 1 << 20)]);
    }

    #[cfg(unix)]
    #[test]
    fn reaps_a_left_over_group() {
        use std::os::unix::process::CommandExt;
        let dir = std::env::temp_dir().join(format!("devcmd-reap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut child = Command::new("sh")
            .args(["-c", "sleep 30 & sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let waiter = std::thread::spawn(move || child.wait());
        let rec = dir.join("job.json");
        record(&rec, pid, "sleep");
        std::thread::sleep(Duration::from_millis(200));
        assert!(members(pid).len() >= 2);
        // Another start time: the pid was reused, nothing is killed.
        fs::write(
            &rec,
            serde_json::to_vec(&Record {
                pid,
                started: "then".into(),
                command: "x".into(),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(reap(&rec).is_none() && !rec.exists());
        assert!(!members(pid).is_empty());
        record(&rec, pid, "sleep");
        assert!(reap(&rec).is_some());
        let _ = waiter.join();
        assert!(members(pid).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}
