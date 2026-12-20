//! The health of this device: a load history (one sample a minute for the
//! last hour), warnings – low disk space, a CPU at full load for a long time,
//! thermal throttling, a background service that is not running – desktop
//! notifications for them, and room for builds when the disk fills up.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::sysinfo::{Stats, human_bytes};

/// Samples kept: one per minute, one hour.
const KEEP: usize = 60;
/// Full load for this many consecutive samples (minutes) is worth a warning.
const CPU_MINUTES: usize = 10;
const CPU_HIGH: f64 = 0.9;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Sample {
    /// Unix seconds.
    pub t: u64,
    /// CPU utilisation 0–1.
    pub cpu: f32,
    /// Memory in use 0–1.
    pub mem: f32,
    /// Free disk space in bytes.
    pub disk_free: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Warning {
    /// `disk`, `cpu`, `thermal` or `service`.
    pub kind: String,
    pub message: String,
    /// What to do about it.
    pub hint: String,
}

fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("health.json")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The last hour of samples (written by the background service).
pub fn history() -> Vec<Sample> {
    let list: Vec<Sample> = std::fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // Stale samples (service stopped a while ago) are no history of the last hour.
    let since = now().saturating_sub(KEEP as u64 * 60 + 120);
    list.into_iter().filter(|s| s.t >= since).collect()
}

fn save(list: &[Sample]) {
    let p = path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, serde_json::to_string(list).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// Free space below which builds and the user need room (`[clean] warn_free_gb`, default 10 GB).
pub fn low_disk_limit(cfg: &Config) -> u64 {
    cfg.clean.warn_free_gb.unwrap_or(10) as u64 * 1_000_000_000
}

/// Current warnings of this device. `service`: also check the background service
/// (only meaningful on the device itself).
pub fn warnings(st: &Stats, history: &[Sample], service: bool) -> Vec<Warning> {
    let cfg = Config::load().unwrap_or_default();
    let mut out = Vec::new();
    let limit = low_disk_limit(&cfg);
    if limit > 0 && st.disk_total > 0 && st.disk_free < limit {
        out.push(Warning {
            kind: "disk".into(),
            message: format!("only {} disk space left", human_bytes(st.disk_free)),
            hint: "devcmd clean <folder> --caches shows what can go".into(),
        });
    }
    let recent: Vec<&Sample> = history.iter().rev().take(CPU_MINUTES).collect();
    if recent.len() == CPU_MINUTES && recent.iter().all(|s| s.cpu as f64 >= CPU_HIGH) {
        let avg = recent.iter().map(|s| s.cpu as f64).sum::<f64>() / recent.len() as f64;
        out.push(Warning {
            kind: "cpu".into(),
            message: format!("CPU at {:.0} % for {CPU_MINUTES} minutes", avg * 100.0),
            hint: "devcmd top shows what causes it".into(),
        });
    }
    if st.throttled {
        out.push(Warning {
            kind: "thermal".into(),
            message: "the CPU is slowed down because it runs hot".into(),
            hint: "builds take longer here – devcmd build --on auto picks another device".into(),
        });
    }
    if service && !crate::sync::service::running() {
        out.push(Warning {
            kind: "service".into(),
            message: "the background service is not running".into(),
            hint: "sync, sharing and incoming connections are off – devcmd service install".into(),
        });
    }
    out
}

/// The service's health thread: samples every minute, notifies about new
/// warnings (each kind at most every 6 hours) and removes the oldest build
/// workspaces when the disk runs full.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        let mut list = history();
        let mut notified: std::collections::HashMap<String, Instant> =
            std::collections::HashMap::new();
        let mut active: Vec<String> = Vec::new();
        let mut caches_cleared: Option<Instant> = None;
        loop {
            let st = crate::sysinfo::stats();
            list.push(Sample {
                t: now(),
                cpu: st.cpu_share() as f32,
                mem: if st.mem_total > 0 {
                    st.mem_used() as f32 / st.mem_total as f32
                } else {
                    0.0
                },
                disk_free: st.disk_free,
            });
            let excess = list.len().saturating_sub(KEEP);
            list.drain(..excess);
            save(&list);

            let cfg = Config::load().unwrap_or_default();
            let limit = low_disk_limit(&cfg);
            if limit > 0 && st.disk_total > 0 && st.disk_free < limit {
                let (n, bytes) = crate::build::prune_for_space(limit);
                if n > 0 {
                    log(format!(
                        "disk almost full: removed {n} old build workspace(s) of other devices ({})",
                        human_bytes(bytes)
                    ));
                }
                // Tool caches, if allowed – at most every 6 hours (measuring them takes a while).
                if cfg.clean.caches
                    && crate::sysinfo::stats().disk_free < limit
                    && caches_cleared.is_none_or(|t| t.elapsed() > Duration::from_secs(6 * 3600))
                {
                    caches_cleared = Some(Instant::now());
                    let (n, bytes) = crate::clean::clear_caches();
                    if n > 0 {
                        log(format!(
                            "disk almost full: cleared {n} tool cache(s) ({})",
                            human_bytes(bytes)
                        ));
                        crate::notify::send(
                            "devcmd freed disk space",
                            &format!("{} of tool caches cleared", human_bytes(bytes)),
                        );
                    }
                }
            }
            // Disk space is reported by the cleanup thread (with what `clean` could free).
            let now_warnings: Vec<Warning> = warnings(&st, &list, false)
                .into_iter()
                .filter(|w| w.kind != "disk")
                .collect();
            for w in &now_warnings {
                let fresh = !active.contains(&w.kind);
                let quiet = notified
                    .get(&w.kind)
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(6 * 3600));
                if fresh && quiet {
                    log(format!("warning: {} – {}", w.message, w.hint));
                    crate::notify::send(&format!("{}: {}", cfg.device_name(), w.message), &w.hint);
                    notified.insert(w.kind.clone(), Instant::now());
                }
            }
            active = now_warnings.into_iter().map(|w| w.kind).collect();
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

/// CPU of the samples as a text sparkline of at most `width` characters.
pub fn sparkline(samples: &[Sample], width: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if samples.is_empty() || width == 0 {
        return String::new();
    }
    let per = samples.len().div_ceil(width);
    samples
        .chunks(per)
        .map(|c| {
            let v = c
                .iter()
                .map(|s| s.cpu as f64)
                .fold(0.0, f64::max)
                .clamp(0.0, 1.0);
            BARS[((v * 7.0).round() as usize).min(7)]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkline_scales() {
        let s: Vec<Sample> = [0.0, 0.5, 1.0]
            .iter()
            .map(|&c| Sample {
                cpu: c,
                ..Default::default()
            })
            .collect();
        assert_eq!(sparkline(&s, 10), "▁▅█");
        assert_eq!(sparkline(&s, 1).chars().count(), 1);
        assert_eq!(sparkline(&[], 5), "");
    }
}
