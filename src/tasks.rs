//! `devcmd tasks`: a task manager for builds, tests, benchmarks and dev
//! servers – what runs on this and the paired devices, the load of its whole
//! process tree, how it ended.
//!
//! The service scans the process table ([`watch`]): a known build tool with
//! everything below it is one task, whoever started it (a terminal, an IDE,
//! an agent). Jobs devcmd runs itself ([`start`]) also have their output and
//! exit code; of other programs only their parent learns the exit code.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Method, Request, Response};

use crate::config::{Config, ShareKind};
use crate::peers;
use crate::sysinfo::human_bytes;

/// Ended tasks kept (also across restarts of the service).
const KEEP: usize = 60;
/// Load samples kept per task.
const SAMPLES: usize = 120;
/// Output kept per devcmd job.
const LOG_BYTES: usize = 64 * 1024;
/// Shorter ones that devcmd did not run itself are not worth an entry.
const MIN_SECS: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Build,
    Test,
    Bench,
    /// Linters, type checkers, formatters.
    Check,
    /// Dev servers, watchers, programs started by a build tool.
    Run,
    /// Dependencies.
    Install,
    /// A command of `devcmd remote`, a kind only a newer devcmd knows.
    #[default]
    #[serde(other)]
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Build => "build",
            Kind::Test => "test",
            Kind::Bench => "bench",
            Kind::Check => "check",
            Kind::Run => "run",
            Kind::Install => "install",
            Kind::Other => "command",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Ok,
    Failed,
    /// By the user or a client that left.
    Stopped,
    /// Exit code unknown (not started by devcmd).
    #[default]
    #[serde(other)]
    Ended,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Ok => "ok",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            Status::Ended => "ended",
        }
    }
}

/// A process of a task.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Worker {
    pub pid: u32,
    pub name: String,
    /// Percent of one core.
    pub cpu: f64,
    pub rss: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    /// The pid of its first process; ended tasks get a suffix.
    pub id: String,
    pub kind: Kind,
    /// `cargo test`, `next dev`.
    pub title: String,
    /// The command line, secrets masked.
    pub command: String,
    /// Name of the project folder.
    pub project: String,
    pub dir: String,
    /// Who started it: `zsh`, `code`, `devcmd · macbook`.
    pub from: String,
    /// Started by devcmd: has output and an exit code.
    pub own: bool,
    pub status: Status,
    pub code: Option<i32>,
    /// Unix seconds.
    pub started: u64,
    pub secs: u64,
    /// Percent of one core, the whole tree, over the last sample.
    pub cpu: f64,
    pub cpu_peak: f64,
    /// CPU time used so far, all cores together.
    pub cpu_secs: f64,
    pub rss: u64,
    pub rss_peak: u64,
    pub procs: u32,
    /// CPU (percent of one core) and memory over time, oldest first.
    pub cpu_history: Vec<f32>,
    pub rss_history: Vec<u64>,
    /// The busiest processes.
    pub workers: Vec<Worker>,
    /// The last line it printed (devcmd jobs).
    pub last_line: String,
}

impl Task {
    pub fn running(&self) -> bool {
        self.status == Status::Running
    }

    /// CPU as a share of the whole device (0–1).
    pub fn share(&self, cpus: u32) -> f64 {
        (self.cpu / 100.0 / cpus.max(1) as f64).clamp(0.0, 1.0)
    }

    /// Cores it kept busy on average.
    pub fn cores(&self) -> f64 {
        self.cpu_secs / self.secs.max(1) as f64
    }
}

/// The tasks of one device (`GET /api/tasks`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tasks {
    pub device: String,
    pub cpus: u32,
    pub mem_total: u64,
    /// CPU of the whole device, 0–1.
    pub cpu: Option<f64>,
    /// Running first (oldest first), then ended ones (newest first).
    pub tasks: Vec<Task>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------- recognising tools

/// The program name of an argument: `/a/b/next.js` → `next`.
fn base(arg: &str) -> &str {
    let b = arg.rsplit(['/', '\\']).next().unwrap_or(arg);
    [".exe", ".mjs", ".cjs", ".js", ".cmd"].iter().find_map(|e| b.strip_suffix(e)).unwrap_or(b)
}

/// A script of package.json, a make or gradle target by its name.
fn by_name(name: &str) -> Option<Kind> {
    let n = name.rsplit(':').next().unwrap_or(name).to_lowercase();
    let all = name.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| n.starts_with(w) || all.split([':', '-', '_', '.']).any(|p| p == *w));
    if has(&["test", "e2e", "spec", "coverage", "connectedcheck"]) {
        Some(Kind::Test)
    } else if has(&["bench"]) {
        Some(Kind::Bench)
    } else if has(&["lint", "check", "typecheck", "tsc", "fmt", "format", "vet", "clippy"]) {
        Some(Kind::Check)
    } else if has(&["dev", "start", "serve", "watch", "run", "preview", "storybook"]) {
        Some(Kind::Run)
    } else if has(&["build", "compile", "bundle", "assemble", "package", "dist", "all", "release"]) {
        Some(Kind::Build)
    } else {
        None
    }
}

/// What a command line is: kind and title; None: no build tool.
pub fn classify(argv: &[String]) -> Option<(Kind, String)> {
    let mut args: Vec<&str> = argv.iter().map(String::as_str).collect();
    let mut tool = base(args.first()?).to_string();
    args.remove(0);
    // Tools that run in an interpreter: node …/.bin/next build, python -m pytest.
    if matches!(tool.as_str(), "node" | "nodejs") {
        let i = args.iter().position(|a| !a.starts_with('-'))?;
        // `--require x script` would take x for the script: only known tools match below.
        let script = args[i];
        tool = base(script).to_string();
        for (needle, name) in [("/npm/bin/npm-cli", "npm"), ("/npm/bin/npx-cli", "npx"), ("/typescript/", "tsc"), ("/next/dist/", "next"), ("/vite/bin/", "vite"), ("/vitest/", "vitest"), ("/jest/", "jest"), ("/jest-cli/", "jest"), ("/webpack", "webpack"), ("/eslint/", "eslint"), ("/pnpm", "pnpm"), ("/yarn", "yarn")] {
            if script.contains(needle) {
                tool = name.into();
            }
        }
        args.drain(..=i);
    } else if tool.starts_with("python") {
        if args.first() == Some(&"-m") {
            tool = args.get(1)?.to_string();
            args.drain(..2);
        } else {
            let i = args.iter().position(|a| !a.starts_with('-'))?;
            tool = base(args[i]).to_string();
            args.drain(..=i);
        }
        if !matches!(tool.as_str(), "pytest" | "tox" | "nox" | "unittest" | "mypy" | "build" | "ruff" | "pip" | "meson" | "poetry") {
            return None;
        }
        if tool == "build" {
            return Some((Kind::Build, "python -m build".into()));
        }
    } else if tool == "java" {
        // The clients; the Gradle daemon is counted with them ([`helper_of`]).
        let main = args.iter().position(|a| ["org.gradle.wrapper.GradleWrapperMain", "org.gradle.launcher.GradleMain", "org.codehaus.plexus.classworlds.launcher.Launcher", "org.apache.maven.wrapper.MavenWrapperMain"].contains(a) || a.ends_with("/gradle-wrapper.jar"))?;
        tool = if args[main].contains("radle") { "gradle" } else { "mvn" }.into();
        args.drain(..=main);
    }
    // The first words that are not options.
    let words: Vec<&str> = args.iter().copied().filter(|a| !a.starts_with('-') && !a.starts_with('+') && !a.contains('=')).collect();
    let word = |i: usize| words.get(i).copied().unwrap_or_default();
    let sub = word(0);
    let titled = |k: Kind| Some((k, if sub.is_empty() { tool.clone() } else { format!("{tool} {}", crate::util::clip(sub, 40)) }));
    let plain = |k: Kind| Some((k, tool.clone()));
    match tool.as_str() {
        "cargo" => match sub {
            "build" | "b" | "rustc" | "install" | "doc" | "d" | "package" | "publish" | "zigbuild" | "ndk" | "tauri" => titled(Kind::Build),
            "test" | "t" | "nextest" | "tarpaulin" | "llvm-cov" | "miri" => titled(Kind::Test),
            "bench" | "criterion" => titled(Kind::Bench),
            "check" | "c" | "clippy" | "fmt" | "audit" | "deny" | "fix" => titled(Kind::Check),
            "run" | "r" | "watch" => titled(Kind::Run),
            "fetch" | "update" => titled(Kind::Install),
            _ => None,
        },
        "go" => match sub {
            "test" if args.iter().any(|a| a.starts_with("-bench")) => Some((Kind::Bench, "go test -bench".into())),
            "test" => titled(Kind::Test),
            "build" | "install" | "generate" => titled(Kind::Build),
            "vet" => titled(Kind::Check),
            "run" => Some((Kind::Run, "go run".into())),
            "mod" | "get" => titled(Kind::Install),
            _ => None,
        },
        "dotnet" => match sub {
            "build" | "publish" | "pack" | "msbuild" => titled(Kind::Build),
            "test" | "vstest" => titled(Kind::Test),
            "run" | "watch" => titled(Kind::Run),
            "restore" => titled(Kind::Install),
            "format" => titled(Kind::Check),
            _ => None,
        },
        "swift" | "swift-build" | "swift-test" => match (tool.as_str(), sub) {
            ("swift-build", _) => Some((Kind::Build, "swift build".into())),
            ("swift-test", _) => Some((Kind::Test, "swift test".into())),
            (_, "build") => titled(Kind::Build),
            (_, "test") => titled(Kind::Test),
            (_, "run") => titled(Kind::Run),
            _ => None,
        },
        "xcodebuild" => {
            let test = words.iter().any(|w| w.starts_with("test"));
            Some((if test { Kind::Test } else { Kind::Build }, if test { "xcodebuild test".into() } else { "xcodebuild".into() }))
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            // npm rewrites its process title: "npm run build" is one argument.
            let mut w = words.clone();
            if w.first().is_some_and(|f| *f == "run" || *f == "run-script") {
                w.remove(0);
                let script = w.first()?;
                return Some((by_name(script).unwrap_or(Kind::Other), format!("{tool} run {}", crate::util::clip(script, 40))));
            }
            match sub {
                "test" | "t" | "tst" => titled(Kind::Test),
                "start" | "dev" | "serve" => titled(Kind::Run),
                "build" => titled(Kind::Build),
                "install" | "i" | "ci" | "add" | "update" | "upgrade" => titled(Kind::Install),
                "" if tool == "yarn" && args.is_empty() => Some((Kind::Install, "yarn".into())),
                // `pnpm exec x`, `npm exec x`: the program below it says what it is.
                _ => None,
            }
        }
        "next" | "nuxt" | "astro" | "remix" | "vite" | "vue-cli-service" | "react-scripts" | "ng" | "expo" | "wrangler" => match sub {
            "build" | "export" | "generate" => titled(Kind::Build),
            "test" => titled(Kind::Test),
            "lint" | "check" => titled(Kind::Check),
            "dev" | "start" | "serve" | "preview" => titled(Kind::Run),
            "" if tool == "vite" => plain(Kind::Run),
            _ => None,
        },
        "turbo" | "nx" | "lerna" => {
            let t = words.iter().find(|w| !matches!(**w, "run" | "run-many" | "affected"))?;
            Some((by_name(t).unwrap_or(Kind::Build), format!("{tool} {}", crate::util::clip(t, 40))))
        }
        "vitest" if sub == "bench" => titled(Kind::Bench),
        "vitest" | "jest" | "mocha" | "ava" | "karma" | "pytest" | "tox" | "nox" | "unittest" | "ctest" | "phpunit" | "rspec" => plain(Kind::Test),
        "playwright" | "cypress" => match sub {
            "test" | "run" => titled(Kind::Test),
            _ => None,
        },
        "deno" => match sub {
            "test" => titled(Kind::Test),
            "bench" => titled(Kind::Bench),
            "compile" => titled(Kind::Build),
            "check" | "lint" => titled(Kind::Check),
            _ => None,
        },
        "tsc" | "tsgo" | "vue-tsc" | "eslint" | "biome" | "prettier" | "mypy" | "pyright" | "golangci-lint" | "swiftlint" | "ruff" => match sub {
            // Language servers of an editor run all day.
            "lsp-proxy" | "lsp" | "server" | "start" => None,
            _ if args.iter().any(|a| a.contains("--lsp") || a.contains("--stdio")) => None,
            _ => plain(Kind::Check),
        },
        "webpack" | "rollup" | "parcel" | "tsup" | "esbuild" | "rspack" | "rolldown" | "electron-builder" => {
            if args.iter().any(|a| a.starts_with("--service")) { None } else { plain(Kind::Build) }
        }
        "gradle" | "gradlew" | "mvn" | "mvnw" => {
            let kind = words.iter().find_map(|w| if *w == "verify" { Some(Kind::Test) } else if *w == "bootRun" { Some(Kind::Run) } else { by_name(w.rsplit(':').next().unwrap_or(w)) });
            titled(kind.unwrap_or(Kind::Build))
        }
        "make" | "gmake" | "ninja" | "just" | "task" | "rake" | "bazel" | "bazelisk" | "meson" | "zig" | "buck2" => match (tool.as_str(), sub) {
            // Resident servers and other uses of a common word.
            ("task" | "zig", "") => None,
            ("zig", "test") => titled(Kind::Test),
            ("zig", "build" | "build-exe" | "build-lib") => titled(Kind::Build),
            ("zig", _) => None,
            _ => titled(by_name(sub).unwrap_or(Kind::Build)),
        },
        "cmake" if args.contains(&"--build") => Some((Kind::Build, "cmake --build".into())),
        "docker" | "podman" | "buildah" => match (sub, word(1)) {
            ("build", _) => titled(Kind::Build),
            ("buildx", "build" | "bake") => Some((Kind::Build, format!("{tool} buildx {}", word(1)))),
            ("compose", _) if words.contains(&"build") => Some((Kind::Build, format!("{tool} compose build"))),
            _ => None,
        },
        "docker-buildx" if words.contains(&"build") || words.contains(&"bake") => Some((Kind::Build, "docker buildx".into())),
        "flutter" => match sub {
            "build" => titled(Kind::Build),
            "test" => titled(Kind::Test),
            "run" => titled(Kind::Run),
            "analyze" => titled(Kind::Check),
            _ => None,
        },
        "uv" | "poetry" | "pip" | "pip3" | "composer" | "bundle" => match sub {
            "sync" | "install" | "lock" | "update" => titled(Kind::Install),
            "build" => titled(Kind::Build),
            _ => None,
        },
        _ => None,
    }
}

/// The most telling command of a shell script (`npm ci && npm run build`: the build).
pub fn describe(script: &str) -> Option<(Kind, String)> {
    let found: Vec<(Kind, String)> = script.split(['&', ';', '|', '\n']).filter_map(|c| {
        let w: Vec<String> = c.split_whitespace().map(|w| w.trim_matches(['\'', '"']).to_string()).skip_while(|w| w.contains('=') || matches!(w.as_str(), "exec" | "sh" | "npx" | "uv" | "run" | "env" | "time")).collect();
        classify(&w)
    }).collect();
    found.iter().rev().find(|(k, _)| *k != Kind::Install).or(found.last()).cloned()
}

/// Resident helpers that do the work of a client outside its process tree:
/// the tool they belong to.
fn helper_of(argv: &[String]) -> Option<&'static str> {
    let has = |n: &str| argv.iter().any(|a| a.contains(n));
    if has("org.gradle.launcher.daemon") || has("KotlinCompileDaemon") {
        Some("gradle")
    } else if has("SWBBuildService") || has("XCBBuildService") {
        Some("xcodebuild")
    } else if has("MSBuild.dll") || has("VBCSCompiler") {
        Some("dotnet")
    } else {
        None
    }
}

/// The command line for people, values that look like secrets masked: it is
/// shown to paired devices and kept on disk.
pub fn shown_command(argv: &[String]) -> String {
    let secret = |k: &str| {
        let k = k.to_lowercase();
        ["token", "password", "passwd", "secret", "apikey", "api-key", "api_key", "access-key", "access_key", "credential", "authorization", "private-key"].iter().any(|s| k.contains(s))
    };
    let mut hide_next = false;
    let mut out: Vec<String> = Vec::new();
    for a in argv {
        if std::mem::take(&mut hide_next) && !a.starts_with('-') {
            out.push("***".into());
            continue;
        }
        // user:password@host
        let a = match a.split_once("://") {
            Some((scheme, rest)) if rest.split('/').next().is_some_and(|h| h.contains('@')) => format!("{scheme}://***@{}", rest.split_once('@').map(|(_, r)| r).unwrap_or_default()),
            _ => a.clone(),
        };
        match a.split_once('=') {
            Some((k, _)) if secret(k) => out.push(format!("{k}=***")),
            None if a.starts_with('-') && secret(&a) => {
                hide_next = true;
                out.push(a);
            }
            _ => out.push(a),
        }
    }
    let line = out.join(" ");
    let line: String = line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    crate::util::clip(&line, 400)
}

// ---------------------------------------------------------------- process table

#[derive(Debug, Clone, Default)]
struct Proc {
    pid: u32,
    ppid: u32,
    pgid: u32,
    rss: u64,
    /// CPU seconds of the process itself.
    own: f64,
    /// Linux: also of its children that ended.
    total: f64,
    /// Seconds since boot (Linux) or 0; tells a reused pid apart.
    start: u64,
    /// Unix seconds.
    began: u64,
    argv: Vec<String>,
}

#[cfg(target_os = "linux")]
fn snapshot() -> HashMap<u32, Proc> {
    // SAFETY: sysconf has no preconditions.
    let (hz, page) = unsafe { (libc::sysconf(libc::_SC_CLK_TCK).max(1) as f64, libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64) };
    let uptime = std::fs::read_to_string("/proc/uptime").ok().and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0);
    let boot = now() as f64 - uptime;
    let mut m = HashMap::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        // The name may contain spaces and brackets: fields start after the last ')'.
        let Some((_, rest)) = stat.rsplit_once(')') else { continue };
        let f: Vec<&str> = rest.split_whitespace().collect();
        if f.first() == Some(&"Z") {
            continue;
        }
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let argv: Vec<String> = std::fs::read(e.path().join("cmdline")).unwrap_or_default().split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).to_string()).collect();
        if argv.is_empty() {
            continue; // kernel threads
        }
        let own = (n(11) + n(12)) as f64 / hz;
        let start = n(19);
        m.insert(pid, Proc { pid, ppid: n(1) as u32, pgid: n(2) as u32, rss: n(21) * page, own, total: own + (n(13) + n(14)) as f64 / hz, start, began: (boot + start as f64 / hz) as u64, argv: split_title(argv) });
    }
    m
}

#[cfg(not(target_os = "linux"))]
fn snapshot() -> HashMap<u32, Proc> {
    let out = std::process::Command::new("ps").args(["-axww", "-o", "pid=,ppid=,pgid=,rss=,time=,etime=,command="]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    out.map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout), now())).unwrap_or_default()
}

/// `ps` output of macOS: the arguments are only split at spaces.
#[cfg(any(test, not(target_os = "linux")))]
fn parse_ps(out: &str, now: u64) -> HashMap<u32, Proc> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let mut n = || it.next()?.parse::<u64>().ok();
            let (pid, ppid, pgid, rss) = (n()? as u32, n()? as u32, n()? as u32, n()? * 1024);
            let own = clock(it.next()?)?;
            let began = now.saturating_sub(clock(it.next()?)? as u64);
            let argv: Vec<String> = it.map(String::from).collect();
            (!argv.is_empty()).then_some((pid, Proc { pid, ppid, pgid, rss, own, total: own, start: 0, began, argv }))
        })
        .collect()
}

/// `[[dd-]hh:]mm:ss[.cc]` in seconds.
#[cfg(any(test, not(target_os = "linux")))]
fn clock(s: &str) -> Option<f64> {
    let (days, rest) = s.split_once('-').map(|(d, r)| (d.parse::<f64>().ok(), r)).unwrap_or((Some(0.0), s));
    let mut secs = 0.0;
    for p in rest.split(':') {
        secs = secs * 60.0 + p.replace(',', ".").parse::<f64>().ok()?;
    }
    Some(days? * 86400.0 + secs)
}

/// npm and others replace their arguments by one title ("npm run build").
#[cfg(any(test, target_os = "linux"))]
fn split_title(argv: Vec<String>) -> Vec<String> {
    match argv.as_slice() {
        [one] if one.contains(' ') && !one.starts_with('/') => one.split_whitespace().map(String::from).collect(),
        _ => argv,
    }
}

fn cwd(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    }
    let out = std::process::Command::new("lsof").args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix('n')).map(PathBuf::from)
}

/// The project folder: the nearest one with a repository above `dir`, else `dir`.
fn project_of(dir: &Path) -> String {
    let home = dirs::home_dir();
    let root = dir.ancestors().take_while(|a| Some(*a) != home.as_deref()).find(|a| a.join(".git").exists()).unwrap_or(dir);
    root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| root.display().to_string())
}

/// Who started `p`: the nearest parent that is not a wrapper shell of a script.
fn starter(procs: &HashMap<u32, Proc>, p: &Proc) -> String {
    let mut pid = p.ppid;
    let mut shell = None;
    for _ in 0..12 {
        let Some(q) = procs.get(&pid) else { break };
        let name = base(q.argv[0].trim_start_matches('-')).split_whitespace().next().unwrap_or_default().to_string();
        let name = if matches!(name.as_str(), "node" | "python3" | "python") { q.argv.get(1).map(|a| base(a).to_string()).unwrap_or(name) } else { name };
        if q.pid <= 1 {
            break;
        }
        if !matches!(name.as_str(), "sh" | "bash" | "zsh" | "fish" | "dash" | "env" | "sudo" | "time" | "timeout" | "nice" | "nohup" | "setsid" | "script" | "npm" | "npx") {
            // A terminal emulator is not interesting: the shell in it is.
            let terminal = ["term", "tmux", "kitty", "ghostty", "konsole", "login", "sshd", "iTerm", "systemd", "screen"].iter().any(|t| name.contains(t));
            return if terminal { shell.unwrap_or(name) } else { name };
        }
        if name.ends_with("sh") {
            shell = Some(name);
        }
        pid = q.ppid;
    }
    shell.unwrap_or_default()
}

// ---------------------------------------------------------------- tracking

/// A job devcmd runs itself.
struct Own {
    key: u64,
    pid: u32,
    /// Peer id it runs for (`local`: this device).
    client: String,
    log: Arc<Mutex<Vec<u8>>>,
}

struct Live {
    task: Task,
    root: u32,
    start: u64,
    own: Option<Own>,
    /// How to end it instead: something starts it again (dev sessions).
    kept: Option<String>,
    /// The user asked to end it.
    stopping: bool,
    pids: HashSet<u32>,
    /// CPU seconds at the last sample: of the tree (Linux) and per process.
    last: Option<(Instant, f64)>,
}

struct Ended {
    task: Task,
    client: Option<String>,
    log: Option<Arc<Mutex<Vec<u8>>>>,
}

#[derive(Default)]
struct Tracker {
    live: Vec<Live>,
    ended: VecDeque<Ended>,
    /// Own CPU seconds by (pid, start) at the last scan.
    prev: HashMap<(u32, u64), f64>,
    scanned: Option<Instant>,
}

static TRACKER: Mutex<Option<Tracker>> = Mutex::new(None);
static KEYS: AtomicU64 = AtomicU64::new(1);
/// Unix seconds of the last request for the list: scan more often while someone looks.
static ASKED: AtomicU64 = AtomicU64::new(0);

fn with<R>(f: impl FnOnce(&mut Tracker) -> R) -> R {
    let mut g = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Tracker::default))
}

/// A job devcmd runs: reports its output and end. Dropped without
/// [`Handle::finish`] it counts as stopped.
pub struct Handle {
    key: u64,
    log: Arc<Mutex<Vec<u8>>>,
    done: bool,
}

/// What [`start`] needs to know.
pub struct Start<'a> {
    pub pid: u32,
    pub kind: Kind,
    pub title: String,
    pub command: String,
    pub project: String,
    pub dir: &'a Path,
    /// Peer id it runs for, `local` for this device.
    pub client: &'a str,
    pub from: String,
    /// Something starts it again when it ends: how to stop it for good.
    pub kept: Option<String>,
}

/// Registers a process group devcmd started.
pub fn start(s: Start) -> Handle {
    let key = KEYS.fetch_add(1, Ordering::Relaxed);
    let log = Arc::new(Mutex::new(Vec::new()));
    let command = shown_command(&s.command.split_whitespace().map(String::from).collect::<Vec<_>>());
    let task = Task { id: s.pid.to_string(), kind: s.kind, title: s.title, command, project: s.project, dir: s.dir.display().to_string(), from: s.from, own: true, status: Status::Running, started: now(), ..Default::default() };
    with(|t| {
        // A scan may have seen it before it was registered.
        t.live.retain(|l| l.root != s.pid || l.own.is_some());
        t.live.push(Live { task, root: s.pid, start: 0, own: Some(Own { key, pid: s.pid, client: s.client.into(), log: log.clone() }), kept: s.kept, stopping: false, pids: HashSet::from([s.pid]), last: None });
    });
    Handle { key, log, done: false }
}

impl Handle {
    pub fn output(&self, data: &[u8]) {
        let mut l = self.log.lock().unwrap_or_else(|e| e.into_inner());
        l.extend_from_slice(data);
        if l.len() > LOG_BYTES * 2 {
            let cut = l.len() - LOG_BYTES;
            l.drain(..cut);
        }
    }

    /// A copy that only takes output (reader threads).
    pub fn sink(&self) -> Handle {
        Handle { key: 0, log: self.log.clone(), done: true }
    }

    pub fn finish(mut self, code: Option<i32>) {
        self.end(code);
    }

    fn end(&mut self, code: Option<i32>) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let key = self.key;
        with(|t| {
            if let Some(i) = t.live.iter().position(|l| l.own.as_ref().is_some_and(|o| o.key == key)) {
                let l = t.live.remove(i);
                let status = match code {
                    _ if l.stopping => Status::Stopped,
                    Some(0) => Status::Ok,
                    Some(_) => Status::Failed,
                    None => Status::Stopped,
                };
                t.end(l, status, code);
            }
        });
        save();
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.end(None);
    }
}

/// The last lines of a log, readable (colours and redrawn progress removed).
fn tail(log: &Arc<Mutex<Vec<u8>>>, lines: usize) -> Vec<String> {
    let l = log.lock().unwrap_or_else(|e| e.into_inner());
    let from = l.len().saturating_sub(LOG_BYTES);
    let text = String::from_utf8_lossy(&l[from..]).to_string();
    drop(l);
    let all: Vec<String> = text
        .lines()
        .map(|l| crate::util::strip_ansi(l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")).replace('\t', "    "))
        .map(|l| l.chars().filter(|c| !c.is_control()).collect())
        .collect();
    all[all.len().saturating_sub(lines)..].to_vec()
}

fn last_line(log: &Arc<Mutex<Vec<u8>>>) -> String {
    tail(log, 20).into_iter().rev().find(|l| !l.trim().is_empty()).map(|l| crate::util::clip(l.trim(), 200)).unwrap_or_default()
}

impl Tracker {
    fn end(&mut self, mut l: Live, status: Status, code: Option<i32>) {
        l.task.status = status;
        l.task.code = code;
        l.task.secs = now().saturating_sub(l.task.started);
        l.task.cpu = 0.0;
        l.task.rss = 0;
        l.task.procs = 0;
        l.task.workers.clear();
        if let Some(o) = &l.own {
            l.task.last_line = last_line(&o.log);
        }
        // Pids come back: the start time makes the id of an ended task unique.
        l.task.id = format!("{}-{}", l.root, l.task.started % 100_000);
        let (client, log) = l.own.map(|o| (Some(o.client), Some(o.log))).unwrap_or_default();
        self.ended.push_front(Ended { task: l.task, client, log });
        self.ended.truncate(KEEP);
    }

    /// Updates everything from a process table; true: a task ended.
    fn scan(&mut self, procs: &HashMap<u32, Proc>, at: Instant) -> bool {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for p in procs.values() {
            children.entry(p.ppid).or_default().push(p.pid);
        }
        let me = std::process::id();
        // Which processes belong to `root`: below it, and the group devcmd made for it.
        let tree = |root: u32, group: bool| {
            let mut set = HashSet::new();
            let mut todo = vec![root];
            if group {
                todo.extend(procs.values().filter(|p| p.pgid == root).map(|p| p.pid));
            }
            while let Some(pid) = todo.pop() {
                if procs.contains_key(&pid) && set.insert(pid) {
                    todo.extend(children.get(&pid).into_iter().flatten());
                }
            }
            set
        };
        let mut taken: HashSet<u32> = HashSet::new();
        for l in self.live.iter().filter(|l| l.own.is_some()) {
            taken.extend(tree(l.root, true));
        }
        // From the top: the first known tool of a branch is the task, the
        // tools it calls belong to it.
        let mut found: Vec<(u32, Kind, String)> = Vec::new();
        let mut todo: Vec<u32> = procs.values().filter(|p| !procs.contains_key(&p.ppid) || p.ppid == p.pid).map(|p| p.pid).collect();
        let mut seen: HashSet<u32> = HashSet::new();
        while let Some(pid) = todo.pop() {
            if !seen.insert(pid) || taken.contains(&pid) {
                continue;
            }
            let p = &procs[&pid];
            if pid != me
                && let Some((kind, title)) = classify(&p.argv)
            {
                found.push((pid, kind, title));
                continue;
            }
            todo.extend(children.get(&pid).into_iter().flatten());
        }
        // Known ones go on, gone ones end.
        let mut ended = false;
        let mut i = 0;
        while i < self.live.len() {
            let l = &self.live[i];
            let alive = l.own.is_some() || found.iter().any(|(pid, ..)| *pid == l.root && procs[pid].start == l.start);
            if alive {
                i += 1;
                continue;
            }
            let l = self.live.remove(i);
            if now().saturating_sub(l.task.started) >= MIN_SECS {
                let status = if l.stopping { Status::Stopped } else { Status::Ended };
                self.end(l, status, None);
                ended = true;
            }
        }
        for (pid, kind, title) in found {
            if self.live.iter().any(|l| l.root == pid) {
                continue;
            }
            let p = &procs[&pid];
            // `npm run x` with an unknown name: what runs below it says more.
            let kind = if kind == Kind::Other { tree(pid, false).iter().filter(|c| **c != pid).find_map(|c| classify(&procs[c].argv)).map(|(k, _)| k).unwrap_or(kind) } else { kind };
            let dir = cwd(pid);
            let task = Task {
                id: pid.to_string(),
                kind,
                title,
                command: shown_command(&p.argv),
                project: dir.as_deref().map(project_of).unwrap_or_default(),
                dir: dir.map(|d| d.display().to_string()).unwrap_or_default(),
                from: starter(procs, p),
                status: Status::Running,
                started: p.began,
                ..Default::default()
            };
            self.live.push(Live { task, root: pid, start: p.start, own: None, kept: None, stopping: false, pids: HashSet::new(), last: None });
        }
        // The load of each tree, resident helpers with the first client of their tool.
        let mut helpers: Vec<(&str, HashSet<u32>)> = procs.values().filter_map(|p| helper_of(&p.argv).map(|t| (t, tree(p.pid, false)))).collect();
        let gap = self.scanned.map(|s| at.duration_since(s).as_secs_f64()).unwrap_or(0.0);
        let used = |p: &Proc| (p.own - self.prev.get(&(p.pid, p.start)).copied().unwrap_or(if gap > 0.0 && p.began + gap as u64 + 1 >= now() { 0.0 } else { p.own })).max(0.0);
        for l in &mut self.live {
            let mut pids = tree(l.root, l.own.is_some());
            let tool = l.task.title.split(' ').next().unwrap_or_default().to_string();
            helpers.retain(|(t, set)| {
                let mine = *t == tool;
                if mine {
                    pids.extend(set);
                }
                !mine
            });
            let list: Vec<&Proc> = pids.iter().filter_map(|p| procs.get(p)).collect();
            // Linux adds the time of ended children to their parent, so the
            // sum over the tree misses nothing; elsewhere the living count.
            let total: f64 = list.iter().map(|p| p.total).sum();
            let spent = if cfg!(target_os = "linux") {
                // A process that joined (a resident helper) brings its past along: count only its last part.
                let joined: f64 = pids.difference(&l.pids).filter_map(|p| procs.get(p)).filter(|p| self.prev.contains_key(&(p.pid, p.start))).map(|p| p.total - used(p)).sum();
                match l.last {
                    Some((_, before)) => (total - joined - before).max(list.iter().map(|p| used(p)).sum::<f64>()),
                    None => list.iter().map(|p| used(p)).sum(),
                }
            } else {
                list.iter().map(|p| used(p)).sum()
            };
            let secs = l.last.map(|(t, _)| at.duration_since(t).as_secs_f64()).unwrap_or(gap);
            let t = &mut l.task;
            t.secs = now().saturating_sub(t.started);
            t.rss = list.iter().map(|p| p.rss).sum();
            t.rss_peak = t.rss_peak.max(t.rss);
            t.procs = list.len() as u32;
            if l.last.is_none() && l.own.is_none() {
                // Found while it runs: what its processes used before.
                t.cpu_secs = tree(l.root, false).iter().filter_map(|p| procs.get(p)).map(|p| p.total).sum();
            } else {
                t.cpu_secs += spent;
            }
            if secs > 0.2 {
                t.cpu = spent / secs * 100.0;
                t.cpu_peak = t.cpu_peak.max(t.cpu);
                t.cpu_history.push(t.cpu as f32);
                t.rss_history.push(t.rss);
                let cut = t.cpu_history.len().saturating_sub(SAMPLES);
                t.cpu_history.drain(..cut);
                let cut = t.rss_history.len().saturating_sub(SAMPLES);
                t.rss_history.drain(..cut);
            }
            let mut workers: Vec<Worker> = list.iter().map(|p| Worker { pid: p.pid, name: worker_name(p), cpu: if gap > 0.2 { used(p) / gap * 100.0 } else { 0.0 }, rss: p.rss }).collect();
            workers.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.rss.cmp(&a.rss)));
            workers.truncate(12);
            t.workers = workers;
            if let Some(o) = &l.own {
                t.last_line = last_line(&o.log);
            }
            l.last = Some((at, total));
            l.pids = pids;
        }
        self.prev = procs.values().map(|p| ((p.pid, p.start), p.own)).collect();
        self.scanned = Some(at);
        ended
    }

    fn list(&self) -> Vec<Task> {
        let mut out: Vec<Task> = self.live.iter().map(|l| l.task.clone()).collect();
        out.sort_by_key(|t| t.started);
        out.extend(self.ended.iter().map(|e| e.task.clone()));
        out
    }
}

/// `rustc serde_json`, `node next`: the program and what it works on.
fn worker_name(p: &Proc) -> String {
    let name = base(&p.argv[0]);
    let extra = match name {
        "rustc" | "clippy-driver" => p.argv.iter().position(|a| a == "--crate-name").and_then(|i| p.argv.get(i + 1)).cloned(),
        "sh" | "bash" => None,
        "node" | "python" | "python3" => p.argv.iter().skip(1).find(|a| !a.starts_with('-')).map(|a| base(a).to_string()),
        "java" => p.argv.iter().skip(1).rfind(|a| a.contains('.') && !a.starts_with('-') && !a.contains('/')).map(|a| a.rsplit('.').next().unwrap_or(a).to_string()),
        _ => p.argv.get(1).filter(|a| a.len() < 24 && a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).cloned(),
    };
    crate::util::clip(&extra.map(|e| format!("{name} {e}")).unwrap_or_else(|| name.to_string()), 48)
}

fn state_path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("devcmd").join("tasks.json")
}

/// Only the service calls [`watch`]: other processes must not write its file.
static SERVICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Keeps the ended tasks for the next start of the service.
fn save() {
    if !SERVICE.load(Ordering::SeqCst) {
        return;
    }
    let list: Vec<Task> = with(|t| t.ended.iter().map(|e| e.task.clone()).collect());
    let path = state_path();
    let tmp = path.with_extension("tmp");
    let Ok(data) = serde_json::to_vec(&list) else { return };
    let mut o = std::fs::OpenOptions::new();
    o.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    if o.open(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, &data)).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn scan_now() -> bool {
    let procs = snapshot();
    with(|t| t.scan(&procs, Instant::now()))
}

/// The service's thread: every 2 seconds while someone looks at the list or
/// devcmd runs a job, else every 10.
pub fn watch() {
    let old: Vec<Task> = std::fs::read(state_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    with(|t| t.ended.extend(old.into_iter().take(KEEP).map(|task| Ended { task, client: None, log: None })));
    SERVICE.store(true, Ordering::SeqCst);
    std::thread::spawn(|| {
        loop {
            if scan_now() {
                save();
            }
            for _ in 0..10 {
                std::thread::sleep(Duration::from_secs(1));
                let looked = now().saturating_sub(ASKED.load(Ordering::Relaxed)) < 15;
                if (looked || with(|t| t.live.iter().any(|l| l.own.is_some()))) && with(|t| t.scanned.is_none_or(|s| s.elapsed() >= Duration::from_millis(1900))) {
                    break;
                }
            }
        }
    });
}

fn report(tasks: Vec<Task>) -> Tasks {
    let st = crate::sysinfo::stats();
    Tasks { device: Config::load().map(|c| c.device_name()).unwrap_or_default(), cpus: st.cpus, mem_total: st.mem_total, cpu: st.cpu, tasks }
}

// ---------------------------------------------------------------- API

/// Paired devices see what runs; output and stopping only for their own jobs
/// or with shell access, which includes both anyway.
fn may_touch(cfg: &Config, requester: &str, owner: Option<&str>) -> bool {
    owner == Some(requester) || cfg.allows(ShareKind::Shell, requester)
}

/// `GET /api/tasks`, `GET /api/tasks/log?id=`, `POST /api/tasks/stop?id=`.
pub fn serve(req: Request, path: &str, query: &str, own_token: Option<&str>, password: Option<String>) -> Result<()> {
    let text = |req: Request, code: u16, t: String| -> Result<()> { req.respond(Response::from_string(t).with_status_code(code)).map_err(Into::into) };
    let Some(client) = crate::build::requester(own_token, password.as_deref()) else {
        return text(req, 403, "only for paired devices\n".into());
    };
    let id = query.split('&').find_map(|kv| kv.strip_prefix("id=")).unwrap_or_default().to_string();
    let cfg = Config::load().unwrap_or_default();
    match (req.method().clone(), path) {
        (Method::Get, "/api/tasks") => {
            ASKED.store(now(), Ordering::Relaxed);
            // The first look after a quiet time: do not show 10 seconds old numbers.
            if with(|t| t.scanned.is_none_or(|s| s.elapsed() > Duration::from_secs(3))) {
                scan_now();
            }
            let tasks = with(|t| t.list());
            text(req, 200, serde_json::to_string(&report(tasks))?)
        }
        (Method::Get, "/api/tasks/log") => {
            let found = with(|t| {
                let live = t.live.iter().filter(|l| l.task.id == id).map(|l| (l.own.as_ref().map(|o| o.client.clone()), l.own.as_ref().map(|o| o.log.clone())));
                let ended = t.ended.iter().filter(|e| e.task.id == id).map(|e| (e.client.clone(), e.log.clone()));
                live.chain(ended).next()
            });
            match found {
                None => text(req, 404, "no such task\n".into()),
                Some((owner, _)) if !may_touch(&cfg, &client, owner.as_deref()) => text(req, 403, format!("{} shows the output only to the device that started it (or with devcmd allow shell there)\n", cfg.device_name())),
                Some((_, None)) => text(req, 409, "no output: devcmd did not start this task, or its service was restarted since\n".into()),
                Some((_, Some(log))) => text(req, 200, tail(&log, 2000).join("\n")),
            }
        }
        (Method::Post, "/api/tasks/stop") => {
            let owner = with(|t| t.live.iter().find(|l| l.task.id == id).map(|l| (l.own.as_ref().map(|o| o.client.clone()), l.task.title.clone())));
            match owner {
                None => text(req, 404, "this task is not running any more\n".into()),
                Some((o, _)) if !may_touch(&cfg, &client, o.as_deref()) => text(req, 403, format!("{} lets only the device that started it stop a task (or with devcmd allow shell there)\n", cfg.device_name())),
                Some((_, title)) => {
                    crate::audit::record(&client, "tasks", &format!("stop {title}"));
                    match stop_here(&id) {
                        Ok(t) => text(req, 200, format!("{t}\n")),
                        Err(e) => text(req, 409, format!("{e:#}\n")),
                    }
                }
            }
        }
        _ => text(req, 404, "not found\n".into()),
    }
}

/// Ends a running task: SIGTERM, after 10 seconds SIGKILL.
fn stop_here(id: &str) -> Result<String> {
    let procs = snapshot();
    let (title, group, pids) = with(|t| {
        let l = t.live.iter_mut().find(|l| l.task.id == id).ok_or_else(|| anyhow!("this task is not running any more"))?;
        let alive = procs.get(&l.root).is_some_and(|p| l.own.is_some() || p.start == l.start && classify(&p.argv).is_some());
        if !alive && l.own.is_none() {
            bail!("this task is not running any more");
        }
        if let Some(how) = &l.kept {
            bail!("{how}");
        }
        l.stopping = true;
        Ok((l.task.title.clone(), l.own.as_ref().map(|o| o.pid), l.root))
    })?;
    if let Some(g) = group {
        std::thread::spawn(move || crate::procguard::kill_group(g, Duration::from_secs(10)));
        return Ok(format!("stopping {title}"));
    }
    // Someone else's: only its own tree – its process group may be the
    // script or agent that called it. Helpers (Gradle daemon) stay.
    let mut list: Vec<(u32, u64)> = Vec::new();
    let mut todo = vec![pids];
    while let Some(pid) = todo.pop() {
        if let Some(p) = procs.get(&pid)
            && !list.iter().any(|(q, _)| *q == pid)
        {
            list.push((pid, p.start));
            todo.extend(procs.values().filter(|c| c.ppid == pid).map(|c| c.pid));
        }
    }
    #[cfg(unix)]
    {
        let send = |pid: u32, sig| unsafe {
            // SAFETY: plain kill(2) on a single process of the task's tree.
            libc::kill(pid as i32, sig)
        };
        if send(pids, libc::SIGTERM) != 0 {
            let e = std::io::Error::last_os_error();
            with(|t| t.live.iter_mut().filter(|l| l.task.id == id).for_each(|l| l.stopping = false));
            return Err(e).with_context(|| format!("cannot stop {title}"));
        }
        for (pid, _) in list.iter().skip(1) {
            send(*pid, libc::SIGTERM);
        }
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let now = snapshot();
                let left: Vec<u32> = list.iter().filter(|(p, s)| now.get(p).is_some_and(|q| q.start == *s && (*s > 0 || q.argv == procs[p].argv))).map(|(p, _)| *p).collect();
                if left.is_empty() {
                    return;
                }
                if Instant::now() > until {
                    left.iter().for_each(|p| {
                        send(*p, libc::SIGKILL);
                    });
                    return;
                }
            }
        });
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &list[0].0.to_string()]).output();
    Ok(format!("stopping {title}"))
}

// ---------------------------------------------------------------- client

/// A device and its tasks, or why it could not be asked.
pub struct Device {
    pub name: String,
    /// None: this device.
    pub slug: Option<String>,
    pub tasks: Result<Tasks, String>,
}

fn request(cfg: &Config, slug: Option<&str>, method: &str, path: &str) -> Result<String> {
    let peer = match slug {
        Some(s) => Some(cfg.peer(s).cloned().ok_or_else(|| anyhow!("'{s}' is not paired – see `devcmd devices`"))?),
        None => None,
    };
    let (status, body) = crate::server::http(method, &peers::endpoint(cfg, peer.as_ref()), path, None, Duration::from_secs(6))?;
    match status {
        200 => Ok(body),
        404 if body.trim() == "not found" || body.trim().is_empty() || path == "/api/tasks" => bail!("runs an older devcmd without tasks – devcmd update --all"),
        _ => bail!("{}", body.trim()),
    }
}

/// The tasks of this device: from its service, else one look at the process
/// table (load over half a second, nothing that ended).
fn local(cfg: &Config) -> Tasks {
    if let Some(t) = request(cfg, None, "GET", "/api/tasks").ok().and_then(|b| serde_json::from_str::<Tasks>(&b).ok()) {
        return t;
    }
    if with(|t| t.scanned.is_none()) {
        scan_now();
        std::thread::sleep(Duration::from_millis(500));
    }
    scan_now();
    let mut r = report(with(|t| t.list()));
    if r.device.is_empty() {
        r.device = cfg.device_name();
    }
    r
}

/// This device and every paired one (`on`: only that one), asked in parallel.
pub fn collect(on: Option<&str>) -> Result<Vec<Device>> {
    let mut cfg = Config::load().unwrap_or_default();
    let here = on.is_none_or(|o| is_here(&cfg, o));
    let mut list = match on {
        None => cfg.peers.clone(),
        Some(_) if here => Vec::new(),
        Some(o) => vec![cfg.peer(o).cloned().ok_or_else(|| anyhow!("'{o}' is not paired – see `devcmd devices`"))?],
    };
    if list.iter().any(|p| p.addr.is_empty()) {
        peers::refresh(&mut cfg);
        list = list.iter().map(|p| cfg.peer(&p.id).cloned().unwrap_or_else(|| p.clone())).collect();
    }
    let cfg = &cfg;
    Ok(std::thread::scope(|s| {
        let mine = here.then(|| s.spawn(move || Device { name: cfg.device_name(), slug: None, tasks: Ok(local(cfg)) }));
        let hs: Vec<_> = list
            .into_iter()
            .map(|p| {
                s.spawn(move || {
                    let tasks = if p.addr.is_empty() { Err("offline".to_string()) } else { request(cfg, Some(&p.slug), "GET", "/api/tasks").and_then(|b| Ok(serde_json::from_str::<Tasks>(&b)?)).map_err(|e| offline_text(&format!("{e:#}"))) };
                    Device { name: p.name.clone(), slug: Some(p.slug.clone()), tasks }
                })
            })
            .collect();
        mine.into_iter().chain(hs).filter_map(|h| h.join().ok()).collect()
    }))
}

fn offline_text(e: &str) -> String {
    let low = e.to_lowercase();
    if ["timed out", "refused", "unreachable", "no route", "connect"].iter().any(|w| low.contains(w)) { "offline".into() } else { e.to_string() }
}

fn is_here(cfg: &Config, on: &str) -> bool {
    on.eq_ignore_ascii_case("local") || on.eq_ignore_ascii_case(&cfg.device_name()) || on == crate::util::slug(&cfg.device_name())
}

/// Ends task `id` on a device (None: here).
pub fn stop(slug: Option<&str>, id: &str) -> Result<String> {
    valid_id(id)?;
    let cfg = Config::load().unwrap_or_default();
    match request(&cfg, slug, "POST", &format!("/api/tasks/stop?id={id}")) {
        Ok(t) => Ok(t.trim().to_string()),
        // No service here: this process found the task itself.
        Err(_) if slug.is_none() && with(|t| t.live.iter().any(|l| l.task.id == id)) => stop_here(id),
        Err(e) => Err(e),
    }
}

/// The output of a devcmd job.
pub fn log(slug: Option<&str>, id: &str) -> Result<String> {
    valid_id(id)?;
    request(&Config::load().unwrap_or_default(), slug, "GET", &format!("/api/tasks/log?id={id}"))
}

fn valid_id(id: &str) -> Result<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit() || c == '-') {
        bail!("'{id}' is not a task id – see `devcmd tasks`");
    }
    Ok(())
}

// ---------------------------------------------------------------- CLI

/// 65 → `1m05s`.
pub fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        3600..=86399 => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d{:02}h", secs / 86400, secs % 86400 / 3600),
    }
}

pub fn list(on: Option<String>, all: bool, watch: bool, json: bool) -> Result<()> {
    loop {
        let devices = collect(on.as_deref())?;
        if json {
            let v: Vec<_> = devices.iter().map(|d| match &d.tasks { Ok(t) => serde_json::json!({ "device": d.name, "cpus": t.cpus, "tasks": t.tasks }), Err(e) => serde_json::json!({ "device": d.name, "error": e }) }).collect();
            println!("{}", serde_json::to_string_pretty(&v)?);
            return Ok(());
        }
        if watch {
            print!("\x1b[2J\x1b[H");
        }
        print!("{}", render(&devices, if all { KEEP } else { 5 }));
        if !watch {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn render(devices: &[Device], recent: usize) -> String {
    let mut o = String::new();
    for d in devices {
        let t = match &d.tasks {
            Err(e) => {
                o.push_str(&format!("\x1b[1m{}\x1b[0m  \x1b[2m{e}\x1b[0m\n\n", d.name));
                continue;
            }
            Ok(t) => t,
        };
        let running = t.tasks.iter().filter(|t| t.running()).count();
        o.push_str(&format!("\x1b[1m{}\x1b[0m  {running} running  ·  CPU {:.0} % of {} cores\n", d.name, t.cpu.unwrap_or(0.0) * 100.0, t.cpus));
        if t.tasks.is_empty() {
            o.push_str("  \x1b[2mno builds, tests or dev servers\x1b[0m\n\n");
            continue;
        }
        o.push_str(&format!("  \x1b[2m{:<14} {:<8} {:<26} {:<20} {:>6} {:>9} {:>8}  STARTED BY\x1b[0m\n", "ID", "STATUS", "TASK", "PROJECT", "CPU", "MEMORY", "TIME"));
        for x in t.tasks.iter().filter(|x| x.running()).chain(t.tasks.iter().filter(|x| !x.running()).take(recent)) {
            let color = match x.status { Status::Running => "33", Status::Ok => "32", Status::Failed => "31", _ => "2" };
            let (cpu, mem) = if x.running() { (format!("{:.0} %", x.share(t.cpus) * 100.0), human_bytes(x.rss)) } else { (String::new(), format!("≤ {}", human_bytes(x.rss_peak))) };
            let status = match x.code { Some(c) if x.status == Status::Failed => format!("exit {c}"), _ => x.status.name().to_string() };
            o.push_str(&format!("  {:<14} \x1b[{color}m{:<8}\x1b[0m {:<26} {:<20} {:>6} {:>9} {:>8}  \x1b[2m{}\x1b[0m\n", x.id, status, crate::util::clip(&x.title, 26), crate::util::clip(&x.project, 20), cpu, mem, duration(x.secs), x.from));
        }
        o.push('\n');
    }
    o.push_str("\x1b[2mCPU: share of the whole device · devcmd tasks stop <id> · devcmd tasks log <id> · -w refreshes · --all: everything that ended\x1b[0m\n");
    o
}

/// The device of `--on` for stop and log.
fn slug_of(on: Option<&str>) -> Result<Option<String>> {
    let cfg = Config::load().unwrap_or_default();
    match on {
        None => Ok(None),
        Some(o) if is_here(&cfg, o) => Ok(None),
        Some(o) => cfg.peer(o).map(|p| Some(p.slug.clone())).ok_or_else(|| anyhow!("'{o}' is not paired – see `devcmd devices`")),
    }
}

pub fn run_stop(on: Option<String>, id: &str) -> Result<()> {
    let slug = slug_of(on.as_deref())?;
    if slug.is_none() {
        // Without a service this process has to find the task first.
        local(&Config::load().unwrap_or_default());
    }
    println!("{}", stop(slug.as_deref(), id)?);
    Ok(())
}

pub fn run_log(on: Option<String>, id: &str) -> Result<()> {
    println!("{}", log(slug_of(on.as_deref())?.as_deref(), id)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn recognises_tools() {
        let c = |s: &str| classify(&argv(s)).map(|(k, t)| (k.name(), t));
        let is = |s: &str, k: &str, t: &str| assert_eq!(c(s), Some((Kind::name(serde_json::from_str(&format!("\"{k}\"")).unwrap()), t.to_string())), "{s}");
        is("/home/a/.cargo/bin/cargo build --release", "build", "cargo build");
        is("cargo +nightly test foo", "test", "cargo test");
        is("cargo clippy --all-targets", "check", "cargo clippy");
        is("go test ./...", "test", "go test");
        is("go test -bench=. ./x", "bench", "go test -bench");
        is("node /p/node_modules/.bin/next dev --turbo", "run", "next dev");
        is("node /usr/lib/node_modules/npm/bin/npm-cli.js run build", "build", "npm run build");
        is("npm run test:unit", "test", "npm run test:unit");
        is("node --max-old-space-size=4096 /p/node_modules/vitest/vitest.mjs run", "test", "vitest");
        is("python3 -m pytest -q", "test", "pytest");
        is("python3 /home/a/venv/bin/pytest tests", "test", "pytest");
        is("java -Xmx64m -cp gradle-wrapper.jar org.gradle.wrapper.GradleWrapperMain test", "test", "gradle test");
        is("xcodebuild -scheme App test", "test", "xcodebuild test");
        is("make -j8", "build", "make");
        is("make lint", "check", "make lint");
        is("turbo run build --filter web", "build", "turbo build");
        is("docker buildx build .", "build", "docker buildx build");
        for no in ["zsh", "node server.js", "node /x/mcp/index.js --stdio", "npm exec some-mcp", "python3 app.py", "code --type=renderer", "rust-analyzer", "docker compose up", "eslint --stdio", "node /x/typescript/lib/tsserver.js --stdio", "devcmd build", "esbuild --service=0.2 --ping"] {
            assert_eq!(c(no), None, "{no}");
        }
        assert_eq!(classify(&split_title(vec!["npm run build".into()])).unwrap().1, "npm run build");
    }

    #[test]
    fn scripts() {
        let d = |s: &str| describe(s);
        assert_eq!(d("npm ci --no-audit && npm run build"), Some((Kind::Build, "npm run build".into())));
        assert_eq!(d("cd web && CI=1 exec go test ./..."), Some((Kind::Test, "go test".into())));
        assert_eq!(d("sh ./gradlew --console=plain build -x test").map(|x| x.1), Some("gradlew build".into()));
        assert_eq!(d("echo hi"), None);
    }

    #[test]
    fn masks_secrets() {
        assert_eq!(shown_command(&argv("cargo publish --token abc")), "cargo publish --token ***");
        assert_eq!(shown_command(&argv("make API_KEY=abc all")), "make API_KEY=*** all");
        assert_eq!(shown_command(&argv("pip install git+https://u:p@host/x")), "pip install git+https://***@host/x");
    }

    #[test]
    fn parses_ps() {
        assert_eq!(clock("01:02"), Some(62.0));
        assert_eq!(clock("1-02:00:01"), Some(93601.0));
        assert_eq!(clock("0:01.50"), Some(1.5));
        let m = parse_ps("  10     1    10  2048   0:01.50       02:00 cargo build\nbad\n", 1000);
        assert_eq!((m[&10].rss, m[&10].began, m[&10].argv.len()), (2048 * 1024, 880, 2));
    }

    fn p(pid: u32, ppid: u32, own: f64, total: f64, cmd: &str) -> (u32, Proc) {
        (pid, Proc { pid, ppid, pgid: pid, rss: 100, own, total, start: 5, began: now() - 60, argv: argv(cmd) })
    }

    #[test]
    fn follows_a_tree() {
        let mut t = Tracker::default();
        let at = Instant::now();
        let table = |own: f64, rustc: bool, gone: bool| {
            let mut m = HashMap::from([p(1, 0, 0.0, 0.0, "init"), p(900_001, 1, 0.0, 0.0, "zsh")]);
            if !gone {
                m.extend([p(900_002, 900_001, own, own + if rustc { 0.0 } else { 8.0 }, "cargo build")]);
            }
            if rustc {
                m.extend([p(900_003, 900_002, 4.0, 4.0, "rustc --crate-name serde"), p(900_004, 900_003, 0.0, 0.0, "make -j2")]);
            }
            m
        };
        t.scan(&table(1.0, true, false), at);
        assert_eq!(t.live.len(), 1, "make below cargo is part of it");
        let x = &t.live[0].task;
        assert_eq!((x.title.as_str(), x.procs, x.from.as_str(), x.rss), ("cargo build", 3, "zsh", 300));
        assert!(x.workers.iter().any(|w| w.name == "rustc serde"));
        // The compiler ended after 8 s of CPU (4 of them new): its time is not lost.
        t.scan(&table(2.0, false, false), at + Duration::from_secs(5));
        let x = &t.live[0].task;
        if cfg!(target_os = "linux") {
            assert!((x.cpu - 100.0).abs() < 1.0, "5 s of CPU in 5 s: {}", x.cpu);
        }
        assert_eq!(x.cpu_history.len(), 1);
        assert!(t.scan(&table(0.0, false, true), at + Duration::from_secs(10)));
        assert!(t.live.is_empty());
        assert_eq!((t.ended[0].task.status, t.ended[0].task.code), (Status::Ended, None));
    }

    #[cfg(unix)]
    #[test]
    fn own_jobs() {
        use std::os::unix::process::CommandExt;
        let run = |script: &str| std::process::Command::new("sh").args(["-c", script]).process_group(0).spawn().unwrap();
        let begin = |pid: u32, title: &str| start(Start { pid, kind: Kind::Test, title: title.into(), command: "x".into(), project: "p".into(), dir: Path::new("/"), client: "peer", from: "devcmd".into(), kept: None });
        let ended = |title: &str| with(|t| t.ended.iter().find(|e| e.task.title == title).map(|e| (e.task.status, e.task.code, e.task.last_line.clone(), e.client.clone())));
        let mut c = run("exit 3");
        let h = begin(c.id(), "own-fail");
        h.output(b"\x1b[31mfirst\x1b[0m\n10%\r100% done\n");
        h.finish(c.wait().unwrap().code());
        assert_eq!(ended("own-fail"), Some((Status::Failed, Some(3), "100% done".into(), Some("peer".into()))));
        // Stopping ends the group and is not a failure.
        let mut c = run("sleep 30 & wait");
        let h = begin(c.id(), "own-stop");
        std::thread::sleep(Duration::from_millis(300));
        scan_now();
        assert!(with(|t| t.live.iter().any(|l| l.task.title == "own-stop" && l.task.procs == 2)));
        stop_here(&c.id().to_string()).unwrap();
        h.finish(c.wait().unwrap().code());
        assert_eq!(ended("own-stop").map(|e| e.0), Some(Status::Stopped));
        assert!(stop_here("1").is_err(), "not a task");
    }

    #[test]
    fn who_may_stop() {
        let cfg = Config::default();
        assert!(may_touch(&cfg, "local", None));
        assert!(may_touch(&cfg, "a", Some("a")));
        assert!(!may_touch(&cfg, "a", Some("b")) && !may_touch(&cfg, "a", None));
        assert_eq!((duration(5), duration(65), duration(3700)), ("5s".into(), "1m05s".into(), "1h01m".into()));
    }
}
