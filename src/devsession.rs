//! Dev servers kept by the background service (`devcmd dev` while the service
//! runs). A session is a small file in the data folder: `devcmd dev` writes it
//! and attaches to its log, the service runs it – live sync, the dev server
//! there, the forwardings – and resumes every session after a restart (update,
//! reboot, new login) on the same local ports. Only stopping it (`devcmd dev
//! stop`, Ctrl-C while attached) removes it; a crash or restart does not.
//!
//! Per session, in `<data>/devcmd/dev/`: `<id>.json` (what to run; written by
//! the CLI, deleted to stop), `<id>.state.json` (state and local ports; written
//! by the service) and `<id>.log` (what the dev server and devcmd print).
//! `service.alive` is touched every second while the service runs sessions.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::build::{self, Action, Console, Lang};
use crate::config::Config;
use crate::devserver::{self, Live};

/// What `devcmd dev` asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    /// The folder the dev server runs in (below the project root).
    pub dir: PathBuf,
    /// Slug of the device it runs on.
    pub device: String,
    pub device_name: String,
    /// The shell command there.
    pub script: String,
    pub lang: Option<Lang>,
    /// Ports to forward; empty: those it opens.
    pub ports: Vec<u16>,
    pub created: u64,
    /// Runs on this machine (`--here`): no sync, no forwarding.
    #[serde(default)]
    pub here: bool,
    /// Memory limit (`3G`, `auto`); None: no guard.
    #[serde(default)]
    pub memory: Option<String>,
}

/// What the service reports about a session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// starting, running, waiting (device unreachable), restarting.
    pub state: String,
    pub detail: String,
    /// Local port by remote port: kept across restarts.
    pub pins: BTreeMap<u16, u16>,
    /// Local ports taken by another program right now.
    pub blocked: Vec<u16>,
    pub restarts: u32,
    /// Restarts for being over the memory limit.
    pub mem_restarts: u32,
    /// The limit was too low (over it right after starting): not enforced.
    pub guard_paused: bool,
    /// Memory of the dev server's processes and its limit (0: unknown).
    pub rss: u64,
    pub limit: u64,
    pub updated: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn root() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("dev")
}

fn def_path(id: &str) -> PathBuf {
    root().join(format!("{id}.json"))
}

fn state_path(id: &str) -> PathBuf {
    root().join(format!("{id}.state.json"))
}

pub fn log_path(id: &str) -> PathBuf {
    root().join(format!("{id}.log"))
}

/// The process group of a dev server running here (`--here`).
fn proc_path(id: &str) -> PathBuf {
    root().join(format!("{id}.proc"))
}

fn alive_path() -> PathBuf {
    root().join("service.alive")
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        dir: PathBuf,
        device: &str,
        device_name: &str,
        here: bool,
        script: String,
        lang: Option<Lang>,
        ports: Vec<u16>,
        memory: Option<String>,
    ) -> Session {
        Session {
            id: String::new(),
            dir,
            device: device.to_string(),
            device_name: device_name.to_string(),
            script,
            lang,
            ports,
            created: now(),
            here,
            memory,
        }
    }

    /// The command for people: `npm run dev`, not the install steps before it.
    pub fn command(&self) -> &str {
        self.script.rsplit("exec ").next().unwrap_or(&self.script)
    }

    /// The same dev server (another `devcmd dev` in the same place attaches).
    fn same(&self, o: &Session) -> bool {
        self.dir == o.dir
            && self.device == o.device
            && self.here == o.here
            && self.script == o.script
            && self.ports == o.ports
            && self.memory == o.memory
    }
}

/// Every session, oldest first.
pub fn list() -> Vec<Session> {
    let mut out: Vec<Session> = fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name().to_string_lossy().ends_with(".json")
                && !e.file_name().to_string_lossy().ends_with(".state.json")
        })
        .filter_map(|e| {
            fs::read(e.path())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
        })
        .collect();
    out.sort_by(|a: &Session, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
    out
}

pub fn load_state(id: &str) -> State {
    fs::read(state_path(id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Whether the background service runs dev sessions. `wait`: give a service
/// that is just starting a moment.
pub fn service_alive(wait: bool) -> bool {
    if std::env::var_os("DEVCMD_NO_SERVICE").is_some_and(|v| !v.is_empty() && v != "0") {
        return false;
    }
    let fresh = || {
        fs::metadata(alive_path())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(5))
    };
    if fresh() {
        return true;
    }
    if wait && crate::sync::service::installed() {
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            if fresh() {
                return true;
            }
        }
    }
    false
}

/// A free id from the folder and the device: `web-linux`, `web-linux-2` …
fn new_id(s: &Session, taken: &[Session]) -> String {
    let name = s
        .dir
        .file_name()
        .map(|n| crate::util::slug(&n.to_string_lossy()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "dev".into());
    let base: String = format!(
        "{}-{}",
        name.chars().take(40).collect::<String>(),
        if s.here { "here" } else { &s.device }
    );
    (1..)
        .map(|i| {
            if i == 1 {
                base.clone()
            } else {
                format!("{base}-{i}")
            }
        })
        .find(|id| !taken.iter().any(|t| t.id == *id))
        .expect("a free id")
}

/// Hands `s` to the service. Returns its id and whether it is new (false: the
/// same dev server runs already).
pub(crate) fn register(mut s: Session) -> Result<(String, bool)> {
    let all = list();
    if let Some(old) = all.iter().find(|o| o.same(&s)) {
        return Ok((old.id.clone(), false));
    }
    s.id = new_id(&s, &all);
    // Leftovers of an earlier session with this id.
    let _ = fs::remove_file(state_path(&s.id));
    let _ = fs::remove_file(log_path(&s.id));
    write_atomic(&def_path(&s.id), &serde_json::to_vec_pretty(&s)?)?;
    Ok((s.id, true))
}

/// `devcmd dev` with the service: hands `def` to it, then attaches (or not).
pub(crate) fn start(def: Session, device: &str, platform: &str, detach: bool) -> Result<i32> {
    let (id, fresh) = register(def)?;
    if fresh {
        eprintln!(
            "\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{device}\x1b[0m \x1b[2m({platform}) – session {id}, kept by the background service (comes back after restarts)\x1b[0m"
        );
    } else {
        eprintln!("\x1b[2m  this dev server runs already (session {id}) – attaching\x1b[0m");
    }
    if detach {
        eprintln!(
            "  logs: devcmd dev logs {id} -f · attach: devcmd dev attach {id} · stop: devcmd dev stop {id}"
        );
        return Ok(0);
    }
    attach(&id, !fresh)
}

/// Stops a session: the service ends it and cleans up.
pub fn remove(id: &str) -> Result<()> {
    fs::remove_file(def_path(id)).map_err(|e| anyhow::anyhow!("no dev server {id}: {e}"))?;
    if !service_alive(false) {
        let _ = fs::remove_file(state_path(id));
        let _ = fs::remove_file(log_path(id));
    }
    Ok(())
}

/// The session `id` (or a unique prefix); without: the one of this folder, or the only one.
pub fn resolve(id: Option<&str>) -> Result<Session> {
    let all = list();
    if all.is_empty() {
        bail!("no dev server runs in the background – start one with devcmd dev");
    }
    let ids = || {
        all.iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let hits: Vec<&Session> = match id {
        Some(id) => match all.iter().find(|s| s.id == id) {
            Some(s) => vec![s],
            None => all.iter().filter(|s| s.id.starts_with(id)).collect(),
        },
        None => {
            let cwd = std::env::current_dir()
                .ok()
                .and_then(|d| d.canonicalize().ok())
                .unwrap_or_default();
            let here: Vec<&Session> = all
                .iter()
                .filter(|s| cwd.starts_with(&s.dir) || s.dir.starts_with(&cwd))
                .collect();
            if here.is_empty() && all.len() == 1 {
                all.iter().collect()
            } else {
                here
            }
        }
    };
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("no such dev server – running: {}", ids()),
        _ => bail!(
            "several dev servers – name one: {}",
            hits.iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

// ---------------------------------------------------------------- service side

/// Appends to a session's log (rotated at 4 MB); quiet once the session stopped.
fn log_writer(id: &str, stop: Arc<AtomicBool>) -> build::Sink {
    let path = log_path(id);
    let file: Mutex<Option<File>> = Mutex::new(None);
    Arc::new(move |data: &[u8]| {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let mut f = file.lock().unwrap_or_else(|e| e.into_inner());
        if f.as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() > 4 << 20)
        {
            *f = None;
            let _ = fs::rename(&path, path.with_extension("log.old"));
        }
        if f.is_none() {
            let _ = fs::create_dir_all(root());
            *f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok();
        }
        if let Some(f) = f.as_mut() {
            let _ = f.write_all(data);
        }
    })
}

/// Sleeps `secs`, or less when `stop` is set.
fn nap(secs: u64, stop: &AtomicBool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs one session until it is stopped: connects (retrying while the device
/// is away), runs the dev server and restarts it when it ends.
fn run_session(s: Session, stop: Arc<AtomicBool>, resumed: bool) {
    let write = log_writer(&s.id, stop.clone());
    let w = write.clone();
    let out: devserver::Out = Arc::new(move |line: String| w(format!("{line}\n").as_bytes()));
    let state = Arc::new(Mutex::new(load_state(&s.id)));
    let pins = Arc::new(Mutex::new(state.lock().unwrap().pins.clone()));
    let blocked: Arc<Mutex<std::collections::BTreeSet<u16>>> = Default::default();
    let save = {
        let (id, stop, state, pins, blocked) = (
            s.id.clone(),
            stop.clone(),
            state.clone(),
            pins.clone(),
            blocked.clone(),
        );
        Arc::new(move || {
            if stop.load(Ordering::SeqCst) || !def_path(&id).exists() {
                return;
            }
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.pins = pins.lock().unwrap().clone();
            st.blocked = blocked.lock().unwrap().iter().copied().collect();
            st.updated = now();
            if let Ok(b) = serde_json::to_vec_pretty(&*st) {
                let _ = write_atomic(&state_path(&id), &b);
            }
        })
    };
    let set = |what: &str, detail: String| {
        {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.state = what.to_string();
            st.detail = detail;
        }
        save();
    };
    let live = Live {
        out: out.clone(),
        pins,
        blocked: blocked.clone(),
        saved: save.clone(),
    };
    let where_ = if s.here {
        "here".to_string()
    } else {
        format!("on {}", s.device_name)
    };
    if resumed {
        out(format!(
            "\x1b[36m↺\x1b[0m resumed by the devcmd service – {} {where_}",
            s.command()
        ));
        // The device ends the old dev server once it notices the lost connection.
        set("starting", "resuming".into());
        nap(2, &stop);
    }
    // Memory as the dev server reports it, into the state file now and then.
    let mem: Arc<build::JobMem> = Default::default();
    {
        let (mem, state, save, stop) = (mem.clone(), state.clone(), save.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                nap(5, &stop);
                let (rss, limit) = (
                    mem.rss.load(Ordering::SeqCst),
                    mem.limit.load(Ordering::SeqCst),
                );
                let changed = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    let changed = st.limit != limit || st.rss.abs_diff(rss) > st.rss / 20;
                    (st.rss, st.limit) = (rss, limit);
                    changed
                };
                if changed {
                    save();
                }
            }
        });
    }
    let record = proc_path(&s.id);
    let mut backoff = 2;
    let mut last_err = String::new();
    let mut notified = false;
    // Paused (None) when the limit turns out too low for the dev server.
    let mut memory = s.memory.clone();
    let mut streak = 0;
    while !stop.load(Ordering::SeqCst) {
        if s.here {
            set("running", String::new());
            out(format!(
                "\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m here \x1b[2m({})\x1b[0m",
                s.dir.display()
            ));
            let began = Instant::now();
            let res = devserver::run_local(
                &s.dir,
                &s.script,
                memory.as_deref(),
                &record,
                &write,
                &mem,
                &stop,
            );
            if stop.load(Ordering::SeqCst) {
                break;
            }
            mem.rss.store(0, Ordering::SeqCst);
            if mem_restarted(
                &s,
                &mem,
                &state,
                &out,
                &mut notified,
                began,
                &mut streak,
                &mut memory,
            ) {
                backoff = 2;
                continue;
            }
            backoff = ended(&s, res, began, backoff, &state, &out, &set, &stop);
            continue;
        }
        set("starting", format!("connecting to {}", s.device_name));
        let ready = Config::load()
            .and_then(|mut cfg| {
                // While it is away: a quick look instead of waking it up again and again.
                if let Some(p) = cfg
                    .peer(&s.device)
                    .filter(|p| !last_err.is_empty() && !p.addr.is_empty())
                    && !crate::sync::reachable(&p.addr)
                {
                    bail!("{} is not reachable at {}", p.name, p.addr);
                }
                build::choose_target(&mut cfg, Some(&s.device), s.lang)
            })
            .and_then(|t| {
                let opts = build::Opts {
                    on: None,
                    action: Action::Exec,
                    release: false,
                    lang: s.lang,
                    args: Vec::new(),
                };
                let mut p = build::prepare_in(&s.dir, &opts)?;
                p.lang = s.lang.or(p.lang);
                p.memory = memory.clone();
                Ok((t, p))
            });
        let (target, p) = match ready {
            Ok(r) => r,
            Err(e) => {
                let e = format!("{e:#}");
                if e != last_err {
                    out(format!("\x1b[33m!\x1b[0m {e} – retrying until it is back"));
                    last_err = e.clone();
                }
                set("waiting", e);
                nap(backoff, &stop);
                backoff = (backoff * 2).min(60);
                continue;
            }
        };
        last_err.clear();
        set("running", String::new());
        out(format!(
            "\x1b[1;34m▶\x1b[0m \x1b[1mdev server\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({})\x1b[0m",
            target.name,
            target.info.platform()
        ));
        let began = Instant::now();
        let con = Console::Sink(build::SinkConsole {
            write: write.clone(),
            cancel: stop.clone(),
            mem: mem.clone(),
            color: true,
        });
        let res = devserver::run_live(&target, &p, &s.script, &s.ports, &live, &con);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        blocked.lock().unwrap().clear();
        mem.rss.store(0, Ordering::SeqCst);
        // Over its memory limit: back at once, same ports (the browser reconnects).
        if mem_restarted(
            &s,
            &mem,
            &state,
            &out,
            &mut notified,
            began,
            &mut streak,
            &mut memory,
        ) {
            backoff = 2;
            continue;
        }
        backoff = ended(&s, res, began, backoff, &state, &out, &set, &stop);
    }
}

/// After a memory restart: says so (and notifies once). False: it was none.
#[allow(clippy::too_many_arguments)]
fn mem_restarted(
    s: &Session,
    mem: &build::JobMem,
    state: &Mutex<State>,
    out: &devserver::Out,
    notified: &mut bool,
    began: Instant,
    streak: &mut u32,
    memory: &mut Option<String>,
) -> bool {
    let Some(text) = devserver::mem_restart_text(s.command(), mem) else {
        return false;
    };
    out(format!("\x1b[36m↻\x1b[0m {text}"));
    if let Some(warn) = devserver::pause_if_too_soon(began, streak, memory) {
        out(format!("\x1b[33m!\x1b[0m {warn}"));
        state.lock().unwrap_or_else(|e| e.into_inner()).guard_paused = true;
    }
    state.lock().unwrap_or_else(|e| e.into_inner()).mem_restarts += 1;
    if !*notified {
        crate::notify::send(
            "devcmd dev",
            &format!("{} ({}): {text}", s.id, s.device_name),
        );
        *notified = true;
    }
    true
}

/// The dev server ended by itself (or the connection broke): restart after
/// `backoff` seconds; returns the next backoff.
#[allow(clippy::too_many_arguments)]
fn ended(
    s: &Session,
    res: Result<i32>,
    began: Instant,
    mut backoff: u64,
    state: &Mutex<State>,
    out: &devserver::Out,
    set: &dyn Fn(&str, String),
    stop: &AtomicBool,
) -> u64 {
    if began.elapsed() > Duration::from_secs(60) {
        backoff = 2;
    }
    let why = match res {
        Ok(code) => format!("the dev server ended (exit code {code})"),
        Err(e) => format!("{e:#}"),
    };
    out(format!(
        "\x1b[33m■\x1b[0m {why} – restarting in {backoff} s (devcmd dev stop {} ends it)",
        s.id
    ));
    state.lock().unwrap_or_else(|e| e.into_inner()).restarts += 1;
    set("restarting", why);
    nap(backoff, stop);
    (backoff * 2).min(60)
}

/// The service's side: runs every session, resumes them after a restart and
/// ends those that were stopped.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        let mut running: HashMap<String, (Session, Arc<AtomicBool>, std::thread::JoinHandle<()>)> =
            HashMap::new();
        let mut ending: Vec<(String, std::thread::JoinHandle<()>)> = Vec::new();
        let mut first = true;
        loop {
            let _ = fs::create_dir_all(root());
            let _ = fs::write(alive_path(), std::process::id().to_string());
            let want = list();
            if first && !want.is_empty() {
                log(format!("dev: resuming {} dev server(s)", want.len()));
            }
            let gone: Vec<String> = running
                .iter()
                .filter(|(_, (s, _, _))| !want.contains(s))
                .map(|(id, _)| id.clone())
                .collect();
            for id in gone {
                if let Some((_, stop, h)) = running.remove(&id) {
                    stop.store(true, Ordering::SeqCst);
                    log(format!("dev: {id} stopped"));
                    ending.push((id, h));
                }
            }
            for s in want {
                if running.contains_key(&s.id) {
                    continue;
                }
                if !first {
                    log(format!(
                        "dev: {} – {} on {}",
                        s.id,
                        s.command(),
                        s.device_name
                    ));
                }
                let stop = Arc::new(AtomicBool::new(false));
                let (s2, st, resumed) = (s.clone(), stop.clone(), first);
                let h = std::thread::spawn(move || run_session(s2, st, resumed));
                running.insert(s.id.clone(), (s, stop, h));
            }
            ending.retain(|(id, h)| {
                if !h.is_finished() {
                    return true;
                }
                if !def_path(id).exists() {
                    let _ = fs::remove_file(proc_path(id));
                    let _ = fs::remove_file(state_path(id));
                    let _ = fs::remove_file(log_path(id));
                    let _ = fs::remove_file(log_path(id).with_extension("log.old"));
                }
                false
            });
            first = false;
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

// ---------------------------------------------------------------- CLI side

#[cfg(unix)]
static SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(unix)]
extern "C" fn on_signal(sig: libc::c_int) {
    SIGNAL.store(sig, Ordering::SeqCst);
}

/// Ctrl-C stops, a closed terminal (SIGHUP) or TUI (SIGTERM) detaches.
pub(crate) fn catch_signals() {
    #[cfg(unix)]
    // SAFETY: the handler only stores into an atomic.
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }
}

/// Some(true): Ctrl-C, Some(false): SIGTERM / SIGHUP.
pub(crate) fn caught() -> Option<bool> {
    #[cfg(unix)]
    match SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        s => Some(s == libc::SIGINT),
    }
    #[cfg(not(unix))]
    None
}

/// Copies what was added to the log since `pos` to stdout; false: nobody reads
/// stdout any more.
fn pump(path: &Path, pos: &mut u64) -> bool {
    let Ok(mut f) = File::open(path) else {
        return true;
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < *pos {
        *pos = 0; // rotated
    }
    if len == *pos || f.seek(SeekFrom::Start(*pos)).is_err() {
        return true;
    }
    let mut buf = Vec::new();
    if f.take(len - *pos).read_to_end(&mut buf).is_ok() {
        *pos += buf.len() as u64;
        let mut o = std::io::stdout();
        if o.write_all(&buf)
            .and_then(|_| o.flush())
            .is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
        {
            return false;
        }
    }
    true
}

/// Where to start showing a log: its last `lines` lines.
fn tail_start(path: &Path, lines: usize) -> u64 {
    let data = fs::read(path).unwrap_or_default();
    let mut n = 0;
    for (i, b) in data.iter().enumerate().rev() {
        if *b == b'\n' && i + 1 < data.len() {
            n += 1;
            if n == lines {
                return i as u64 + 1;
            }
        }
    }
    0
}

/// Shows the session's output as it comes. Ctrl-C stops the session, SIGTERM
/// / SIGHUP (TUI, closed terminal) only detach. `tail`: begin with the last
/// lines instead of the start.
pub fn attach(id: &str, tail: bool) -> Result<i32> {
    catch_signals();
    let path = log_path(id);
    let mut pos = if tail { tail_start(&path, 40) } else { 0 };
    let mut down_since: Option<Instant> = None;
    loop {
        if !pump(&path, &mut pos) {
            return Ok(0); // the reader is gone: detach
        }
        match caught() {
            Some(true) => {
                remove(id)?;
                eprintln!("\x1b[2m■ dev server {id} stopped\x1b[0m");
                return Ok(0);
            }
            Some(false) => {
                eprintln!(
                    "\x1b[2mdetached – {id} keeps running: devcmd dev attach {id} · devcmd dev stop {id}\x1b[0m"
                );
                return Ok(0);
            }
            None => {}
        }
        if !def_path(id).exists() {
            pump(&path, &mut pos);
            eprintln!("\x1b[2m■ dev server {id} was stopped\x1b[0m");
            return Ok(0);
        }
        if service_alive(false) {
            down_since = None;
        } else if down_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(10) {
            eprintln!(
                "\x1b[33m!\x1b[0m the devcmd service is not running – {id} resumes when it starts again (devcmd service install)"
            );
            down_since = Some(Instant::now() + Duration::from_secs(3600));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// `devcmd dev logs [id] [-f]`.
pub fn logs(id: Option<&str>, follow: bool) -> Result<()> {
    let s = resolve(id)?;
    let path = log_path(&s.id);
    let mut pos = 0;
    pump(&path, &mut pos);
    while follow && def_path(&s.id).exists() {
        std::thread::sleep(Duration::from_millis(200));
        pump(&path, &mut pos);
    }
    Ok(())
}

/// `devcmd dev stop [id|all]`.
pub fn stop(id: Option<&str>) -> Result<()> {
    let ids: Vec<String> = if id == Some("all") {
        list().into_iter().map(|s| s.id).collect()
    } else {
        vec![resolve(id)?.id]
    };
    for id in &ids {
        remove(id)?;
        println!("\x1b[32m✓\x1b[0m stopped {id}");
    }
    if ids.is_empty() {
        println!("no dev server runs in the background");
    }
    Ok(())
}

/// Ports of a session: `3000`, `13000→3000`, `3000 (taken here)`.
fn ports_text(st: &State) -> String {
    let mut parts: Vec<String> = st
        .pins
        .iter()
        .map(|(remote, local)| {
            let p = if local == remote {
                local.to_string()
            } else {
                format!("{local}→{remote}")
            };
            if st.blocked.contains(local) {
                format!("{p} (taken here)")
            } else {
                p
            }
        })
        .collect();
    if parts.is_empty() {
        parts.push("–".into());
    }
    parts.join(" ")
}

/// `1.2 GB / 4.0 GB ↻2`: memory now, the limit, memory restarts.
fn mem_text(s: &Session, st: &State) -> String {
    let h = crate::sysinfo::human_bytes;
    let mut t = match (st.rss, st.limit) {
        (0, 0) if s.memory.is_some() => {
            format!("guard {}", s.memory.as_deref().unwrap_or_default())
        }
        (0, 0) => "–".to_string(),
        (r, 0) => h(r),
        (0, l) => format!("– / {}", h(l)),
        (r, l) => format!("{} / {}", h(r), h(l)),
    };
    if st.mem_restarts > 0 {
        t.push_str(&format!(" ↻{}", st.mem_restarts));
    }
    if st.guard_paused {
        t.push_str(" (guard paused)");
    }
    t
}

/// `devcmd dev ls`.
pub fn ls() -> Result<()> {
    let all = list();
    if all.is_empty() {
        println!(
            "no dev server runs in the background – start one with devcmd dev [--on <device>]"
        );
        return Ok(());
    }
    let alive = service_alive(false);
    let home = dirs::home_dir().unwrap_or_default();
    println!(
        "{:<24} {:<11} {:<14} {:<16} {:<22} {:<28} COMMAND",
        "ID", "STATE", "DEVICE", "LOCAL PORTS", "MEMORY", "FOLDER"
    );
    for s in &all {
        let st = load_state(&s.id);
        let state = if !alive {
            "paused".to_string()
        } else if st.state.is_empty() {
            "starting".into()
        } else {
            st.state.clone()
        };
        let dir = s
            .dir
            .strip_prefix(&home)
            .map(|d| format!("~/{}", d.display()))
            .unwrap_or_else(|_| s.dir.display().to_string());
        let device = if s.here {
            "here".to_string()
        } else {
            s.device_name.clone()
        };
        let ports = if s.here {
            "(here)".to_string()
        } else {
            ports_text(&st)
        };
        println!(
            "{:<24} {:<11} {:<14} {:<16} {:<22} {:<28} {}",
            s.id,
            state,
            device,
            ports,
            mem_text(s, &st),
            dir,
            s.command()
        );
        if alive && !st.detail.is_empty() && st.state != "running" {
            println!("  \x1b[2m{}\x1b[0m", st.detail);
        }
    }
    if !alive {
        println!(
            "\x1b[33m!\x1b[0m the devcmd service is not running – these come back when it starts (devcmd service install)"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(dir: &str, device: &str, created: u64) -> Session {
        Session {
            id: String::new(),
            dir: PathBuf::from(dir),
            device: device.into(),
            device_name: device.into(),
            script: "npm run dev".into(),
            lang: Some(Lang::Node),
            ports: vec![],
            created,
            here: false,
            memory: None,
        }
    }

    #[test]
    fn ids_and_sameness() {
        let mut a = session("/p/web", "linux", 1);
        assert_eq!(new_id(&a, &[]), "web-linux");
        a.id = "web-linux".into();
        let b = session("/q/web", "linux", 2);
        assert_eq!(new_id(&b, std::slice::from_ref(&a)), "web-linux-2");
        assert!(a.same(&session("/p/web", "linux", 9)));
        assert!(!a.same(&b));
        let mut c = session("/p/web", "linux", 1);
        c.ports = vec![3000];
        assert!(!a.same(&c));
        let mut h = session("/p/web", "linux", 1);
        h.here = true;
        assert_eq!(new_id(&h, std::slice::from_ref(&a)), "web-here");
        assert!(!a.same(&h));
        let mut st = State {
            rss: 3 << 29,
            limit: 4 << 30,
            mem_restarts: 2,
            ..Default::default()
        };
        assert_eq!(mem_text(&a, &st), "1.5 GB / 4.0 GB ↻2");
        (st.rss, st.limit, st.mem_restarts) = (0, 0, 0);
        h.memory = Some("auto".into());
        assert_eq!(mem_text(&h, &st), "guard auto");
    }

    #[test]
    fn port_text() {
        let mut st = State::default();
        assert_eq!(ports_text(&st), "–");
        st.pins.insert(3000, 3000);
        st.pins.insert(5173, 15173);
        st.blocked.push(3000);
        assert_eq!(ports_text(&st), "3000 (taken here) 15173→5173");
        // Ports survive the round trip through the state file (JSON object keys).
        let back: State = serde_json::from_slice(&serde_json::to_vec(&st).unwrap()).unwrap();
        assert_eq!(back.pins, st.pins);
    }

    #[test]
    fn tails() {
        let dir = std::env::temp_dir().join(format!("devcmd-devlog-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.log");
        fs::write(&f, "a\nb\nc\nd\n").unwrap();
        assert_eq!(tail_start(&f, 2), 4);
        assert_eq!(tail_start(&f, 10), 0);
        let mut pos = 6;
        fs::write(&f, "z\n").unwrap();
        // Rotated (shorter than what was read): starts over.
        pump(&f, &mut pos);
        assert_eq!(pos, 2);
        fs::remove_dir_all(&dir).unwrap();
    }
}
