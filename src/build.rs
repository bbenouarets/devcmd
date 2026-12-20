//! Remote builds: build, test or run the current project on a paired device.
//!
//! The client sends the project (tracked plus untracked, not ignored files) to
//! the build device. That device keeps one workspace per client and project,
//! so only changed files travel and incremental builds stay fast. Output is
//! streamed back live; after a build the binaries come back to
//! `.devcmd/out/<device>/` – built natively for the build device's platform.
//!
//! A device only accepts builds after `devcmd builder on` (opt-in).
//!
//! Wire formats (integers big endian):
//! * file archive: per file `u32 path-len, path, u8 flags (1 = executable), u64 size, bytes`
//! * run stream: frames `u8 kind, u32 len, data`; kinds: `s` start (JSON),
//!   `o` output, `h` heartbeat, `x` exit (JSON)

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tiny_http::{Method, Request, Response};

use crate::config::Config;
use crate::tls::Stream;
use crate::{peers, util};

// ---------------------------------------------------------------- shared types

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Lang {
    #[serde(rename = "go")]
    #[value(name = "go", alias = "golang")]
    Go,
    #[serde(rename = "rust")]
    #[value(name = "rust", alias = "cargo")]
    Rust,
    #[serde(rename = "csharp")]
    #[value(name = "csharp", alias = "cs", alias = "dotnet")]
    CSharp,
    #[serde(rename = "swift")]
    #[value(name = "swift")]
    Swift,
    #[serde(rename = "xcode")]
    #[value(name = "xcode", alias = "xcodebuild")]
    Xcode,
    #[serde(rename = "node")]
    #[value(
        name = "node",
        alias = "js",
        alias = "ts",
        alias = "bun",
        alias = "npm"
    )]
    Node,
    #[serde(rename = "python")]
    #[value(name = "python", alias = "py")]
    Python,
    #[serde(rename = "java")]
    #[value(name = "java", alias = "kotlin", alias = "gradle", alias = "maven")]
    Java,
}

/// All toolchains `devcmd builder status` and `/api/info` report.
const TOOLS: [&str; 13] = [
    "go",
    "cargo",
    "dotnet",
    "swift",
    "xcodebuild",
    "node",
    "bun",
    "python3",
    "uv",
    "java",
    "gradle",
    "mvn",
    "npm",
];

fn has_file(dir: &Path, name: &str) -> bool {
    dir.join(name).is_file()
}

fn has_ext(dir: &Path, exts: &[&str]) -> bool {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten().any(|e| {
                let n = e.file_name().to_string_lossy().to_lowercase();
                exts.iter().any(|x| n.ends_with(x))
            })
        })
        .unwrap_or(false)
}

impl Lang {
    pub fn label(self) -> &'static str {
        match self {
            Lang::Go => "Go",
            Lang::Rust => "Rust",
            Lang::CSharp => "C#",
            Lang::Swift => "Swift",
            Lang::Xcode => "Xcode",
            Lang::Node => "Node.js",
            Lang::Python => "Python",
            Lang::Java => "Java/Kotlin",
        }
    }

    /// The toolchain a device needs (as listed in `BuildInfo::tools`).
    fn tool(self) -> &'static str {
        match self {
            Lang::Go => "go",
            Lang::Rust => "cargo",
            Lang::CSharp => "dotnet",
            Lang::Swift => "swift",
            Lang::Xcode => "xcodebuild",
            Lang::Node => "node",
            Lang::Python => "python3",
            Lang::Java => "java",
        }
    }

    /// Can a device with these toolchains build this language?
    fn available(self, tools: &[String]) -> bool {
        let has = |t: &str| tools.iter().any(|x| x == t);
        match self {
            Lang::Node => has("node") || has("bun"),
            Lang::Python => has("python3") || has("uv"),
            l => has(l.tool()),
        }
    }

    /// Does `dir` hold a project of this language?
    fn marks(self, dir: &Path) -> bool {
        match self {
            Lang::Go => dir.join("go.mod").is_file(),
            Lang::Rust => dir.join("Cargo.toml").is_file(),
            Lang::CSharp => fs::read_dir(dir)
                .map(|rd| {
                    rd.flatten().any(|e| {
                        let n = e.file_name().to_string_lossy().to_lowercase();
                        [".csproj", ".fsproj", ".sln", ".slnx"]
                            .iter()
                            .any(|x| n.ends_with(x))
                    })
                })
                .unwrap_or(false),
            Lang::Swift => has_file(dir, "Package.swift"),
            Lang::Xcode => has_ext(dir, &[".xcodeproj", ".xcworkspace"]),
            Lang::Node => has_file(dir, "package.json"),
            Lang::Python => ["pyproject.toml", "requirements.txt", "setup.py"]
                .iter()
                .any(|f| has_file(dir, f)),
            Lang::Java => [
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts",
                "pom.xml",
            ]
            .iter()
            .any(|f| has_file(dir, f)),
        }
    }

    pub(crate) fn detect(dir: &Path) -> Option<Lang> {
        [
            Lang::Rust,
            Lang::Go,
            Lang::CSharp,
            Lang::Xcode,
            Lang::Swift,
            Lang::Java,
            Lang::Python,
            Lang::Node,
        ]
        .into_iter()
        .find(|l| l.marks(dir))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Build,
    Test,
    Run,
    Exec,
}

impl Action {
    fn verb(self) -> &'static str {
        match self {
            Action::Build => "build",
            Action::Test => "test",
            Action::Run => "run",
            Action::Exec => "exec",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Job {
    project: String,
    /// Directory to run in, relative to the project root, `/`-separated.
    workdir: String,
    lang: Option<Lang>,
    action: Action,
    release: bool,
    args: Vec<String>,
    /// The client prints to a terminal: ask tools for colours.
    color: bool,
    /// Memory limit of the whole job (`3G`, `auto`): it is ended above it
    /// (dev servers: the client starts it again).
    #[serde(default)]
    memory: Option<String>,
}

/// What a job reports about its memory (`m` frames).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct MemReport {
    pub(crate) rss: u64,
    pub(crate) limit: u64,
    /// It was over the limit and is being ended.
    pub(crate) restart: bool,
}

/// What a device offers for remote builds (part of `/api/info`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BuildInfo {
    pub accept: bool,
    pub os: String,
    pub arch: String,
    /// Toolchains found: `go`, `cargo`, `dotnet`, `swift`, `node`, …
    pub tools: Vec<String>,
}

impl BuildInfo {
    pub fn platform(&self) -> String {
        format!("{}/{}", self.os, self.arch)
    }
}

pub fn local_info(accept: bool) -> BuildInfo {
    BuildInfo {
        accept,
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        tools: TOOLS
            .iter()
            .filter(|t| which(t).is_some())
            .map(|t| t.to_string())
            .collect(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Start {
    command: String,
    platform: String,
    /// Absolute working directory on the build device (debugger path mapping).
    #[serde(default)]
    dir: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Exit {
    code: i32,
    secs: f64,
    artifacts: usize,
    bytes: u64,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FileMeta {
    size: u64,
    hash: u64,
    exec: bool,
}

type Manifest = BTreeMap<String, FileMeta>;

#[derive(Serialize, Deserialize)]
struct SyncRequest {
    project: String,
    files: Manifest,
}

#[derive(Serialize, Deserialize)]
struct SyncReply {
    need: Vec<String>,
}

/// FNV-1a 64 – change detection only, not a security boundary.
fn fnv(mut r: impl Read) -> io::Result<u64> {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(h);
        }
        for b in &buf[..n] {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
}

/// `a/b.txt` style path that cannot escape its directory.
fn safe_rel(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.len() > 4096 || p.contains('\\') || p.contains('\0') {
        return None;
    }
    let path = Path::new(p);
    let ok = path.components().all(|c| matches!(c, Component::Normal(_)));
    ok.then(|| path.to_path_buf())
}

pub(crate) fn is_exec(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn set_exec(path: &Path, exec: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if exec { 0o755 } else { 0o644 };
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, exec);
}

pub(crate) fn entry_len(name: &str, size: u64) -> u64 {
    4 + name.len() as u64 + 1 + 8 + size
}

pub(crate) fn write_entry(
    w: &mut impl Write,
    name: &str,
    exec: bool,
    size: u64,
    mut data: impl Read,
) -> Result<()> {
    w.write_all(&(name.len() as u32).to_be_bytes())?;
    w.write_all(name.as_bytes())?;
    w.write_all(&[exec as u8])?;
    w.write_all(&size.to_be_bytes())?;
    let n = io::copy(&mut (&mut data).take(size), w)?;
    if n != size {
        bail!("{name} changed while it was sent – run again");
    }
    Ok(())
}

/// Reads the next archive entry header; `None` at the end of the archive.
pub(crate) fn read_entry_header(r: &mut impl Read) -> Result<Option<(String, bool, u64)>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut len[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            bail!("truncated archive");
        }
        got += n;
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > 4096 {
        bail!("invalid archive entry");
    }
    let mut name = vec![0u8; len];
    r.read_exact(&mut name)?;
    let mut flags = [0u8; 1];
    r.read_exact(&mut flags)?;
    let mut size = [0u8; 8];
    r.read_exact(&mut size)?;
    Ok(Some((
        String::from_utf8(name).map_err(|_| anyhow!("invalid file name"))?,
        flags[0] & 1 == 1,
        u64::from_be_bytes(size),
    )))
}

/// Writes one archive entry below `dir`; returns the content hash.
pub(crate) fn extract_entry(
    r: &mut impl Read,
    dir: &Path,
    name: &str,
    exec: bool,
    size: u64,
) -> Result<u64> {
    let rel = safe_rel(name).ok_or_else(|| anyhow!("invalid path {name:?}"))?;
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Remove first: replaces read-only files and running executables cleanly.
    if path.is_dir() {
        fs::remove_dir_all(&path)?;
    } else {
        let _ = fs::remove_file(&path);
    }
    let mut file = File::create(&path).with_context(|| format!("writing {}", path.display()))?;
    let mut hasher = HashWriter {
        inner: &mut file,
        hash: 0xcbf29ce484222325,
    };
    let n = io::copy(&mut r.take(size), &mut hasher)?;
    let hash = hasher.hash;
    if n != size {
        bail!("truncated archive");
    }
    drop(file);
    set_exec(&path, exec);
    Ok(hash)
}

struct HashWriter<'a, W: Write> {
    inner: &'a mut W,
    hash: u64,
}

impl<W: Write> Write for HashWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        for b in &buf[..n] {
            self.hash ^= *b as u64;
            self.hash = self.hash.wrapping_mul(0x100000001b3);
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn walk_files(dir: &Path, skip_dir: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let path = e.path();
        if ft.is_dir() {
            if !skip_dir(&e.file_name().to_string_lossy()) {
                walk_files(&path, skip_dir, out);
            }
        } else if path.is_file() {
            out.push(path);
        }
    }
}

pub(crate) fn rel_name(base: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

// ---------------------------------------------------------------- toolchains

/// PATH for build tools. Services start with a minimal PATH, so add the
/// login shell's PATH and the usual install locations of go, cargo and dotnet.
pub(crate) fn tool_path() -> &'static std::ffi::OsString {
    static PATH: OnceLock<std::ffi::OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = Vec::new();
        #[cfg(unix)]
        if let Some(p) = login_shell_path() {
            dirs.extend(std::env::split_paths(&p));
        }
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        if let Some(h) = dirs::home_dir() {
            for d in [
                ".cargo/bin",
                "go/bin",
                ".dotnet",
                ".dotnet/tools",
                ".local/bin",
            ] {
                dirs.push(h.join(d));
            }
        }
        #[cfg(unix)]
        for d in [
            "/usr/local/go/bin",
            "/usr/local/share/dotnet",
            "/usr/share/dotnet",
            "/opt/homebrew/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/usr/local/bin",
            "/snap/bin",
            "/usr/bin",
            "/bin",
        ] {
            dirs.push(PathBuf::from(d));
        }
        #[cfg(windows)]
        for d in [r"C:\Program Files\dotnet", r"C:\Program Files\Go\bin"] {
            dirs.push(PathBuf::from(d));
        }
        let mut seen = HashSet::new();
        dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
        std::env::join_paths(dirs).unwrap_or_default()
    })
}

#[cfg(unix)]
fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let mut child = Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let out = out.trim().to_string();
    (!out.is_empty()).then_some(out)
}

fn which(tool: &str) -> Option<PathBuf> {
    for dir in std::env::split_paths(tool_path()) {
        for name in [tool.to_string(), format!("{tool}.exe")] {
            let p = dir.join(&name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

// ---------------------------------------------------------------- server side

fn builds_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("builds")
}

fn valid_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

struct Workspace {
    dir: PathBuf,
}

impl Workspace {
    fn open(client: &str, project: &str) -> Result<Self> {
        if !valid_key(client) || !valid_key(project) {
            bail!("invalid project name");
        }
        let dir = builds_dir().join(client).join(project);
        fs::create_dir_all(dir.join("src"))?;
        // Last use, for removing forgotten workspaces.
        let _ = fs::write(dir.join(".used"), b"");
        Ok(Self { dir })
    }
    fn src(&self) -> PathBuf {
        self.dir.join("src")
    }
    fn out(&self) -> PathBuf {
        self.dir.join("out")
    }
    fn artifacts(&self) -> PathBuf {
        self.dir.join("artifacts.bin")
    }
    fn load(&self, name: &str) -> Manifest {
        fs::read(self.dir.join(name))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn store(&self, name: &str, m: &Manifest) -> Result<()> {
        fs::write(self.dir.join(name), serde_json::to_vec(m)?)?;
        Ok(())
    }
}

/// One operation per workspace at a time.
struct Busy(String);

static BUSY: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl Busy {
    fn take(key: String) -> Option<Busy> {
        let mut set = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if set.contains(&key) {
            return None;
        }
        set.push(key.clone());
        Some(Busy(key))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k| *k != self.0);
    }
}

/// Jobs (sync, upload, run) running for other devices right now.
pub fn running_jobs() -> usize {
    BUSY.lock().map(|s| s.len()).unwrap_or(0)
}

fn reply(req: Request, code: u16, text: impl Into<String>) -> Result<()> {
    req.respond(Response::from_string(text.into()).with_status_code(code))?;
    Ok(())
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

/// Who is asking: `local` for this device's own token, else the peer id.
pub(crate) fn requester(own_token: Option<&str>, password: Option<&str>) -> Option<String> {
    let pass = password?;
    if own_token.is_some_and(|t| util::secure_eq(t, pass)) {
        return Some("local".into());
    }
    let cfg = Config::load().ok()?;
    cfg.peers
        .into_iter()
        .find(|p| !p.grant.is_empty() && util::secure_eq(&p.grant, pass))
        .map(|p| p.id)
        .filter(|id| valid_key(id))
}

/// Entry point for `/api/build/*` (the request is already authenticated).
pub fn serve(
    mut req: Request,
    path: &str,
    query: &str,
    own_token: Option<&str>,
    password: Option<String>,
    log: &dyn Fn(String),
) -> Result<()> {
    let Some(client) = requester(own_token, password.as_deref()) else {
        return reply(
            req,
            403,
            "remote builds are only available to paired devices\n",
        );
    };
    // Removing one's own workspaces is always allowed (also after builds were turned off).
    if path == "/api/build/clean" && *req.method() == Method::Post {
        let (count, bytes) = prune_workspaces(Some(&client), None);
        if count > 0 {
            log(format!(
                "removed {count} build workspace(s) on request ({})",
                human(bytes)
            ));
        }
        return req
            .respond(Response::from_string(
                serde_json::json!({ "count": count, "bytes": bytes }).to_string(),
            ))
            .map_err(Into::into);
    }
    let cfg = Config::load().unwrap_or_default();
    if !cfg.allows(crate::config::ShareKind::Builds, &client) {
        return reply(
            req,
            403,
            format!(
                "{} does not accept builds – run `devcmd builder on` there\n",
                cfg.device_name()
            ),
        );
    }
    let peer_name = cfg
        .peers
        .iter()
        .find(|p| p.id == client)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| client.clone());
    let denied = |project: &str| !cfg.build.allows_project(project);
    let not_allowed = |project: &str| {
        let name = project
            .rsplit_once('-')
            .map(|(n, _)| n)
            .unwrap_or(project)
            .to_string();
        format!(
            "{} accepts builds only for {} – not for {name} (there: devcmd allow builds --project {name})\n",
            cfg.device_name(),
            cfg.build.projects.join(", ")
        )
    };
    match (req.method().clone(), path) {
        (Method::Post, "/api/build/sync") => {
            let mut body = Vec::new();
            req.as_reader()
                .take(256 * 1024 * 1024)
                .read_to_end(&mut body)?;
            match serde_json::from_slice::<SyncRequest>(&body) {
                Ok(sr) if denied(&sr.project) => reply(req, 403, not_allowed(&sr.project)),
                Ok(sr) => {
                    let Some(_busy) = Busy::take(format!("{client}/{}", sr.project)) else {
                        return reply(req, 409, "a build of this project is running\n");
                    };
                    match sync_manifest(&client, sr) {
                        Ok(r) => req
                            .respond(Response::from_string(serde_json::to_string(&r)?))
                            .map_err(Into::into),
                        Err(e) => reply(req, 400, format!("{e:#}\n")),
                    }
                }
                Err(e) => reply(req, 400, format!("invalid request: {e}\n")),
            }
        }
        (Method::Post, "/api/build/upload") => {
            let project = query_param(query, "project")
                .unwrap_or_default()
                .to_string();
            if denied(&project) {
                return reply(req, 403, not_allowed(&project));
            }
            let Some(_busy) = Busy::take(format!("{client}/{project}")) else {
                return reply(req, 409, "a build of this project is running\n");
            };
            match upload(&client, &project, req.as_reader()) {
                Ok(n) => reply(req, 200, format!("{n}\n")),
                Err(e) => reply(req, 400, format!("{e:#}\n")),
            }
        }
        // `devcmd dev`: changed files while the dev server runs (no build lock).
        (Method::Post, "/api/build/patch") => {
            let project = query_param(query, "project")
                .unwrap_or_default()
                .to_string();
            if denied(&project) {
                return reply(req, 403, not_allowed(&project));
            }
            match patch(&client, &project, req.as_reader()) {
                Ok(n) => reply(req, 200, format!("{n}\n")),
                Err(e) => reply(req, 400, format!("{e:#}\n")),
            }
        }
        (Method::Post, "/api/build/run") => {
            let mut body = Vec::new();
            req.as_reader().take(1024 * 1024).read_to_end(&mut body)?;
            let job: Job = match serde_json::from_slice(&body) {
                Ok(j) => j,
                Err(e) => return reply(req, 400, format!("invalid request: {e}\n")),
            };
            if denied(&job.project) {
                return reply(req, 403, not_allowed(&job.project));
            }
            let Some(_busy) = Busy::take(format!("{client}/{}", job.project)) else {
                return reply(req, 409, "a build of this project is already running\n");
            };
            log(format!(
                "{peer_name}: {} {} ({})",
                job.action.verb(),
                job.project,
                job.lang.map(|l| l.label()).unwrap_or("command")
            ));
            crate::audit::record(
                &client,
                "builds",
                &format!(
                    "{} {}",
                    job.action.verb(),
                    job.project
                        .rsplit_once('-')
                        .map(|(n, _)| n)
                        .unwrap_or(&job.project)
                ),
            );
            run_job(req, &client, job, log)
        }
        (Method::Get, "/api/build/artifacts") => {
            let project = query_param(query, "project").unwrap_or_default();
            let ws = Workspace::open(&client, project)?;
            match File::open(ws.artifacts()) {
                Ok(f) => req.respond(Response::from_file(f)).map_err(Into::into),
                Err(_) => reply(req, 404, "no artifacts\n"),
            }
        }
        _ => reply(req, 404, "not found\n"),
    }
}

fn sync_manifest(client: &str, sr: SyncRequest) -> Result<SyncReply> {
    let ws = Workspace::open(client, &sr.project)?;
    let old = ws.load("manifest.json");
    let src = ws.src();
    let mut need = Vec::new();
    for (name, meta) in &sr.files {
        let rel = safe_rel(name).ok_or_else(|| anyhow!("invalid path {name:?}"))?;
        let on_disk = fs::metadata(src.join(rel))
            .map(|m| m.is_file() && m.len() == meta.size)
            .unwrap_or(false);
        if old.get(name) != Some(meta) || !on_disk {
            need.push(name.clone());
        }
    }
    ws.store("pending.json", &sr.files)?;
    Ok(SyncReply { need })
}

fn upload(client: &str, project: &str, body: &mut dyn Read) -> Result<usize> {
    let ws = Workspace::open(client, project)?;
    let pending: Manifest = fs::read(ws.dir.join("pending.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| anyhow!("send the file list first"))?;
    let old = ws.load("manifest.json");
    let src = ws.src();
    let mut body = BufReader::with_capacity(256 * 1024, body);
    let mut received: Manifest = BTreeMap::new();
    while let Some((name, exec, size)) = read_entry_header(&mut body)? {
        if !pending.contains_key(&name) {
            bail!("unexpected file {name:?}");
        }
        let hash = extract_entry(&mut body, &src, &name, exec, size)?;
        received.insert(name, FileMeta { size, hash, exec });
    }
    // Files that are gone on the client.
    for name in old.keys().filter(|n| !pending.contains_key(*n)) {
        if let Some(rel) = safe_rel(name) {
            let path = src.join(rel);
            let _ = fs::remove_file(&path);
            let mut dir = path.parent().map(Path::to_path_buf);
            while let Some(d) = dir {
                if d == src || fs::remove_dir(&d).is_err() {
                    break;
                }
                dir = d.parent().map(Path::to_path_buf);
            }
        }
    }
    let mut now = Manifest::new();
    for (name, meta) in pending {
        if let Some(r) = received.get(&name) {
            now.insert(name, *r);
        } else if old.get(&name) == Some(&meta) {
            now.insert(name, meta);
        }
    }
    ws.store("manifest.json", &now)?;
    let _ = fs::remove_file(ws.dir.join("pending.json"));
    Ok(received.len())
}

/// What `devcmd dev` sends after a change: files to delete, then the changed files.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct PatchHead {
    pub(crate) delete: Vec<String>,
}

/// Applies a live change to a workspace: a JSON line (`PatchHead`), then entries.
fn patch(client: &str, project: &str, body: &mut dyn Read) -> Result<usize> {
    let ws = Workspace::open(client, project)?;
    let src = ws.src();
    if !src.is_dir() {
        bail!("the project is not on this device – start it with devcmd dev first");
    }
    let mut body = BufReader::with_capacity(256 * 1024, body);
    let mut line = Vec::new();
    (&mut body)
        .take(16 * 1024 * 1024)
        .read_until(b'\n', &mut line)?;
    let head: PatchHead =
        serde_json::from_slice(&line).map_err(|e| anyhow!("invalid patch: {e}"))?;
    let mut manifest = ws.load("manifest.json");
    let mut n = 0;
    for name in &head.delete {
        let Some(rel) = safe_rel(name) else {
            bail!("invalid path {name:?}")
        };
        let _ = fs::remove_file(src.join(rel));
        manifest.remove(name);
        n += 1;
    }
    while let Some((name, exec, size)) = read_entry_header(&mut body)? {
        let hash = extract_entry(&mut body, &src, &name, exec, size)?;
        manifest.insert(name, FileMeta { size, hash, exec });
        n += 1;
    }
    ws.store("manifest.json", &manifest)?;
    Ok(n)
}

fn has_flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|a| {
        names
            .iter()
            .any(|n| a == n || a.starts_with(&format!("{n}=")))
    })
}

fn flag_value(args: &[String], names: &[&str]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        for n in names {
            if a == n {
                return it.next().cloned();
            }
            if let Some(v) = a.strip_prefix(&format!("{n}=")) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// The command for a job and a printable form of it.
/// Program, arguments and extra environment of a job.
type JobCommand = (PathBuf, Vec<String>, Vec<(&'static str, &'static str)>);

fn command_for(job: &Job, lang: Option<Lang>, out: &Path, workdir: &Path) -> Result<JobCommand> {
    let mut env: Vec<(&str, &str)> = Vec::new();
    let a = &job.args;
    if job.action == Action::Exec {
        if a.is_empty() {
            bail!("no command given");
        }
        if a.len() == 1 {
            #[cfg(unix)]
            return Ok((
                PathBuf::from("/bin/sh"),
                vec!["-c".into(), a[0].clone()],
                env,
            ));
            #[cfg(windows)]
            return Ok((PathBuf::from("cmd"), vec!["/C".into(), a[0].clone()], env));
        }
        let prog = which(&a[0]).unwrap_or_else(|| PathBuf::from(&a[0]));
        return Ok((prog, a[1..].to_vec(), env));
    }
    let lang = lang.ok_or_else(|| anyhow!("no supported project in this directory"))?;
    if let Some(script) = script_for(job, lang, workdir)? {
        #[cfg(unix)]
        return Ok((PathBuf::from("/bin/sh"), vec!["-c".into(), script], env));
        #[cfg(windows)]
        return Ok((PathBuf::from("cmd"), vec!["/C".into(), script], env));
    }
    let tool = which(lang.tool())
        .ok_or_else(|| anyhow!("{} is not installed on this device", lang.tool()))?;
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let mut args: Vec<String> = Vec::new();
    match lang {
        Lang::Go => match job.action {
            Action::Build => {
                let _ = fs::remove_dir_all(out);
                fs::create_dir_all(out)?;
                args = s(&["build"]);
                if job.release {
                    args.extend(s(&["-trimpath", "-ldflags=-s -w"]));
                }
                args.extend(a.iter().cloned());
                if !has_flag(a, &["-o"]) {
                    args.push("-o".into());
                    args.push(format!("{}{}", out.display(), std::path::MAIN_SEPARATOR));
                }
                args.push("./...".into());
            }
            Action::Test => {
                args = s(&["test"]);
                args.extend(a.iter().cloned());
                // Packages given (e.g. by `test --split`): only those.
                if !a.iter().any(|x| x.starts_with("./") || x == ".") {
                    args.push("./...".into());
                }
            }
            _ => {
                args = s(&["run", "."]);
                args.extend(a.iter().cloned());
            }
        },
        Lang::Rust => {
            args.push(job.action.verb().into());
            if job.color {
                args.extend(s(&["--color", "always"]));
            }
            if job.release && !has_flag(a, &["--profile"]) {
                args.push("--release".into());
            }
            if job.action == Action::Run {
                args.push("--".into());
            }
            args.extend(a.iter().cloned());
        }
        Lang::CSharp => {
            env.extend([
                ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
                ("DOTNET_NOLOGO", "1"),
                ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1"),
                // No build servers that outlive the build (and keep its output pipe open).
                ("MSBUILDDISABLENODEREUSE", "1"),
                ("DOTNET_CLI_USE_MSBUILD_SERVER", "0"),
                ("UseSharedCompilation", "false"),
            ]);
            args.push(job.action.verb().into());
            if job.action != Action::Run {
                args.push("--nologo".into());
            }
            if job.release && !has_flag(a, &["-c", "--configuration"]) {
                args.extend(s(&["-c", "Release"]));
            }
            if job.action == Action::Run {
                args.push("--".into());
            }
            args.extend(a.iter().cloned());
        }
        _ => unreachable!("handled by script_for"),
    }
    Ok((tool, args, env))
}

/// Single-quotes `s` for /bin/sh.
pub(crate) fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,@+".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn sh_args(a: &[String]) -> String {
    a.iter().map(|x| sh_quote(x)).collect::<Vec<_>>().join(" ")
}

/// Shell scripts for the toolchains that need several steps (install
/// dependencies, pick the package manager, …). `None`: run the tool directly.
fn script_for(job: &Job, lang: Lang, dir: &Path) -> Result<Option<String>> {
    let a = sh_args(&job.args);
    let need = |t: &str| {
        which(t)
            .map(|_| ())
            .ok_or_else(|| anyhow!("{t} is not installed on this device"))
    };
    let script = match lang {
        Lang::Go | Lang::Rust | Lang::CSharp => return Ok(None),
        Lang::Swift => {
            need("swift")?;
            let conf = if job.release { " -c release" } else { "" };
            match job.action {
                Action::Build => format!("swift build{conf} {a}"),
                Action::Test => format!("swift test {a}"),
                _ => format!("swift run{conf} {a}"),
            }
        }
        Lang::Xcode => {
            need("xcodebuild")?;
            let conf = if job.release { "Release" } else { "Debug" };
            let conf_arg = if job.args.iter().any(|x| x == "-configuration") {
                String::new()
            } else {
                format!(" -configuration {conf}")
            };
            // Build products stay in the workspace (incremental, found afterwards).
            let base = format!("xcodebuild -derivedDataPath .devcmd-xcode{conf_arg}");
            match job.action {
                Action::Build => format!("{base} build {a}"),
                Action::Test => format!("{base} test {a}"),
                _ => bail!(
                    "Xcode projects can be built and tested remotely; run the app on the Mac itself"
                ),
            }
        }
        Lang::Node => {
            let pm = if has_file(dir, "bun.lockb") || has_file(dir, "bun.lock") {
                "bun"
            } else if has_file(dir, "pnpm-lock.yaml") {
                "pnpm"
            } else if has_file(dir, "yarn.lock") {
                "yarn"
            } else {
                "npm"
            };
            need(pm)?;
            let scripts: Vec<String> = fs::read(dir.join("package.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| {
                    v.get("scripts")
                        .and_then(|s| s.as_object())
                        .map(|o| o.keys().cloned().collect())
                })
                .unwrap_or_default();
            let has = |n: &str| scripts.iter().any(|s| s == n);
            let install = match pm {
                "npm" if has_file(dir, "package-lock.json") => "npm ci --no-audit --no-fund",
                "npm" => "npm install --no-audit --no-fund",
                "pnpm" => "pnpm install --frozen-lockfile",
                "yarn" => "yarn install --frozen-lockfile",
                _ => "bun install",
            };
            let run = |script: &str| {
                format!(
                    "{pm} run {script}{}",
                    if a.is_empty() {
                        String::new()
                    } else if pm == "npm" {
                        format!(" -- {a}")
                    } else {
                        format!(" {a}")
                    }
                )
            };
            let step = match job.action {
                Action::Build if has("build") => run("build"),
                Action::Build => {
                    "echo 'no build script in package.json – dependencies installed'".into()
                }
                Action::Test if has("test") => run("test"),
                Action::Test => bail!("package.json has no test script"),
                _ if has("start") => run("start"),
                _ if has("dev") => run("dev"),
                _ => bail!("package.json has neither a start nor a dev script"),
            };
            format!("{install} && {step}")
        }
        Lang::Python => {
            let uv = which("uv").is_some() && has_file(dir, "pyproject.toml");
            let setup = if uv {
                "uv sync --quiet".to_string()
            } else {
                need("python3")?;
                let deps = if has_file(dir, "requirements.txt") {
                    ".venv/bin/pip install --quiet -r requirements.txt"
                } else {
                    ".venv/bin/pip install --quiet -e ."
                };
                format!("{{ [ -x .venv/bin/python ] || python3 -m venv .venv; }} && {deps}")
            };
            let py = if uv {
                "uv run python"
            } else {
                ".venv/bin/python"
            };
            let step = match job.action {
                Action::Build if uv => format!("uv build {a}"),
                Action::Build => {
                    format!(".venv/bin/pip install --quiet build && .venv/bin/python -m build {a}")
                }
                Action::Test if uv => format!("uv run --with pytest pytest {a}"),
                Action::Test => format!(
                    ".venv/bin/pip install --quiet pytest && .venv/bin/python -m pytest {a}"
                ),
                _ if !job.args.is_empty() => format!("{py} {a}"),
                _ => {
                    let entry = ["main.py", "app.py", "__main__.py"]
                        .into_iter()
                        .find(|f| has_file(dir, f));
                    match entry {
                        Some(f) => format!("{py} {f}"),
                        None => bail!(
                            "no main.py/app.py – pass the program: devcmd run -- <script.py | -m module>"
                        ),
                    }
                }
            };
            format!("{setup} && {step}")
        }
        Lang::Java => {
            let gradle = [
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts",
            ]
            .iter()
            .any(|f| has_file(dir, f));
            if gradle {
                let g = if has_file(dir, "gradlew") {
                    "sh ./gradlew".to_string()
                } else {
                    need("gradle")?;
                    "gradle".into()
                };
                let task = match job.action {
                    Action::Build => "build -x test",
                    Action::Test => "test",
                    _ => "run",
                };
                let extra = if job.action == Action::Run && !a.is_empty() {
                    format!(" --args={}", sh_quote(&job.args.join(" ")))
                } else {
                    format!(" {a}")
                };
                format!("{g} --console=plain {task}{extra}")
            } else {
                let m = if has_file(dir, "mvnw") {
                    "sh ./mvnw".to_string()
                } else {
                    need("mvn")?;
                    "mvn".into()
                };
                match job.action {
                    Action::Build => format!("{m} -B package -DskipTests {a}"),
                    Action::Test => format!("{m} -B test {a}"),
                    _ => format!("{m} -B compile exec:java {a}"),
                }
            }
        }
    };
    Ok(Some(script))
}

/// Kills the job (with everything it started) unless it finished.
struct JobGuard {
    child: Child,
    done: bool,
    /// Where its process group is recorded (`procguard`).
    record: PathBuf,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.record);
        if self.done {
            return;
        }
        // Like Ctrl-C locally: let the job clean up (e.g. `docker compose up`
        // stops its containers), then make sure nothing is left.
        #[cfg(unix)]
        {
            let group = -(self.child.id() as i32);
            unsafe {
                libc::kill(group, libc::SIGINT);
            }
            let until = Instant::now() + Duration::from_secs(15);
            while Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(100));
            }
            unsafe {
                libc::kill(group, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &self.child.id().to_string()])
            .output();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn frame(w: &mut dyn Write, kind: u8, data: &[u8]) -> io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(data.len() as u32).to_be_bytes());
    w.write_all(&head)?;
    w.write_all(data)?;
    w.flush()
}

fn run_job(req: Request, client: &str, job: Job, log: &dyn Fn(String)) -> Result<()> {
    let ws = Workspace::open(client, &job.project)?;
    let workdir = if job.workdir.is_empty() {
        ws.src()
    } else {
        match safe_rel(&job.workdir) {
            Some(r) => ws.src().join(r),
            None => return reply(req, 400, "invalid directory\n"),
        }
    };
    if !workdir.is_dir() {
        return reply(
            req,
            400,
            format!(
                "{} does not exist on the build device – send the project first\n",
                job.workdir
            ),
        );
    }
    let lang = job.lang.or_else(|| Lang::detect(&workdir));
    let (program, args, env) = match command_for(&job, lang, &ws.out(), &workdir) {
        Ok(c) => c,
        Err(e) => return reply(req, 400, format!("{e:#}\n")),
    };
    let _ = fs::remove_file(ws.artifacts());

    let (reader, writer) = io::pipe()?;
    let mut cmd = Command::new(&program);
    cmd.args(&args)
        .current_dir(&workdir)
        .env("PATH", tool_path())
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    for (k, v) in env {
        cmd.env(k, v);
    }
    // The shared build cache of paired devices (devcmd cache), unless the build sets its own wrapper.
    if std::env::var_os("RUSTC_WRAPPER").is_none() {
        for (k, v) in crate::cache::build_env(which("sccache").as_deref()) {
            cmd.env(k, v);
        }
    }
    if let Some(opts) = crate::cache::gradle_opts() {
        cmd.env("GRADLE_OPTS", opts);
    }
    if std::env::var_os("GOCACHEPROG").is_none()
        && let Some(prog) = crate::cache::go_prog()
    {
        cmd.env("GOCACHEPROG", prog);
    }
    if job.color {
        cmd.env("CLICOLOR_FORCE", "1");
    }
    // Commands put files to bring back into $DEVCMD_OUT (profiles, reports).
    if job.action == Action::Exec {
        let _ = fs::remove_dir_all(ws.out());
        let _ = fs::create_dir_all(ws.out());
        cmd.env("DEVCMD_OUT", ws.out());
    }
    let limit = job
        .memory
        .as_deref()
        .and_then(crate::procguard::resolve_limit);
    if let Some(limit) = limit
        && let Some(opts) = crate::procguard::node_options(
            std::env::var("NODE_OPTIONS").ok().as_deref(),
            &args.join(" "),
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
    // What an earlier service left running in this workspace (killed, updated).
    let record = ws.dir.join("job.json");
    if let Some(old) = crate::procguard::reap(&record) {
        log(format!(
            "ended a left-over job of {client} (pid {}: {})",
            old.pid, old.command
        ));
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return reply(
                req,
                500,
                format!("cannot start {}: {e}\n", program.display()),
            );
        }
    };
    // Close our copies of the pipe's write end: EOF arrives when the job ends.
    drop(cmd);
    let shown_cmd = args
        .last()
        .map(|a| a.rsplit("exec ").next().unwrap_or(a).to_string())
        .unwrap_or_default();
    crate::procguard::record(&record, child.id(), &shown_cmd);
    let pgid = child.id();
    let mut guard = JobGuard {
        child,
        done: false,
        record,
    };
    let mut mem = limit.map(crate::procguard::MemGuard::new);
    let mut over = false;

    let tool = program
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let ws_dir = ws.dir.to_string_lossy().to_string();
    let shown = std::iter::once(tool.trim_end_matches(".exe").to_string())
        .chain(args.iter().map(|a| {
            let a = a.replace(&ws_dir, "<workspace>");
            if a.contains(' ') { format!("'{a}'") } else { a }
        }))
        .collect::<Vec<_>>()
        .join(" ");

    let mut out = req.into_writer();
    out.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
    let start = Start {
        command: shown,
        platform: local_info(true).platform(),
        dir: workdir.to_string_lossy().to_string(),
    };
    frame(&mut out, b's', &serde_json::to_vec(&start)?)?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                // Keep draining after the client left: a job that is shutting
                // down (e.g. compose stopping containers) must not die on SIGPIPE.
                Ok(n) => {
                    let _ = tx.send(buf[..n].to_vec());
                }
            }
        }
    });

    let began = Instant::now();
    let status: ExitStatus = loop {
        if let Some(st) = guard.child.try_wait()? {
            // Collect what is still in the pipe; helpers may keep it open.
            let until = Instant::now() + Duration::from_secs(2);
            while let Ok(data) = rx.recv_timeout(Duration::from_millis(300)) {
                frame(&mut out, b'o', &data)?;
                if Instant::now() > until {
                    break;
                }
            }
            break st;
        }
        if !over
            && let Some(m) = mem.as_mut()
            && let Some(too_big) = m.check(pgid)
        {
            frame(
                &mut out,
                b'm',
                &serde_json::to_vec(&MemReport {
                    rss: m.rss,
                    limit: m.limit,
                    restart: too_big,
                })?,
            )?;
            if too_big {
                over = true;
                let (rss, lim) = (
                    crate::sysinfo::human_bytes(m.rss),
                    crate::sysinfo::human_bytes(m.limit),
                );
                frame(
                    &mut out,
                    b'o',
                    format!("\r\ndevcmd: the dev server uses {rss} (limit {lim}) – ending it\r\n")
                        .as_bytes(),
                )?;
                crate::procguard::kill_group(pgid, Duration::from_secs(10));
                if let Some(freed) = crate::procguard::trim_next_cache(&workdir) {
                    frame(
                        &mut out,
                        b'o',
                        format!(
                            "devcmd: removed .next/cache/webpack ({})\r\n",
                            crate::sysinfo::human_bytes(freed)
                        )
                        .as_bytes(),
                    )?;
                }
            }
        }
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(data) => frame(&mut out, b'o', &data)?,
            Err(mpsc::RecvTimeoutError::Timeout) => frame(&mut out, b'h', &[])?,
            Err(mpsc::RecvTimeoutError::Disconnected) => break guard.child.wait()?,
        }
    };
    guard.done = true;

    let mut exit = Exit {
        code: status.code().unwrap_or(-1),
        secs: began.elapsed().as_secs_f64(),
        ..Default::default()
    };
    let has_out =
        job.action == Action::Exec && fs::read_dir(ws.out()).is_ok_and(|mut d| d.next().is_some());
    if (exit.code == 0 && job.action == Action::Build) || has_out {
        match pack_artifacts(&job, lang, &workdir, &ws) {
            Ok((n, bytes)) => {
                exit.artifacts = n;
                exit.bytes = bytes;
            }
            Err(e) => exit.error = Some(format!("collecting the binaries failed: {e:#}")),
        }
    }
    frame(&mut out, b'x', &serde_json::to_vec(&exit)?)?;
    Ok(())
}

/// Binaries of a successful build: `(name, path)`.
fn find_artifacts(
    job: &Job,
    lang: Option<Lang>,
    workdir: &Path,
    ws: &Workspace,
) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    if job.action == Action::Exec {
        let mut files = Vec::new();
        walk_files(&ws.out(), &|_| false, &mut files);
        return files
            .into_iter()
            .filter_map(|f| rel_name(&ws.out(), &f).map(|n| (n, f)))
            .collect();
    }
    match lang {
        Some(Lang::Go) => {
            let mut files = Vec::new();
            walk_files(&ws.out(), &|_| false, &mut files);
            for f in files {
                if let Some(n) = rel_name(&ws.out(), &f) {
                    found.push((n, f));
                }
            }
        }
        Some(Lang::Rust) => {
            let profile = match flag_value(&job.args, &["--profile"]).as_deref() {
                Some("dev") | Some("test") => "debug".to_string(),
                Some(p) => p.to_string(),
                None if job.release => "release".into(),
                None => "debug".into(),
            };
            let triple = flag_value(&job.args, &["--target"]);
            let src = ws.src();
            let target = workdir
                .ancestors()
                .take_while(|d| d.starts_with(&src))
                .map(|d| d.join("target"))
                .find(|t| t.is_dir());
            if let Some(t) = target {
                let dir = match &triple {
                    Some(tr) => t.join(tr).join(&profile),
                    None => t.join(&profile),
                };
                for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                    let p = e.path();
                    let Ok(meta) = e.metadata() else { continue };
                    let name = e.file_name().to_string_lossy().to_string();
                    let ext = p
                        .extension()
                        .map(|x| x.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if !meta.is_file()
                        || name.starts_with('.')
                        || ["d", "rlib", "rmeta", "pdb"].contains(&ext.as_str())
                    {
                        continue;
                    }
                    if is_exec(&meta)
                        || ["exe", "dll", "so", "dylib", "wasm"].contains(&ext.as_str())
                    {
                        found.push((name, p));
                    }
                }
            }
        }
        Some(Lang::CSharp) => {
            let config = flag_value(&job.args, &["-c", "--configuration"]).unwrap_or_else(|| {
                if job.release {
                    "Release".into()
                } else {
                    "Debug".into()
                }
            });
            let mut bins = Vec::new();
            find_bin_dirs(workdir, &config, &mut bins);
            for (project, dir) in bins {
                let mut files = Vec::new();
                walk_files(&dir, &|_| false, &mut files);
                for f in files {
                    if let Some(n) = rel_name(&dir, &f) {
                        found.push((format!("{project}/{n}"), f));
                    }
                }
            }
        }
        Some(Lang::Swift) => {
            let conf = if job.release { "release" } else { "debug" };
            let dir = workdir.join(".build").join(conf);
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let Ok(meta) = e.metadata() else { continue };
                let name = e.file_name().to_string_lossy().to_string();
                let ext = e
                    .path()
                    .extension()
                    .map(|x| x.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if meta.is_file()
                    && !name.starts_with('.')
                    && (is_exec(&meta) || ["dylib", "so", "a"].contains(&ext.as_str()))
                    && !["o", "json"].contains(&ext.as_str())
                {
                    found.push((name, e.path()));
                }
            }
        }
        Some(Lang::Xcode) => {
            let products = workdir.join(".devcmd-xcode/Build/Products");
            let mut files = Vec::new();
            walk_files(&products, &|_| false, &mut files);
            for f in files {
                if let Some(n) = rel_name(&products, &f)
                    && !n.contains(".swiftmodule/")
                    && !n.ends_with(".swiftmodule")
                {
                    found.push((n, f));
                }
            }
        }
        Some(Lang::Node) => {
            if let Some(d) = ["dist", "build", "out"]
                .iter()
                .map(|d| workdir.join(d))
                .find(|d| d.is_dir())
            {
                let mut files = Vec::new();
                walk_files(&d, &|_| false, &mut files);
                for f in files {
                    if let Some(n) = rel_name(&d, &f) {
                        found.push((n, f));
                    }
                }
            }
        }
        Some(Lang::Python) => {
            for e in fs::read_dir(workdir.join("dist"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if e.metadata().is_ok_and(|m| m.is_file()) {
                    found.push((e.file_name().to_string_lossy().to_string(), e.path()));
                }
            }
        }
        Some(Lang::Java) => {
            // Gradle: build/libs (also in subprojects), Maven: target/*.jar
            let mut dirs = vec![workdir.join("build/libs"), workdir.join("target")];
            for e in fs::read_dir(workdir).into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push(e.path().join("build/libs"));
                    dirs.push(e.path().join("target"));
                }
            }
            for d in dirs {
                for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "jar" || x == "war") {
                        let prefix = rel_name(workdir, &d)
                            .map(|r| format!("{}/", r.replace('/', "-")))
                            .unwrap_or_default();
                        found.push((format!("{prefix}{}", e.file_name().to_string_lossy()), p));
                    }
                }
            }
        }
        None => {}
    }
    found
}

fn find_bin_dirs(dir: &Path, config: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name == "bin" {
            let cfg_dir = e.path().join(config);
            if cfg_dir.is_dir() {
                // Named after the project file (the folder may be the workspace root).
                let project = fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| {
                        p.extension()
                            .is_some_and(|x| x == "csproj" || x == "fsproj")
                    })
                    .and_then(|p| p.file_stem().map(|n| n.to_string_lossy().to_string()))
                    .or_else(|| dir.file_name().map(|n| n.to_string_lossy().to_string()))
                    .unwrap_or_else(|| "app".into());
                out.push((project, cfg_dir));
            }
        } else if !["obj", ".git", "node_modules", "target", ".devcmd"].contains(&name.as_str()) {
            find_bin_dirs(&e.path(), config, out);
        }
    }
}

fn pack_artifacts(
    job: &Job,
    lang: Option<Lang>,
    workdir: &Path,
    ws: &Workspace,
) -> Result<(usize, u64)> {
    let files = find_artifacts(job, lang, workdir, ws);
    let mut w = io::BufWriter::new(File::create(ws.artifacts())?);
    let mut bytes = 0;
    for (name, path) in &files {
        let meta = fs::metadata(path)?;
        write_entry(&mut w, name, is_exec(&meta), meta.len(), File::open(path)?)?;
        bytes += meta.len();
    }
    w.flush()?;
    Ok((files.len(), bytes))
}

/// `devcmd builder clean`: removes all build workspaces on this device.
/// At service start: ends jobs an earlier service left running (killed,
/// updated) – their process groups are recorded in each workspace.
pub fn reap_jobs(log: fn(String)) {
    for client in fs::read_dir(builds_dir()).into_iter().flatten().flatten() {
        for ws in fs::read_dir(client.path()).into_iter().flatten().flatten() {
            if let Some(old) = crate::procguard::reap(&ws.path().join("job.json")) {
                log(format!(
                    "ended a left-over job (pid {}: {})",
                    old.pid, old.command
                ));
            }
        }
    }
}

pub fn clean() -> Result<u64> {
    let dir = builds_dir();
    let size = dir_size(&dir);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    Ok(size)
}

/// Removes workspaces (of `client`, or of everyone) that were not used for
/// `max_age` (`None`: all). Running builds are skipped. Returns (count, bytes).
pub fn prune_workspaces(client: Option<&str>, max_age: Option<Duration>) -> (usize, u64) {
    let (mut count, mut bytes) = (0, 0);
    let clients: Vec<PathBuf> = match client {
        Some(c) if valid_key(c) => vec![builds_dir().join(c)],
        Some(_) => return (0, 0),
        None => fs::read_dir(builds_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect(),
    };
    for cdir in clients {
        let cname = cdir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        for e in fs::read_dir(&cdir).into_iter().flatten().flatten() {
            let ws = e.path();
            let used = fs::metadata(ws.join(".used"))
                .or_else(|_| fs::metadata(&ws))
                .and_then(|m| m.modified())
                .ok();
            let old = match (max_age, used) {
                (None, _) => true,
                (Some(max), Some(t)) => t.elapsed().is_ok_and(|age| age > max),
                (Some(_), None) => false,
            };
            if !old {
                continue;
            }
            let Some(_busy) = Busy::take(format!("{cname}/{}", e.file_name().to_string_lossy()))
            else {
                continue;
            };
            let size = dir_size(&ws);
            if fs::remove_dir_all(&ws).is_ok() {
                count += 1;
                bytes += size;
            }
        }
        let _ = fs::remove_dir(&cdir); // only if empty
    }
    (count, bytes)
}

/// The service removes workspaces nobody used for `[build] keep_days`.
/// Removes the least recently used build workspaces of other devices until
/// `min_free` bytes are free again (or none is left that is not in use).
pub fn prune_for_space(min_free: u64) -> (usize, u64) {
    let mut all: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for c in fs::read_dir(builds_dir()).into_iter().flatten().flatten() {
        let cname = c.file_name().to_string_lossy().to_string();
        for e in fs::read_dir(c.path()).into_iter().flatten().flatten() {
            let ws = e.path();
            let used = fs::metadata(ws.join(".used"))
                .or_else(|_| fs::metadata(&ws))
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            all.push((
                used,
                format!("{cname}/{}", e.file_name().to_string_lossy()),
                ws,
            ));
        }
    }
    all.sort_by_key(|(t, _, _)| *t);
    let (mut count, mut bytes) = (0, 0);
    for (_, key, ws) in all {
        if crate::sysinfo::stats().disk_free >= min_free {
            break;
        }
        // Not while a build uses it; at least an hour unused.
        if fs::metadata(ws.join(".used"))
            .or_else(|_| fs::metadata(&ws))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a < Duration::from_secs(3600))
        {
            continue;
        }
        let Some(_busy) = Busy::take(key) else {
            continue;
        };
        let size = dir_size(&ws);
        if fs::remove_dir_all(&ws).is_ok() {
            count += 1;
            bytes += size;
        }
    }
    (count, bytes)
}

pub fn prune_loop(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(120));
        loop {
            let days = Config::load()
                .ok()
                .and_then(|c| c.build.keep_days)
                .unwrap_or(14);
            if days > 0 {
                let (n, bytes) =
                    prune_workspaces(None, Some(Duration::from_secs(days as u64 * 86400)));
                if n > 0 {
                    log(format!(
                        "removed {n} build workspace(s) unused for {days} days ({})",
                        human(bytes)
                    ));
                }
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

pub fn workspace_usage() -> (usize, u64) {
    let dir = builds_dir();
    let count = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|c| fs::read_dir(c.path()).into_iter().flatten().count())
        .sum();
    (count, dir_size(&dir))
}

pub(crate) fn dir_size(dir: &Path) -> u64 {
    let mut files = Vec::new();
    walk_files(dir, &|_| false, &mut files);
    files
        .iter()
        .filter_map(|f| fs::metadata(f).ok())
        .map(|m| m.len())
        .sum()
}

// ---------------------------------------------------------------- client side

/// Minimal HTTP/1.1 client with streaming bodies (requests carry a known
/// length; responses may be chunked).
pub(crate) struct Http {
    pub(crate) ep: crate::tls::Endpoint,
}

pub(crate) enum Body {
    Chunked {
        r: BufReader<Stream>,
        left: u64,
        done: bool,
    },
    Length(io::Take<BufReader<Stream>>),
    Eof(BufReader<Stream>),
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Body::Length(r) => r.read(buf),
            Body::Eof(r) => r.read(buf),
            Body::Chunked { r, left, done } => {
                if *done {
                    return Ok(0);
                }
                if *left == 0 {
                    let mut line = String::new();
                    r.read_line(&mut line)?;
                    let size = line.trim().split(';').next().unwrap_or("");
                    *left = u64::from_str_radix(size, 16)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk"))?;
                    if *left == 0 {
                        // Trailer section up to the empty line.
                        loop {
                            line.clear();
                            if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                                break;
                            }
                        }
                        *done = true;
                        return Ok(0);
                    }
                }
                let max = buf.len().min(*left as usize);
                let n = r.read(&mut buf[..max])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= n as u64;
                if *left == 0 {
                    let mut crlf = [0u8; 2];
                    r.read_exact(&mut crlf)?;
                }
                Ok(n)
            }
        }
    }
}

impl Http {
    /// Sends the request head; the caller writes `len` body bytes.
    pub(crate) fn send(&self, method: &str, path: &str, ctype: &str, len: u64) -> Result<Stream> {
        let host_port = &self.ep.addr;
        let (mut stream, _) = crate::tls::connect(&self.ep, Duration::from_secs(300))?;
        stream.tcp().set_write_timeout(None)?;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nUser-Agent: devcmd\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\n"
        );
        if let Some(t) = &self.ep.token {
            let cred = base64::engine::general_purpose::STANDARD.encode(format!("devcmd:{t}"));
            head.push_str(&format!("Authorization: Basic {cred}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        Ok(stream)
    }

    pub(crate) fn receive(mut stream: Stream, timeout: Duration) -> Result<(u16, Body)> {
        stream.flush()?;
        stream.tcp().set_read_timeout(Some(timeout))?;
        let mut r = BufReader::with_capacity(64 * 1024, stream);
        let mut line = String::new();
        r.read_line(&mut line)?;
        let status: u16 = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("invalid response"))?;
        let (mut chunked, mut length) = (false, None);
        loop {
            line.clear();
            if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
                if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                    chunked = true;
                } else if k == "content-length" {
                    length = v.parse::<u64>().ok();
                }
            }
        }
        let body = if chunked {
            Body::Chunked {
                r,
                left: 0,
                done: false,
            }
        } else if let Some(l) = length {
            Body::Length(r.take(l))
        } else {
            Body::Eof(r)
        };
        Ok((status, body))
    }

    pub(crate) fn json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<T> {
        let mut s = self.send(method, path, "application/json", body.len() as u64)?;
        s.write_all(body)?;
        let (status, mut resp) = Self::receive(s, Duration::from_secs(120))?;
        let mut text = Vec::new();
        resp.read_to_end(&mut text)?;
        if status != 200 {
            bail!("{}", error_text(status, &text));
        }
        Ok(serde_json::from_slice(&text)?)
    }
}

pub(crate) fn error_text(status: u16, body: &[u8]) -> String {
    let t = String::from_utf8_lossy(body).trim().to_string();
    match status {
        401 => "not paired with this device any more – pair again".into(),
        404 if t == "not found" => {
            "the device runs an older devcmd without remote builds – update it".into()
        }
        _ if t.is_empty() => format!("HTTP {status}"),
        _ => t,
    }
}

#[derive(Clone)]
pub struct Opts {
    pub on: Option<String>,
    pub action: Action,
    pub release: bool,
    pub lang: Option<Lang>,
    pub args: Vec<String>,
}

pub(crate) struct Target {
    pub(crate) name: String,
    pub(crate) slug: String,
    pub(crate) http: Http,
    pub(crate) info: BuildInfo,
}

fn git_root(dir: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// Files that make up the project: everything git would not ignore.
pub(crate) fn project_files(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    const SKIP: &[&str] = &[
        ".git",
        ".devcmd",
        "target",
        "bin",
        "obj",
        "node_modules",
        ".next",
        ".vs",
        ".idea",
    ];
    let mut files = Vec::new();
    let add_walk = |dir: &Path, files: &mut Vec<(String, PathBuf)>, skip: &dyn Fn(&str) -> bool| {
        let mut found = Vec::new();
        walk_files(dir, skip, &mut found);
        for f in found {
            if let Some(n) = rel_name(root, &f) {
                files.push((n, f));
            }
        }
    };
    let git = root.join(".git").exists().then(|| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["ls-files", "-z", "-co", "--exclude-standard"])
            .stderr(Stdio::null())
            .output()
    });
    match git {
        Some(Ok(out)) if out.status.success() => {
            let mut seen = HashSet::new();
            for name in out.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
                let name = String::from_utf8_lossy(name).to_string();
                if name.starts_with(".devcmd/") || !seen.insert(name.clone()) {
                    continue;
                }
                let path = root.join(&name);
                match fs::metadata(&path) {
                    Ok(m) if m.is_file() => files.push((name, path)),
                    // Submodules are listed as directories.
                    Ok(m) if m.is_dir() => add_walk(&path, &mut files, &|n| n == ".git"),
                    _ => {}
                }
            }
        }
        _ => add_walk(root, &mut files, &|n| SKIP.contains(&n)),
    }
    files.sort();
    files.dedup_by(|a, b| a.0 == b.0);
    Ok(files)
}

/// Changes whenever a project file is added, removed or modified.
fn fingerprint(root: &Path) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for (name, path) in project_files(root).unwrap_or_default() {
        eat(name.as_bytes());
        if let Ok(m) = fs::metadata(&path) {
            eat(&m.len().to_le_bytes());
            let t = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            eat(&t.to_le_bytes());
        }
    }
    h
}

/// `devcmd build|test --watch`: run, then again after every change.
pub fn watch(opts: Opts) -> Result<()> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let root = git_root(&cwd)
        .and_then(|r| r.canonicalize().ok())
        .unwrap_or(cwd);
    loop {
        let before = fingerprint(&root);
        match run(opts.clone()) {
            Ok(0) => {}
            Ok(code) => eprintln!("\x1b[31m✗\x1b[0m exit code {code}"),
            Err(e) => eprintln!("\x1b[31merror:\x1b[0m {e:#}"),
        }
        if fingerprint(&root) == before {
            eprintln!(
                "\x1b[2mWatching {} for changes… (Ctrl-C stops)\x1b[0m",
                root.display()
            );
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if fingerprint(&root) != before {
                    break;
                }
            }
        }
        // Let editors finish writing (save-all, formatters).
        let mut last = fingerprint(&root);
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let now = fingerprint(&root);
            if now == last {
                break;
            }
            last = now;
        }
        eprintln!("\n\x1b[1m── change detected ──\x1b[0m");
    }
}

fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

fn fetch_build_info(http: &Http) -> Result<BuildInfo> {
    let info = crate::server::fetch_info(&http.ep)?;
    info.build.ok_or_else(|| {
        anyhow!(
            "{} runs an older devcmd without remote builds – update it",
            info.name
        )
    })
}

/// How busy a device is for `--on auto`: lower is better. Devices on
/// battery or almost out of disk space come last; throttled laptops late.
fn busyness(st: Option<&crate::sysinfo::Stats>) -> f64 {
    match st {
        None => 0.75,
        Some(st) => {
            let mem = if st.mem_total > 0 {
                st.mem_used() as f64 / st.mem_total as f64
            } else {
                0.5
            };
            // Many cores make the same load lighter; running jobs weigh in.
            let mut score = st.cpu_share() + 0.5 * mem + 0.5 * st.jobs as f64
                - 0.01 * (st.cpus as f64).min(32.0);
            if st.on_battery {
                score += 10.0;
            }
            if st.throttled {
                score += 1.0;
            }
            // A build workspace needs room: below 5 GB the device is a last resort.
            if st.disk_total > 0 && st.disk_free < 5 * 1024 * 1024 * 1024 {
                score += 5.0;
            }
            score
        }
    }
}

/// `--on auto`: the least busy device that can build, preferring devices
/// on mains power. This device counts too.
fn auto_target(cfg: &mut Config, lang: Option<Lang>) -> Result<Target> {
    let targets = all_targets(cfg, lang, true)?;
    let scored: Vec<(f64, Target)> = std::thread::scope(|s| {
        let hs: Vec<_> = targets
            .into_iter()
            .map(|t| {
                s.spawn(move || {
                    let st = crate::server::fetch_info(&t.http.ep)
                        .ok()
                        .and_then(|i| i.stats);
                    (busyness(st.as_ref()), t)
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let best = scored
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .ok_or_else(|| anyhow!("no device can build this"))?;
    if best.0 >= 10.0 {
        eprintln!(
            "\x1b[33m!\x1b[0m every build device runs on battery – using {}",
            best.1.name
        );
    }
    Ok(best.1)
}

pub(crate) fn choose_target(
    cfg: &mut Config,
    on: Option<&str>,
    lang: Option<Lang>,
) -> Result<Target> {
    if on.is_some_and(|o| o.eq_ignore_ascii_case("auto")) {
        return auto_target(cfg, lang);
    }
    let is_self = |s: &str| {
        ["self", "this", "local"].contains(&s)
            || s.eq_ignore_ascii_case(&cfg.device_name())
            || s.eq_ignore_ascii_case(&util::slug(&cfg.device_name()))
    };
    if let Some(s) = on
        && is_self(s)
    {
        cfg.ensure_token()?;
        let http = Http {
            ep: peers::endpoint(cfg, None),
        };
        let info = fetch_build_info(&http)
            .context("the devcmd server of this device is not running – devcmd service install")?;
        return Ok(Target {
            name: cfg.device_name(),
            slug: util::slug(&cfg.device_name()),
            http,
            info,
        });
    }
    let candidates: Vec<crate::config::Peer> = match on {
        Some(s) => vec![cfg.peer(s).cloned().ok_or_else(|| {
            anyhow!("'{s}' is not paired – run `devcmd pair` on it and enter the code here")
        })?],
        None if cfg.peers.is_empty() => bail!(
            "no paired device – run `devcmd pair` on the build device and `devcmd pair <code>` here"
        ),
        None => cfg.peers.clone(),
    };
    let probe = |cfg: &Config, p: &crate::config::Peer| -> Result<(Http, BuildInfo)> {
        let p = cfg.peer(&p.id).unwrap_or(p);
        if p.addr.is_empty() {
            bail!("address unknown");
        }
        let http = Http {
            ep: peers::endpoint(cfg, Some(p)),
        };
        let info = fetch_build_info(&http)?;
        Ok((http, info))
    };
    let mut results: Vec<(crate::config::Peer, Result<(Http, BuildInfo)>)> =
        std::thread::scope(|s| {
            let cfg = &*cfg;
            let handles: Vec<_> = candidates
                .iter()
                .map(|p| (p.clone(), s.spawn(move || probe(cfg, p))))
                .collect();
            handles
                .into_iter()
                .map(|(p, h)| (p, h.join().unwrap_or_else(|_| Err(anyhow!("failed")))))
                .collect()
        });
    // Unreachable devices may have moved: look them up once and retry.
    if results.iter().any(|(_, r)| r.is_err()) {
        peers::refresh(cfg);
        for (p, r) in results.iter_mut() {
            if r.is_err() {
                *r = probe(cfg, p);
            }
        }
    }
    let fits = |i: &BuildInfo| i.accept && lang.is_none_or(|l| l.available(&i.tools));
    if on.is_some() {
        let (p, mut r) = results.pop().expect("one candidate");
        // Asleep? Wake it up (Wake-on-LAN) and try once more.
        if r.is_err() && peers::wake(cfg, &p.id) {
            r = probe(cfg, &p);
        }
        let (http, info) = r.with_context(|| format!("{} is not reachable", p.name))?;
        if !info.accept {
            bail!(
                "{} does not accept builds – run `devcmd builder on` there",
                p.name
            );
        }
        if let Some(l) = lang
            && !l.available(&info.tools)
        {
            bail!(
                "{} is not installed on {} ({})",
                l.tool(),
                p.name,
                info.platform()
            );
        }
        return Ok(Target {
            name: p.name.clone(),
            slug: p.slug.clone(),
            http,
            info,
        });
    }
    let mut ok: Vec<_> = results
        .into_iter()
        .filter_map(|(p, r)| r.ok().map(|(h, i)| (p, h, i)))
        .collect();
    let online = ok.len();
    ok.retain(|(_, _, i)| fits(i));
    match ok.len() {
        1 => {
            let (p, http, info) = ok.pop().expect("one");
            Ok(Target {
                name: p.name,
                slug: p.slug,
                http,
                info,
            })
        }
        0 if online == 0 => bail!("no paired device is online"),
        0 => bail!(
            "no online device accepts {}builds – run `devcmd builder on` on the device that should build{}",
            lang.map(|l| format!("{} ", l.label())).unwrap_or_default(),
            lang.map(|l| format!(" (it needs {})", l.tool()))
                .unwrap_or_default()
        ),
        _ => bail!(
            "several devices can build ({}) – choose one with --on <device>",
            ok.iter()
                .map(|(p, _, i)| format!("{} {}", p.slug, i.platform()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `devcmd build|test|run|remote`. Returns the exit code of the remote command.
/// The project as found locally: sent the same way to one or all devices.
pub(crate) struct Prepared {
    pub(crate) root: PathBuf,
    pub(crate) rel: String,
    pub(crate) lang: Option<Lang>,
    /// Memory limit for the job there (`Job::memory`).
    pub(crate) memory: Option<String>,
    project: String,
    manifest: Manifest,
    paths: BTreeMap<String, PathBuf>,
}

impl Prepared {
    /// The project's name on build devices.
    pub(crate) fn project(&self) -> &str {
        &self.project
    }
}

pub(crate) fn prepare(opts: &Opts) -> Result<Prepared> {
    prepare_in(&std::env::current_dir()?, opts)
}

/// Like `prepare`, for the project at `cwd` instead of the current directory.
pub(crate) fn prepare_in(cwd: &Path, opts: &Opts) -> Result<Prepared> {
    let cwd = cwd
        .canonicalize()
        .with_context(|| format!("{} is gone", cwd.display()))?;
    let root = git_root(&cwd)
        .and_then(|r| r.canonicalize().ok())
        .unwrap_or_else(|| cwd.clone());

    // The project directory: nearest directory with a go.mod / Cargo.toml / *.csproj.
    let (workdir, lang) = if opts.action == Action::Exec {
        (cwd.clone(), opts.lang)
    } else {
        let hit = cwd
            .ancestors()
            .take_while(|d| d.starts_with(&root))
            .find_map(|d| match opts.lang {
                Some(l) => l.marks(d).then_some((d.to_path_buf(), l)),
                None => Lang::detect(d).map(|l| (d.to_path_buf(), l)),
            });
        match hit {
            Some((d, l)) => (d, Some(l)),
            None => bail!(
                "no {} found here – remote builds support Go (go.mod), Rust (Cargo.toml), C# (*.csproj, *.sln), Swift (Package.swift),\n  Xcode (*.xcodeproj), Node.js (package.json), Python (pyproject.toml, requirements.txt) and Java/Kotlin (Gradle, Maven).\n  Anything else: devcmd remote --on <device> -- <command>",
                opts.lang
                    .map(|l| format!("{} project", l.label()))
                    .unwrap_or_else(|| "project".into())
            ),
        }
    };
    let rel = rel_name(&root, &workdir).unwrap_or_default();
    let root_name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let project = format!(
        "{}-{:08x}",
        util::slug(&root_name).chars().take(60).collect::<String>(),
        fnv(root.to_string_lossy().as_bytes())? as u32
    );
    let mut manifest = Manifest::new();
    let mut paths = BTreeMap::new();
    for (name, path) in project_files(&root)? {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let Ok(f) = File::open(&path) else { continue };
        let hash = fnv(BufReader::new(f))?;
        manifest.insert(
            name.clone(),
            FileMeta {
                size: meta.len(),
                hash,
                exec: is_exec(&meta),
            },
        );
        paths.insert(name, path);
    }
    Ok(Prepared {
        root,
        rel,
        lang,
        memory: None,
        project,
        manifest,
        paths,
    })
}

fn describe(lang: Option<Lang>, action: Action) -> String {
    match (lang, action) {
        (_, Action::Exec) => "command".to_string(),
        (Some(l), a) => format!("{} {}", l.label(), a.verb()),
        (None, a) => a.verb().to_string(),
    }
}

pub fn run(opts: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    if opts
        .on
        .as_deref()
        .is_some_and(|o| o.eq_ignore_ascii_case("all"))
    {
        return run_all(&mut cfg, opts);
    }
    let p = prepare(&opts)?;
    let target = choose_target(&mut cfg, opts.on.as_deref(), p.lang)?;
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{}\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({})\x1b[0m",
        describe(p.lang, opts.action),
        target.name,
        target.info.platform()
    );
    run_on(&target, &p, &opts, &Console::Direct, &|_| {})
}

/// Receives a job's output and status lines (`Console::Sink`).
pub(crate) type Sink = std::sync::Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Where the output of a job goes: straight to the terminal, or line by line
/// with the device name in front (several devices at once).
pub(crate) enum Console {
    Direct,
    Tagged(String),
    /// Status lines tagged, the program output collected (benchmarks).
    Capture(String, std::sync::Arc<Mutex<Vec<u8>>>),
    /// Everything to `write` (dev servers: a session's log, or the terminal).
    Sink(SinkConsole),
}

/// A dev server's console: output, cancel, memory reports.
pub(crate) struct SinkConsole {
    pub(crate) write: Sink,
    /// The job ends as soon as it is set.
    pub(crate) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) mem: std::sync::Arc<JobMem>,
    pub(crate) color: bool,
}

/// The memory of a running job as it reports it (0: unknown).
#[derive(Default)]
pub(crate) struct JobMem {
    pub(crate) rss: std::sync::atomic::AtomicU64,
    pub(crate) limit: std::sync::atomic::AtomicU64,
    /// Memory at which it was ended for being over the limit.
    pub(crate) restart: std::sync::atomic::AtomicU64,
}

static CONSOLE: Mutex<()> = Mutex::new(());

impl Console {
    fn status(&self, line: &str) {
        match self {
            Console::Direct => eprintln!("{line}"),
            Console::Sink(c) => (c.write)(format!("{line}\n").as_bytes()),
            Console::Tagged(tag) | Console::Capture(tag, _) => {
                let _g = CONSOLE.lock().unwrap();
                eprintln!("{tag} \x1b[0m{line}");
            }
        }
    }

    /// Program output; `pending` keeps an unfinished line (tagged mode).
    fn output(&self, pending: &mut Vec<u8>, data: &[u8]) -> io::Result<()> {
        match self {
            Console::Capture(_, buf) => {
                buf.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(data);
                Ok(())
            }
            Console::Direct => {
                let mut out = io::stdout();
                out.write_all(data)?;
                out.flush()
            }
            Console::Sink(c) => {
                (c.write)(data);
                Ok(())
            }
            Console::Tagged(tag) => {
                pending.extend_from_slice(data);
                let Some(last) = pending.iter().rposition(|b| *b == b'\n') else {
                    return Ok(());
                };
                let lines: Vec<u8> = pending.drain(..=last).collect();
                let _g = CONSOLE.lock().unwrap();
                let mut out = io::stdout().lock();
                for line in lines.split_inclusive(|b| *b == b'\n') {
                    out.write_all(tag.as_bytes())?;
                    out.write_all(b" \x1b[0m")?;
                    out.write_all(line)?;
                }
                out.flush()
            }
        }
    }

    /// Colored output: a terminal, or a log shown in one later.
    fn color(&self) -> bool {
        match self {
            Console::Sink(c) => c.color,
            _ => io::stdout().is_terminal(),
        }
    }

    fn cancelled(&self) -> bool {
        matches!(self, Console::Sink(c) if c.cancel.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn memory(&self, m: MemReport) {
        if let Console::Sink(c) = self {
            use std::sync::atomic::Ordering::SeqCst;
            c.mem.rss.store(m.rss, SeqCst);
            c.mem.limit.store(m.limit, SeqCst);
            if m.restart {
                c.mem.restart.store(m.rss, SeqCst);
            }
        }
    }

    fn finish(&self, pending: &mut Vec<u8>) -> io::Result<()> {
        if !pending.is_empty() {
            pending.push(b'\n');
            self.output(pending, &[])?;
        }
        Ok(())
    }
}

/// Sends the project to `target`, runs the job there and fetches the binaries.
pub(crate) fn run_on(
    target: &Target,
    p: &Prepared,
    opts: &Opts,
    con: &Console,
    on_start: &dyn Fn(&str),
) -> Result<i32> {
    run_on_timed(target, p, opts, con, on_start).map(|(code, _)| code)
}

/// Like `run_on`; also the seconds the command ran on the device.
pub(crate) fn run_on_timed(
    target: &Target,
    p: &Prepared,
    opts: &Opts,
    con: &Console,
    on_start: &dyn Fn(&str),
) -> Result<(i32, f64)> {
    // 1. Which files does the build device need?
    let sync: SyncReply = target.http.json(
        "POST",
        "/api/build/sync",
        &serde_json::to_vec(&SyncRequest {
            project: p.project.clone(),
            files: p.manifest.clone(),
        })?,
    )?;

    // 2. Send them.
    let len: u64 = sync
        .need
        .iter()
        .map(|n| entry_len(n, p.manifest[n].size))
        .sum();
    let mut s = target.http.send(
        "POST",
        &format!("/api/build/upload?project={}", p.project),
        "application/octet-stream",
        len,
    )?;
    {
        let mut w = io::BufWriter::with_capacity(256 * 1024, &mut s);
        for name in &sync.need {
            let meta = p.manifest[name];
            write_entry(
                &mut w,
                name,
                meta.exec,
                meta.size,
                File::open(&p.paths[name])?,
            )?;
        }
        w.flush()?;
    }
    let (status, mut body) = Http::receive(s, Duration::from_secs(300))?;
    let mut text = Vec::new();
    body.read_to_end(&mut text)?;
    if status != 200 {
        bail!("{}", error_text(status, &text));
    }
    if sync.need.is_empty() {
        con.status(&format!(
            "\x1b[2m  project up to date on {} ({} files)\x1b[0m",
            target.name,
            p.manifest.len()
        ));
    } else {
        con.status(&format!(
            "\x1b[2m  sent {} of {} files ({})\x1b[0m",
            sync.need.len(),
            p.manifest.len(),
            human(len)
        ));
    }

    // 3. Run and stream the output.
    let job = Job {
        project: p.project.clone(),
        workdir: p.rel.clone(),
        lang: p.lang,
        action: opts.action,
        release: opts.release,
        args: opts.args.clone(),
        color: con.color(),
        memory: p.memory.clone(),
    };
    let body = serde_json::to_vec(&job)?;
    let mut s = target.http.send(
        "POST",
        "/api/build/run",
        "application/json",
        body.len() as u64,
    )?;
    s.write_all(&body)?;
    let (status, mut stream) = Http::receive(s, Duration::from_secs(60))?;
    if status != 200 {
        let mut text = Vec::new();
        stream.read_to_end(&mut text)?;
        bail!("{}", error_text(status, &text));
    }
    let mut pending = Vec::new();
    let exit: Exit = loop {
        // The device sends a heartbeat every second: a cancel takes effect quickly.
        if con.cancelled() {
            bail!("stopped");
        }
        let mut head = [0u8; 5];
        stream
            .read_exact(&mut head)
            .context("connection to the build device lost")?;
        let mut data = vec![0u8; u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize];
        stream
            .read_exact(&mut data)
            .context("connection to the build device lost")?;
        match head[0] {
            b'o' => con.output(&mut pending, &data)?,
            b's' => {
                if let Ok(st) = serde_json::from_slice::<Start>(&data) {
                    con.status(&format!("\x1b[2m  $ {}\x1b[0m", st.command));
                    on_start(&st.dir);
                }
            }
            b'm' => {
                if let Ok(m) = serde_json::from_slice::<MemReport>(&data) {
                    con.memory(m);
                }
            }
            b'x' => break serde_json::from_slice(&data)?,
            _ => {}
        }
    };
    con.finish(&mut pending)?;
    drop(stream);

    // 4. Fetch the binaries.
    if let Some(e) = &exit.error {
        con.status(&format!("\x1b[33m!\x1b[0m {e}"));
    }
    if exit.artifacts > 0 && (exit.code == 0 || opts.action == Action::Exec) {
        let dest = p.root.join(".devcmd").join("out").join(&target.slug);
        fetch_artifacts(&target.http, &p.project, &p.root, &dest, exit.bytes, con)?;
    }
    let secs = exit.secs;
    if exit.code == 0 {
        con.status(&format!(
            "\x1b[32m✓\x1b[0m done on {} in {secs:.1}s",
            target.name
        ));
    } else {
        con.status(&format!(
            "\x1b[31m✗\x1b[0m failed on {} (exit code {}) after {secs:.1}s",
            target.name, exit.code
        ));
    }
    Ok((exit.code, secs))
}

/// Every device that can run the job: paired devices that accept builds and
/// have the toolchain, and this device if it has the toolchain.
pub(crate) fn all_targets(
    cfg: &mut Config,
    lang: Option<Lang>,
    quiet: bool,
) -> Result<Vec<Target>> {
    cfg.ensure_token()?;
    let probe = |cfg: &Config, p: &crate::config::Peer| -> Result<(Http, BuildInfo)> {
        if p.addr.is_empty() {
            bail!("offline");
        }
        let http = Http {
            ep: peers::endpoint(cfg, Some(p)),
        };
        let info = fetch_build_info(&http)?;
        Ok((http, info))
    };
    let peers_now = cfg.peers.clone();
    let mut results: Vec<(crate::config::Peer, Result<(Http, BuildInfo)>)> =
        std::thread::scope(|s| {
            let cfg = &*cfg;
            let hs: Vec<_> = peers_now
                .iter()
                .map(|p| (p.clone(), s.spawn(move || probe(cfg, p))))
                .collect();
            hs.into_iter()
                .map(|(p, h)| (p, h.join().unwrap_or_else(|_| Err(anyhow!("failed")))))
                .collect()
        });
    if results.iter().any(|(_, r)| r.is_err()) {
        peers::refresh(cfg);
        for (p, r) in results.iter_mut().filter(|(_, r)| r.is_err()) {
            if let Some(fresh) = cfg.peer(&p.id).cloned() {
                *r = probe(cfg, &fresh);
            }
        }
    }
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    // This device first.
    let me = Http {
        ep: peers::endpoint(cfg, None),
    };
    match fetch_build_info(&me) {
        Ok(info) if lang.is_none_or(|l| l.available(&info.tools)) => targets.push(Target {
            name: cfg.device_name(),
            slug: util::slug(&cfg.device_name()),
            http: me,
            info,
        }),
        Ok(info) => skipped.push(format!(
            "{} (no {} on {})",
            cfg.device_name(),
            lang.map(|l| l.tool()).unwrap_or_default(),
            info.platform()
        )),
        Err(_) => skipped.push(format!("{} (devcmd server not running)", cfg.device_name())),
    }
    for (p, r) in results {
        match r {
            Ok((http, info)) if info.accept && lang.is_none_or(|l| l.available(&info.tools)) => {
                targets.push(Target {
                    name: p.name.clone(),
                    slug: p.slug.clone(),
                    http,
                    info,
                })
            }
            Ok((_, info)) if !info.accept => {
                skipped.push(format!("{} (does not accept builds)", p.name))
            }
            Ok((_, info)) => skipped.push(format!(
                "{} (no {} on {})",
                p.name,
                lang.map(|l| l.tool()).unwrap_or_default(),
                info.platform()
            )),
            Err(_) => skipped.push(format!("{} (offline)", p.name)),
        }
    }
    // Laptops on battery sit out (unless nothing else is left).
    if !quiet {
        let mut on_battery = Vec::new();
        let infos: Vec<bool> = std::thread::scope(|s| {
            let hs: Vec<_> = targets
                .iter()
                .map(|t| {
                    s.spawn(move || {
                        crate::server::fetch_info(&t.http.ep)
                            .ok()
                            .and_then(|i| i.stats)
                            .is_some_and(|st| st.on_battery)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or(false)).collect()
        });
        if infos.iter().any(|b| !b) {
            let mut i = 0;
            targets.retain(|t| {
                let keep = !infos[i];
                i += 1;
                if !keep {
                    on_battery.push(format!("{} (on battery)", t.name));
                }
                keep
            });
            skipped.extend(on_battery);
        }
    }
    if !skipped.is_empty() && !quiet {
        eprintln!("\x1b[2m  skipping {}\x1b[0m", skipped.join(", "));
    }
    if targets.is_empty() {
        bail!("no device can run this – run `devcmd builder on` on the devices that should build");
    }
    Ok(targets)
}

/// `--on` for commands that use several devices: none/`all` → every build
/// device, `a,b` → these.
pub(crate) fn select_targets(
    cfg: &mut Config,
    on: Option<&str>,
    lang: Option<Lang>,
) -> Result<Vec<Target>> {
    let mut targets = all_targets(cfg, lang, false)?;
    if let Some(on) = on.filter(|o| !o.eq_ignore_ascii_case("all")) {
        let want: Vec<String> = on.split(',').map(|s| s.trim().to_lowercase()).collect();
        targets.retain(|t| {
            want.contains(&t.name.to_lowercase()) || want.contains(&t.slug.to_lowercase())
        });
        if targets.is_empty() {
            bail!(
                "none of {on} can run this (paired, online, accepting builds, toolchain installed?)"
            );
        }
    }
    Ok(targets)
}

pub(crate) const TAG_COLORS: [&str; 6] = ["36", "35", "33", "32", "34", "31"];

/// `--on all`: the same job on every build device at once.
fn run_all(cfg: &mut Config, opts: Opts) -> Result<i32> {
    if opts.action == Action::Run {
        bail!("`run --on all` is not supported – use build, test or remote");
    }
    let p = prepare(&opts)?;
    let targets = all_targets(cfg, p.lang, false)?;
    let width = targets
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(0);
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{}\x1b[0m on \x1b[1m{} device{}\x1b[0m \x1b[2m({})\x1b[0m",
        describe(p.lang, opts.action),
        targets.len(),
        if targets.len() == 1 { "" } else { "s" },
        targets
            .iter()
            .map(|t| format!("{} {}", t.name, t.info.platform()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let results: Vec<(String, String, Result<i32>)> = std::thread::scope(|s| {
        let hs: Vec<_> = targets
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let con = Console::Tagged(format!(
                    "\x1b[{}m{:<width$} │",
                    TAG_COLORS[i % TAG_COLORS.len()],
                    t.name
                ));
                let (p, opts) = (&p, &opts);
                (
                    t.name.clone(),
                    t.info.platform(),
                    s.spawn(move || run_on(t, p, opts, &con, &|_| {})),
                )
            })
            .collect();
        hs.into_iter()
            .map(|(n, pl, h)| (n, pl, h.join().unwrap_or_else(|_| Err(anyhow!("crashed")))))
            .collect()
    });

    eprintln!();
    let mut code = 0;
    for (name, platform, r) in &results {
        match r {
            Ok(0) => eprintln!("  \x1b[32m✓\x1b[0m {name:<width$}  \x1b[2m{platform}\x1b[0m"),
            Ok(c) => {
                eprintln!(
                    "  \x1b[31m✗\x1b[0m {name:<width$}  \x1b[2m{platform:<16}\x1b[0m exit code {c}"
                );
                if code == 0 {
                    code = *c;
                }
            }
            Err(e) => {
                eprintln!("  \x1b[31m✗\x1b[0m {name:<width$}  \x1b[2m{platform:<16}\x1b[0m {e:#}");
                if code == 0 {
                    code = 1;
                }
            }
        }
    }
    Ok(code)
}

/// Keeps .devcmd/ out of git without touching the user's .gitignore.
pub(crate) fn exclude_devcmd_dir(root: &Path) {
    let exclude = root.join(".git").join("info").join("exclude");
    if root.join(".git").is_dir() {
        let text = fs::read_to_string(&exclude).unwrap_or_default();
        if !text.lines().any(|l| l.trim() == ".devcmd/") {
            let _ = fs::create_dir_all(exclude.parent().unwrap_or(root));
            let sep = if text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let _ = fs::write(&exclude, format!("{text}{sep}.devcmd/\n"));
        }
    }
}

fn fetch_artifacts(
    http: &Http,
    project: &str,
    root: &Path,
    dest: &Path,
    bytes: u64,
    con: &Console,
) -> Result<()> {
    exclude_devcmd_dir(root);
    let s = http.send(
        "GET",
        &format!("/api/build/artifacts?project={project}"),
        "application/octet-stream",
        0,
    )?;
    let (status, body) = Http::receive(s, Duration::from_secs(300))?;
    if status != 200 {
        bail!("fetching the binaries failed (HTTP {status})");
    }
    if dest.exists() {
        fs::remove_dir_all(dest)?;
    }
    fs::create_dir_all(dest)?;
    let mut r = BufReader::with_capacity(256 * 1024, body);
    let mut names = Vec::new();
    while let Some((name, exec, size)) = read_entry_header(&mut r)? {
        extract_entry(&mut r, dest, &name, exec, size)?;
        names.push((name, exec, size));
    }
    let shown = dest
        .strip_prefix(root)
        .unwrap_or(dest)
        .display()
        .to_string();
    con.status(&format!(
        "\x1b[32m↓\x1b[0m {} file(s), {} → {shown}/",
        names.len(),
        human(bytes)
    ));
    // List the programs (executables, .exe); everything else is in the folder.
    let mut list: Vec<_> = names
        .iter()
        .filter(|(n, x, _)| *x || n.ends_with(".exe"))
        .collect();
    if list.is_empty() {
        list = names.iter().collect();
    }
    for (n, _, size) in list.iter().take(6) {
        con.status(&format!("\x1b[2m    {n}  {}\x1b[0m", human(*size)));
    }
    if list.len() > 6 {
        con.status(&format!("\x1b[2m    … {} more\x1b[0m", list.len() - 6));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_roundtrip() {
        let mut buf = Vec::new();
        write_entry(&mut buf, "a/b.txt", false, 5, &b"hello"[..]).unwrap();
        write_entry(&mut buf, "run.sh", true, 2, &b"hi"[..]).unwrap();
        assert_eq!(
            buf.len() as u64,
            entry_len("a/b.txt", 5) + entry_len("run.sh", 2)
        );
        let dir = std::env::temp_dir().join(format!("devcmd-build-test-{}", std::process::id()));
        let mut r = &buf[..];
        let mut names = Vec::new();
        while let Some((n, x, s)) = read_entry_header(&mut r).unwrap() {
            let h = extract_entry(&mut r, &dir, &n, x, s).unwrap();
            assert_eq!(h, fnv(File::open(dir.join(&n)).unwrap()).unwrap());
            names.push(n);
        }
        assert_eq!(names, ["a/b.txt", "run.sh"]);
        assert_eq!(fs::read_to_string(dir.join("a/b.txt")).unwrap(), "hello");
        let _ = fs::remove_dir_all(dir);
        // A short source is an error, not a corrupt archive.
        assert!(write_entry(&mut Vec::new(), "x", false, 10, &b"abc"[..]).is_err());
    }

    #[test]
    fn paths_stay_inside() {
        assert!(safe_rel("src/main.rs").is_some());
        assert!(safe_rel("../x").is_none());
        assert!(safe_rel("a/../../x").is_none());
        assert!(safe_rel("/etc/passwd").is_none());
        assert!(safe_rel("a\\b").is_none());
        assert!(safe_rel("").is_none());
        assert!(valid_key("app-1a2b3c4d") && !valid_key("../x") && !valid_key(".hidden"));
    }

    #[test]
    fn flags() {
        let a: Vec<String> = ["--target", "x86_64-pc-windows-gnu", "--profile=dist"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            flag_value(&a, &["--target"]).as_deref(),
            Some("x86_64-pc-windows-gnu")
        );
        assert_eq!(flag_value(&a, &["--profile"]).as_deref(), Some("dist"));
        assert!(has_flag(&a, &["--profile"]) && !has_flag(&a, &["-o"]));
    }

    #[test]
    fn chunked_body() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;x=y\r\n world\r\n0\r\n\r\n").unwrap();
        });
        let s = Stream::Plain(std::net::TcpStream::connect(addr).unwrap());
        let (status, mut body) = Http::receive(s, Duration::from_secs(5)).unwrap();
        let mut text = String::new();
        body.read_to_string(&mut text).unwrap();
        assert_eq!((status, text.as_str()), (200, "hello world"));
    }
}
