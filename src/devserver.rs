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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
    /// Run it on this machine (no sync, no forwarding).
    pub here: bool,
    /// Memory limit (`3G`, `auto`, `off`).
    pub mem_limit: Option<String>,
    /// Next.js: run `next dev` with Turbopack.
    pub turbopack: bool,
}

/// The dev script of a Node.js project, installing dependencies when the
/// manifest or lockfile changed since the last install there.
pub(crate) fn node_script(dir: &Path) -> Result<String> {
    let has = |f: &str| dir.join(f).exists();
    let (pm, lock, install) = if has("bun.lockb") || has("bun.lock") {
        (
            "bun",
            if has("bun.lock") {
                "bun.lock"
            } else {
                "bun.lockb"
            },
            "bun install",
        )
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
        .and_then(|v| {
            v.get("scripts")
                .and_then(|s| s.as_object())
                .map(|o| o.keys().cloned().collect())
        })
        .unwrap_or_default();
    let script = ["dev", "start", "serve"]
        .into_iter()
        .find(|s| scripts.iter().any(|x| x == s));
    let Some(script) = script else {
        bail!(
            "package.json has no dev, start or serve script – give the command: devcmd dev --on <device> -- <command>"
        )
    };
    let stamp = "node_modules/.devcmd-installed";
    Ok(format!(
        "if [ ! -f {stamp} ] || [ package.json -nt {stamp} ] || [ {lock} -nt {stamp} ]; then {install} && mkdir -p node_modules && touch {stamp} || exit $?; fi; exec {pm} run {script}"
    ))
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
fn send_patch(
    http: &Http,
    project: &str,
    changed: &[(String, PathBuf)],
    deleted: &[String],
) -> Result<()> {
    let mut head = serde_json::to_vec(&PatchHead {
        delete: deleted.to_vec(),
    })?;
    head.push(b'\n');
    let mut files = Vec::new();
    for (name, path) in changed {
        // Files that vanish in between are simply sent next time (as deleted).
        if let (Ok(m), Ok(f)) = (fs::metadata(path), File::open(path)) {
            files.push((name.clone(), build::is_exec(&m), m.len(), f));
        }
    }
    let len = head.len() as u64
        + files
            .iter()
            .map(|(n, _, size, _)| build::entry_len(n, *size))
            .sum::<u64>();
    let mut s = http.send(
        "POST",
        &format!("/api/build/patch?project={project}"),
        "application/octet-stream",
        len,
    )?;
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
        Live {
            out: Arc::new(|l| eprintln!("{l}")),
            pins: Default::default(),
            blocked: Default::default(),
            saved: Arc::new(|| {}),
        }
    }
}

/// Mirrors every change below `root` to the device until `stop`.
fn live_sync(
    http: Http,
    project: String,
    root: PathBuf,
    device: String,
    live: Live,
    stop: Arc<AtomicBool>,
) {
    let mut known = snapshot(&root);
    let mut warned = false;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(250));
        let now = snapshot(&root);
        let differs = now.len() != known.len()
            || now
                .iter()
                .any(|(n, (s, t, _))| known.get(n).is_none_or(|(ks, kt, _)| ks != s || kt != t));
        if !differs {
            continue;
        }
        // Let editors finish writing (save all, formatters).
        std::thread::sleep(Duration::from_millis(80));
        let now = snapshot(&root);
        let changed: Vec<(String, PathBuf)> = now
            .iter()
            .filter(|(n, (s, t, _))| known.get(*n).is_none_or(|(ks, kt, _)| ks != s || kt != t))
            .map(|(n, (_, _, p))| (n.clone(), p.clone()))
            .collect();
        let deleted: Vec<String> = known
            .keys()
            .filter(|n| !now.contains_key(*n))
            .cloned()
            .collect();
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
                (live.out)(format!(
                    "\x1b[2m  ↻ {what} → {device} ({} ms)\x1b[0m",
                    started.elapsed().as_millis()
                ));
                known = now;
            }
            Err(e) => {
                if !warned {
                    (live.out)(format!(
                        "\x1b[33m!\x1b[0m syncing to {device}: {e:#} – retrying"
                    ));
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
fn follow_ports(
    http: Http,
    slug: String,
    device: String,
    remote_dir: String,
    fixed: Vec<u16>,
    live: Live,
    stop: Arc<AtomicBool>,
) {
    let mut active: HashMap<u16, Forwarding> = HashMap::new();
    let start = |port: u16, active: &mut HashMap<u16, Forwarding>, what: &str| {
        let pinned = live.pins.lock().unwrap().get(&port).copied();
        let res = match pinned {
            Some(local) => Forwarding::start_exact(&slug, local, port),
            None => Forwarding::start(&slug, port, port),
        };
        match res {
            Ok(f) => {
                let moved = if f.local != port && pinned.is_none() {
                    format!(" \x1b[33m(port {port} is taken here)\x1b[0m")
                } else {
                    String::new()
                };
                (live.out)(format!(
                    "\x1b[32m●\x1b[0m \x1b[1mhttp://localhost:{}\x1b[0m → {device} port {port}{what}{moved}",
                    f.local
                ));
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
                    let hint = if pinned.is_some() {
                        " – retrying; free it (or stop this dev server) to get it back"
                    } else {
                        ""
                    };
                    (live.out)(format!(
                        "\x1b[33m!\x1b[0m localhost:{local} → {device} port {port}: {e:#}{hint}"
                    ));
                    (live.saved)();
                }
            }
        }
    };
    // The workspace path below the data folder identifies the dev server's processes.
    let marker = remote_dir
        .find("devcmd/builds/")
        .map(|i| remote_dir[i..].to_string())
        .unwrap_or(remote_dir);
    while !stop.load(Ordering::SeqCst) {
        let wanted: Option<Vec<(u16, String)>> = if !fixed.is_empty() {
            Some(fixed.iter().map(|p| (*p, String::new())).collect())
        } else if let Ok((200, body)) =
            crate::server::http("GET", &http.ep, "/api/ports", None, Duration::from_secs(5))
            && let Ok(list) = serde_json::from_str::<Vec<crate::ports::Listener>>(&body)
        {
            let ours = list.into_iter().filter(|l| {
                !marker.is_empty() && l.dir.as_deref().is_some_and(|d| d.contains(&marker))
            });
            Some(
                ours.map(|l| {
                    (
                        l.port,
                        if l.kind.is_empty() {
                            String::new()
                        } else {
                            format!(" \x1b[2m({})\x1b[0m", l.kind)
                        },
                    )
                })
                .collect(),
            )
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
pub(crate) fn run_live(
    target: &build::Target,
    p: &build::Prepared,
    script: &str,
    fixed: &[u16],
    live: &Live,
    con: &Console,
) -> Result<i32> {
    let stop = Arc::new(AtomicBool::new(false));
    let started = AtomicBool::new(false);
    let on_start = |remote_dir: &str| {
        if started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (http, project, root, device, l, st) = (
            Http {
                ep: target.http.ep.clone(),
            },
            p.project().to_string(),
            p.root.clone(),
            target.name.clone(),
            live.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || live_sync(http, project, root, device, l, st));
        let (http, slug, device, dir, ports, l, st) = (
            Http {
                ep: target.http.ep.clone(),
            },
            target.slug.clone(),
            target.name.clone(),
            remote_dir.to_string(),
            fixed.to_vec(),
            live.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || follow_ports(http, slug, device, dir, ports, l, st));
    };
    let opts = build::Opts {
        on: Some(target.slug.clone()),
        action: Action::Exec,
        release: false,
        lang: p.lang,
        args: vec![script.to_string()],
    };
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
    let uv = if dir.join("pyproject.toml").exists() {
        "if command -v uv >/dev/null 2>&1; then uv sync --quiet || exit $?; exec uv run python manage.py runserver; fi; "
    } else {
        ""
    };
    format!("{uv}{venv}exec .venv/bin/python manage.py runserver")
}

/// A Rails project: `bundle install` when the Gemfile changed, then bin/dev or bin/rails server.
pub(crate) fn rails_script(dir: &Path) -> String {
    let lock = if dir.join("Gemfile.lock").exists() {
        " || [ Gemfile.lock -nt $S ]"
    } else {
        ""
    };
    let run = if dir.join("bin/dev").exists() {
        "bin/dev"
    } else {
        "bin/rails server"
    };
    format!(
        "S=tmp/.devcmd-bundled; mkdir -p tmp; if [ ! -f $S ] || [ Gemfile -nt $S ]{lock}; then bundle install --quiet && touch $S || exit $?; fi; exec {run}"
    )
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
    Detected {
        dir: dir.to_path_buf(),
        script,
        lang,
        what: what.into(),
        ports: Vec::new(),
    }
}

/// The dev server of the project at or above `cwd` (up to `root`).
pub(crate) fn detect(cwd: &Path, root: &Path) -> Result<Detected> {
    // 1. `.devcmd.toml` with `dev = …` wins.
    if let Some(dir) = crate::up::find(cwd).filter(|d| d.starts_with(root))
        && let Some(dev) = crate::up::load(&dir)?.dev
    {
        let what = format!("{} from {}", dev.command(), crate::up::FILE);
        return Ok(Detected {
            script: dev.command().to_string(),
            lang: None,
            what,
            ports: dev.ports().to_vec(),
            dir,
        });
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
            return Ok(found(
                dir,
                django_script(dir),
                Some(Lang::Python),
                "Django (manage.py runserver)",
            ));
        }
        if has("Gemfile") && (has("bin/rails") || has("bin/dev")) {
            let what = if has("bin/dev") {
                "Rails (bin/dev)"
            } else {
                "Rails (bin/rails server)"
            };
            return Ok(found(dir, rails_script(dir), None, what));
        }
        if has("go.mod") {
            return Ok(found(
                dir,
                go_script(),
                Some(Lang::Go),
                "Go with Air (rebuilds and restarts on changes)",
            ));
        }
    }
    bail!(
        "no dev server found – devcmd dev knows package.json (dev/start/serve), Django, Rails and Go (Air).\n  Give the command: devcmd dev --on <device> -- <command>, or put dev = \"…\" in {}",
        crate::up::FILE
    )
}

/// A Next.js app: `next` in package.json and a dev script running `next dev`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NextApp {
    /// (major, minor) – installed, or from the version range.
    pub(crate) version: Option<(u64, u64)>,
    /// Runs with Turbopack already (flag, or Next.js 16+).
    pub(crate) turbo: bool,
}

impl NextApp {
    /// The Turbopack flag of this version: `--turbopack` (15+), `--turbo` (13.4+).
    pub(crate) fn turbo_flag(&self) -> Option<&'static str> {
        match self.version {
            Some((m, _)) if m >= 15 => Some("--turbopack"),
            Some((m, n)) if m == 14 || (m == 13 && n >= 4) => Some("--turbo"),
            _ => None,
        }
    }
}

pub(crate) fn next_app(dir: &Path, command: &str) -> Option<NextApp> {
    let pkg: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("package.json")).ok()?).ok()?;
    let range = ["dependencies", "devDependencies"]
        .iter()
        .find_map(|k| pkg.get(k)?.get("next")?.as_str().map(str::to_string))?;
    let dev = pkg
        .get("scripts")
        .and_then(|s| s.get("dev"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runs = if command.contains("next dev") {
        command
    } else {
        dev
    };
    if !runs.contains("next dev") || !(command.contains("next dev") || command.ends_with("run dev"))
    {
        return None;
    }
    let installed = fs::read(dir.join("node_modules/next/package.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("version")?.as_str().map(str::to_string));
    let version = installed
        .as_deref()
        .unwrap_or(&range)
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .split('.')
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .ok()
        })
        .collect::<Vec<_>>();
    let version = match version.as_slice() {
        [Some(m), Some(n), ..] => Some((*m, *n)),
        [Some(m)] => Some((*m, 0)),
        _ => None,
    };
    // Turbopack is the default from Next.js 16 on (`--webpack` opts out).
    let default_turbo = version.is_some_and(|(m, _)| m >= 16)
        && !runs.contains("--webpack")
        && !command.contains("--webpack");
    Some(NextApp {
        version,
        turbo: default_turbo || runs.contains("--turbo") || command.contains("--turbo"),
    })
}

/// `command` with `flag` added for `next dev` (through `npm run`: after `--`).
pub(crate) fn with_flag(command: &str, flag: &str) -> String {
    if command == "npm run dev" || command.ends_with(" npm run dev") {
        format!("{command} -- {flag}")
    } else {
        format!("{command} {flag}")
    }
}

/// Runs `script` in `dir` on this machine – in its own process group,
/// recorded in `record`, with the memory guard – until it ends, `stop` is set
/// or it is over the limit (then `mem.restart` is set). Output goes to `write`.
pub(crate) fn run_local(
    dir: &Path,
    script: &str,
    memory: Option<&str>,
    record: &Path,
    write: &build::Sink,
    mem: &build::JobMem,
    stop: &AtomicBool,
) -> Result<i32> {
    use std::process::{Command, Stdio};
    if let Some(old) = crate::procguard::reap(record) {
        write(
            format!(
                "\x1b[2m  ended a left-over dev server (pid {})\x1b[0m\n",
                old.pid
            )
            .as_bytes(),
        );
    }
    let limit = memory.and_then(crate::procguard::resolve_limit);
    let mut cmd = Command::new("sh");
    cmd.args(["-c", script])
        .current_dir(dir)
        .env("PATH", build::tool_path())
        .env("CLICOLOR_FORCE", "1")
        .env("FORCE_COLOR", "1");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(limit) = limit
        && let Some(opts) = crate::procguard::node_options(
            std::env::var("NODE_OPTIONS").ok().as_deref(),
            script,
            limit,
        )
    {
        cmd.env("NODE_OPTIONS", opts);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    crate::procguard::die_with_parent(&mut cmd);
    write(format!("\x1b[2m  $ {script}\x1b[0m\n").as_bytes());
    let mut child = cmd.spawn()?;
    let pgid = child.id();
    crate::procguard::record(record, pgid, script);
    for r in [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let w = write.clone();
        std::thread::spawn(move || {
            let mut r = r;
            let mut buf = [0u8; 8192];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                w(&buf[..n]);
            }
        });
    }
    let mut guard = limit.map(crate::procguard::MemGuard::new);
    let end = |child: &mut std::process::Child| {
        crate::procguard::kill_group(pgid, Duration::from_secs(10));
        let _ = child.wait();
        let _ = fs::remove_file(record);
    };
    loop {
        if let Some(st) = child.try_wait()? {
            let _ = fs::remove_file(record);
            return Ok(st.code().unwrap_or(-1));
        }
        if stop.load(Ordering::SeqCst) {
            end(&mut child);
            return Ok(0);
        }
        if let Some(g) = guard.as_mut()
            && let Some(over) = g.check(pgid)
        {
            mem.rss.store(g.rss, Ordering::SeqCst);
            mem.limit.store(g.limit, Ordering::SeqCst);
            if over {
                mem.restart.store(g.rss, Ordering::SeqCst);
                end(&mut child);
                if let Some(freed) = crate::procguard::trim_next_cache(dir) {
                    write(
                        format!(
                            "\x1b[2m  removed .next/cache/webpack ({})\x1b[0m\n",
                            crate::sysinfo::human_bytes(freed)
                        )
                        .as_bytes(),
                    );
                }
                return Ok(-1);
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// "restarted next dev at 3.2 GB (limit 3.0 GB)" after a memory restart.
pub(crate) fn mem_restart_text(command: &str, mem: &build::JobMem) -> Option<String> {
    let rss = mem.restart.swap(0, Ordering::SeqCst);
    (rss > 0).then(|| {
        format!(
            "restarted {command} at {} (limit {})",
            crate::sysinfo::human_bytes(rss),
            crate::sysinfo::human_bytes(mem.limit.load(Ordering::SeqCst))
        )
    })
}

/// A dev server over its limit twice in a row within a minute of starting
/// needs more than that to run at all: restarting it again and again helps
/// nobody. Turns the guard off (`memory` = None) and returns what to tell the
/// user. `streak` counts such quick restarts.
pub(crate) fn pause_if_too_soon(
    began: Instant,
    streak: &mut u32,
    memory: &mut Option<String>,
) -> Option<String> {
    if began.elapsed() >= Duration::from_secs(60) {
        *streak = 0;
        return None;
    }
    *streak += 1;
    if *streak < 2 || memory.is_none() {
        return None;
    }
    let limit = memory.take().unwrap_or_default();
    Some(format!(
        "it needs more than {limit} right after starting – the memory guard is paused for this dev server; raise it: devcmd dev --mem-limit <size> (or [dev] memory_limit)"
    ))
}

/// Ctrl-C ends the foreground dev server (`--here` without the service).
fn stop_on_signal() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    crate::devsession::catch_signals();
    let st = stop.clone();
    std::thread::spawn(move || {
        while crate::devsession::caught().is_none() {
            std::thread::sleep(Duration::from_millis(100));
        }
        st.store(true, Ordering::SeqCst);
    });
    stop
}

pub fn run(o: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let probe = build::Opts {
        on: o.on.clone(),
        action: Action::Exec,
        release: false,
        lang: None,
        args: Vec::new(),
    };
    let mut p = build::prepare(&probe)?;
    let cwd = p.root.join(&p.rel);
    let mut ports = o.ports.clone();
    let mut on = o.on.clone();
    let explicit = !o.args.is_empty();
    let (mut script, lang) = if explicit {
        let script = if o.args.len() == 1 {
            o.args[0].clone()
        } else {
            build::sh_args(&o.args)
        };
        (script, None)
    } else {
        let Detected {
            dir,
            script,
            lang,
            what,
            ports: fixed,
        } = detect(&cwd, &p.root)?;
        eprintln!("\x1b[2m  dev server: {what}\x1b[0m");
        p.rel = build::rel_name(&p.root, &dir).unwrap_or_default();
        if ports.is_empty() {
            ports = fixed;
        }
        // The device from .devcmd.toml, unless --on says otherwise.
        if on.is_none()
            && let Some(d) = crate::up::find(&dir)
                .and_then(|d| crate::up::load(&d).ok())
                .and_then(|pr| pr.device)
                .filter(|d| d != "local")
        {
            on = Some(d);
        }
        (script, lang)
    };
    p.lang = lang.or(p.lang);
    let dir = p.root.join(&p.rel);
    // Here the project's own dependencies are used as they are: no install step.
    if o.here && !explicit && p.lang == Some(Lang::Node) {
        script = format!("exec {}", script.rsplit("exec ").next().unwrap_or(&script));
    }
    let shown = script.rsplit("exec ").next().unwrap_or(&script).to_string();

    // Next.js: Turbopack on request (or a hint), the memory guard by default.
    let next = next_app(&dir, &shown);
    if o.turbopack {
        let Some(flag) = next.as_ref().and_then(|n| n.turbo_flag()) else {
            bail!("--turbopack needs a Next.js app with next 13.4 or newer (dev script `next dev`)")
        };
        if !next.as_ref().is_some_and(|n| n.turbo) {
            script = with_flag(&script, flag);
        }
    } else if let Some(flag) = next
        .as_ref()
        .filter(|n| !n.turbo)
        .and_then(|n| n.turbo_flag())
    {
        eprintln!(
            "\x1b[2m  tip: next dev {flag} (Turbopack) needs much less memory – devcmd dev --turbopack, or add it to the dev script\x1b[0m"
        );
    }
    let memory = o
        .mem_limit
        .clone()
        .or_else(|| cfg.dev.memory_limit.clone())
        .or_else(|| next.as_ref().map(|_| "auto".to_string()));
    if let Some(m) = memory
        .as_deref()
        .filter(|m| !["auto", "off", "0"].contains(&m.to_ascii_lowercase().as_str()))
    {
        crate::procguard::parse_size(m)?;
    }
    let memory = memory.filter(|m| !m.eq_ignore_ascii_case("off") && m != "0");
    if let Some(m) = &memory {
        let what = if m.eq_ignore_ascii_case("auto") {
            "a quarter of the RAM there, 2–8 GB".to_string()
        } else {
            m.clone()
        };
        eprintln!(
            "\x1b[2m  memory guard: restarts it above {what} (--mem-limit, [dev] memory_limit; off: --mem-limit off)\x1b[0m"
        );
    }
    p.memory = memory.clone();

    if o.here {
        let name = cfg.device_name();
        if crate::devsession::service_alive(true) {
            let def = crate::devsession::Session::new(
                dir,
                &crate::util::slug(&name),
                &name,
                true,
                script,
                p.lang,
                Vec::new(),
                memory,
            );
            return crate::devsession::start(def, &name, "this device", o.detach);
        }
        if o.detach {
            bail!(
                "--detach needs the background service (devcmd service install), and DEVCMD_NO_SERVICE unset"
            );
        }
        eprintln!(
            "\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m here \x1b[2m– Ctrl-C stops it\x1b[0m"
        );
        let stop = stop_on_signal();
        let mem = build::JobMem::default();
        let write: build::Sink = Arc::new(|d: &[u8]| {
            let mut o = std::io::stdout();
            let _ = o.write_all(d);
            let _ = o.flush();
        });
        let record = std::env::temp_dir().join(format!("devcmd-dev-{}.json", std::process::id()));
        let (mut memory, mut streak) = (memory, 0);
        loop {
            let began = Instant::now();
            let code = run_local(
                &dir,
                &script,
                memory.as_deref(),
                &record,
                &write,
                &mem,
                &stop,
            )?;
            match mem_restart_text(&shown, &mem) {
                Some(t) if !stop.load(Ordering::SeqCst) => eprintln!("\x1b[36m↻\x1b[0m {t}"),
                _ => return Ok(code),
            }
            if let Some(w) = pause_if_too_soon(began, &mut streak, &mut memory) {
                eprintln!("\x1b[33m!\x1b[0m {w}");
            }
        }
    }

    let target = build::choose_target(&mut cfg, on.as_deref(), p.lang)?;
    let host = target
        .http
        .ep
        .addr
        .rsplit_once(':')
        .map(|(h, _)| h.to_string())
        .unwrap_or_default();
    let same_machine = crate::util::is_local_host(&host);
    if !same_machine
        && let Ok(info) = crate::server::fetch_info(&target.http.ep)
        && info.access.is_some_and(|a| !a.ports)
    {
        bail!(
            "the dev server on {} is reached through its ports share – run `devcmd allow ports` there",
            target.name
        );
    }
    // The background service owns it: it survives this terminal and restarts.
    if crate::devsession::service_alive(true) {
        let def = crate::devsession::Session::new(
            dir,
            &target.slug,
            &target.name,
            false,
            script,
            p.lang,
            ports,
            memory,
        );
        return crate::devsession::start(def, &target.name, &target.info.platform(), o.detach);
    }
    if o.detach {
        bail!(
            "--detach needs the background service (devcmd service install), and DEVCMD_NO_SERVICE unset"
        );
    }
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({}) – changes here reach it right away, Ctrl-C stops it\x1b[0m",
        target.name,
        target.info.platform()
    );
    let write: build::Sink = Arc::new(|d: &[u8]| {
        let mut o = std::io::stdout();
        let _ = o.write_all(d);
        let _ = o.flush();
    });
    let con = Console::Sink(build::SinkConsole {
        write,
        cancel: Default::default(),
        mem: Default::default(),
        color: std::io::IsTerminal::is_terminal(&std::io::stdout()),
    });
    let Console::Sink(c) = &con else {
        unreachable!()
    };
    let live = Live::terminal();
    let mut streak = 0;
    loop {
        let began = Instant::now();
        let code = run_live(&target, &p, &script, &ports, &live, &con)?;
        match mem_restart_text(&shown, &c.mem) {
            Some(t) => eprintln!("\x1b[36m↻\x1b[0m {t}"),
            None => return Ok(code),
        }
        if let Some(w) = pause_if_too_soon(began, &mut streak, &mut p.memory) {
            eprintln!("\x1b[33m!\x1b[0m {w}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_scripts() {
        let dir = std::env::temp_dir().join(format!("devcmd-dev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"dev":"next dev","build":"next build"}}"#,
        )
        .unwrap();
        fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        let s = node_script(&dir).unwrap();
        assert!(
            s.contains("pnpm install --frozen-lockfile")
                && s.ends_with("exec pnpm run dev")
                && s.contains("pnpm-lock.yaml -nt"),
            "{s}"
        );
        fs::write(dir.join("package.json"), r#"{"scripts":{"build":"x"}}"#).unwrap();
        assert!(node_script(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn guard_pause() {
        let (mut streak, mut memory) = (0, Some("1G".to_string()));
        let long_ago = Instant::now() - Duration::from_secs(300);
        assert!(
            pause_if_too_soon(Instant::now(), &mut streak, &mut memory).is_none()
                && memory.is_some()
        );
        assert!(pause_if_too_soon(long_ago, &mut streak, &mut memory).is_none() && streak == 0);
        assert!(pause_if_too_soon(Instant::now(), &mut streak, &mut memory).is_none());
        assert!(
            pause_if_too_soon(Instant::now(), &mut streak, &mut memory).is_some()
                && memory.is_none()
        );
    }

    #[test]
    fn nextjs() {
        let dir = std::env::temp_dir().join(format!("devcmd-next-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("node_modules/next")).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"dev":"next dev"},"dependencies":{"next":"^14.2.3"}}"#,
        )
        .unwrap();
        let n = next_app(&dir, "npm run dev").unwrap();
        assert_eq!(
            (n.version, n.turbo, n.turbo_flag()),
            (Some((14, 2)), false, Some("--turbo"))
        );
        // The installed version wins over the range.
        fs::write(
            dir.join("node_modules/next/package.json"),
            r#"{"version":"15.1.0"}"#,
        )
        .unwrap();
        assert_eq!(
            next_app(&dir, "npm run dev").unwrap().turbo_flag(),
            Some("--turbopack")
        );
        assert!(next_app(&dir, "next dev --turbopack").unwrap().turbo);
        fs::write(
            dir.join("node_modules/next/package.json"),
            r#"{"version":"16.0.1"}"#,
        )
        .unwrap();
        assert!(next_app(&dir, "npm run dev").unwrap().turbo);
        assert!(!next_app(&dir, "next dev --webpack").unwrap().turbo);
        assert_eq!(next_app(&dir, "node server.js"), None);
        assert_eq!(
            with_flag("exec npm run dev", "--turbopack"),
            "exec npm run dev -- --turbopack"
        );
        assert_eq!(
            with_flag("exec pnpm run dev", "--turbopack"),
            "exec pnpm run dev --turbopack"
        );
        fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"dev":"vite"},"devDependencies":{"vite":"5"}}"#,
        )
        .unwrap();
        assert_eq!(next_app(&dir, "npm run dev"), None);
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
        assert!(
            d.dir == root && d.script.ends_with("exec npm run dev") && d.lang == Some(Lang::Node),
            "{}",
            d.script
        );
        // The nearest folder counts.
        fs::write(root.join("api/Gemfile"), "").unwrap();
        fs::write(root.join("api/bin/dev"), "").unwrap();
        let d = detect(&root.join("api"), &root).unwrap();
        assert!(
            d.dir == root.join("api") && d.script.ends_with("exec bin/dev"),
            "{}",
            d.script
        );
        fs::write(web.join("manage.py"), "").unwrap();
        fs::write(web.join("requirements.txt"), "django").unwrap();
        let d = detect(&web, &root).unwrap();
        assert!(
            d.script.contains("pip install --quiet -r requirements.txt")
                && d.script.ends_with("manage.py runserver")
                && d.lang == Some(Lang::Python),
            "{}",
            d.script
        );
        // .devcmd.toml wins over everything.
        fs::write(
            root.join(".devcmd.toml"),
            "[dev]\ncommand = \"pnpm dev --turbo\"\nports = [3000]\n",
        )
        .unwrap();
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
