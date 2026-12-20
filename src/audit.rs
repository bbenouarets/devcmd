//! Audit log: which paired device used the shell, Docker, builds, ports, logs,
//! files or the clipboard of this device, and when (`devcmd audit`).
//!
//! The server appends one JSON line per use to `<data dir>/devcmd/audit.jsonl`;
//! the file is kept below about 2 MB (the newest 5000 lines survive).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config::{Config, unix_now};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const KEEP_LINES: usize = 5000;
/// The same use (device, what, detail) is recorded at most once per minute –
/// a forwarded port or a Docker client opens many connections.
const QUIET: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Entry {
    /// Unix time.
    pub t: u64,
    /// Name of the paired device (at the time).
    pub device: String,
    /// Its id.
    pub peer: String,
    /// shell, docker, ports, builds, logs, files, clipboard
    pub what: String,
    pub detail: String,
}

fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("audit.jsonl")
}

static RECENT: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// Records that the paired device `peer_id` used `what` (nothing for this device itself).
pub fn record(peer_id: &str, what: &str, detail: &str) {
    if peer_id == "local" || peer_id.is_empty() {
        return;
    }
    let key = format!("{peer_id}\u{0}{what}\u{0}{detail}");
    {
        let mut guard = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        let recent = guard.get_or_insert_with(HashMap::new);
        recent.retain(|_, t| t.elapsed() < QUIET);
        if recent.contains_key(&key) {
            return;
        }
        recent.insert(key, Instant::now());
    }
    let cfg = Config::load_raw().unwrap_or_default();
    let device = cfg
        .peers
        .iter()
        .find(|p| p.id == peer_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| format!("unknown {}", &peer_id[..peer_id.len().min(6)]));
    let e = Entry {
        t: unix_now(),
        device,
        peer: peer_id.to_string(),
        what: what.to_string(),
        detail: detail.to_string(),
    };
    let _ = append(&path(), &e);
}

fn append(path: &Path, e: &Entry) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(e)?)?;
    drop(f);
    rotate(path, MAX_BYTES, KEEP_LINES)
}

/// Keeps only the newest `keep` lines once the file grew past `max` bytes.
fn rotate(path: &Path, max: u64, keep: usize) -> Result<()> {
    if fs::metadata(path).map(|m| m.len()).unwrap_or(0) <= max {
        return Ok(());
    }
    let text = fs::read_to_string(path)?;
    let lines: Vec<&str> = text.lines().collect();
    let rest = &lines[lines.len().saturating_sub(keep)..];
    let tmp = path.with_extension("jsonl.tmp");
    fs::write(&tmp, rest.join("\n") + "\n")?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// The service: ends timed shares (`devcmd allow … --for-time`) when their
/// time runs out and removes them from the config file.
pub fn expire_loop(log: fn(String)) {
    std::thread::spawn(move || {
        loop {
            if let Ok(mut cfg) = Config::load_raw()
                && !cfg.timed.is_empty()
            {
                let gone = cfg.expire_shares(unix_now());
                if !gone.is_empty() && cfg.save().is_ok() {
                    for t in gone {
                        let who = if t.peer.is_empty() {
                            "all paired devices".to_string()
                        } else {
                            cfg.peers
                                .iter()
                                .find(|p| p.id == t.peer)
                                .map(|p| p.name.clone())
                                .unwrap_or_else(|| t.peer.clone())
                        };
                        log(format!("share ended: {} for {who} (time limit)", t.what));
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// All entries, oldest first.
pub fn read() -> Vec<Entry> {
    read_from(&path())
}

fn read_from(path: &Path) -> Vec<Entry> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Entries matching the filters, oldest first.
pub fn query(since_secs: Option<u64>, device: Option<&str>, what: Option<&str>) -> Vec<Entry> {
    let from = since_secs
        .map(|s| unix_now().saturating_sub(s))
        .unwrap_or(0);
    let cfg = Config::load_raw().unwrap_or_default();
    // A device may be given by name, slug or id.
    let peer_id = device.and_then(|d| cfg.peer(d).map(|p| p.id.clone()));
    read()
        .into_iter()
        .filter(|e| e.t >= from)
        .filter(|e| match device {
            None => true,
            Some(d) => {
                peer_id.as_deref() == Some(e.peer.as_str()) || e.device.eq_ignore_ascii_case(d)
            }
        })
        .filter(|e| what.is_none_or(|w| e.what.eq_ignore_ascii_case(w)))
        .collect()
}

/// `devcmd app audit`: the newest 200 entries, newest first.
pub fn json() -> serde_json::Value {
    let mut list = read();
    list.reverse();
    list.truncate(200);
    serde_json::to_value(list).unwrap_or_default()
}

fn local_time(t: u64) -> String {
    let (date, time) = crate::util::local_datetime(t);
    format!("{date} {time}")
}

/// `devcmd audit [--since 1d] [--device X] [--what shell] [--json]`
pub fn run(
    since: Option<String>,
    device: Option<String>,
    what: Option<String>,
    json: bool,
) -> Result<()> {
    let since_secs = since
        .as_deref()
        .map(crate::config::parse_for_time)
        .transpose()?;
    let list = query(since_secs, device.as_deref(), what.as_deref());
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!(
            "No use of this device by paired devices recorded{}.",
            since
                .map(|s| format!(" in the last {s}"))
                .unwrap_or_default()
        );
        return Ok(());
    }
    // Show the newest 500.
    let shown = &list[list.len().saturating_sub(500)..];
    println!(
        "\x1b[1m{:<16}  {:<16} {:<10} DETAIL\x1b[0m",
        "TIME", "DEVICE", "WHAT"
    );
    let mut cache: HashMap<u64, String> = HashMap::new();
    for e in shown {
        let minute = e.t / 60 * 60;
        let when = cache
            .entry(minute)
            .or_insert_with(|| local_time(minute))
            .clone();
        println!("{when:<16}  {:<16} {:<10} {}", e.device, e.what, e.detail);
    }
    if list.len() > shown.len() {
        println!(
            "\x1b[2m… {} older entries – narrow it with --since, --device or --what\x1b[0m",
            list.len() - shown.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_newest_lines() {
        let dir = std::env::temp_dir().join(format!("devcmd-audit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p = dir.join("audit.jsonl");
        for i in 0..50 {
            append(
                &p,
                &Entry {
                    t: i,
                    device: "mac".into(),
                    peer: "abc".into(),
                    what: "shell".into(),
                    detail: format!("#{i}"),
                },
            )
            .unwrap();
        }
        // Small limits: rotate down to 10 lines.
        rotate(&p, 100, 10).unwrap();
        let list = read_from(&p);
        assert_eq!(list.len(), 10);
        assert_eq!(list.first().unwrap().t, 40);
        assert_eq!(list.last().unwrap().t, 49);
        // Below the limit nothing changes.
        rotate(&p, 1_000_000, 3).unwrap();
        assert_eq!(read_from(&p).len(), 10);
        fs::remove_dir_all(&dir).unwrap();
    }
}
