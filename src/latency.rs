//! How fast each device answered recently. A busy machine can take seconds
//! for a TLS handshake; timeouts grow with its usual response time instead of
//! counting it as offline (and trying to wake it).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// Longest wait for a device that is known to be slow.
const MAX: Duration = Duration::from_secs(30);

static CACHE: Mutex<Option<BTreeMap<String, u64>>> = Mutex::new(None);

fn path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("latency.json")
}

fn host(addr: &str) -> String {
    addr.rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(addr)
        .trim_matches(['[', ']'])
        .to_string()
}

fn with<R>(f: impl FnOnce(&mut BTreeMap<String, u64>) -> R) -> R {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    });
    f(map)
}

/// Usual response time of the device at `addr` in milliseconds (0: unknown).
pub fn typical(addr: &str) -> u64 {
    with(|m| m.get(&host(addr)).copied().unwrap_or(0))
}

/// Remembers how long a request to `addr` took (smoothed). Written to disk
/// only when it changes noticeably.
pub fn record(addr: &str, took: Duration) {
    let ms = took.as_millis() as u64;
    let key = host(addr);
    let changed = with(|m| {
        let old = m.get(&key).copied().unwrap_or(0);
        let new = if old == 0 { ms } else { (old * 3 + ms) / 4 };
        m.insert(key, new);
        let significant = old == 0 || new.abs_diff(old) * 4 > old.max(200);
        significant.then(|| m.clone())
    });
    if let Some(map) = changed {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_string(&map).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// `base`, or longer for a device that usually answers slowly (five times its
/// usual response time, at most 30 s).
pub fn timeout(addr: &str, base: Duration) -> Duration {
    let usual = Duration::from_millis(typical(addr).saturating_mul(5));
    base.max(usual.min(MAX))
}

/// Whether an error means the device answered too slowly (it is up, but busy)
/// rather than not at all.
pub fn is_slow(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) && !c.to_string().contains("cannot reach")
        })
    }) && !e.to_string().contains("cannot reach")
}

/// The longest timeout for a retry after a slow answer.
pub fn patient() -> Duration {
    MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_ignore_ports() {
        assert_eq!(host("192.168.1.11:9420"), "192.168.1.11");
        assert_eq!(host("[fe80::1]:9420"), "fe80::1");
    }
}
