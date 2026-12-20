//! `devcmd revoke` and `devcmd rotate`: locking out a lost device everywhere,
//! and replacing this device's certificate and tokens.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Revoked};
use crate::peers;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize)]
struct RevokeMsg {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    fp: String,
}

/// Tells one peer to drop the device. Ok(true): done; Ok(false): it was
/// unreachable or runs an older devcmd (try later).
fn tell(cfg: &Config, peer_id: &str, r: &Revoked) -> bool {
    let Some(p) = cfg.peers.iter().find(|p| p.id == peer_id) else {
        return true;
    };
    let body = serde_json::to_string(&RevokeMsg {
        id: r.id.clone(),
        name: r.name.clone(),
        fp: r.fp.clone(),
    })
    .unwrap_or_default();
    matches!(
        crate::server::http(
            "POST",
            &peers::endpoint(cfg, Some(p)),
            "/api/revoke",
            Some(&body),
            Duration::from_secs(5)
        ),
        Ok((200, _))
    )
}

/// `devcmd revoke <device>`
pub fn revoke(spec: &str) -> Result<()> {
    let mut cfg = Config::load()?;
    let lost = cfg
        .peer(spec)
        .cloned()
        .ok_or_else(|| anyhow!("no paired device '{spec}' – see `devcmd devices`"))?;
    cfg.peers.retain(|p| p.id != lost.id);
    let mut r = Revoked {
        id: lost.id.clone(),
        name: lost.name.clone(),
        fp: lost.fp.clone(),
        at: now(),
        pending: Vec::new(),
    };
    cfg.revoked.retain(|x| x.id != lost.id);
    cfg.save()?;
    peers::write_gitconfig(&cfg)?;
    println!(
        "\x1b[32m✓\x1b[0m {} is locked out here (its tokens are no longer accepted)",
        lost.name
    );
    // Every other device drops it, too.
    let others: Vec<(String, String)> = cfg
        .peers
        .iter()
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect();
    let results: Vec<(String, String, bool)> = std::thread::scope(|s| {
        let cfg = &cfg;
        let r = &r;
        let hs: Vec<_> = others
            .iter()
            .map(|(id, name)| (id.clone(), name.clone(), s.spawn(move || tell(cfg, id, r))))
            .collect();
        hs.into_iter()
            .map(|(id, name, h)| (id, name, h.join().unwrap_or(false)))
            .collect()
    });
    for (id, name, ok) in &results {
        if *ok {
            println!("\x1b[32m✓\x1b[0m {name} locked it out, too");
        } else {
            println!(
                "\x1b[33m…\x1b[0m {name} is offline – the background service tells it as soon as it is reachable"
            );
            r.pending.push(id.clone());
        }
    }
    let mut cfg = Config::load()?;
    cfg.revoked.retain(|x| x.id != r.id);
    cfg.revoked.push(r.clone());
    cfg.save()?;
    if !r.pending.is_empty() && !crate::sync::service::installed() {
        println!(
            "  \x1b[33m!\x1b[0m the background service is not installed – run devcmd revoke again later, or: devcmd service install"
        );
    }
    println!(
        "\nThe lost device can still read what it had already copied (repositories, vaults). If it may know this device's\n\
         certificate key (e.g. a copied config folder), replace it on every remaining device: devcmd rotate"
    );
    Ok(())
}

/// Server side of `POST /api/revoke`, sent by the paired device `from`.
pub fn handle_revoke(body: &str, from: &str, log: &dyn Fn(String)) -> (u16, String) {
    let Ok(m) = serde_json::from_str::<RevokeMsg>(body) else {
        return (400, "invalid request\n".into());
    };
    let Ok(mut cfg) = Config::load() else {
        return (500, "config\n".into());
    };
    if Some(m.id.as_str()) == cfg.device.id.as_deref() || m.id == from {
        return (
            400,
            "a device cannot be revoked by itself or revoke this device\n".into(),
        );
    }
    let by = cfg
        .peers
        .iter()
        .find(|p| p.id == from)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| from.to_string());
    let had = cfg
        .peers
        .iter()
        .find(|p| p.id == m.id || (!m.fp.is_empty() && p.fp == m.fp))
        .map(|p| p.name.clone());
    cfg.peers
        .retain(|p| p.id != m.id && (m.fp.is_empty() || p.fp != m.fp));
    if !cfg.revoked.iter().any(|r| r.id == m.id) {
        cfg.revoked.push(Revoked {
            id: m.id.clone(),
            name: had.clone().unwrap_or(m.name.clone()),
            fp: m.fp,
            at: now(),
            pending: Vec::new(),
        });
    }
    if cfg.save().is_err() {
        return (500, "config\n".into());
    }
    let _ = peers::write_gitconfig(&cfg);
    if let Some(name) = had {
        log(format!("{by} revoked {name} – it is locked out here, too"));
        crate::notify::send(
            "Device locked out",
            &format!("{by} revoked {name}; it can no longer connect to this device."),
        );
    }
    (200, "ok\n".into())
}

/// Service: tells devices that were offline at `devcmd revoke`.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(120));
            let Ok(cfg) = Config::load() else { continue };
            if cfg.revoked.iter().all(|r| r.pending.is_empty()) {
                continue;
            }
            let mut done: Vec<(String, String)> = Vec::new();
            for r in &cfg.revoked {
                for id in &r.pending {
                    if tell(&cfg, id, r) {
                        let name = cfg
                            .peers
                            .iter()
                            .find(|p| &p.id == id)
                            .map(|p| p.name.clone())
                            .unwrap_or_default();
                        log(format!("told {name} that {} is revoked", r.name));
                        done.push((r.id.clone(), id.clone()));
                    }
                }
            }
            if done.is_empty() {
                continue;
            }
            let Ok(mut cfg) = Config::load() else {
                continue;
            };
            for r in cfg.revoked.iter_mut() {
                r.pending
                    .retain(|id| !done.iter().any(|(rid, pid)| *rid == r.id && pid == id));
            }
            let _ = cfg.save();
        }
    });
}

/// After pairing a device again on purpose it is no longer revoked.
pub fn forget_revoked(cfg: &mut Config, id: &str) {
    cfg.revoked.retain(|r| r.id != id);
}

#[derive(Serialize, Deserialize)]
struct RotateMsg {
    /// The new certificate fingerprint of the sender.
    fp: String,
    /// The new token the receiver presents to the sender.
    token: String,
}

#[derive(Serialize, Deserialize)]
struct RotateReply {
    /// The new token the sender presents to the receiver.
    token: String,
}

/// Server side of `POST /api/rotate` from the paired device `from` (over the
/// connection pinned to its old certificate).
pub fn handle_rotate(body: &str, from: &str, log: &dyn Fn(String)) -> (u16, String) {
    let Ok(m) = serde_json::from_str::<RotateMsg>(body) else {
        return (400, "invalid request\n".into());
    };
    if m.fp.len() != 64 || !m.fp.chars().all(|c| c.is_ascii_hexdigit()) || m.token.len() < 32 {
        return (400, "invalid request\n".into());
    }
    let Ok(mut cfg) = Config::load() else {
        return (500, "config\n".into());
    };
    let new_grant = crate::util::random_token();
    let Some(p) = cfg.peers.iter_mut().find(|p| p.id == from) else {
        return (403, "not paired\n".into());
    };
    p.fp = m.fp;
    p.token = m.token;
    p.grant = new_grant.clone();
    let name = p.name.clone();
    if cfg.save().is_err() {
        return (500, "config\n".into());
    }
    let _ = peers::write_gitconfig(&cfg);
    log(format!("{name} rotated its certificate and tokens"));
    (
        200,
        serde_json::to_string(&RotateReply { token: new_grant }).unwrap_or_default(),
    )
}

/// `devcmd rotate`: new certificate and new tokens with every paired device.
pub fn rotate(force: bool) -> Result<()> {
    let mut cfg = Config::load()?;
    if cfg.peers.is_empty() {
        let (cert, key, fp) = crate::tls::generate()?;
        crate::tls::install_identity(&cert, &key)?;
        println!(
            "\x1b[32m✓\x1b[0m new certificate {}",
            crate::tls::short_fp(&fp)
        );
        return Ok(());
    }
    // Everyone has to learn the new certificate – otherwise they lose the connection.
    println!("Checking paired devices …");
    let ids: Vec<String> = cfg.peers.iter().map(|p| p.id.clone()).collect();
    let mut offline = Vec::new();
    for id in &ids {
        if peers::locate(&mut cfg, id, Duration::from_secs(4)).is_none() {
            offline.extend(
                cfg.peers
                    .iter()
                    .find(|p| &p.id == id)
                    .map(|p| p.name.clone()),
            );
        }
    }
    if !offline.is_empty() && !force {
        bail!(
            "offline: {} – they would have to pair again. Start them (devcmd wake) or rotate anyway: devcmd rotate --force",
            offline.join(", ")
        );
    }
    let (cert, key, fp) = crate::tls::generate()?;
    let mut ok = 0;
    let mut failed = Vec::new();
    let peers_now = cfg.peers.clone();
    for p in &peers_now {
        if offline.contains(&p.name) {
            failed.push(p.name.clone());
            continue;
        }
        let grant = crate::util::random_token();
        let body = serde_json::to_string(&RotateMsg {
            fp: fp.clone(),
            token: grant.clone(),
        })?;
        match crate::server::http(
            "POST",
            &peers::endpoint(&cfg, Some(p)),
            "/api/rotate",
            Some(&body),
            Duration::from_secs(8),
        ) {
            Ok((200, text)) => match serde_json::from_str::<RotateReply>(&text) {
                Ok(reply) => {
                    if let Some(e) = cfg.peers.iter_mut().find(|x| x.id == p.id) {
                        e.grant = grant;
                        e.token = reply.token;
                    }
                    // Save after every device: its old tokens are already gone.
                    cfg.save()?;
                    ok += 1;
                    println!("\x1b[32m✓\x1b[0m {}", p.name);
                }
                Err(_) => failed.push(p.name.clone()),
            },
            Ok((404, _)) => {
                println!(
                    "\x1b[33m!\x1b[0m {} runs an older devcmd – update it (devcmd update --on {}), then pair again",
                    p.name, p.slug
                );
                failed.push(p.name.clone());
            }
            _ => failed.push(p.name.clone()),
        }
    }
    crate::tls::install_identity(&cert, &key)?;
    peers::write_gitconfig(&cfg)?;
    println!(
        "\x1b[32m✓\x1b[0m new certificate {} – {ok} device(s) updated",
        crate::tls::short_fp(&fp)
    );
    if !failed.is_empty() {
        println!(
            "\x1b[33m!\x1b[0m not updated: {} – pair them again (devcmd pair)",
            failed.join(", ")
        );
    }
    Ok(())
}
