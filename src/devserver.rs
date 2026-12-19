//! `devcmd dev --on <device>`: runs the project's dev server (next dev, vite …)
//! on another device as if it ran here. The project is sent once, every change
//! afterwards is mirrored within a fraction of a second – so the dev server's
//! own file watcher and hot reload react as usual – and the ports it opens are
//! forwarded to the same `localhost` ports here, WebSocket (HMR) included.
//! With the background service running, the service runs it as a session
//! (devsession.rs) and `devcmd dev` only attaches; otherwise it runs here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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
    /// Leave it running in the background service, do not attach.
    pub detach: bool,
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

/// Where the messages of a dev server go: the terminal, or a session's log.
pub(crate) type Out = Arc<dyn Fn(String) + Send + Sync>;

/// What the live sync and the forwardings of one dev server share.
#[derive(Clone)]
pub(crate) struct Live {
    pub(crate) out: Out,
    /// Local port of every forwarding, by remote port: a dev server that comes
    /// back (restarted, resumed) is reached at the same address again.
    pub(crate) pins: Arc<Mutex<BTreeMap<u16, u16>>>,
    /// Local ports that are taken by something else right now.
    pub(crate) blocked: Arc<Mutex<BTreeSet<u16>>>,
    /// Called after `pins` changed (the service persists them).
    pub(crate) saved: Arc<dyn Fn() + Send + Sync>,
}

impl Live {
    /// Messages to stderr, nothing persisted (`devcmd dev` without the service).
    pub(crate) fn terminal() -> Live {
        Live { out: Arc::new(|l| eprintln!("{l}")), pins: Default::default(), blocked: Default::default(), saved: Arc::new(|| {}) }
    }
}

/// Mirrors every change below `root` to the device until `stop`.
fn live_sync(http: Http, project: String, root: PathBuf, device: String, live: Live, stop: Arc<AtomicBool>) {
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
                (live.out)(format!("\x1b[2m  ↻ {what} → {device} ({} ms)\x1b[0m", started.elapsed().as_millis()));
                known = now;
            }
            Err(e) => {
                if !warned {
                    (live.out)(format!("\x1b[33m!\x1b[0m syncing to {device}: {e:#} – retrying"));
                    warned = true;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Forwards the ports the dev server opens (or `fixed`) until `stop`. A port
/// forwarded before keeps its local port; if that is taken now, it is retried
/// instead of moved.
fn follow_ports(http: Http, slug: String, device: String, remote_dir: String, fixed: Vec<u16>, live: Live, stop: Arc<AtomicBool>) {
    let mut active: HashMap<u16, Forwarding> = HashMap::new();
    let start = |port: u16, active: &mut HashMap<u16, Forwarding>, what: &str| {
        let pinned = live.pins.lock().unwrap().get(&port).copied();
        let res = match pinned {
            Some(local) => Forwarding::start_exact(&slug, local, port),
            None => Forwarding::start(&slug, port, port),
        };
        match res {
            Ok(f) => {
                let moved = if f.local != port && pinned.is_none() { format!(" \x1b[33m(port {port} is taken here)\x1b[0m") } else { String::new() };
                (live.out)(format!("\x1b[32m●\x1b[0m \x1b[1mhttp://localhost:{}\x1b[0m → {device} port {port}{what}{moved}", f.local));
                let unblocked = live.blocked.lock().unwrap().remove(&f.local);
                if pinned.is_none() {
                    live.pins.lock().unwrap().insert(port, f.local);
                }
                if pinned.is_none() || unblocked {
                    (live.saved)();
                }
                active.insert(port, f);
            }
            Err(e) => {
                let local = pinned.unwrap_or(port);
                if live.blocked.lock().unwrap().insert(local) {
                    let hint = if pinned.is_some() { " – retrying; free it (or stop this dev server) to get it back" } else { "" };
                    (live.out)(format!("\x1b[33m!\x1b[0m localhost:{local} → {device} port {port}: {e:#}{hint}"));
                    (live.saved)();
                }
            }
        }
    };
    // The workspace path below the data folder identifies the dev server's processes.
    let marker = remote_dir.find("devcmd/builds/").map(|i| remote_dir[i..].to_string()).unwrap_or(remote_dir);
    while !stop.load(Ordering::SeqCst) {
        let wanted: Option<Vec<(u16, String)>> = if !fixed.is_empty() {
            Some(fixed.iter().map(|p| (*p, String::new())).collect())
        } else if let Ok((200, body)) = crate::server::http("GET", &http.ep, "/api/ports", None, Duration::from_secs(5))
            && let Ok(list) = serde_json::from_str::<Vec<crate::ports::Listener>>(&body)
        {
            let ours = list.into_iter().filter(|l| !marker.is_empty() && l.dir.as_deref().is_some_and(|d| d.contains(&marker)));
            Some(ours.map(|l| (l.port, if l.kind.is_empty() { String::new() } else { format!(" \x1b[2m({})\x1b[0m", l.kind) })).collect())
        } else {
            None
        };
        if let Some(wanted) = wanted {
            for (port, what) in &wanted {
                if !active.contains_key(port) {
                    start(*port, &mut active, what);
                }
            }
            active.retain(|port, _| wanted.iter().any(|(p, _)| p == port));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Runs the dev server `script` of `p` on `target` – live sync and forwardings
/// from the moment it starts – until it ends (or `con` cancels it).
pub(crate) fn run_live(target: &build::Target, p: &build::Prepared, script: &str, fixed: &[u16], live: &Live, con: &Console) -> Result<i32> {
    let stop = Arc::new(AtomicBool::new(false));
    let started = AtomicBool::new(false);
    let on_start = |remote_dir: &str| {
        if started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (http, project, root, device, l, st) = (Http { ep: target.http.ep.clone() }, p.project().to_string(), p.root.clone(), target.name.clone(), live.clone(), stop.clone());
        std::thread::spawn(move || live_sync(http, project, root, device, l, st));
        let (http, slug, device, dir, ports, l, st) = (Http { ep: target.http.ep.clone() }, target.slug.clone(), target.name.clone(), remote_dir.to_string(), fixed.to_vec(), live.clone(), stop.clone());
        std::thread::spawn(move || follow_ports(http, slug, device, dir, ports, l, st));
    };
    let opts = build::Opts { on: Some(target.slug.clone()), action: Action::Exec, release: false, lang: p.lang, args: vec![script.to_string()] };
    let code = build::run_on(target, p, &opts, con, &on_start);
    stop.store(true, Ordering::SeqCst);
    code
}

/// A Django project: dependencies with uv or a venv, then `manage.py runserver`.
pub(crate) fn django_script(dir: &Path) -> String {
    let deps = if dir.join("requirements.txt").exists() {
        Some(("requirements.txt", "-r requirements.txt"))
    } else if dir.join("pyproject.toml").exists() {
        Some(("pyproject.toml", "-e ."))
    } else {
        None
    };
    let venv = match deps {
        Some((file, args)) => format!(
            "S=.venv/.devcmd-installed; [ -x .venv/bin/python ] || python3 -m venv .venv || exit $?; if [ ! -f $S ] || [ {file} -nt $S ]; then .venv/bin/pip install --quiet {args} && touch $S || exit $?; fi; "
        ),
        None => "[ -x .venv/bin/python ] || python3 -m venv .venv || exit $?; ".into(),
    };
    let uv = if dir.join("pyproject.toml").exists() { "if command -v uv >/dev/null 2>&1; then uv sync --quiet || exit $?; exec uv run python manage.py runserver; fi; " } else { "" };
    format!("{uv}{venv}exec .venv/bin/python manage.py runserver")
}

/// A Rails project: `bundle install` when the Gemfile changed, then bin/dev or bin/rails server.
pub(crate) fn rails_script(dir: &Path) -> String {
    let lock = if dir.join("Gemfile.lock").exists() { " || [ Gemfile.lock -nt $S ]" } else { "" };
    let run = if dir.join("bin/dev").exists() { "bin/dev" } else { "bin/rails server" };
    format!("S=tmp/.devcmd-bundled; mkdir -p tmp; if [ ! -f $S ] || [ Gemfile -nt $S ]{lock}; then bundle install --quiet && touch $S || exit $?; fi; exec {run}")
}

/// A Go project with hot reload through Air (installed there or run with `go run`).
pub(crate) fn go_script() -> String {
    "if command -v air >/dev/null 2>&1; then exec air; else exec go run github.com/air-verse/air@latest; fi".into()
}

/// A detected dev server.
pub(crate) struct Detected {
    /// The folder it runs in.
    pub(crate) dir: PathBuf,
    /// The shell command.
    pub(crate) script: String,
    /// For picking a device with the toolchain.
    pub(crate) lang: Option<Lang>,
    /// What it is, for the user.
    pub(crate) what: String,
    /// Ports to forward (from .devcmd.toml); empty: those it opens.
    pub(crate) ports: Vec<u16>,
}

fn found(dir: &Path, script: String, lang: Option<Lang>, what: impl Into<String>) -> Detected {
    Detected { dir: dir.to_path_buf(), script, lang, what: what.into(), ports: Vec::new() }
}

/// The dev server of the project at or above `cwd` (up to `root`).
pub(crate) fn detect(cwd: &Path, root: &Path) -> Result<Detected> {
    // 1. `.devcmd.toml` with `dev = …` wins.
    if let Some(dir) = crate::up::find(cwd).filter(|d| d.starts_with(root))
        && let Some(dev) = crate::up::load(&dir)?.dev
    {
        let what = format!("{} from {}", dev.command(), crate::up::FILE);
        return Ok(Detected { script: dev.command().to_string(), lang: None, what, ports: dev.ports().to_vec(), dir });
    }
    // 2. The nearest folder with something that has a dev server.
    for dir in cwd.ancestors().take_while(|d| d.starts_with(root)) {
        let has = |f: &str| dir.join(f).exists();
        if has("package.json") {
            match node_script(dir) {
                Ok(s) => {
                    let run = s.rsplit("exec ").next().unwrap_or("").to_string();
                    return Ok(found(dir, s, Some(Lang::Node), run));
                }
                // No dev script here: maybe a backend in the same folder.
                Err(e) if !has("manage.py") && !has("Gemfile") && !has("go.mod") => return Err(e),
                Err(_) => {}
            }
        }
        if has("manage.py") {
            return Ok(found(dir, django_script(dir), Some(Lang::Python), "Django (manage.py runserver)"));
        }
        if has("Gemfile") && (has("bin/rails") || has("bin/dev")) {
            let what = if has("bin/dev") { "Rails (bin/dev)" } else { "Rails (bin/rails server)" };
            return Ok(found(dir, rails_script(dir), None, what));
        }
        if has("go.mod") {
            return Ok(found(dir, go_script(), Some(Lang::Go), "Go with Air (rebuilds and restarts on changes)"));
        }
    }
    bail!(
        "no dev server found – devcmd dev knows package.json (dev/start/serve), Django, Rails and Go (Air).\n  Give the command: devcmd dev --on <device> -- <command>, or put dev = \"…\" in {}",
        crate::up::FILE
    )
}

pub fn run(o: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let probe = build::Opts { on: o.on.clone(), action: Action::Exec, release: false, lang: None, args: Vec::new() };
    let mut p = build::prepare(&probe)?;
    let cwd = p.root.join(&p.rel);
    let mut ports = o.ports.clone();
    let mut on = o.on.clone();
    let (script, lang) = if !o.args.is_empty() {
        let script = if o.args.len() == 1 { o.args[0].clone() } else { build::sh_args(&o.args) };
        (script, None)
    } else {
        let Detected { dir, script, lang, what, ports: fixed } = detect(&cwd, &p.root)?;
        eprintln!("\x1b[2m  dev server: {what}\x1b[0m");
        p.rel = build::rel_name(&p.root, &dir).unwrap_or_default();
        if ports.is_empty() {
            ports = fixed;
        }
        // The device from .devcmd.toml, unless --on says otherwise.
        if on.is_none()
            && let Some(d) = crate::up::find(&dir).and_then(|d| crate::up::load(&d).ok()).and_then(|pr| pr.device).filter(|d| d != "local")
        {
            on = Some(d);
        }
        (script, lang)
    };
    p.lang = lang.or(p.lang);
    let target = build::choose_target(&mut cfg, on.as_deref(), p.lang)?;
    let host = target.http.ep.addr.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or_default();
    let same_machine = crate::util::is_local_host(&host);
    if !same_machine
        && let Ok(info) = crate::server::fetch_info(&target.http.ep)
        && info.access.is_some_and(|a| !a.ports)
    {
        bail!("the dev server on {} is reached through its ports share – run `devcmd allow ports` there", target.name);
    }
    // The background service owns it: it survives this terminal and restarts.
    if crate::devsession::service_alive(true) {
        let def = crate::devsession::Session::new(p.root.join(&p.rel), &target, script, p.lang, ports);
        let (id, fresh) = crate::devsession::register(def)?;
        if fresh {
            eprintln!("\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({}) – session {id}, kept by the background service (comes back after restarts)\x1b[0m", target.name, target.info.platform());
        } else {
            eprintln!("\x1b[2m  this dev server runs already (session {id}) – attaching\x1b[0m");
        }
        if o.detach {
            eprintln!("  logs: devcmd dev logs {id} -f · attach: devcmd dev attach {id} · stop: devcmd dev stop {id}");
            return Ok(0);
        }
        return crate::devsession::attach(&id, !fresh);
    }
    if o.detach {
        bail!("--detach needs the background service (devcmd service install), and DEVCMD_NO_SERVICE unset");
    }
    eprintln!("\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({}) – changes here reach it right away, Ctrl-C stops it\x1b[0m", target.name, target.info.platform());
    run_live(&target, &p, &script, &ports, &Live::terminal(), &Console::Direct)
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

    #[test]
    fn detection() {
        let root = std::env::temp_dir().join(format!("devcmd-detect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let web = root.join("web");
        fs::create_dir_all(root.join("api/bin")).unwrap();
        fs::create_dir_all(&web).unwrap();
        // Rust and Node in one folder: the dev script wins.
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::write(root.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
        let d = detect(&root, &root).unwrap();
        assert!(d.dir == root && d.script.ends_with("exec npm run dev") && d.lang == Some(Lang::Node), "{}", d.script);
        // The nearest folder counts.
        fs::write(root.join("api/Gemfile"), "").unwrap();
        fs::write(root.join("api/bin/dev"), "").unwrap();
        let d = detect(&root.join("api"), &root).unwrap();
        assert!(d.dir == root.join("api") && d.script.ends_with("exec bin/dev"), "{}", d.script);
        fs::write(web.join("manage.py"), "").unwrap();
        fs::write(web.join("requirements.txt"), "django").unwrap();
        let d = detect(&web, &root).unwrap();
        assert!(d.script.contains("pip install --quiet -r requirements.txt") && d.script.ends_with("manage.py runserver") && d.lang == Some(Lang::Python), "{}", d.script);
        // .devcmd.toml wins over everything.
        fs::write(root.join(".devcmd.toml"), "[dev]\ncommand = \"pnpm dev --turbo\"\nports = [3000]\n").unwrap();
        let d = detect(&web, &root).unwrap();
        assert!(d.dir == root && d.script == "pnpm dev --turbo" && d.ports == vec![3000]);
        fs::remove_dir_all(&root).unwrap();
        let go = std::env::temp_dir().join(format!("devcmd-detect-go-{}", std::process::id()));
        fs::create_dir_all(&go).unwrap();
        fs::write(go.join("go.mod"), "module x").unwrap();
        assert!(detect(&go, &go).unwrap().script.contains("air"));
        fs::remove_dir_all(&go).unwrap();
    }
}
