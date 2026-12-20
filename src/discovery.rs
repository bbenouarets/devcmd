//! Zero-configuration discovery of devcmd servers via mDNS / DNS-SD.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

pub const SERVICE_TYPE: &str = "_devcmd._tcp.local.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    pub name: String,
    pub host: String,
    pub addr: String,
    pub port: u16,
    pub auth: bool,
    /// Device id of the announcing installation (empty for old versions).
    pub id: String,
}

impl Discovered {
    pub fn url(&self) -> String {
        format!("http://{}:{}", self.addr, self.port)
    }
}

// One mDNS daemon per process for the long-lived users (the server's
// announcement, the service's browser): every daemon wakes up for every mDNS
// packet on the network, so two of them doubled the idle wakeups.
struct Shared {
    daemon: Option<ServiceDaemon>,
    users: usize,
}
static SHARED: std::sync::Mutex<Shared> = std::sync::Mutex::new(Shared {
    daemon: None,
    users: 0,
});

fn acquire() -> Result<ServiceDaemon> {
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let daemon = match &s.daemon {
        Some(d) => d.clone(),
        None => ServiceDaemon::new()?,
    };
    s.daemon = Some(daemon.clone());
    s.users += 1;
    Ok(daemon)
}

fn release() {
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    s.users = s.users.saturating_sub(1);
    if s.users == 0
        && let Some(d) = s.daemon.take()
    {
        let _ = d.shutdown();
    }
}

/// The local server's announcement; dropping it says goodbye on the network.
pub struct Announcement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Drop for Announcement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        release();
    }
}

/// Announces the local server. Keep the returned announcement while serving.
pub fn announce(name: &str, port: u16, auth: bool, id: Option<&str>) -> Result<Announcement> {
    let host = format!("{}.local.", crate::util::hostname());
    let props = [
        ("v", env!("CARGO_PKG_VERSION")),
        ("auth", if auth { "1" } else { "0" }),
        ("id", id.unwrap_or("")),
    ];
    let info =
        ServiceInfo::new(SERVICE_TYPE, name, &host, "", port, &props[..])?.enable_addr_auto();
    let fullname = info.get_fullname().to_string();
    let daemon = acquire()?;
    if let Err(e) = daemon.register(info) {
        release();
        return Err(e.into());
    }
    Ok(Announcement { daemon, fullname })
}

/// Browses the network for `timeout` and returns all servers found.
pub fn discover(timeout: Duration) -> Result<Vec<Discovered>> {
    let daemon = ServiceDaemon::new()?;
    let rx = daemon.browse(SERVICE_TYPE)?;
    let deadline = Instant::now() + timeout;
    let mut found = BTreeMap::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(svc)) => {
                let d = to_discovered(&svc);
                found.insert(d.name.clone(), d);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.shutdown();
    Ok(found.into_values().collect())
}

fn to_discovered(svc: &mdns_sd::ResolvedService) -> Discovered {
    let full = svc.get_fullname();
    let name = mdns_sd::instance_name_unescaped(full);
    let name = name
        .strip_suffix(&format!(".{SERVICE_TYPE}"))
        .unwrap_or(&name)
        .to_string();
    let addrs: Vec<_> = svc.get_addresses_v4().into_iter().collect();
    let addr = best_address(&addrs)
        .map(|a| a.to_string())
        .unwrap_or_else(|| svc.get_hostname().trim_end_matches('.').to_string());
    Discovered {
        name,
        host: svc.get_hostname().trim_end_matches('.').to_string(),
        addr,
        port: svc.get_port(),
        auth: svc.get_property_val_str("auth") != Some("0"),
        id: svc.get_property_val_str("id").unwrap_or("").to_string(),
    }
}

/// Long-running browser for the background service: collects announcements
/// without blocking, so peers are found again after they change their address.
pub struct Browser {
    daemon: ServiceDaemon,
    rx: mdns_sd::Receiver<ServiceEvent>,
}

impl Browser {
    /// Browses on the process's shared daemon (see [`announce`]).
    pub fn new() -> Result<Self> {
        let daemon = acquire()?;
        match daemon.browse(SERVICE_TYPE) {
            Ok(rx) => Ok(Self { daemon, rx }),
            Err(e) => {
                release();
                Err(e.into())
            }
        }
    }

    /// Announcements received since the last call.
    pub fn poll(&self) -> Vec<Discovered> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            if let ServiceEvent::ServiceResolved(svc) = ev {
                out.push(to_discovered(&svc));
            }
        }
        out
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        release();
    }
}

/// Picks the address most likely reachable from here: hosts often announce
/// several (Docker bridges, VPNs…), so prefer the one sharing our subnet.
fn best_address(addrs: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    let own = match crate::util::primary_ip() {
        Some(std::net::IpAddr::V4(ip)) => Some(ip),
        _ => None,
    };
    let score = |a: &Ipv4Addr| -> u32 {
        let common = own
            .map(|o| (u32::from(*a) ^ u32::from(o)).leading_zeros())
            .unwrap_or(0);
        let virtual_net = a.octets()[0] == 172 && (17..=31).contains(&a.octets()[1])
            || a.is_loopback()
            || a.is_link_local();
        common * 2 + if virtual_net { 0 } else { 1 }
    };
    let mut sorted = addrs.to_vec();
    sorted.sort();
    sorted.into_iter().max_by_key(score)
}
