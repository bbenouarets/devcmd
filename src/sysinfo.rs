//! Load, memory, disk and network facts about this device (`devcmd status`,
//! `devcmd wake`, reaching devices outside the local network).

use std::net::{Ipv4Addr, UdpSocket};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    /// 1-minute load average.
    pub load: f64,
    /// CPU utilisation, 0.0 – 1.0 (all cores together). Missing from older devcmd.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    pub cpus: u32,
    pub mem_total: u64,
    pub mem_available: u64,
    /// The file system of the home directory.
    pub disk_total: u64,
    pub disk_free: u64,
    /// Seconds since boot.
    pub uptime: u64,
    /// Battery charge in percent (devices with a battery).
    pub battery: Option<u8>,
    /// Runs on battery power right now.
    pub on_battery: bool,
    /// Remote builds, tests and commands running for other devices.
    pub jobs: u32,
    /// The CPU is slowed down because it runs hot.
    pub throttled: bool,
}

impl Stats {
    /// CPU utilisation (0.0 – 1.0). Older devcmd reports only the load
    /// average, which also counts waiting threads – capped at 100 %.
    pub fn cpu_share(&self) -> f64 {
        match self.cpu {
            Some(c) => c.clamp(0.0, 1.0),
            None if self.cpus == 0 => 0.0,
            None => (self.load / self.cpus as f64).min(1.0),
        }
    }
    pub fn mem_used(&self) -> u64 {
        self.mem_total.saturating_sub(self.mem_available)
    }
}

/// Network facts other devices use to find and wake this one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Net {
    /// MAC address of the interface with the primary address (Wake-on-LAN).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    /// All IPv4 addresses except loopback (LAN, VPN, Tailscale …).
    pub addrs: Vec<String>,
}

pub fn stats() -> Stats {
    let mut s = Stats {
        cpus: std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1),
        ..Default::default()
    };
    #[cfg(unix)]
    {
        let mut l = [0f64; 3];
        // SAFETY: getloadavg writes at most 3 doubles into the buffer.
        if unsafe { libc::getloadavg(l.as_mut_ptr(), 3) } >= 1 {
            s.load = l[0];
        }
        if let Some(home) = dirs::home_dir()
            && let Ok(c) = std::ffi::CString::new(home.as_os_str().as_encoded_bytes())
        {
            // SAFETY: statvfs fills the zeroed struct; c is a valid C string.
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 {
                s.disk_total = st.f_blocks as u64 * st.f_frsize as u64;
                s.disk_free = st.f_bavail as u64 * st.f_frsize as u64;
            }
        }
    }
    if cfg!(target_os = "linux") {
        if let Ok(m) = std::fs::read_to_string("/proc/meminfo") {
            let kb = |key: &str| {
                m.lines()
                    .find_map(|l| l.strip_prefix(key))
                    .and_then(|r| r.split_whitespace().next()?.parse::<u64>().ok())
                    .unwrap_or(0)
                    * 1024
            };
            s.mem_total = kb("MemTotal:");
            s.mem_available = kb("MemAvailable:");
        }
        if let Ok(u) = std::fs::read_to_string("/proc/uptime") {
            s.uptime = u
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0) as u64;
        }
    } else if cfg!(target_os = "macos") {
        let sysctl = |k: &str| output("sysctl", &["-n", k]);
        s.mem_total = sysctl("hw.memsize")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        if let Some(vm) = output("vm_stat", &[]) {
            let page: u64 = vm
                .split("page size of ")
                .nth(1)
                .and_then(|r| r.split_whitespace().next()?.parse().ok())
                .unwrap_or(4096);
            let pages = |key: &str| {
                vm.lines()
                    .find_map(|l| l.strip_prefix(key))
                    .and_then(|r| r.trim().trim_end_matches('.').parse::<u64>().ok())
                    .unwrap_or(0)
            };
            s.mem_available = (pages("Pages free:")
                + pages("Pages inactive:")
                + pages("Pages speculative:")
                + pages("Pages purgeable:"))
                * page;
        }
        // "{ sec = 1700000000, usec = 0 } …"
        if let Some(b) = sysctl("kern.boottime").and_then(|v| {
            v.split("sec = ")
                .nth(1)
                .and_then(|r| r.split(',').next()?.trim().parse::<u64>().ok())
        }) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            s.uptime = now.saturating_sub(b);
        }
    }
    s.cpu = cpu_usage();
    s.throttled = throttled();
    (s.battery, s.on_battery) = battery();
    s.jobs = crate::build::running_jobs() as u32;
    s
}

/// Whether the CPU runs slower because of heat: `pmset -g therm` reports a
/// CPU speed limit below 100 (macOS). Linux has no reliable signal – thermal
/// throttle counters of many laptops rise all the time, even when idle.
fn throttled() -> bool {
    cfg!(target_os = "macos")
        && output("pmset", &["-g", "therm"]).is_some_and(|o| {
            o.lines()
                .filter_map(|l| l.split_once("CPU_Speed_Limit"))
                .filter_map(|(_, r)| r.trim_start_matches([' ', '=']).trim().parse::<u32>().ok())
                .any(|v| v < 100)
        })
}

/// (busy, total) CPU ticks since boot, all cores together.
fn cpu_ticks() -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        // "cpu  user nice system idle iowait irq softirq steal …"
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let v: Vec<u64> = stat
            .lines()
            .next()?
            .split_whitespace()
            .skip(1)
            .filter_map(|x| x.parse().ok())
            .collect();
        if v.len() < 4 {
            return None;
        }
        let total: u64 = v.iter().take(8).sum();
        let idle = v[3] + v.get(4).copied().unwrap_or(0);
        Some((total - idle, total))
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = libc::host_cpu_load_info {
            cpu_ticks: [0; libc::CPU_STATE_MAX as usize],
        };
        let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
        // SAFETY: host_statistics fills `count` integers of the struct, which holds exactly that many.
        #[allow(deprecated)]
        let r = unsafe {
            libc::host_statistics(
                libc::mach_host_self(),
                libc::HOST_CPU_LOAD_INFO,
                &mut info as *mut _ as libc::host_info_t,
                &mut count,
            )
        };
        if r != 0 {
            return None;
        }
        let t: Vec<u64> = info.cpu_ticks.iter().map(|&x| x as u64).collect();
        let total: u64 = t.iter().sum();
        Some((total - t[libc::CPU_STATE_IDLE as usize], total))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// CPU utilisation over the last second, like a task manager shows it. A
/// sampler thread measures once a second while the process runs (service,
/// TUI); without a fresh sample (one-shot commands) it measures a quarter
/// second right away.
fn cpu_usage() -> Option<f64> {
    use std::sync::{Mutex, Once};
    use std::time::Instant;
    static LATEST: Mutex<Option<(Instant, f64)>> = Mutex::new(None);
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::Builder::new()
            .name("cpu-sampler".into())
            .spawn(|| {
                let Some(mut prev) = cpu_ticks() else { return };
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let Some(now) = cpu_ticks() else { return };
                    if let Some(v) = share(prev, now)
                        && let Ok(mut l) = LATEST.lock()
                    {
                        *l = Some((Instant::now(), v));
                    }
                    prev = now;
                }
            })
            .ok();
    });
    if let Some((at, v)) = *LATEST.lock().ok()?
        && at.elapsed() < Duration::from_secs(3)
    {
        return Some(v);
    }
    let a = cpu_ticks()?;
    std::thread::sleep(Duration::from_millis(250));
    share(a, cpu_ticks()?)
}

/// Busy share between two (busy, total) tick readings.
fn share(a: (u64, u64), b: (u64, u64)) -> Option<f64> {
    let dt = b.1.saturating_sub(a.1);
    (dt > 0).then(|| (b.0.saturating_sub(a.0) as f64 / dt as f64).clamp(0.0, 1.0))
}

/// "load 1.47 (≈ 7 % of 20 cores)": the load average is a queue length, not a share.
pub fn load_text(load: f64, cpus: u32) -> String {
    if cpus == 0 {
        return format!("load {load:.2}");
    }
    format!(
        "load {load:.2} (≈ {:.0} % of {cpus} cores)",
        (load / cpus as f64 * 100.0).min(999.0)
    )
}

/// (charge in percent, running on battery).
pub fn battery() -> (Option<u8>, bool) {
    if cfg!(target_os = "linux") {
        let mut charge = None;
        let mut discharging = false;
        let mut on_ac = None;
        for e in std::fs::read_dir("/sys/class/power_supply")
            .into_iter()
            .flatten()
            .flatten()
        {
            let p = e.path();
            let read = |f: &str| {
                std::fs::read_to_string(p.join(f))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            match read("type").as_str() {
                "Battery" if read("scope") != "Device" => {
                    if let Ok(c) = read("capacity").parse::<u8>() {
                        charge = Some(c);
                    }
                    discharging |= read("status") == "Discharging";
                }
                "Mains" | "USB" => {
                    if read("online") == "1" {
                        on_ac = Some(true);
                    } else if on_ac.is_none() {
                        on_ac = Some(false);
                    }
                }
                _ => {}
            }
        }
        let on_battery = charge.is_some() && (discharging || on_ac == Some(false));
        (charge, on_battery)
    } else if cfg!(target_os = "macos") {
        // "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=…)\t87%; discharging; …"
        let Some(out) = output("pmset", &["-g", "batt"]) else {
            return (None, false);
        };
        let charge = out
            .lines()
            .find(|l| l.contains("InternalBattery"))
            .and_then(|l| l.split('\t').nth(1)?.split('%').next()?.trim().parse().ok());
        (charge, charge.is_some() && out.contains("'Battery Power'"))
    } else {
        (None, false)
    }
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// IPv4 interfaces (name, address) except loopback.
#[cfg(unix)]
fn interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a list that is walked read-only and freed below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_addr.is_null() && unsafe { (*ifa.ifa_addr).sa_family } as i32 == libc::AF_INET {
            let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
                .to_string_lossy()
                .to_string();
            // Container and VM bridges only lead back to this machine.
            const VIRTUAL: [&str; 9] = [
                "docker", "br-", "veth", "virbr", "vboxnet", "vmnet", "lxc", "cni", "podman",
            ];
            if !ip.is_loopback()
                && !ip.is_link_local()
                && !VIRTUAL.iter().any(|v| name.starts_with(v))
            {
                out.push((name, ip));
            }
        }
        cur = ifa.ifa_next;
    }
    unsafe { libc::freeifaddrs(head) };
    out
}

#[cfg(not(unix))]
fn interfaces() -> Vec<(String, Ipv4Addr)> {
    Vec::new()
}

fn mac_of(iface: &str) -> Option<String> {
    let mac = if cfg!(target_os = "linux") {
        std::fs::read_to_string(format!("/sys/class/net/{iface}/address"))
            .ok()?
            .trim()
            .to_string()
    } else {
        // macOS: "\tether 3c:22:fb:…"
        let out = output("ifconfig", &[iface])?;
        out.lines().find_map(|l| {
            l.trim()
                .strip_prefix("ether ")
                .map(|m| m.trim().to_string())
        })?
    };
    (parse_mac(&mac).is_ok() && mac != "00:00:00:00:00:00").then_some(mac)
}

pub fn net() -> Net {
    let ifs = interfaces();
    let primary = crate::util::primary_ip();
    let mac = ifs
        .iter()
        .find(|(_, ip)| Some(std::net::IpAddr::V4(*ip)) == primary)
        .and_then(|(name, _)| mac_of(name));
    Net {
        mac,
        addrs: ifs.into_iter().map(|(_, ip)| ip.to_string()).collect(),
    }
}

pub fn parse_mac(s: &str) -> Result<[u8; 6]> {
    let parts: Vec<u8> = s
        .split([':', '-'])
        .map(|p| u8::from_str_radix(p, 16))
        .collect::<Result<_, _>>()
        .map_err(|_| anyhow!("invalid MAC address {s:?}"))?;
    parts
        .try_into()
        .map_err(|_| anyhow!("invalid MAC address {s:?}"))
}

/// Sends Wake-on-LAN magic packets for `mac` (broadcast, and to `last_ip`'s
/// subnet broadcast when known).
pub fn send_magic(mac: &str, last_ip: Option<Ipv4Addr>) -> Result<()> {
    let mac = parse_mac(mac)?;
    let mut packet = vec![0xffu8; 6];
    for _ in 0..16 {
        packet.extend_from_slice(&mac);
    }
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = last_ip {
        // Assume a /24 – the common home network.
        let o = ip.octets();
        targets.push(Ipv4Addr::new(o[0], o[1], o[2], 255));
    }
    let mut sent = false;
    for _ in 0..3 {
        for t in &targets {
            for port in [9, 7] {
                sent |= sock.send_to(&packet, (*t, port)).is_ok();
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !sent {
        bail!("could not send the wake-up packet");
    }
    Ok(())
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn human_uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_share_and_load() {
        assert_eq!(share((100, 1000), (150, 1100)), Some(0.5));
        assert_eq!(share((100, 1000), (100, 1000)), None);
        assert_eq!(load_text(1.47, 20), "load 1.47 (≈ 7 % of 20 cores)");
        assert_eq!(load_text(2.0, 0), "load 2.00");
        // The sampler takes over after its first second: two calls agree with a 1 s window.
        let first = cpu_usage();
        std::thread::sleep(Duration::from_millis(1300));
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(first.is_some());
            assert!(cpu_usage().is_some_and(|v| (0.0..=1.0).contains(&v)));
        }
    }

    #[test]
    fn mac_and_stats() {
        assert_eq!(
            parse_mac("3c:22:FB:01:02:0a").unwrap(),
            [0x3c, 0x22, 0xfb, 1, 2, 0x0a]
        );
        assert!(parse_mac("3c:22:fb").is_err());
        let s = stats();
        assert!(s.cpus >= 1);
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_uptime(90061), "1d 1h");
    }
}
