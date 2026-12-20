//! `devcmd t3 link <device>`: links T3 Code here with T3 Code on a paired
//! device, over `devcmd t3 proxy`.
//!
//! A link in T3 Code (*Link* in its Connections) signs this T3 Code in to the
//! other one with a pairing code from there, at an https address its Node
//! trusts. devcmd does every step: it turns the proxy on on both devices,
//! trusts each one's proxy CA on the other, has T3 Code there issue a link
//! pairing code (`POST /api/auth/pairing-token`, `purpose: "peer-link"`) and
//! asks T3 Code here to link (`peerLinks.link`, as its *Link* dialog does) at
//! the proxy's address there.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::{peers, t3, t3proxy};

/// T3 Code's link access levels (`AuthMcpClientAccess`).
pub const ACCESS: &[&str] = &[
    "read-only",
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];

/// What a device answers to `POST /api/t3/link`: how to link to its T3 Code.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Offer {
    /// T3 Code's environment there.
    pub environment_id: String,
    pub label: String,
    /// Where its proxy answers (`https://…:13773`).
    pub urls: Vec<String>,
    pub port: u16,
    /// One-time link pairing code from T3 Code there.
    pub code: String,
    /// T3 Code there started before it trusted this device (links back need a restart).
    pub restart_needed: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Request {
    access: String,
}

/// `POST /api/t3/link` from `client` (a paired device with the `t3` share):
/// turns the proxy on, trusts the client's proxy, and issues a link pairing code.
pub fn offer(client: &str, body: &str, log: &dyn Fn(String)) -> Result<Offer> {
    let req: Request = serde_json::from_str(body).map_err(|e| anyhow!("invalid request: {e}"))?;
    if !ACCESS.contains(&req.access.as_str()) {
        bail!("unknown access '{}'", req.access);
    }
    let mut cfg = Config::load()?;
    let here = cfg.device_name();
    let mut notes = Vec::new();
    if t3proxy::enable()? {
        log("t3 proxy: turned on for a link".into());
        notes.push(format!("Turned the T3 proxy on on {here}."));
        cfg = Config::load()?;
    }
    let p = cfg.t3.proxy.clone().unwrap_or_default();
    if !t3proxy::wait_listening(p.port, 15) {
        notes.push(format!("The T3 proxy on {here} does not answer on port {} – see its log (devcmd service status there).", p.port));
    }
    // The client's proxy, for links from here back there.
    if let Some(peer) = cfg.peers.iter().find(|x| x.id == client).cloned() {
        let mut fresh = cfg.clone();
        if peer.addr.is_empty() {
            peers::refresh(&mut fresh);
        }
        let peer = fresh.peer(&peer.id).cloned().unwrap_or(peer);
        match t3proxy::fetch_ca(&fresh, &peer, Duration::from_secs(20)) {
            Ok(pem) if t3proxy::trusted_pem(&peer).is_some_and(|old| old.trim() == pem.trim()) => {}
            Ok(pem) => match t3proxy::install(&peer, &pem, false) {
                Ok(n) => {
                    log(format!(
                        "t3 proxy: trusting {}'s proxy for a link",
                        peer.name
                    ));
                    notes.extend(
                        n.into_iter()
                            .filter(|n| !n.ok)
                            .map(|n| format!("On {here}: {}", n.text)),
                    );
                }
                Err(e) => notes.push(format!(
                    "{here} could not trust {}'s proxy: {e:#}",
                    peer.name
                )),
            },
            Err(e) => notes.push(format!(
                "{here} could not fetch {}'s proxy certificate: {e:#}",
                peer.name
            )),
        }
    }
    let origin = t3::running_server().ok_or_else(|| {
        anyhow!("T3 Code is not running on {here} – open it there, then link again")
    })?;
    let d = t3::descriptor(&origin)?;
    if d["capabilities"]["peerLinkPairingCodes"] == json!(false) {
        bail!("T3 Code on {here} is too old to link – update it");
    }
    let code = t3::link_code(&origin, &req.access)?;
    crate::audit::record(client, "t3", &format!("link pairing code ({})", req.access));
    log(format!("t3: link pairing code issued ({})", req.access));
    Ok(Offer {
        environment_id: d["environmentId"].as_str().unwrap_or_default().to_string(),
        label: d["label"].as_str().unwrap_or_default().to_string(),
        urls: t3proxy::urls(&p)?,
        port: p.port,
        code,
        restart_needed: t3::restart_needed() == Some(true),
        notes,
    })
}

/// The addresses to link at: the one devcmd reaches the device at (when the
/// certificate covers it) first, then other addresses, then names.
fn order_urls(urls: &[String], port: u16, peer_addr: &str) -> Vec<String> {
    let host = peer_addr
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(peer_addr)
        .trim_matches(['[', ']']);
    let mut out: Vec<String> = Vec::new();
    if let Ok(ip) = host.parse::<IpAddr>()
        && !ip.is_loopback()
        && t3proxy::is_local_ip(&ip)
    {
        out.push(match ip {
            IpAddr::V6(v6) => format!("https://[{v6}]:{port}"),
            v4 => format!("https://{v4}:{port}"),
        });
    }
    let is_ip = |u: &str| {
        let h = u
            .trim_start_matches("https://")
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or_default();
        h.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
    };
    let mut rest: Vec<&String> = urls.iter().collect();
    rest.sort_by_key(|u| !is_ip(u));
    for u in rest {
        if !out.contains(u) {
            out.push(u.clone());
        }
    }
    out
}

pub struct LinkOpts {
    pub device: String,
    pub access: String,
    /// Restart T3 Code here without asking when it must load new certificates.
    pub restart: bool,
}

/// `devcmd t3 link <device>`.
pub fn link(o: LinkOpts) -> Result<()> {
    if !ACCESS.contains(&o.access.as_str()) {
        bail!("--access is one of {}", ACCESS.join(", "));
    }
    let (cfg, peer) = t3proxy::paired(&o.device)?;
    if t3::running_server().is_none() {
        bail!("T3 Code is not running here – open it, then link again");
    }
    // This device's proxy, for links from there back here.
    if t3proxy::enable()? {
        println!(
            "\x1b[32m✓\x1b[0m T3 proxy on here (for links from {} back here)",
            peer.name
        );
        if !crate::sync::service::running() {
            println!(
                "  \x1b[2mNo background service here: the proxy runs only with it (devcmd service install).\x1b[0m"
            );
        }
    }
    // Trust the proxy there.
    let pem = t3proxy::fetch_ca(&cfg, &peer, Duration::from_secs(30))?;
    if t3proxy::trusted_pem(&peer).is_some_and(|old| old.trim() == pem.trim()) {
        println!(
            "\x1b[32m✓\x1b[0m {}'s proxy certificate is trusted here",
            peer.name
        );
    } else {
        for n in t3proxy::install(&peer, &pem, true)? {
            println!("{}", n.line());
        }
    }
    if !t3::offer_restart(o.restart) {
        bail!(
            "T3 Code here does not use the new certificate yet – once it restarted: devcmd t3 link {}",
            peer.slug
        );
    }
    // Proxy, trust and a pairing code there.
    println!("Asking {} for a link pairing code …", peer.name);
    let body = json!({ "access": o.access }).to_string();
    let (status, text) = crate::server::http(
        "POST",
        &peers::endpoint(&cfg, Some(&peer)),
        "/api/t3/link",
        Some(&body),
        Duration::from_secs(120),
    )
    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    match status {
        200 => {}
        404 => bail!(
            "{} runs an older devcmd without `t3 link` – update it (devcmd update --all)",
            peer.name
        ),
        403 => bail!(
            "{} does not allow T3 Code from this device – there: devcmd allow t3",
            peer.name
        ),
        _ => bail!("{}: {}", peer.name, text.trim()),
    }
    let offer: Offer = serde_json::from_str(&text)?;
    for n in &offer.notes {
        println!("\x1b[33m!\x1b[0m {n}");
    }
    let urls = order_urls(&offer.urls, offer.port, &peer.addr);
    let Some(url) = urls.first().cloned() else {
        bail!("{}'s proxy has no address", peer.name)
    };
    let label = if offer.label.is_empty() {
        peer.name.clone()
    } else {
        offer.label.clone()
    };
    // Linking, as T3 Code's Link dialog does.
    let mut rpc =
        t3::Rpc::connect(&t3::running_server().ok_or_else(|| anyhow!("T3 Code stopped here"))?)?;
    let mut input = json!({ "url": url, "pairingCode": offer.code, "access": o.access, "expectedLabel": label });
    if urls.len() > 1 {
        input["alternateUrls"] = json!(urls[1..]);
    }
    if !offer.environment_id.is_empty() {
        input["expectedEnvironmentId"] = json!(offer.environment_id);
    }
    let linked: Value = rpc.call("peerLinks.link", input).map_err(|e| {
        let msg = format!("{e:#}");
        if msg.contains("certificate") {
            anyhow!("{msg}\n  T3 Code here does not trust {}'s proxy yet – restart T3 Code here (devcmd t3 restart), then link again", peer.name)
        } else {
            e
        }
    })?;
    let at: Vec<&str> = linked["urls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    println!(
        "\x1b[32m✓\x1b[0m T3 Code here is linked with \x1b[1m{}\x1b[0m on {} ({}) – {}",
        linked["label"].as_str().unwrap_or(&label),
        peer.name,
        o.access,
        if at.is_empty() {
            url.clone()
        } else {
            at.join(", ")
        }
    );
    let me = crate::util::slug(&cfg.device_name());
    if offer.restart_needed {
        println!(
            "  To link back from {}: restart T3 Code there (there: devcmd t3 restart), then there: devcmd t3 link {me}",
            peer.name
        );
    } else {
        println!(
            "  \x1b[2mThe other way round, on {}: devcmd t3 link {me}\x1b[0m",
            peer.name
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_addresses() {
        let urls: Vec<String> = [
            "https://box:13773",
            "https://box.local:13773",
            "https://192.168.1.5:13773",
            "https://100.70.1.2:13773",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            order_urls(&urls, 13773, "10.0.0.9:9420"),
            [
                "https://10.0.0.9:13773",
                "https://192.168.1.5:13773",
                "https://100.70.1.2:13773",
                "https://box:13773",
                "https://box.local:13773"
            ]
        );
        // Loopback is T3 Code here, a public address is not in the certificate.
        assert_eq!(
            order_urls(&urls, 13773, "127.0.0.1:9420")[0],
            "https://192.168.1.5:13773"
        );
        assert_eq!(
            order_urls(&urls, 13773, "8.8.8.8:9420")[0],
            "https://192.168.1.5:13773"
        );
        assert_eq!(order_urls(&urls, 13773, "192.168.1.5:9420").len(), 4);
    }
}
