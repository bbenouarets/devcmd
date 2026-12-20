//! `devcmd space [--on device]`: what fills the disk – the big consumers of a
//! development machine (tool caches, app caches, simulators, Xcode archives,
//! Docker, AI models, virtual machines, toolchain versions …) and the largest
//! folders of the home directory. Items that are rebuilt or downloaded again
//! when needed are marked safe and can be deleted with `--clean`; everything
//! else is only shown (or deleted when named explicitly).
//!
//! On macOS the scan leaves out folders whose access the system guards with a
//! permission prompt (Desktop, Documents, Downloads, other apps' data, iCloud,
//! other volumes) unless `--deep` is given – the background service and paired
//! devices never scan them.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::config::Config;
use crate::peers;
use crate::sysinfo::human_bytes;

/// One consumer of disk space.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    /// Stable name for `--clean <key>`.
    pub key: String,
    pub name: String,
    /// "Developer tools", "Apple", "Docker", "AI models", …
    pub group: String,
    pub size: u64,
    /// Rebuilt or downloaded again when needed: deleting it loses nothing.
    pub safe: bool,
    /// What it is and what deleting it means.
    pub note: String,
    /// Folders it consists of (shown, revealed in the Finder).
    pub paths: Vec<PathBuf>,
    /// How it is deleted; empty: only shown (remove it with its own tool).
    pub action: Action,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase", tag = "kind", content = "args")]
pub enum Action {
    #[default]
    None,
    /// Delete these folders or files.
    Remove(Vec<PathBuf>),
    /// Run this command.
    Command(Vec<String>),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub device: String,
    pub disk_total: u64,
    pub disk_free: u64,
    /// Size of the home directory (what was scanned of it).
    pub home: u64,
    pub items: Vec<Item>,
    /// Largest folders of the home directory and its Library.
    pub folders: Vec<Folder>,
    /// Folders left out because macOS would ask for permission (without --deep).
    pub skipped: Vec<PathBuf>,
}

// ------------------------------------------------------------ measuring

/// Allocated bytes below `path` (sparse files count with what they use), not
/// following symlinks and not leaving the file system. Sizes of folders up to
/// `record` levels below `path` go to `sizes`.
fn du(
    path: &Path,
    dev: u64,
    record: usize,
    skip: &dyn Fn(&Path) -> bool,
    sizes: &mut HashMap<PathBuf, u64>,
) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.blocks() * 512;
    }
    if meta.dev() != dev || skip(path) {
        return 0;
    }
    let mut total = meta.blocks() * 512;
    let Ok(rd) = fs::read_dir(path) else {
        return total;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            total += du(&p, dev, record.saturating_sub(1), skip, sizes);
        } else if let Ok(m) = e.metadata() {
            total += m.blocks() * 512;
        }
    }
    if record > 0 {
        sizes.insert(path.to_path_buf(), total);
    }
    total
}

/// Sizes of many folders in parallel; also records their subfolders `record` levels deep.
fn measure_all(
    paths: Vec<PathBuf>,
    record: usize,
    skip: &(dyn Fn(&Path) -> bool + Sync),
) -> HashMap<PathBuf, u64> {
    let queue = Mutex::new(paths);
    let out = Mutex::new(HashMap::new());
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let Some(p) = queue.lock().unwrap().pop() else {
                        break;
                    };
                    let dev = fs::symlink_metadata(&p).map(|m| m.dev()).unwrap_or(0);
                    let mut sizes = HashMap::new();
                    let total = du(&p, dev, record + 1, skip, &mut sizes);
                    let mut o = out.lock().unwrap();
                    o.extend(sizes);
                    o.insert(p, total);
                }
            });
        }
    });
    out.into_inner().unwrap()
}

fn size_of(sizes: &HashMap<PathBuf, u64>, p: &Path, skip: &(dyn Fn(&Path) -> bool + Sync)) -> u64 {
    if let Some(s) = sizes.get(p) {
        return *s;
    }
    let Ok(meta) = fs::symlink_metadata(p) else {
        return 0;
    };
    let mut tmp = HashMap::new();
    du(p, meta.dev(), 0, skip, &mut tmp)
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

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Folders below home that macOS guards with a permission prompt.
fn guarded(home: &Path) -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    [
        "Desktop",
        "Documents",
        "Downloads",
        "Movies",
        "Music",
        "Pictures",
        "Public",
        "Library/Containers",
        "Library/Group Containers",
        "Library/Mobile Documents",
        "Library/CloudStorage",
        "Library/Mail",
        "Library/Messages",
        "Library/Safari",
        "Library/Calendars",
        "Library/Reminders",
        "Library/Photos",
        ".Trash",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect()
}

// ------------------------------------------------------------ the scan

/// Scans this device. `deep`: also folders guarded by permission prompts (macOS).
pub fn scan(deep: bool) -> Report {
    let home = dirs::home_dir().unwrap_or_default();
    let mac = cfg!(target_os = "macos");
    let guarded = if deep { Vec::new() } else { guarded(&home) };
    let skip = |p: &Path| guarded.iter().any(|g| g == p);
    let lib = home.join("Library");

    // 1. Everything below home: its folders and those of Library, measured once.
    let mut roots: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(&home).into_iter().flatten().flatten() {
        let p = e.path();
        if p == lib || e.file_type().map(|t| t.is_symlink()).unwrap_or(true) || skip(&p) {
            continue;
        }
        roots.push(p);
    }
    for e in fs::read_dir(&lib).into_iter().flatten().flatten() {
        let p = e.path();
        if !e.file_type().map(|t| t.is_symlink()).unwrap_or(true) && !skip(&p) {
            roots.push(p);
        }
    }
    let sizes = measure_all(roots.clone(), 3, &skip);
    let home_total: u64 = roots.iter().filter_map(|r| sizes.get(r)).sum();

    let mut items: Vec<Item> = Vec::new();
    let mut claimed: Vec<PathBuf> = Vec::new();

    // 2. Tool caches (devcmd clean --caches).
    for e in crate::clean::entries(&[], true) {
        let (paths, action) = match &e.clear {
            crate::clean::Clear::Dir(p) => (vec![p.clone()], Action::Remove(vec![p.clone()])),
            crate::clean::Clear::Cmd(c) => (Vec::new(), Action::Command(c.clone())),
        };
        claimed.extend(paths.iter().cloned());
        items.push(Item {
            key: slug(&e.label),
            name: e.label,
            group: "Developer tools".into(),
            size: e.size,
            safe: true,
            note: "Downloaded or rebuilt by the tool when needed".into(),
            paths,
            action,
        });
    }

    // 3. Known places that are only shown (or deleted when named).
    let mut known = |key: &str,
                     name: &str,
                     group: &str,
                     path: PathBuf,
                     safe: bool,
                     note: &str,
                     delete: bool| {
        if !path.exists() || skip(&path) {
            return;
        }
        let size = size_of(&sizes, &path, &skip);
        if size < 1_000_000 {
            return;
        }
        claimed.push(path.clone());
        let action = if delete {
            Action::Remove(vec![path.clone()])
        } else {
            Action::None
        };
        items.push(Item {
            key: key.into(),
            name: name.into(),
            group: group.into(),
            size,
            safe,
            note: note.into(),
            paths: vec![path],
            action,
        });
    };
    let dev = lib.join("Developer");
    if mac {
        known(
            "xcode-archives",
            "Xcode archives",
            "Apple",
            dev.join("Xcode/Archives"),
            false,
            "Builds you archived – needed to symbolicate crash reports or export them again",
            true,
        );
        known(
            "simulator-devices",
            "Simulator data",
            "Apple",
            dev.join("CoreSimulator/Devices"),
            false,
            "Apps and data inside the simulators; `xcrun simctl delete unavailable` and Xcode › Devices remove old ones",
            false,
        );
        known(
            "ios-backups",
            "iPhone and iPad backups",
            "Apple",
            lib.join("Application Support/MobileSync/Backup"),
            false,
            "Device backups from the Finder – manage them in the Finder (device › Manage Backups)",
            false,
        );
        known(
            "ios-updates",
            "iOS software updates",
            "Apple",
            lib.join("iTunes/iPhone Software Updates"),
            true,
            "Downloaded firmware; the Finder downloads it again when needed",
            true,
        );
        known(
            "logs",
            "Logs",
            "System",
            lib.join("Logs"),
            true,
            "Log files of apps; written again as needed",
            true,
        );
        known(
            "android-sdk-images",
            "Android system images",
            "Android",
            lib.join("Android/sdk/system-images"),
            false,
            "Emulator images; the SDK manager downloads them again",
            true,
        );
    } else {
        known(
            "android-sdk-images",
            "Android system images",
            "Android",
            home.join("Android/Sdk/system-images"),
            false,
            "Emulator images; the SDK manager downloads them again",
            true,
        );
    }
    known(
        "android-avd",
        "Android emulators",
        "Android",
        home.join(".android/avd"),
        false,
        "Emulators with their data – remove unused ones in Android Studio's Device Manager",
        false,
    );
    known(
        "ollama-models",
        "Ollama models",
        "AI models",
        home.join(".ollama/models"),
        false,
        "Downloaded models – `ollama list` and `ollama rm <model>`",
        false,
    );
    known(
        "huggingface",
        "Hugging Face cache",
        "AI models",
        home.join(".cache/huggingface"),
        false,
        "Models and datasets; downloaded again when used – `huggingface-cli delete-cache` picks",
        true,
    );
    known(
        "lmstudio-models",
        "LM Studio models",
        "AI models",
        home.join(".lmstudio/models"),
        false,
        "Downloaded models – remove them in LM Studio",
        false,
    );
    known(
        "vm-parallels",
        "Parallels virtual machines",
        "Virtual machines",
        home.join("Parallels"),
        false,
        "Virtual machines with their disks",
        false,
    );
    known(
        "vm-virtualbox",
        "VirtualBox virtual machines",
        "Virtual machines",
        home.join("VirtualBox VMs"),
        false,
        "Virtual machines with their disks",
        false,
    );
    known(
        "vm-colima",
        "Colima",
        "Virtual machines",
        home.join(".colima"),
        false,
        "Colima's VM with its containers and images – `colima delete`",
        false,
    );
    known(
        "vm-lima",
        "Lima",
        "Virtual machines",
        home.join(".lima"),
        false,
        "Lima VMs – `limactl delete <name>`",
        false,
    );
    known(
        "vm-vagrant",
        "Vagrant boxes",
        "Virtual machines",
        home.join(".vagrant.d/boxes"),
        false,
        "Base boxes – `vagrant box prune`",
        false,
    );
    known(
        "podman",
        "Podman storage",
        "Virtual machines",
        home.join(".local/share/containers"),
        false,
        "Podman images and containers – `podman system prune`",
        false,
    );
    known(
        "rust-toolchains",
        "Rust toolchains",
        "Toolchain versions",
        home.join(".rustup/toolchains"),
        false,
        "Installed toolchains – `rustup toolchain list` and `rustup toolchain uninstall <old>`",
        false,
    );
    known(
        "node-versions",
        "Node.js versions (nvm)",
        "Toolchain versions",
        home.join(".nvm/versions/node"),
        false,
        "Installed Node versions – `nvm ls` and `nvm uninstall <old>`",
        false,
    );
    known(
        "python-versions",
        "Python versions (pyenv)",
        "Toolchain versions",
        home.join(".pyenv/versions"),
        false,
        "Installed Python versions – `pyenv versions` and `pyenv uninstall <old>`",
        false,
    );
    known(
        "sdkman",
        "SDKMAN candidates",
        "Toolchain versions",
        home.join(".sdkman/candidates"),
        false,
        "JDKs, Gradle, Maven … – `sdk list` and `sdk uninstall`",
        false,
    );
    known(
        "gradle-jdks",
        "Gradle JDKs",
        "Toolchain versions",
        home.join(".gradle/jdks"),
        true,
        "JDKs Gradle downloaded for its toolchains; downloaded again when needed",
        true,
    );
    let trash = if mac {
        home.join(".Trash")
    } else {
        dirs::data_dir().unwrap_or_default().join("Trash")
    };
    if deep || !mac {
        known(
            "trash",
            "Trash",
            "System",
            trash,
            false,
            "Files you already deleted – emptying it cannot be undone",
            false,
        );
    }

    // App caches: the rest of ~/Library/Caches (~/.cache on Linux), apart from Apple's own.
    let cache_root = dirs::cache_dir().unwrap_or_else(|| home.join(".cache"));
    let mut found: Vec<(PathBuf, u64)> = Vec::new();
    for e in fs::read_dir(&cache_root).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("com.apple.")
            || e.file_type().map(|t| t.is_symlink()).unwrap_or(true)
            || claimed
                .iter()
                .any(|c| c.starts_with(&p) || p.starts_with(c))
        {
            continue;
        }
        let s = size_of(&sizes, &p, &skip);
        if s > 0 {
            found.push((p, s));
        }
    }
    found.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    let app_size: u64 = found.iter().map(|(_, s)| s).sum();
    if app_size > 10_000_000 {
        let biggest = found
            .iter()
            .take(4)
            .map(|(p, s)| {
                format!(
                    "{} {}",
                    p.file_name().unwrap_or_default().to_string_lossy(),
                    human_bytes(*s)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        // ~/Library/Caches holds only caches by convention; on Linux ~/.cache also
        // collects build folders and other things people put there.
        let note = if mac {
            format!(
                "Caches of {} apps ({biggest} …) – they fill again when needed; quit big apps such as browsers first",
                found.len()
            )
        } else {
            format!(
                "{} folders in {} ({biggest} …) – meant as caches, but check for build folders or data you put there",
                found.len(),
                cache_root.display()
            )
        };
        items.push(Item {
            key: "app-caches".into(),
            name: "App caches".into(),
            group: "System".into(),
            size: app_size,
            safe: mac,
            note,
            paths: found.iter().map(|(p, _)| p.clone()).collect(),
            action: Action::Remove(found.into_iter().map(|(p, _)| p).collect()),
        });
    }

    // macOS installers and extra Xcode versions in /Applications.
    if mac {
        for e in fs::read_dir("/Applications")
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if name.starts_with("Install macOS") && name.ends_with(".app") {
                let s = size_of(&sizes, &p, &skip);
                items.push(Item {
                    key: slug(&name),
                    name: name.trim_end_matches(".app").into(),
                    group: "Apple".into(),
                    size: s,
                    safe: true,
                    note: "macOS installer; the App Store downloads it again".into(),
                    paths: vec![p.clone()],
                    action: Action::Remove(vec![p]),
                });
            } else if name.starts_with("Xcode") && name.ends_with(".app") && name != "Xcode.app" {
                let s = size_of(&sizes, &p, &skip);
                items.push(Item {
                    key: slug(&name),
                    name: format!("{} (another Xcode)", name.trim_end_matches(".app")),
                    group: "Apple".into(),
                    size: s,
                    safe: false,
                    note: "An additional Xcode version – delete it if you no longer build with it"
                        .into(),
                    paths: vec![p.clone()],
                    action: Action::Remove(vec![p]),
                });
            }
        }
        items.extend(simulator_runtimes());
    }
    items.extend(docker_items());

    // Large files in Downloads (only with --deep on macOS).
    if deep || !mac {
        let dl = dirs::download_dir().unwrap_or_else(|| home.join("Downloads"));
        let mut big: Vec<(PathBuf, u64)> = fs::read_dir(&dl)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                (m.is_file() && m.blocks() * 512 >= 500_000_000)
                    .then(|| (e.path(), m.blocks() * 512))
            })
            .collect();
        big.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
        if !big.is_empty() {
            let size = big.iter().map(|(_, s)| s).sum();
            let installers: Vec<PathBuf> = big.iter().map(|(p, _)| p.clone()).collect();
            items.push(Item {
                key: "downloads-large".into(),
                name: format!("Large downloads ({} files over 500 MB)", big.len()),
                group: "Files".into(),
                size,
                safe: false,
                note: big
                    .iter()
                    .take(5)
                    .map(|(p, s)| {
                        format!(
                            "{} ({})",
                            p.file_name().unwrap_or_default().to_string_lossy(),
                            human_bytes(*s)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                paths: installers.clone(),
                action: Action::Remove(installers),
            });
        }
    }

    items.retain(|i| i.size > 0);
    items.sort_by(|a, b| b.safe.cmp(&a.safe).then(b.size.cmp(&a.size)));

    // 4. Largest folders: first two levels below home and Library.
    let mut folders: Vec<Folder> = sizes
        .iter()
        .filter(|(p, _)| {
            let rel = p.strip_prefix(&home).ok();
            let depth = rel.map(|r| r.components().count()).unwrap_or(99);
            let in_lib = p.starts_with(&lib);
            (depth <= 2 && !in_lib) || (in_lib && (2..=3).contains(&depth))
        })
        .map(|(p, s)| Folder {
            path: p.clone(),
            size: *s,
        })
        .filter(|f| f.size >= 100_000_000)
        .collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.size));
    // A folder adds nothing when one of its subfolders has almost all of it.
    let all = folders.clone();
    folders.retain(|f| {
        !all.iter()
            .any(|c| c.path != f.path && c.path.starts_with(&f.path) && c.size * 10 >= f.size * 9)
    });
    folders.truncate(25);

    let st = crate::sysinfo::stats();
    let skipped = guarded.into_iter().filter(|p| p.exists()).collect();
    Report {
        device: Config::load().map(|c| c.device_name()).unwrap_or_default(),
        disk_total: st.disk_total,
        disk_free: st.disk_free,
        home: home_total,
        items,
        folders,
        skipped,
    }
}

/// Simulator runtimes (macOS): each one several GB; Xcode downloads them again.
fn simulator_runtimes() -> Vec<Item> {
    let Some(json) = command_output("xcrun", &["simctl", "runtime", "list", "--json"]) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else {
        return Vec::new();
    };
    let Some(map) = v.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, r) in map {
        let size = r["sizeBytes"].as_u64().unwrap_or(0);
        if size == 0 || r["deletable"].as_bool() == Some(false) {
            continue;
        }
        let platform = r["platformIdentifier"]
            .as_str()
            .unwrap_or("")
            .rsplit('.')
            .next()
            .unwrap_or("")
            .replace("simulator", "")
            .to_string();
        let version = r["version"].as_str().unwrap_or("?");
        let build = r["build"].as_str().unwrap_or("");
        let used = r["lastUsedAt"]
            .as_str()
            .map(|d| format!(", last used {}", &d[..d.len().min(10)]))
            .unwrap_or_default();
        out.push(Item {
            key: format!(
                "simulator-runtime-{}",
                slug(&format!("{platform} {version} {build}"))
            ),
            name: format!(
                "Simulator runtime {} {version} ({build})",
                if platform.is_empty() {
                    "iOS".into()
                } else {
                    platform_name(&platform)
                }
            ),
            group: "Apple".into(),
            size,
            safe: false,
            note: format!("Xcode downloads it again in Settings › Components{used}"),
            paths: Vec::new(),
            action: Action::Command(vec![
                "xcrun".into(),
                "simctl".into(),
                "runtime".into(),
                "delete".into(),
                id.clone(),
            ]),
        });
    }
    out
}

fn platform_name(p: &str) -> String {
    match p {
        "iphone" => "iOS".into(),
        "appletv" => "tvOS".into(),
        "watch" => "watchOS".into(),
        "xr" => "visionOS".into(),
        other => other.to_string(),
    }
}

/// Docker: unused images, stopped containers and unused volumes.
fn docker_items() -> Vec<Item> {
    let Some(df) = command_output(
        "docker",
        &["system", "df", "--format", "{{.Type}}\t{{.Reclaimable}}"],
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in df.lines() {
        let mut it = line.split('\t');
        let (Some(kind), Some(rec)) = (it.next(), it.next()) else {
            continue;
        };
        let size = rec
            .split_whitespace()
            .next()
            .and_then(parse_docker_size)
            .unwrap_or(0);
        let (key, name, note, cmd): (&str, &str, &str, &[&str]) = match kind {
            "Images" => (
                "docker-images",
                "Docker images not used by any container",
                "Pulled or built again when needed; images of existing containers are kept",
                &["docker", "image", "prune", "--all", "--force"],
            ),
            "Containers" => (
                "docker-containers",
                "Stopped Docker containers",
                "Their changes inside the container are lost; images and volumes stay",
                &["docker", "container", "prune", "--force"],
            ),
            "Local Volumes" => (
                "docker-volumes",
                "Docker volumes not used by any container",
                "Volumes hold data such as databases – only delete them if you are sure",
                &["docker", "volume", "prune", "--all", "--force"],
            ),
            _ => continue,
        };
        out.push(Item {
            key: key.into(),
            name: name.into(),
            group: "Docker".into(),
            size,
            safe: false,
            note: note.into(),
            paths: Vec::new(),
            action: Action::Command(cmd.iter().map(|s| s.to_string()).collect()),
        });
    }
    out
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

// ------------------------------------------------------------ deleting

/// Deletes `item`; the bytes freed (as measured before).
pub fn delete(item: &Item) -> Result<u64> {
    match &item.action {
        Action::None => bail!("{} cannot be deleted by devcmd – {}", item.name, item.note),
        Action::Remove(paths) => {
            let mut errors = Vec::new();
            for p in paths {
                let r = match fs::symlink_metadata(p) {
                    Ok(m) if m.is_dir() => fs::remove_dir_all(p),
                    Ok(_) => fs::remove_file(p),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                };
                if let Err(e) = r {
                    errors.push(format!("{}: {e}", p.display()));
                }
            }
            if errors.len() == paths.len() && !paths.is_empty() {
                bail!("{}", errors.join("; "));
            }
        }
        Action::Command(args) => {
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
    Ok(item.size)
}

// ------------------------------------------------------------ other devices

/// `GET /api/space` for paired devices: never the guarded folders.
pub fn serve(req: Request, own_token: Option<&str>, password: Option<String>) -> Result<()> {
    if crate::build::requester(own_token, password.as_deref()).is_none() {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    }
    req.respond(Response::from_string(serde_json::to_string(&scan(false))?))
        .map_err(Into::into)
}

/// The report of this device or of `on`.
pub fn fetch(on: Option<&str>, deep: bool) -> Result<Report> {
    let Some(spec) = on.filter(|s| *s != "local") else {
        return Ok(scan(deep));
    };
    let mut cfg = Config::load()?;
    let peer = cfg
        .peer(spec)
        .cloned()
        .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    let ep = peers::endpoint(&cfg, Some(&peer));
    let (status, body) =
        crate::server::http("GET", &ep, "/api/space", None, Duration::from_secs(600))
            .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    match status {
        200 => Ok(serde_json::from_str(&body)?),
        404 => bail!(
            "{} runs an older devcmd without `space` – update it (devcmd update --all)",
            peer.name
        ),
        s => bail!("{} answered with HTTP {s}: {}", peer.name, body.trim()),
    }
}

// ------------------------------------------------------------ CLI

pub struct Opts {
    pub on: Option<String>,
    pub deep: bool,
    /// Delete: all safe items (empty) or the named ones.
    pub clean: Option<Vec<String>>,
    pub yes: bool,
    pub dry_run: bool,
}

fn tilde(p: &Path) -> String {
    match dirs::home_dir().and_then(|h| p.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(r) => format!("~/{}", r.display()),
        None => p.display().to_string(),
    }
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
    if o.clean.is_some() && o.on.as_deref().is_some_and(|d| d != "local") {
        bail!(
            "--clean only works on this device – there: devcmd remote --on {} -- devcmd space --clean",
            o.on.as_deref().unwrap_or("")
        );
    }
    eprintln!(
        "\x1b[2mMeasuring{} …\x1b[0m",
        o.on.as_deref()
            .map(|d| format!(" on {d}"))
            .unwrap_or_default()
    );
    let r = fetch(o.on.as_deref(), o.deep)?;
    print(&r);
    let Some(keys) = o.clean else {
        let safe: u64 = r.items.iter().filter(|i| i.safe).map(|i| i.size).sum();
        if safe > 0 && o.on.is_none() {
            println!(
                "\n\x1b[1mdevcmd space --clean\x1b[0m frees {} (the ✓ items) · single items: devcmd space --clean <key>",
                human_bytes(safe)
            );
        }
        return Ok(());
    };
    let chosen: Vec<&Item> = if keys.is_empty() {
        r.items.iter().filter(|i| i.safe).collect()
    } else {
        let mut v = Vec::new();
        for k in &keys {
            match r.items.iter().find(|i| &i.key == k) {
                Some(i) => v.push(i),
                None => bail!("no item '{k}' – the keys are in the list above"),
            }
        }
        v
    };
    if chosen.is_empty() {
        println!("Nothing to delete.");
        return Ok(());
    }
    let total: u64 = chosen.iter().map(|i| i.size).sum();
    println!();
    for i in &chosen {
        println!(
            "  {} {:>10}  {}{}",
            if i.safe {
                "\x1b[32m✓\x1b[0m"
            } else {
                "\x1b[33m!\x1b[0m"
            },
            human_bytes(i.size),
            i.name,
            if i.safe {
                String::new()
            } else {
                format!(" \x1b[2m– {}\x1b[0m", i.note)
            }
        );
    }
    if o.dry_run {
        println!(
            "\x1b[2mDry run – nothing deleted ({}).\x1b[0m",
            human_bytes(total)
        );
        return Ok(());
    }
    if !o.yes {
        if !io::stdin().is_terminal() {
            bail!("pass --yes to delete without a terminal");
        }
        if !confirm(&format!(
            "Delete these {} item(s), {}?",
            chosen.len(),
            human_bytes(total)
        )) {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    let mut freed = 0;
    for i in chosen {
        match delete(i) {
            Ok(b) => {
                freed += b;
                println!("\x1b[32m✓\x1b[0m {}", i.name);
            }
            Err(e) => println!("\x1b[31m✗\x1b[0m {e}"),
        }
    }
    let free = crate::sysinfo::stats().disk_free;
    println!(
        "\x1b[1m{}\x1b[0m freed · {} free now",
        human_bytes(freed),
        human_bytes(free)
    );
    Ok(())
}

fn print(r: &Report) {
    let used = r.disk_total.saturating_sub(r.disk_free);
    println!(
        "\x1b[1m{}\x1b[0m  disk {} of {} used · \x1b[1m{} free\x1b[0m · home folder {}",
        r.device,
        human_bytes(used),
        human_bytes(r.disk_total),
        human_bytes(r.disk_free),
        human_bytes(r.home)
    );
    for safe in [true, false] {
        let list: Vec<&Item> = r.items.iter().filter(|i| i.safe == safe).collect();
        if list.is_empty() {
            continue;
        }
        let sum: u64 = list.iter().map(|i| i.size).sum();
        if safe {
            println!(
                "\n\x1b[1;32mSafe to delete\x1b[0m – downloaded or rebuilt when needed ({})",
                human_bytes(sum)
            );
        } else {
            println!(
                "\n\x1b[1;33mCheck first\x1b[0m – data you may still need ({})",
                human_bytes(sum)
            );
        }
        for i in list {
            let mark = if safe {
                "\x1b[32m✓\x1b[0m"
            } else if i.action == Action::None {
                "\x1b[2m·\x1b[0m"
            } else {
                "\x1b[33m!\x1b[0m"
            };
            println!(
                "  {mark} {:>10}  {:<44} \x1b[2m{}\x1b[0m",
                human_bytes(i.size),
                i.name,
                i.key
            );
            if !safe {
                println!("               \x1b[2m{}\x1b[0m", i.note);
            }
        }
    }
    if !r.folders.is_empty() {
        println!("\n\x1b[1mLargest folders\x1b[0m");
        for f in r.folders.iter().take(15) {
            println!("  {:>10}  {}", human_bytes(f.size), tilde(&f.path));
        }
    }
    if !r.skipped.is_empty() {
        println!(
            "\n\x1b[2mNot scanned (macOS asks for permission): {} – devcmd space --deep\x1b[0m",
            r.skipped
                .iter()
                .map(|p| tilde(p))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(
            slug("Xcode iOS DeviceSupport (symbols of connected devices)"),
            "xcode-ios-devicesupport-symbols-of-connected-devices"
        );
        assert_eq!(
            slug("Install macOS Sequoia.app"),
            "install-macos-sequoia-app"
        );
    }

    #[test]
    fn du_counts_and_skips() {
        let dir = std::env::temp_dir().join(format!("devcmd-space-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::create_dir_all(dir.join("skip")).unwrap();
        fs::write(dir.join("a/b/f"), vec![1u8; 100_000]).unwrap();
        fs::write(dir.join("skip/f"), vec![1u8; 100_000]).unwrap();
        let skipped = dir.join("skip");
        let skip = |p: &Path| p == skipped;
        let dev = fs::metadata(&dir).unwrap().dev();
        let mut sizes = HashMap::new();
        let total = du(&dir, dev, 2, &skip, &mut sizes);
        assert!((100_000..200_000).contains(&total), "{total}");
        assert!(sizes.get(&dir.join("a")).is_some_and(|s| *s >= 100_000));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn action_json() {
        let a = Action::Command(vec!["docker".into()]);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            r#"{"kind":"command","args":["docker"]}"#
        );
        assert_eq!(
            serde_json::to_string(&Action::None).unwrap(),
            r#"{"kind":"none"}"#
        );
    }
}
