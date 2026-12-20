//! Small helpers without a better home.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Random 32 hex-char token. Uses the OS-seeded SipHash keys of `RandomState`
/// (and `/dev/urandom` when available), so no extra crate is required.
pub fn random_token() -> String {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let _ = f.read_exact(&mut bytes);
        }
    }
    for chunk in bytes.chunks_mut(8) {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        let v = h.finish().to_le_bytes();
        for (b, r) in chunk.iter_mut().zip(v) {
            *b ^= r;
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME")
        && !h.is_empty()
    {
        return h;
    }
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let h = h.trim();
        if !h.is_empty() {
            return h.to_string();
        }
    }
    if let Ok(h) = std::env::var("COMPUTERNAME") {
        return h;
    }
    "devcmd".into()
}

/// The primary LAN address of this machine (no packet is sent).
pub fn primary_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((Ipv4Addr::new(10, 254, 254, 254), 9)).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

pub fn is_local_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case(&hostname()) {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || Some(ip) == primary_ip(),
        Err(_) => false,
    }
}

/// Constant-time string comparison for secrets.
pub fn secure_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A repository name is `name` or `group/name`, made of `[A-Za-z0-9._-]`.
pub fn valid_repo_name(name: &str) -> bool {
    let name = name.strip_suffix(".git").unwrap_or(name);
    let parts: Vec<&str> = name.split('/').collect();
    !name.is_empty()
        && parts.len() <= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
}

/// Turns a branch name into something usable as a directory name.
pub fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Normalises a server spec (`host`, `host:port`, `http://host:port/`) into a base URL.
pub fn server_base_url(spec: &str) -> String {
    let spec = spec.trim().trim_end_matches('/');
    if spec.starts_with("http://") || spec.starts_with("https://") {
        spec.to_string()
    } else if spec.contains(':') && !spec.starts_with('[') {
        format!("http://{spec}")
    } else {
        format!("http://{spec}:{}", crate::config::DEFAULT_PORT)
    }
}

/// Extracts `host:port` from an http(s) URL (defaulting the port).
pub fn host_port(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let authority = authority
        .rsplit_once('@')
        .map(|(_, a)| a)
        .unwrap_or(authority);
    if authority
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        Some(authority.to_string())
    } else {
        let port = if scheme == "https" { 443 } else { 80 };
        Some(format!("{authority}:{port}"))
    }
}

/// Offset of local time from UTC at the unix time `ts` in seconds, daylight
/// saving time included (the C library's time zone; no `date` process).
#[cfg(unix)]
pub fn utc_offset_at(ts: i64) -> i64 {
    // SAFETY: `localtime_r` writes only into `tm`, which outlives the call.
    unsafe {
        let t = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i64
        }
    }
}

/// Offset of local time from UTC (Windows: from `date +%z` once, else UTC).
#[cfg(not(unix))]
pub fn utc_offset_at(_ts: i64) -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let sign = if s.starts_with('-') { -1 } else { 1 };
                let digits = s.trim_start_matches(['+', '-']);
                let h: i64 = digits.get(0..2)?.parse().ok()?;
                let m: i64 = digits.get(2..4)?.parse().ok()?;
                Some(sign * (h * 3600 + m * 60))
            })
            .unwrap_or(0)
    })
}

/// `f` for every item at the same time (one thread each), results in order:
/// requests to several devices cost the slowest one, not their sum.
pub fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() < 2 {
        return items.iter().map(&f).collect();
    }
    std::thread::scope(|s| {
        let f = &f;
        let handles: Vec<_> = items.iter().map(|i| s.spawn(move || f(i))).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

/// Local date and time (`2026-12-16`, `18:30`) of a unix timestamp.
pub fn local_datetime(ts: u64) -> (String, String) {
    let t = ts as i64 + utc_offset_at(ts as i64);
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        format!("{y:04}-{m:02}-{d:02}"),
        format!("{:02}:{:02}", secs / 3600, (secs / 60) % 60),
    )
}

/// This devcmd binary (`DEVCMD_EXE` overrides it, for tests).
pub fn self_exe() -> std::path::PathBuf {
    std::env::var_os("DEVCMD_EXE")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| "devcmd".into())
}

/// "~/x" → "$HOME/x".
pub fn expand_tilde(p: &str) -> String {
    match (p.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.display())
        }
        _ => p.to_string(),
    }
}

/// Removes terminal color codes.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn par_map_keeps_order_and_overlaps() {
        let t = std::time::Instant::now();
        let out = par_map(&[3u64, 1, 2], |n| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            n * 10
        });
        assert_eq!(out, [30, 10, 20]);
        assert!(t.elapsed() < std::time::Duration::from_millis(250));
    }

    /// The C library's offset matches `date` (now and half a year ago, across DST).
    #[cfg(unix)]
    #[test]
    fn utc_offset_matches_date() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for ts in [now, now - 182 * 86_400] {
            let flag = if cfg!(target_os = "macos") {
                format!("-r{ts}")
            } else {
                format!("-d@{ts}")
            };
            let out = std::process::Command::new("date")
                .args([flag.as_str(), "+%z"])
                .output()
                .unwrap();
            let z = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let d = z.trim_start_matches(['+', '-']);
            let want = sign
                * (d[0..2].parse::<i64>().unwrap() * 3600 + d[2..4].parse::<i64>().unwrap() * 60);
            assert_eq!(utc_offset_at(ts), want, "{z}");
        }
    }

    #[test]
    fn repo_names() {
        assert!(valid_repo_name("devcmd"));
        assert!(valid_repo_name("team/app.git"));
        assert!(!valid_repo_name("../etc"));
        assert!(!valid_repo_name("a/b/c"));
        assert!(!valid_repo_name(".hidden"));
        assert!(!valid_repo_name(""));
    }

    #[test]
    fn urls() {
        assert_eq!(server_base_url("pc"), "http://pc:9420");
        assert_eq!(server_base_url("pc:1234/"), "http://pc:1234");
        assert_eq!(
            host_port("http://u:p@pc:1234/x.git").as_deref(),
            Some("pc:1234")
        );
        assert_eq!(host_port("http://pc/x").as_deref(), Some("pc:80"));
    }

    #[test]
    fn tokens_are_random() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
