//! `devcmd clean`: frees disk space taken by development builds – build output
//! and dependency folders in projects, the build workspaces this device left
//! on other devices, and large tool caches.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Result, bail};

use crate::build::dir_size;
use crate::config::Config;
use crate::sysinfo::human_bytes;
use crate::{peers, server};

pub struct Opts {
    pub path: Option<PathBuf>,
    /// Only projects untouched for this long.
    pub older_than: Option<Duration>,
    pub yes: bool,
    pub dry_run: bool,
    /// Also this device's build workspaces on paired devices.
    pub remote: bool,
    /// Also tool caches (Go, Xcode, simulators, npm/yarn/pnpm, pip/uv, Gradle/Maven, Cargo, Homebrew, Docker …).
    pub caches: bool,
}

/// Something that can be deleted.
struct Item {
    path: PathBuf,
    kind: &'static str,
    size: u64,
    /// Days since the project was last touched.
    age: u64,
}

/// What a folder is, given its name and its parent (the project).
fn classify(name: &str, dir: &Path, parent: &Path) -> Option<&'static str> {
    let has = |f: &str| parent.join(f).exists();
    let has_ext = |exts: &[&str]| {
        fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.path()
                    .extension()
                    .is_some_and(|x| exts.iter().any(|ext| x == *ext))
            })
    };
    let gradle = || {
        has("build.gradle")
            || has("build.gradle.kts")
            || has("settings.gradle")
            || has("settings.gradle.kts")
    };
    match name {
        "target" if has("Cargo.toml") => Some("Rust"),
        "target" if has("pom.xml") => Some("Maven"),
        "node_modules" if has("package.json") => Some("Node.js"),
        ".next" | ".nuxt" | ".turbo" | ".parcel-cache" | ".svelte-kit" | ".angular"
            if has("package.json") =>
        {
            Some("Node.js")
        }
        ".build" if has("Package.swift") => Some("Swift"),
        "bin" | "obj" if has_ext(&["csproj", "fsproj", "vbproj"]) => Some(".NET"),
        "build" | ".gradle" if gradle() => Some("Gradle"),
        ".venv" | "venv" | "env" if dir.join("pyvenv.cfg").exists() => Some("Python venv"),
        "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | ".tox" => Some("Python"),
        "zig-cache" | ".zig-cache" | "zig-out" if has("build.zig") => Some("Zig"),
        "_build" if has("mix.exs") => Some("Elixir"),
        "dist-newstyle" if has_ext(&["cabal"]) => Some("Haskell"),
        "out" if parent.file_name().is_some_and(|n| n == ".devcmd") => Some("devcmd"),
        ".devcmd-xcode" => Some("Xcode"),
        _ => None,
    }
}

/// Folders never to descend into while looking for projects.
fn skip_walk(name: &str, dir: &Path, home: Option<&Path>) -> bool {
    if name == ".git" || name == ".hg" || name == ".svn" {
        return true;
    }
    let parent = dir.parent();
    // Large system folders below the home directory.
    if parent.is_some_and(|p| Some(p) == home)
        && matches!(
            name,
            "Library"
                | "Applications"
                | ".cache"
                | ".local"
                | ".rustup"
                | ".cargo"
                | ".npm"
                | ".gradle"
                | ".m2"
                | "go"
                | ".Trash"
                | "snap"
        )
    {
        return true;
    }
    // Hidden folders hold tools and caches, rarely projects (.devcmd holds build output).
    name.starts_with('.') && name != ".devcmd"
}

fn scan(root: &Path, out: &mut Vec<Item>, depth: usize, home: Option<&Path>) {
    if depth > 12 {
        return;
    }
    let Ok(rd) = fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        // Never follow symlinks.
        if !ft.is_dir() {
            continue;
        }
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(kind) = classify(&name, &path, root) {
            out.push(Item {
                path,
                kind,
                size: 0,
                age: 0,
            });
            continue;
        }
        if !skip_walk(&name, &path, home) {
            scan(&path, out, depth + 1, home);
        }
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(p).and_then(|m| m.modified()).ok()
}

/// Days since the project was touched: the newest of the folder itself and the
/// files next to it (sources, manifests).
fn age_days(item: &Path) -> u64 {
    let mut newest = mtime(item);
    if let Some(parent) = item.parent() {
        for e in fs::read_dir(parent).into_iter().flatten().flatten() {
            if e.path() == item {
                continue;
            }
            if let Some(t) = mtime(&e.path())
                && newest.is_none_or(|n| t > n)
            {
                newest = Some(t);
            }
        }
    }
    newest
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs() / 86400)
        .unwrap_or(0)
}

/// Sizes in parallel – dependency folders have many small files.
fn measure(items: &mut [Item]) {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8);
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for part in items.chunks_mut(chunk) {
            s.spawn(move || {
                for it in part {
                    it.size = dir_size(&it.path);
                    it.age = age_days(&it.path);
                }
            });
        }
    });
}

/// Tool caches: (description, path or None, size, how to clear).
struct Cache {
    name: String,
    size: u64,
    clear: Clear,
}

#[derive(Debug, Clone)]
pub enum Clear {
    Dir(PathBuf),
    Cmd(Vec<String>),
}

fn command_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Where dependencies and build caches of development tools live outside the
/// projects – everything here is downloaded or rebuilt again when needed.
fn cache_dirs() -> Vec<(String, PathBuf)> {
    let home = dirs::home_dir().unwrap_or_default();
    let cache_home = dirs::cache_dir().unwrap_or_else(|| home.join(".cache"));
    let data_home = dirs::data_dir().unwrap_or_else(|| home.join(".local/share"));
    let mut v: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |name: &str, p: PathBuf| v.push((name.to_string(), p));
    // Go
    if let Some(go) =
        command_output("go", &["env", "GOCACHE"]).filter(|p| !p.is_empty() && p != "off")
    {
        add("Go build cache", PathBuf::from(go));
    }
    // Apple platforms
    let dev = home.join("Library/Developer");
    add("Xcode DerivedData", dev.join("Xcode/DerivedData"));
    for os in ["iOS", "watchOS", "tvOS", "visionOS", "macOS"] {
        add(
            &format!("Xcode {os} DeviceSupport (symbols of connected devices)"),
            dev.join(format!("Xcode/{os} DeviceSupport")),
        );
    }
    add("Xcode Previews", dev.join("Xcode/UserData/Previews"));
    add("Simulator caches", dev.join("CoreSimulator/Caches"));
    add("Xcode cache", cache_home.join("com.apple.dt.Xcode"));
    add(
        "Swift Package Manager cache",
        cache_home.join("org.swift.swiftpm"),
    );
    add("CocoaPods cache", cache_home.join("CocoaPods"));
    add(
        "Carthage cache",
        cache_home.join("org.carthage.CarthageKit"),
    );
    // JavaScript
    add("npm cache", home.join(".npm/_cacache"));
    add(
        "Yarn cache",
        cache_home.join(if cfg!(target_os = "macos") {
            "Yarn"
        } else {
            "yarn"
        }),
    );
    add("Yarn Berry cache", home.join(".yarn/berry/cache"));
    add(
        "pnpm store",
        if cfg!(target_os = "macos") {
            home.join("Library/pnpm/store")
        } else {
            data_home.join("pnpm/store")
        },
    );
    add("Bun cache", home.join(".bun/install/cache"));
    add("Deno cache", cache_home.join("deno"));
    add("node-gyp headers", cache_home.join("node-gyp"));
    add("Playwright browsers", cache_home.join("ms-playwright"));
    add("Puppeteer browsers", home.join(".cache/puppeteer"));
    add("Electron downloads", cache_home.join("electron"));
    // Python
    add("pip cache", cache_home.join("pip"));
    add("uv cache", cache_home.join("uv"));
    add("Poetry cache", cache_home.join("pypoetry"));
    // JVM, .NET
    add("Gradle caches", home.join(".gradle/caches"));
    add("Gradle distributions", home.join(".gradle/wrapper/dists"));
    add("Maven repository", home.join(".m2/repository"));
    add("NuGet packages", home.join(".nuget/packages"));
    add("Android SDK cache", home.join(".android/cache"));
    // Rust, C/C++
    add("Cargo downloads", home.join(".cargo/registry/cache"));
    add("Cargo sources", home.join(".cargo/registry/src"));
    add("Cargo git checkouts", home.join(".cargo/git/checkouts"));
    add(
        "sccache",
        cache_home.join(if cfg!(target_os = "macos") {
            "Mozilla.sccache"
        } else {
            "sccache"
        }),
    );
    add("ccache", cache_home.join("ccache"));
    add("Bazel cache", cache_home.join("bazel"));
    // Others
    add("Composer cache", cache_home.join("composer"));
    add("JetBrains IDE caches", cache_home.join("JetBrains"));
    v.sort_by(|a, b| a.1.cmp(&b.1));
    v.dedup_by(|a, b| a.1 == b.1);
    v
}

fn caches() -> Vec<Cache> {
    let dirs = cache_dirs();
    let mut out: Vec<Cache> = std::thread::scope(|s| {
        let mut hs: Vec<_> = dirs
            .into_iter()
            .filter(|(_, p)| p.is_dir())
            .map(|(n, p)| {
                s.spawn(move || {
                    Some(Cache {
                        name: n,
                        size: dir_size(&p),
                        clear: Clear::Dir(p),
                    })
                })
            })
            .collect();
        // Caches a tool has to clear itself (read-only files, its own bookkeeping).
        hs.push(s.spawn(|| {
            let p = command_output("go", &["env", "GOMODCACHE"]).filter(|p| !p.is_empty())?;
            let size = dir_size(Path::new(&p));
            Some(Cache {
                name: "Go module cache".into(),
                size,
                clear: Clear::Cmd(vec!["go".into(), "clean".into(), "-modcache".into()]),
            })
        }));
        hs.push(s.spawn(|| {
            let p = command_output("brew", &["--cache"]).filter(|p| !p.is_empty())?;
            let size = dir_size(Path::new(&p));
            Some(Cache {
                name: "Homebrew downloads and old versions".into(),
                size,
                clear: Clear::Cmd(vec![
                    "brew".into(),
                    "cleanup".into(),
                    "--prune=all".into(),
                    "-s".into(),
                ]),
            })
        }));
        hs.push(s.spawn(unavailable_simulators));
        hs.push(s.spawn(|| {
            // Docker's build cache (BuildKit): only through docker itself.
            let df = command_output(
                "docker",
                &["system", "df", "--format", "{{.Type}}\t{{.Reclaimable}}"],
            )?;
            let line = df.lines().find(|l| l.starts_with("Build Cache"))?;
            let size = line
                .split('\t')
                .nth(1)
                .and_then(|r| parse_docker_size(r.split_whitespace().next()?))
                .unwrap_or(0);
            Some(Cache {
                name: "Docker build cache".into(),
                size,
                clear: Clear::Cmd(vec![
                    "docker".into(),
                    "builder".into(),
                    "prune".into(),
                    "--force".into(),
                ]),
            })
        }));
        hs.push(s.spawn(|| {
            // Untagged leftovers of rebuilt images; images in use are never touched.
            let list = command_output(
                "docker",
                &[
                    "images",
                    "--filter",
                    "dangling=true",
                    "--format",
                    "{{.Size}}",
                ],
            )?;
            let size = list
                .lines()
                .filter_map(|l| parse_docker_size(l.trim()))
                .sum();
            Some(Cache {
                name: "Docker dangling images".into(),
                size,
                clear: Clear::Cmd(vec![
                    "docker".into(),
                    "image".into(),
                    "prune".into(),
                    "--force".into(),
                ]),
            })
        }));
        hs.into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    });
    out.retain(|c| c.size > 0);
    out.sort_by_key(|c| std::cmp::Reverse(c.size));
    out
}

/// Simulators whose runtime is no longer installed (macOS).
fn unavailable_simulators() -> Option<Cache> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let json = command_output(
        "xcrun",
        &["simctl", "list", "devices", "unavailable", "--json"],
    )?;
    let v: serde_json::Value = serde_json::from_str(&json).ok()?;
    let root = dirs::home_dir()?.join("Library/Developer/CoreSimulator/Devices");
    let size = v["devices"]
        .as_object()?
        .values()
        .flat_map(|l| l.as_array().cloned().unwrap_or_default())
        .filter_map(|d| d["udid"].as_str().map(|u| dir_size(&root.join(u))))
        .sum();
    Some(Cache {
        name: "Unavailable simulators".into(),
        size,
        clear: Clear::Cmd(vec![
            "xcrun".into(),
            "simctl".into(),
            "delete".into(),
            "unavailable".into(),
        ]),
    })
}

/// Clears all tool caches; the bytes freed.
pub fn clear_caches() -> (usize, u64) {
    let mut n = 0;
    let mut freed = 0;
    for c in caches() {
        let e = Entry {
            label: c.name,
            kind: "cache".into(),
            size: c.size,
            age: None,
            clear: c.clear,
        };
        if let Ok(b) = delete(&e) {
            n += 1;
            freed += b;
        }
    }
    (n, freed)
}

/// "1.234GB", "512MB", "0B" → bytes.
fn parse_docker_size(s: &str) -> Option<u64> {
    let i = s.find(|c: char| c.is_ascii_alphabetic())?;
    let (num, unit) = s.split_at(i);
    let n: f64 = num.parse().ok()?;
    let mult = match unit.to_ascii_uppercase().as_str() {
        "B" => 1.0,
        "KB" | "KIB" => 1e3,
        "MB" | "MIB" => 1e6,
        "GB" | "GIB" => 1e9,
        "TB" | "TIB" => 1e12,
        _ => return None,
    };
    Some((n * mult) as u64)
}

/// Build output below `root` of projects untouched for `min_days`, largest first.
fn find(root: &Path, min_days: u64) -> Vec<Item> {
    let home = dirs::home_dir();
    let mut items = Vec::new();
    scan(root, &mut items, 0, home.as_deref());
    measure(&mut items);
    items.retain(|i| i.size > 0 && i.age >= min_days);
    items.sort_by_key(|i| std::cmp::Reverse(i.size));
    items
}

/// Something the TUI can delete: build output of a project or a tool cache.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Folder relative to its root, or the cache name.
    pub label: String,
    pub kind: String,
    pub size: u64,
    /// Days since the project was touched; None for caches.
    pub age: Option<u64>,
    pub clear: Clear,
}

/// Build output below `roots` (and tool caches), largest first.
pub fn entries(roots: &[PathBuf], with_caches: bool) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for root in roots {
        for it in find(root, 0) {
            let rel = it
                .path
                .strip_prefix(root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| it.path.display().to_string());
            let base = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let label = if roots.len() > 1 {
                format!("{base}/{rel}")
            } else {
                rel
            };
            out.push(Entry {
                label,
                kind: it.kind.to_string(),
                size: it.size,
                age: Some(it.age),
                clear: Clear::Dir(it.path),
            });
        }
    }
    if with_caches {
        out.extend(caches().into_iter().map(|c| Entry {
            label: c.name,
            kind: "cache".into(),
            size: c.size,
            age: None,
            clear: c.clear,
        }));
    }
    out.sort_by_key(|e| std::cmp::Reverse(e.size));
    out
}

/// Deletes `e`; the bytes freed.
pub fn delete(e: &Entry) -> Result<u64> {
    match &e.clear {
        Clear::Dir(p) => {
            fs::remove_dir_all(p).map_err(|err| anyhow::anyhow!("{}: {err}", p.display()))?
        }
        Clear::Cmd(args) => {
            let ok = Command::new(&args[0])
                .args(&args[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                bail!("{} failed", args.join(" "));
            }
        }
    }
    Ok(e.size)
}

/// `devcmd clean --auto on|off [path]`
pub fn set_auto(
    on: bool,
    path: Option<PathBuf>,
    older_than: Option<Duration>,
    caches: bool,
) -> Result<()> {
    let mut cfg = Config::load()?;
    cfg.clean.auto = on;
    cfg.clean.caches = on && caches;
    if let Some(p) = path {
        let p = p
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        if p == Path::new("/") {
            bail!("refusing / – pass a folder with projects");
        }
        if !cfg.clean.paths.contains(&p) {
            cfg.clean.paths.push(p);
        }
    }
    if let Some(d) = older_than {
        cfg.clean.older_than_days = Some((d.as_secs() / 86400).max(1) as u32);
    }
    if on && cfg.clean.paths.is_empty() && !caches {
        bail!(
            "which folder? devcmd clean --auto on ~/code (or only caches: devcmd clean --auto on --caches)"
        );
    }
    cfg.save()?;
    let days = cfg.clean.older_than_days.unwrap_or(30);
    if on {
        println!(
            "\x1b[32m✓\x1b[0m Automatic cleanup on: every 6 hours, build output of projects untouched for {days} days is deleted in"
        );
        for p in &cfg.clean.paths {
            println!("  {}", p.display());
        }
        if cfg.clean.caches {
            println!(
                "  and tool caches (Xcode, simulators, npm, Gradle, Cargo, Homebrew, Docker …) are cleared whenever less than {} GB are free",
                cfg.clean.warn_free_gb.unwrap_or(10)
            );
        } else {
            println!(
                "  \x1b[2mTool caches are only cleared automatically with --caches. Off: devcmd clean --auto off\x1b[0m"
            );
        }
        if !crate::sync::service::installed() {
            println!(
                "  \x1b[33m!\x1b[0m It runs in the background service: devcmd service install"
            );
        }
    } else {
        println!("Automatic cleanup off.");
    }
    Ok(())
}

/// The service, every 6 hours: warn when the disk runs full and – if turned on –
/// delete build output of untouched projects.
pub fn auto_loop(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(300));
        let mut warned_at: Option<std::time::Instant> = None;
        loop {
            let cfg = Config::load().unwrap_or_default();
            let c = &cfg.clean;
            let days = c.older_than_days.unwrap_or(30) as u64;
            let mut freed = 0u64;
            if c.auto {
                for root in &c.paths {
                    for it in find(root, days.max(1)) {
                        if fs::remove_dir_all(&it.path).is_ok() {
                            freed += it.size;
                        }
                    }
                }
                if freed > 0 {
                    log(format!(
                        "cleanup: {} of build output in projects untouched for {days} days deleted",
                        human_bytes(freed)
                    ));
                    crate::notify::send(
                        "devcmd cleaned up",
                        &format!("{} of old build output deleted", human_bytes(freed)),
                    );
                }
            }
            // Low disk space: tell the user, at most once a day.
            let warn_gb = c.warn_free_gb.unwrap_or(10) as u64;
            let free = crate::sysinfo::stats().disk_free;
            if warn_gb > 0
                && free > 0
                && free < warn_gb * 1_000_000_000
                && warned_at.is_none_or(|t| t.elapsed() > Duration::from_secs(86400))
            {
                warned_at = Some(std::time::Instant::now());
                let hint = match c.paths.first() {
                    Some(p) => {
                        let possible: u64 = find(p, 0).iter().map(|i| i.size).sum();
                        format!(
                            "devcmd clean {} could free {}",
                            p.display(),
                            human_bytes(possible)
                        )
                    }
                    None => "devcmd clean ~/code --caches shows what can go".into(),
                };
                let hint = if c.caches {
                    hint
                } else {
                    format!("{hint}; tool caches: devcmd clean --caches")
                };
                log(format!(
                    "only {} disk space left – {hint}",
                    human_bytes(free)
                ));
                crate::notify::send(
                    &format!("Only {} disk space left", human_bytes(free)),
                    &hint,
                );
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

pub fn parse_age(s: &str) -> Result<Duration> {
    let s = s.trim();
    let (num, unit) = match s.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => s.split_at(i),
        None => (s, "d"),
    };
    let n: u64 = num
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid age {s:?} – e.g. 30 or 30d, 4w, 6m"))?;
    let days = match unit {
        "d" => n,
        "w" => n * 7,
        "m" => n * 30,
        "y" => n * 365,
        _ => bail!("invalid age {s:?} – e.g. 30 or 30d, 4w, 6m"),
    };
    Ok(Duration::from_secs(days * 86400))
}

fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).is_ok()
        && matches!(
            line.trim().to_lowercase().as_str(),
            "y" | "yes" | "j" | "ja"
        )
}

pub fn run(o: Opts) -> Result<()> {
    let root = match &o.path {
        Some(p) => p
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?,
        None => std::env::current_dir()?,
    };
    if root == Path::new("/") {
        bail!("refusing to scan / – pass a folder with projects, e.g. devcmd clean ~/code");
    }

    // 1. Projects.
    eprintln!(
        "\x1b[2mLooking for build output in {} …\x1b[0m",
        root.display()
    );
    let min_days = o.older_than.map(|d| d.as_secs() / 86400).unwrap_or(0);
    let mut items = find(&root, 0);
    let total_found = items.len();
    items.retain(|i| i.age >= min_days);
    let project_bytes: u64 = items.iter().map(|i| i.size).sum();

    if items.is_empty() {
        if total_found > 0 && min_days > 0 {
            println!(
                "No build output untouched for {min_days} days ({total_found} newer folder(s) kept)."
            );
        } else {
            println!("No build output found in {}.", root.display());
        }
    } else {
        println!("\x1b[1m      SIZE     AGE  KIND         FOLDER\x1b[0m");
        let shown = 25;
        for it in items.iter().take(shown) {
            let rel = it
                .path
                .strip_prefix(&root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| it.path.display().to_string());
            let rel = if rel.is_empty() { ".".into() } else { rel };
            println!(
                "{:>10}  {:>5}d  {:<12} {rel}",
                human_bytes(it.size),
                it.age,
                it.kind
            );
        }
        if items.len() > shown {
            let rest: u64 = items[shown..].iter().map(|i| i.size).sum();
            println!(
                "\x1b[2m{:>10}          … {} more folder(s)\x1b[0m",
                human_bytes(rest),
                items.len() - shown
            );
        }
        if min_days > 0 && total_found > items.len() {
            println!(
                "\x1b[2m  {} folder(s) of projects used in the last {min_days} days are kept\x1b[0m",
                total_found - items.len()
            );
        }
        println!(
            "\x1b[1m{:>10}\x1b[0m  in {} folder(s) – rebuilt or reinstalled when needed",
            human_bytes(project_bytes),
            items.len()
        );
    }

    // 2. Tool caches.
    let caches = if o.caches { caches() } else { Vec::new() };
    if o.caches {
        println!();
        if caches.is_empty() {
            println!("No tool caches found.");
        }
        for c in &caches {
            println!("{:>10}  {}", human_bytes(c.size), c.name);
        }
    }
    let cache_bytes: u64 = caches.iter().map(|c| c.size).sum();

    // 3. Workspaces on other devices (sizes are only known there).
    let mut cfg = Config::load()?;
    let remote_targets: Vec<crate::config::Peer> = if o.remote {
        cfg.peers
            .iter()
            .filter(|p| !p.addr.is_empty() && !p.fp.is_empty())
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    if o.remote {
        println!();
        if remote_targets.is_empty() {
            println!("No paired devices to clean up.");
        } else {
            println!(
                "Build workspaces of this device on: {} (and here)",
                remote_targets
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    let nothing = items.is_empty() && caches.is_empty() && !o.remote;
    if nothing {
        if !o.caches || !o.remote {
            println!(
                "\x1b[2mMore: --caches (tool caches), --remote (workspaces on other devices)\x1b[0m"
            );
        }
        return Ok(());
    }
    if o.dry_run {
        println!("\n\x1b[2mDry run – nothing deleted.\x1b[0m");
        return Ok(());
    }
    if !o.yes {
        if !io::stdin().is_terminal() {
            println!("\nRun again with --yes to delete.");
            return Ok(());
        }
        println!();
        let mut what = Vec::new();
        if !items.is_empty() {
            what.push(format!("{} folder(s)", items.len()));
        }
        if !caches.is_empty() {
            what.push(format!("{} cache(s)", caches.len()));
        }
        if o.remote {
            what.push("the workspaces on other devices".into());
        }
        let size = if project_bytes + cache_bytes > 0 {
            format!(" ({})", human_bytes(project_bytes + cache_bytes))
        } else {
            String::new()
        };
        if !confirm(&format!("Delete {}{size}?", what.join(", "))) {
            println!("Nothing deleted.");
            return Ok(());
        }
    }

    // Delete.
    let mut freed = 0u64;
    let mut failed = 0;
    for it in &items {
        match fs::remove_dir_all(&it.path) {
            Ok(()) => freed += it.size,
            Err(e) => {
                failed += 1;
                eprintln!("\x1b[31m✗\x1b[0m {}: {e}", it.path.display());
            }
        }
    }
    for c in &caches {
        let ok = match &c.clear {
            Clear::Dir(p) => fs::remove_dir_all(p).is_ok(),
            Clear::Cmd(args) => Command::new(&args[0])
                .args(&args[1..])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success()),
        };
        if ok {
            freed += c.size;
        } else {
            failed += 1;
            eprintln!("\x1b[31m✗\x1b[0m {}", c.name);
        }
    }
    if o.remote {
        // Here: workspaces of builds this device ran on itself.
        let (n, b) = crate::build::prune_workspaces(Some("local"), None);
        if n > 0 {
            println!("  this device: {n} workspace(s), {}", human_bytes(b));
            freed += b;
        }
        cfg.ensure_token().ok();
        let results: Vec<(String, Result<(u64, u64)>)> = std::thread::scope(|s| {
            let cfg = &cfg;
            let hs: Vec<_> = remote_targets
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        s.spawn(move || -> Result<(u64, u64)> {
                            let (status, body) = server::http(
                                "POST",
                                &peers::endpoint(cfg, Some(p)),
                                "/api/build/clean",
                                Some("{}"),
                                Duration::from_secs(120),
                            )?;
                            match status {
                                200 => {
                                    let v: serde_json::Value = serde_json::from_str(&body)?;
                                    Ok((
                                        v["count"].as_u64().unwrap_or(0),
                                        v["bytes"].as_u64().unwrap_or(0),
                                    ))
                                }
                                404 => {
                                    bail!("runs an older devcmd – update it (devcmd update --all)")
                                }
                                403 => bail!("does not know this device"),
                                s => bail!("HTTP {s}"),
                            }
                        }),
                    )
                })
                .collect();
            hs.into_iter()
                .map(|(n, h)| {
                    (
                        n,
                        h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("failed"))),
                    )
                })
                .collect()
        });
        for (name, r) in results {
            match r {
                Ok((n, b)) => {
                    println!("  {name}: {n} workspace(s), {}", human_bytes(b));
                    freed += b;
                }
                Err(e) => println!(
                    "  \x1b[2m{name}: {}\x1b[0m",
                    e.to_string().replace("cannot reach", "offline –")
                ),
            }
        }
    }
    let fail = if failed > 0 {
        format!(" ({failed} could not be deleted)")
    } else {
        String::new()
    };
    println!("\x1b[32m✓\x1b[0m {} freed{fail}", human_bytes(freed));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_build_output_only_in_projects() {
        let root = std::env::temp_dir().join(format!("devcmd-clean-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |p: &str, content: &str| {
            let p = root.join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        };
        mk("rs/Cargo.toml", "[package]");
        mk("rs/target/debug/app", "binary");
        mk("web/package.json", "{}");
        mk("web/node_modules/x/index.js", "x");
        mk("cs/app.csproj", "<Project/>");
        mk("cs/bin/Debug/app.dll", "dll");
        mk("py/.venv/pyvenv.cfg", "home = /usr");
        mk("py/main.py", "");
        mk("plain/target/keep.txt", "not a rust project");
        mk("plain/build/keep.txt", "no gradle");
        mk("web/node_modules/y/node_modules/z.js", "nested");
        let mut items = Vec::new();
        scan(&root, &mut items, 0, None);
        measure(&mut items);
        let mut found: Vec<String> = items
            .iter()
            .map(|i| {
                format!(
                    "{} {}",
                    i.kind,
                    i.path.strip_prefix(&root).unwrap().display()
                )
            })
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ".NET cs/bin",
                "Node.js web/node_modules",
                "Python venv py/.venv",
                "Rust rs/target"
            ]
        );
        assert!(items.iter().all(|i| i.size > 0));
        let _ = fs::remove_dir_all(&root);

        assert_eq!(parse_age("30").unwrap(), Duration::from_secs(30 * 86400));
        assert_eq!(parse_age("2w").unwrap(), Duration::from_secs(14 * 86400));
        assert!(parse_age("x").is_err());
        assert_eq!(parse_docker_size("1.5GB"), Some(1_500_000_000));
    }
}
