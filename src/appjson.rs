//! `devcmd app <query>`: machine-readable state for the macOS app (and other
//! front ends). Every query prints one JSON document on stdout; actions are
//! regular devcmd commands.

use std::path::PathBuf;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::config::{Config, ShareKind};
use crate::tui::devtabs;

fn peer_name(cfg: &Config, id: &str) -> String {
    cfg.peers
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Configuration and local state: this device, paired devices, shares, vaults,
/// mirrors, schedules, revoked devices.
fn state() -> Result<Value> {
    let cfg = Config::load()?;
    let fp = crate::tls::identity()
        .map(|i| i.fp.clone())
        .unwrap_or_default();
    let info = crate::build::local_info(cfg.build.accept);
    let shares: Vec<Value> = ShareKind::ALL
        .iter()
        .map(|k| {
            let (on, devices) = cfg.share(*k);
            json!({
                "kind": k.name(),
                "on": on,
                "devices": devices.iter().map(|d| json!({"id": d, "name": peer_name(&cfg, d)})).collect::<Vec<_>>(),
                "projects": if *k == ShareKind::Builds { cfg.build.projects.clone() } else { Vec::new() },
                // Time limits: device id (empty: all devices), end as unix time.
                "until": cfg.timed_shares(*k).iter().map(|t| json!({"id": t.peer, "name": if t.peer.is_empty() { "all devices".to_string() } else { peer_name(&cfg, &t.peer) }, "until": t.until})).collect::<Vec<_>>(),
            })
        })
        .collect();
    let sched_state: std::collections::BTreeMap<String, crate::schedule::RunState> =
        crate::schedule::load_state();
    Ok(json!({
        "device": {
            "name": cfg.device_name(),
            "id": cfg.device.id,
            "slug": crate::util::slug(&cfg.device_name()),
            "version": env!("CARGO_PKG_VERSION"),
            "platform": info.platform(),
            "tools": info.tools,
            "fingerprint": fp,
            "shortFingerprint": crate::tls::short_fp(&fp),
            "port": cfg.server.port,
            "serviceInstalled": crate::sync::service::installed(),
            "serviceRunning": crate::sync::service::running(),
        },
        "peers": cfg.peers.iter().map(|p| json!({
            "id": p.id, "name": p.name, "slug": p.slug, "addr": p.addr,
            "mac": p.mac, "extra": p.extra, "encrypted": !p.fp.is_empty(),
            "shortFingerprint": crate::tls::short_fp(&p.fp),
        })).collect::<Vec<_>>(),
        "shares": shares,
        "clipboardSync": cfg.clipboard.sync,
        "dockerConnected": cfg.docker.connect,
        "clean": {
            "auto": cfg.clean.auto,
            "paths": cfg.clean.paths,
            "olderThanDays": cfg.clean.older_than_days.unwrap_or(30),
            "caches": cfg.clean.caches,
            "warnFreeGb": cfg.clean.warn_free_gb.unwrap_or(10),
        },
        "vaults": cfg.vaults.iter().map(|v| {
            let st = crate::sync::load_state(&v.path);
            let conflicts = crate::sync::conflicts::list(&v.path);
            json!({
                "name": v.name, "path": v.path, "remote": v.remote,
                "lastSync": st.last_sync, "lastError": st.last_error,
                "conflicts": conflicts.iter().map(|c| json!({
                    "id": c.id, "path": c.path, "reason": c.reason, "created": c.created,
                    "currentDevice": c.current_device, "otherDevice": c.other_device,
                })).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>(),
        "mirrors": cfg.mirrors.iter().map(|m| json!({"device": m.device, "deviceName": peer_name(&cfg, &m.device), "repo": m.repo})).collect::<Vec<_>>(),
        "schedules": cfg.schedules.iter().map(|s| {
            let r = sched_state.get(&s.name);
            json!({
                "name": s.name, "args": s.args, "dir": s.dir, "every": s.every, "at": s.at,
                "lastRun": r.map(|r| r.last), "lastCode": r.and_then(|r| r.code), "lastSecs": r.map(|r| r.secs),
            })
        }).collect::<Vec<_>>(),
        "revoked": cfg.revoked.iter().map(|r| json!({"id": r.id, "name": r.name, "at": r.at, "pending": r.pending.iter().map(|p| peer_name(&cfg, p)).collect::<Vec<_>>()})).collect::<Vec<_>>(),
        "handoffs": crate::handoff::load().iter().map(|h| json!({
            "repo": h.repo, "branch": h.branch, "from": h.from, "fromName": h.from_name, "time": h.time, "files": h.files,
        })).collect::<Vec<_>>(),
    }))
}

fn overview() -> Value {
    let cfg = Config::load().unwrap_or_default();
    let all = crate::dashboard::collect();
    let slugs: Vec<Option<String>> = std::iter::once(None)
        .chain(cfg.peers.iter().map(|p| Some(p.slug.clone())))
        .collect();
    Value::Array(
        all.into_iter()
            .zip(slugs)
            .map(|(o, slug)| {
                let mut v = serde_json::to_value(&o).unwrap_or(Value::Null);
                v["slug"] = json!(slug);
                v["error"] = json!(o.error);
                v["online"] = json!(o.error.as_deref() != Some("offline"));
                v
            })
            .collect(),
    )
}

fn containers() -> Value {
    let cfg = Config::load().unwrap_or_default();
    let (list, errors) = devtabs::containers(&cfg);
    json!({
        "containers": list.iter().map(|c| json!({
            "device": c.device, "host": c.host, "id": c.id, "name": c.name, "image": c.image,
            "state": c.state, "status": c.status, "ports": c.ports, "project": c.project,
            "composeFiles": c.compose_files, "composeDir": c.compose_dir, "running": c.running(),
        })).collect::<Vec<_>>(),
        "errors": errors,
    })
}

fn ports() -> Value {
    let cfg = Config::load().unwrap_or_default();
    let (rows, errors) = devtabs::ports(&cfg);
    json!({
        "ports": rows.iter().map(|r| json!({
            "device": r.device, "slug": r.slug, "port": r.l.port, "localOnly": r.l.local_only,
            "pid": r.l.pid, "process": r.l.process, "kind": r.l.kind, "dir": r.l.dir,
            "container": r.l.container, "dev": r.l.dev, "what": r.what(),
        })).collect::<Vec<_>>(),
        "errors": errors,
    })
}

fn log_sources(device: Option<&str>) -> Value {
    let cfg = Config::load().unwrap_or_default();
    match devtabs::log_sources(&cfg, device.filter(|d| *d != "local")) {
        Ok(list) => {
            json!({"sources": list.iter().map(|(label, id)| json!({"label": label, "id": id})).collect::<Vec<_>>()})
        }
        Err(e) => json!({"sources": [], "error": e}),
    }
}

fn repos(device: Option<&str>) -> Result<Value> {
    let mut cfg = Config::load()?;
    let list = match device.filter(|d| *d != "local") {
        None => crate::server::list_repos(&cfg.repo_root()),
        Some(d) => {
            let p = cfg
                .peer(d)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("'{d}' is not paired"))?;
            crate::peers::refresh(&mut cfg);
            let p = cfg.peer(&p.id).cloned().unwrap_or(p);
            crate::server::fetch_info(&crate::peers::endpoint(&cfg, Some(&p)))?.repos
        }
    };
    Ok(Value::Array(list.iter().map(|r| json!({"name": r.name, "head": r.head, "lastCommit": r.last_commit, "lastActivity": r.last_activity})).collect()))
}

fn clean(path: Option<PathBuf>, caches: bool) -> Value {
    let cfg = Config::load().unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    let roots = match path {
        Some(p) => vec![p],
        None => devtabs::clean_roots(&cfg, &cwd),
    };
    let entries = crate::clean::entries(&roots, caches);
    json!({
        "roots": roots,
        "entries": entries.iter().map(|e| json!({
            "label": e.label, "kind": e.kind, "size": e.size, "age": e.age,
            "path": match &e.clear { crate::clean::Clear::Dir(p) => Some(p.clone()), _ => None },
            "command": match &e.clear { crate::clean::Clear::Cmd(c) => Some(c.clone()), _ => None },
        })).collect::<Vec<_>>(),
    })
}

/// Project info for a folder: language, git branch, whether it can build.
fn project(path: PathBuf) -> Value {
    let lang = path
        .ancestors()
        .find_map(crate::build::Lang::detect)
        .map(|l| l.label().to_string());
    let branch = std::process::Command::new("git")
        .args(["-C"])
        .arg(&path)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let root = std::process::Command::new("git")
        .args(["-C"])
        .arg(&path)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let devcontainer = path.join(".devcontainer/devcontainer.json").exists()
        || path.join(".devcontainer.json").exists();
    let compose = [
        "compose.yaml",
        "compose.yml",
        "docker-compose.yml",
        "docker-compose.yaml",
    ]
    .iter()
    .any(|f| path.join(f).exists());
    json!({"path": path, "lang": lang, "branch": branch, "gitRoot": root, "devcontainer": devcontainer, "compose": compose})
}

pub fn run(query: &str, arg: Option<String>, caches: bool) -> Result<()> {
    let v = match query {
        "state" => state()?,
        "overview" => overview(),
        "containers" => containers(),
        "ports" => ports(),
        "log-sources" => log_sources(arg.as_deref()),
        "repos" => repos(arg.as_deref())?,
        "clean" => clean(arg.map(PathBuf::from), caches),
        "project" => project(arg.map(PathBuf::from).unwrap_or(std::env::current_dir()?)),
        "update" => crate::update::status_json(),
        "top" => serde_json::to_value(crate::top::fetch(arg.as_deref(), 25)?)?,
        "audit" => crate::audit::json(),
        // `space` (this device), `space deep`, or `space <device>`.
        "space" => match arg.as_deref() {
            Some("deep") => serde_json::to_value(crate::space::scan(true))?,
            other => serde_json::to_value(crate::space::fetch(other, false)?)?,
        },
        q => bail!(
            "unknown query '{q}': state, overview, containers, ports, log-sources [device], repos [device], clean [path], project [path], update, top [device], space [deep|device], audit"
        ),
    };
    println!("{}", serde_json::to_string(&v)?);
    Ok(())
}
