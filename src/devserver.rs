//! `devcmd dev --on <device>`: runs the project's dev server (next dev, vite …)
//! on another device as if it ran here. The project is sent once, every change
//! afterwards is mirrored within a fraction of a second – so the dev server's
//! own file watcher and hot reload react as usual – and the ports it opens are
//! forwarded to the same `localhost` ports here, WebSocket (HMR) included.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, bail};

use crate::build::{self, Action, Console, Http, Lang, PatchHead};
use crate::config::Config;
use crate::tunnel::Forwarding;

pub struct Opts {
    pub on: Option<String>,
    /// Ports to forward; empty: the dev servers the command opens.
    pub ports: Vec<u16>,
    /// The command; empty: the project's dev script.
    pub args: Vec<String>,
}

/// The dev script of a Node.js project, installing dependencies when the
/// manifest or lockfile changed since the last install there.
pub(crate) fn node_script(dir: &Path) -> Result<String> {
    let has = |f: &str| dir.join(f).exists();
    let (pm, lock, install) = if has("bun.lockb") || has("bun.lock") {
        ("bun", if has("bun.lock") { "bun.lock" } else { "bun.lockb" }, "bun install")
    } else if has("pnpm-lock.yaml") {
        ("pnpm", "pnpm-lock.yaml", "pnpm install --frozen-lockfile")
    } else if has("yarn.lock") {
        ("yarn", "yarn.lock", "yarn install --frozen-lockfile")
    } else if has("package-lock.json") {
        ("npm", "package-lock.json", "npm ci --no-audit --no-fund")
    } else {
        ("npm", "package.json", "npm install --no-audit --no-fund")
    };
    let scripts: Vec<String> = fs::read(dir.join("package.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("scripts").and_then(|s| s.as_object()).map(|o| o.keys().cloned().collect()))
        .unwrap_or_default();
    let script = ["dev", "start", "serve"].into_iter().find(|s| scripts.iter().any(|x| x == s));
    let Some(script) = script else { bail!("package.json has no dev, start or serve script – give the command: devcmd dev --on <device> -- <command>") };
    let stamp = "node_modules/.devcmd-installed";
    Ok(format!("if [ ! -f {stamp} ] || [ package.json -nt {stamp} ] || [ {lock} -nt {stamp} ]; then {install} && mkdir -p node_modules && touch {stamp} || exit $?; fi; exec {pm} run {script}"))
}

/// Size and modification time of every project file.
fn snapshot(root: &Path) -> HashMap<String, (u64, SystemTime, PathBuf)> {
    build::project_files(root)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, path)| {
            let m = fs::metadata(&path).ok()?;
            Some((name, (m.len(), m.modified().ok()?, path)))
        })
        .collect()
}

/// Sends changed and deleted files to the workspace on the device.
fn send_patch(http: &Http, project: &str, changed: &[(String, PathBuf)], deleted: &[String]) -> Result<()> {
    let mut head = serde_json::to_vec(&PatchHead { delete: deleted.to_vec() })?;
    head.push(b'\n');
    let mut files = Vec::new();
    for (name, path) in changed {
        // Files that vanish in between are simply sent next time (as deleted).
        if let (Ok(m), Ok(f)) = (fs::metadata(path), File::open(path)) {
            files.push((name.clone(), build::is_exec(&m), m.len(), f));
        }
    }
    let len = head.len() as u64 + files.iter().map(|(n, _, size, _)| build::entry_len(n, *size)).sum::<u64>();
    let mut s = http.send("POST", &format!("/api/build/patch?project={project}"), "application/octet-stream", len)?;
    {
        let mut w = BufWriter::with_capacity(256 * 1024, &mut s);
        w.write_all(&head)?;
        for (name, exec, size, f) in files {
            build::write_entry(&mut w, &name, exec, size, f.take(size))?;
        }
        w.flush()?;
    }
    let (status, mut body) = Http::receive(s, Duration::from_secs(60))?;
    let mut text = Vec::new();
    body.read_to_end(&mut text)?;
    if status != 200 {
        bail!("{}", build::error_text(status, &text));
    }
    Ok(())
}

/// Mirrors every change below `root` to the device until `stop`.
fn live_sync(http: Http, project: String, root: PathBuf, device: String, stop: Arc<AtomicBool>) {
    let mut known = snapshot(&root);
    let mut warned = false;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(250));
        let now = snapshot(&root);
        let differs = now.len() != known.len() || now.iter().any(|(n, (s, t, _))| known.get(n).is_none_or(|(ks, kt, _)| ks != s || kt != t));
        if !differs {
            continue;
        }
        // Let editors finish writing (save all, formatters).
        std::thread::sleep(Duration::from_millis(80));
        let now = snapshot(&root);
        let changed: Vec<(String, PathBuf)> = now.iter().filter(|(n, (s, t, _))| known.get(*n).is_none_or(|(ks, kt, _)| ks != s || kt != t)).map(|(n, (_, _, p))| (n.clone(), p.clone())).collect();
        let deleted: Vec<String> = known.keys().filter(|n| !now.contains_key(*n)).cloned().collect();
        let started = Instant::now();
        match send_patch(&http, &project, &changed, &deleted) {
            Ok(()) => {
                warned = false;
                let what = match (changed.len(), deleted.len()) {
                    (1, 0) => changed[0].0.clone(),
                    (c, 0) => format!("{c} files"),
                    (0, d) => format!("{d} deleted"),
                    (c, d) => format!("{c} files, {d} deleted"),
                };
                eprintln!("\x1b[2m  ↻ {what} → {device} ({} ms)\x1b[0m", started.elapsed().as_millis());
                known = now;
            }
            Err(e) => {
                if !warned {
                    eprintln!("\x1b[33m!\x1b[0m syncing to {device}: {e:#} – retrying");
                    warned = true;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Forwards the ports the dev server opens (or `fixed`) until `stop`.
fn follow_ports(http: Http, slug: String, device: String, remote_dir: String, fixed: Vec<u16>, stop: Arc<AtomicBool>) {
    let mut active: HashMap<u16, Forwarding> = HashMap::new();
    let start = |port: u16, active: &mut HashMap<u16, Forwarding>, what: &str| match Forwarding::start(&slug, port, port) {
        Ok(f) => {
            let moved = if f.local != port { format!(" \x1b[33m(port {port} is taken here)\x1b[0m") } else { String::new() };
            eprintln!("\x1b[32m●\x1b[0m \x1b[1mhttp://localhost:{}\x1b[0m → {device} port {port}{what}{moved}", f.local);
            active.insert(port, f);
        }
        Err(e) => eprintln!("\x1b[33m!\x1b[0m port {port}: {e:#}"),
    };
    for p in &fixed {
        start(*p, &mut active, "");
    }
    if !fixed.is_empty() {
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
        }
        return;
    }
    // The workspace path below the data folder identifies the dev server's processes.
    let marker = remote_dir.find("devcmd/builds/").map(|i| remote_dir[i..].to_string()).unwrap_or(remote_dir);
    while !stop.load(Ordering::SeqCst) {
        if let Ok((200, body)) = crate::server::http("GET", &http.ep, "/api/ports", None, Duration::from_secs(5))
            && let Ok(list) = serde_json::from_str::<Vec<crate::ports::Listener>>(&body)
        {
            let ours: Vec<&crate::ports::Listener> = list.iter().filter(|l| !marker.is_empty() && l.dir.as_deref().is_some_and(|d| d.contains(&marker))).collect();
            for l in &ours {
                if !active.contains_key(&l.port) {
                    let what = if l.kind.is_empty() { String::new() } else { format!(" \x1b[2m({})\x1b[0m", l.kind) };
                    start(l.port, &mut active, &what);
                }
            }
            active.retain(|port, _| ours.iter().any(|l| l.port == *port));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn run(o: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let action = if o.args.is_empty() { Action::Run } else { Action::Exec };
    let probe = build::Opts { on: o.on.clone(), action, release: false, lang: None, args: Vec::new() };
    let p = build::prepare(&probe)?;
    let dir = p.root.join(&p.rel);
    let script = if !o.args.is_empty() {
        if o.args.len() == 1 { o.args[0].clone() } else { build::sh_args(&o.args) }
    } else {
        match p.lang {
            Some(Lang::Node) => node_script(&dir)?,
            Some(l) => bail!("no default dev server for {} projects – give the command: devcmd dev --on <device> -- <command>", l.label()),
            None => bail!("give the command: devcmd dev --on <device> -- <command>"),
        }
    };
    let target = build::choose_target(&mut cfg, o.on.as_deref(), p.lang)?;
    let host = target.http.ep.addr.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_default();
    let same_machine = crate::util::is_local_host(&host);
    if !same_machine
        && let Ok(info) = crate::server::fetch_info(&target.http.ep)
        && info.access.is_some_and(|a| !a.ports)
    {
        bail!("the dev server on {} is reached through its ports share – run `devcmd allow ports` there", target.name);
    }
    eprintln!("\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({}) – changes here reach it right away, Ctrl-C stops it\x1b[0m", target.name, target.info.platform());

    let stop = Arc::new(AtomicBool::new(false));
    let started = AtomicBool::new(false);
    let on_start = |remote_dir: &str| {
        if started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (http, project, root, device, st) = (Http { ep: target.http.ep.clone() }, p.project().to_string(), p.root.clone(), target.name.clone(), stop.clone());
        std::thread::spawn(move || live_sync(http, project, root, device, st));
        let (http, slug, device, dir, ports, st) = (Http { ep: target.http.ep.clone() }, target.slug.clone(), target.name.clone(), remote_dir.to_string(), o.ports.clone(), stop.clone());
        std::thread::spawn(move || follow_ports(http, slug, device, dir, ports, st));
    };
    let opts = build::Opts { on: o.on.clone(), action: Action::Exec, release: false, lang: p.lang, args: vec![script] };
    let code = build::run_on(&target, &p, &opts, &Console::Direct, &on_start);
    stop.store(true, Ordering::SeqCst);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_scripts() {
        let dir = std::env::temp_dir().join(format!("devcmd-dev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("package.json"), r#"{"scripts":{"dev":"next dev","build":"next build"}}"#).unwrap();
        fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        let s = node_script(&dir).unwrap();
        assert!(s.contains("pnpm install --frozen-lockfile") && s.ends_with("exec pnpm run dev") && s.contains("pnpm-lock.yaml -nt"), "{s}");
        fs::write(dir.join("package.json"), r#"{"scripts":{"build":"x"}}"#).unwrap();
        assert!(node_script(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
