//! `devcmd update`: replaces this binary with the latest GitHub release and
//! restarts the background service; `--all` asks paired devices to do the
//! same. Paired devices can only trigger an update to the latest official
//! release (checked against its SHA-256), never install anything else.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::{peers, server};

pub const REPO: &str = "bbenouarets/devcmd";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Set by the background service: after a remote update it exits so the
/// service manager starts the new binary.
pub static RESTART_ON_UPDATE: AtomicBool = AtomicBool::new(false);
static UPDATING: Mutex<()> = Mutex::new(());

/// `1.2.3` / `v1.2.3-beta` → (1, 2, 3)
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

pub fn newer(candidate: &str, than: &str) -> bool {
    match (parse_version(candidate), parse_version(than)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Release asset for this platform, e.g. `devcmd-macos-aarch64.tar.gz`.
pub fn asset_name() -> Result<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "macos",
        o => {
            bail!("no prebuilt devcmd for {o} – build it from source (scripts/install.sh --source)")
        }
    };
    let arch = match std::env::consts::ARCH {
        a @ ("x86_64" | "aarch64") => a,
        a => {
            bail!("no prebuilt devcmd for {a} – build it from source (scripts/install.sh --source)")
        }
    };
    Ok(format!("devcmd-{os}-{arch}.tar.gz"))
}

fn curl(url: &str, out: Option<&Path>) -> Result<Vec<u8>> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--retry",
        "2",
        "--connect-timeout",
        "15",
        "--max-time",
        "300",
        "-H",
        "User-Agent: devcmd",
    ]);
    if let Some(o) = out {
        cmd.arg("-o").arg(o);
    }
    let res = cmd
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .context("curl is needed for updates")?;
    if !res.status.success() {
        bail!(
            "download of {url} failed: {}",
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    Ok(res.stdout)
}

/// Tag of the latest release (`v0.2.0`).
pub fn latest_tag() -> Result<String> {
    let body = curl(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        None,
    )?;
    let v: serde_json::Value =
        serde_json::from_slice(&body).context("unexpected answer from GitHub")?;
    v["tag_name"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("no release published yet"))
}

/// The binary to replace. Homebrew installs are left to Homebrew.
fn target_binary() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot determine the devcmd binary")?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    if exe.to_string_lossy().contains("/Cellar/") {
        bail!("devcmd was installed with Homebrew – update it with `brew upgrade devcmd`");
    }
    Ok(exe)
}

fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The checksum of `asset` in a release's SHA256SUMS.
fn expected_sum(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (sum, name) = l.split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == asset).then(|| sum.to_lowercase())
    })
}

/// Release asset with the macOS app.
pub const APP_ASSET: &str = "Devcmd-macos.zip";

/// The installed macOS app, if any (not one managed by Homebrew).
pub fn installed_app() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let candidates = [
        PathBuf::from("/Applications/Devcmd.app"),
        dirs::home_dir()?.join("Applications/Devcmd.app"),
    ];
    let app = candidates
        .into_iter()
        .find(|p| p.join("Contents/Info.plist").exists())?;
    let homebrew = [
        "/opt/homebrew/Caskroom/devcmd-app",
        "/usr/local/Caskroom/devcmd-app",
    ]
    .iter()
    .any(|p| Path::new(p).exists());
    (!homebrew).then_some(app)
}

/// Version of an app bundle (CFBundleShortVersionString).
pub fn app_version(app: &Path) -> Option<String> {
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let after = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    Some(
        after
            .split("<string>")
            .nth(1)?
            .split("</string>")
            .next()?
            .trim()
            .to_string(),
    )
}

/// Replaces the macOS app with the one of release `tag` (checksum-verified).
/// The running app keeps running until it is restarted.
pub fn install_app(tag: &str, app: &Path) -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("devcmd-app-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)?;
    let result = (|| -> Result<()> {
        let base = format!("https://github.com/{REPO}/releases/download/{tag}");
        let sums = String::from_utf8(curl(&format!("{base}/SHA256SUMS"), None)?)
            .context("invalid SHA256SUMS")?;
        let want =
            expected_sum(&sums, APP_ASSET).ok_or_else(|| anyhow!("{tag} has no macOS app"))?;
        let zip = tmp.join(APP_ASSET);
        curl(&format!("{base}/{APP_ASSET}"), Some(&zip))?;
        if sha256_hex(&fs::read(&zip)?) != want {
            bail!("checksum mismatch for {APP_ASSET} – nothing was changed");
        }
        let unpacked = tmp.join("app");
        let st = Command::new("ditto")
            .args(["-x", "-k"])
            .arg(&zip)
            .arg(&unpacked)
            .status()
            .context("ditto is needed to unpack the app")?;
        if !st.success() {
            bail!("could not unpack {APP_ASSET}");
        }
        let new_app = unpacked.join("Devcmd.app");
        if !new_app.join("Contents/Info.plist").exists() {
            bail!("{APP_ASSET} does not contain Devcmd.app");
        }
        // Swap in place: the old bundle moves aside first, so a failure leaves one behind.
        let old = app.with_extension("app.old");
        let _ = fs::remove_dir_all(&old);
        fs::rename(app, &old).with_context(|| format!("cannot replace {}", app.display()))?;
        if let Err(e) = Command::new("ditto")
            .arg(&new_app)
            .arg(app)
            .status()
            .map_err(anyhow::Error::from)
            .and_then(|s| {
                if s.success() {
                    Ok(())
                } else {
                    Err(anyhow!("ditto failed"))
                }
            })
        {
            let _ = fs::remove_dir_all(app);
            let _ = fs::rename(&old, app);
            return Err(e);
        }
        let _ = fs::remove_dir_all(&old);
        Ok(())
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

/// After devcmd itself: the macOS app of the same release, if one is installed.
fn update_app_too(tag: &str, log: &dyn Fn(String)) {
    let Some(app) = installed_app() else { return };
    let latest = tag.trim_start_matches('v');
    if app_version(&app).is_some_and(|v| !newer(latest, &v)) {
        return;
    }
    match install_app(tag, &app) {
        Ok(()) => log(format!("macOS app updated to {latest} ({})", app.display())),
        // Releases without the app (paused for now) leave it as it is.
        Err(e) if format!("{e:#}").contains("has no macOS app") => {}
        Err(e) => log(format!("macOS app not updated: {e:#}")),
    }
}

/// What the macOS app shows: this devcmd, the latest release, the installed app.
pub fn status_json() -> serde_json::Value {
    let latest = latest_tag()
        .ok()
        .map(|t| t.trim_start_matches('v').to_string());
    let app = installed_app();
    serde_json::json!({
        "current": VERSION,
        "latest": latest,
        "available": latest.as_deref().is_some_and(|l| newer(l, VERSION)),
        "homebrew": target_binary().is_err(),
        "app": app.as_ref().map(|a| a.display().to_string()),
        "appVersion": app.as_deref().and_then(app_version),
    })
}

/// Downloads release `tag`, verifies it and replaces the running binary.
fn install_release(tag: &str) -> Result<PathBuf> {
    let exe = target_binary()?;
    let asset = asset_name()?;
    let dir = exe.parent().context("binary without directory")?;
    let tmp = std::env::temp_dir().join(format!("devcmd-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)?;
    let result = (|| -> Result<PathBuf> {
        let base = format!("https://github.com/{REPO}/releases/download/{tag}");
        let archive = tmp.join(&asset);
        curl(&format!("{base}/{asset}"), Some(&archive))?;
        let sums = String::from_utf8(curl(&format!("{base}/SHA256SUMS"), None)?)
            .context("invalid SHA256SUMS")?;
        let want = expected_sum(&sums, &asset)
            .ok_or_else(|| anyhow!("{asset} is missing from the checksums of {tag}"))?;
        let got = sha256_hex(&fs::read(&archive)?);
        if got != want {
            bail!(
                "checksum mismatch for {asset} – download corrupted or tampered with, nothing was changed"
            );
        }
        let st = Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&tmp)
            .status()
            .context("tar is needed for updates")?;
        if !st.success() {
            bail!("could not unpack {asset}");
        }
        let new_bin = tmp.join("devcmd");
        if !new_bin.is_file() {
            bail!("{asset} does not contain a devcmd binary");
        }
        // Same directory, then rename: atomic, and the running process keeps its inode.
        let staged = dir.join(".devcmd.new");
        fs::copy(&new_bin, &staged).with_context(|| {
            format!(
                "cannot write to {} – update with the rights of its owner",
                dir.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        }
        let check = Command::new(&staged).arg("--version").output();
        if !check.is_ok_and(|o| o.status.success()) {
            let _ = fs::remove_file(&staged);
            bail!("the downloaded binary does not run on this system");
        }
        fs::rename(&staged, &exe)?;
        Ok(exe.clone())
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}

#[derive(Serialize, Deserialize)]
struct RemoteResult {
    from: String,
    to: String,
    updated: bool,
}

/// `POST /api/update` from a paired device.
pub fn handle_remote(log: &dyn Fn(String)) -> (u16, String) {
    if !RESTART_ON_UPDATE.load(Ordering::SeqCst) {
        return (
            409,
            "devcmd does not run as background service there – run `devcmd update` on it\n".into(),
        );
    }
    let Ok(_guard) = UPDATING.try_lock() else {
        return (409, "an update is already running\n".into());
    };
    let tag = match latest_tag() {
        Ok(t) => t,
        Err(e) => return (502, format!("{e:#}\n")),
    };
    let to = tag.trim_start_matches('v').to_string();
    if !newer(&to, VERSION) {
        return (
            200,
            serde_json::to_string(&RemoteResult {
                from: VERSION.into(),
                to,
                updated: false,
            })
            .unwrap_or_default(),
        );
    }
    match install_release(&tag) {
        Ok(_) => {
            update_app_too(&tag, log);
            log(format!(
                "updated to {tag} on request of a paired device – restarting"
            ));
            // Exit after the answer went out; the service manager restarts us.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(800));
                std::process::exit(1);
            });
            (
                200,
                serde_json::to_string(&RemoteResult {
                    from: VERSION.into(),
                    to,
                    updated: true,
                })
                .unwrap_or_default(),
            )
        }
        Err(e) => (500, format!("{e:#}\n")),
    }
}

pub struct Opts {
    pub check: bool,
    pub all: bool,
}

pub fn run(o: Opts) -> Result<()> {
    let tag = latest_tag()?;
    let latest = tag.trim_start_matches('v').to_string();
    if newer(&latest, VERSION) {
        if o.check {
            println!("devcmd {VERSION} – \x1b[1m{latest}\x1b[0m is available: devcmd update");
        } else {
            println!("Updating devcmd {VERSION} → {latest}…");
            let exe = install_release(&tag)?;
            println!(
                "\x1b[32m✓\x1b[0m devcmd {latest} installed ({})",
                exe.display()
            );
            update_app_too(&tag, &|m| println!("\x1b[32m✓\x1b[0m {m}"));
            if crate::sync::service::installed() {
                let st = Command::new(&exe)
                    .args(["service", "install"])
                    .stdout(Stdio::null())
                    .status();
                if st.is_ok_and(|s| s.success()) {
                    println!("\x1b[32m✓\x1b[0m background service restarted");
                } else {
                    println!("\x1b[33m!\x1b[0m restart the service: devcmd service install");
                }
            }
        }
    } else {
        println!("\x1b[32m✓\x1b[0m devcmd {VERSION} is up to date");
    }
    let cfg = Config::load()?;
    if cfg.peers.is_empty() {
        return Ok(());
    }
    println!();
    let mut rows: Vec<Row> = Vec::new();
    let mut waiting: Vec<(usize, &crate::config::Peer)> = Vec::new();
    // Ask every device at once, then go through them in order.
    let infos = crate::util::par_map(&cfg.peers, |p| {
        server::http(
            "GET",
            &peers::endpoint(&cfg, Some(p)),
            "/api/info",
            None,
            Duration::from_secs(3),
        )
    });
    for (p, info) in cfg.peers.iter().zip(infos) {
        let ep = peers::endpoint(&cfg, Some(p));
        let version = match info {
            Ok((200, body)) => serde_json::from_str::<server::ServerInfo>(&body)
                .map(|i| i.version)
                .unwrap_or_default(),
            _ => {
                println!("  \x1b[2m○ {:<20} offline or not reachable\x1b[0m", p.name);
                rows.push(Row {
                    device: p.name.clone(),
                    slug: p.slug.clone(),
                    before: None,
                    now: None,
                    up: None,
                    note: "offline – update it later: devcmd update --all".into(),
                });
                continue;
            }
        };
        let mut row = Row {
            device: p.name.clone(),
            slug: p.slug.clone(),
            before: Some(version.clone()),
            now: Some(version.clone()),
            up: Some(true),
            note: String::new(),
        };
        if !newer(&latest, &version) {
            println!("  \x1b[32m●\x1b[0m {:<20} {version} – up to date", p.name);
            rows.push(row);
            continue;
        }
        if !o.all || o.check {
            println!(
                "  \x1b[33m●\x1b[0m {:<20} {version} – {latest} available (devcmd update --all)",
                p.name
            );
            continue;
        }
        print!("  \x1b[33m●\x1b[0m {:<20} {version} → {latest} … ", p.name);
        use std::io::Write;
        let _ = std::io::stdout().flush();
        match server::http(
            "POST",
            &ep,
            "/api/update",
            Some("{}"),
            Duration::from_secs(360),
        ) {
            Ok((200, body)) => match serde_json::from_str::<RemoteResult>(&body) {
                Ok(r) if r.updated => {
                    println!("\x1b[32mupdated\x1b[0m, restarting");
                    waiting.push((rows.len(), p));
                }
                Ok(r) => {
                    println!("already on {}", r.to);
                    row.now = Some(r.to);
                }
                Err(_) => {
                    println!("done");
                    waiting.push((rows.len(), p));
                }
            },
            Ok((404, _)) => {
                println!(
                    "\x1b[33mits devcmd is too old to update remotely\x1b[0m – run `devcmd update` (or scripts/update.sh) there once"
                );
                row.note =
                    "too old to update remotely – there: devcmd update (or scripts/update.sh)"
                        .into();
            }
            Ok((_, text)) => {
                println!("\x1b[31mfailed\x1b[0m: {}", text.trim());
                row.note = text.trim().to_string();
            }
            Err(e) => {
                println!("\x1b[31mfailed\x1b[0m: {e:#}");
                row.note = format!("{e:#}");
            }
        }
        rows.push(row);
    }
    if !o.all || o.check {
        return Ok(());
    }
    // The updated devices restart: wait for each to answer with its new version.
    if !waiting.is_empty() {
        println!("Waiting for {} device(s) to come back …", waiting.len());
        let back: Vec<(usize, Option<String>)> = std::thread::scope(|s| {
            let cfg = &cfg;
            let latest = latest.as_str();
            let hs: Vec<_> = waiting
                .iter()
                .map(|(i, p)| {
                    let ep = peers::endpoint(cfg, Some(p));
                    let fetch = move || match server::http(
                        "GET",
                        &ep,
                        "/api/info",
                        None,
                        Duration::from_secs(3),
                    ) {
                        Ok((200, body)) => serde_json::from_str::<server::ServerInfo>(&body)
                            .ok()
                            .map(|i| i.version),
                        _ => None,
                    };
                    (
                        *i,
                        s.spawn(move || {
                            wait_version(
                                fetch,
                                latest,
                                Duration::from_secs(90),
                                Duration::from_secs(2),
                            )
                        }),
                    )
                })
                .collect();
            hs.into_iter()
                .map(|(i, h)| (i, h.join().ok().flatten()))
                .collect()
        });
        for (i, v) in back {
            rows[i].up = Some(v.is_some());
            rows[i].now = v;
        }
    }
    rows.insert(
        0,
        Row {
            device: format!("{} (this)", cfg.device_name()),
            slug: String::new(),
            before: Some(VERSION.into()),
            now: Some(installed_version(&latest)),
            up: local_service(),
            note: String::new(),
        },
    );
    println!();
    print_summary(&rows, &latest);
    Ok(())
}

/// One device in the summary after `devcmd update --all`.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    device: String,
    /// What `devcmd wake` and friends take.
    slug: String,
    before: Option<String>,
    /// The version it runs now (`None`: did not answer).
    now: Option<String>,
    /// Its background service answers (`None`: not installed / not known).
    up: Option<bool>,
    /// Why it was not updated.
    note: String,
}

/// The version installed here now (the running process is still the old one).
fn installed_version(latest: &str) -> String {
    let exe = std::env::current_exe().ok();
    exe.and_then(|e| Command::new(e).arg("--version").output().ok())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .nth(1)
                .map(str::to_string)
        })
        .filter(|v| parse_version(v).is_some())
        .unwrap_or_else(|| {
            if newer(latest, VERSION) {
                VERSION.into()
            } else {
                latest.into()
            }
        })
}

/// This device's background service answers (`None`: not installed).
fn local_service() -> Option<bool> {
    if !crate::sync::service::installed() {
        return None;
    }
    // A restarted service needs a moment to open its port.
    Some((0..20).any(|i| {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        crate::sync::service::running()
    }))
}

/// Polls `fetch` (a device's version, `None` while it does not answer) until
/// it reports `want` or newer, at most `max`. The first poll waits `every`: the
/// old process answers until it exits. Returns the last version seen.
fn wait_version(
    fetch: impl Fn() -> Option<String>,
    want: &str,
    max: Duration,
    every: Duration,
) -> Option<String> {
    let start = std::time::Instant::now();
    let mut last = None;
    loop {
        std::thread::sleep(every);
        if let Some(v) = fetch() {
            let done = !newer(want, &v);
            last = Some(v);
            if done {
                return last;
            }
        }
        if start.elapsed() >= max {
            return last;
        }
    }
}

/// The verdict for a row: is it on `latest`, and if not, what to do.
fn verdict(r: &Row, latest: &str) -> (bool, String) {
    match (&r.now, r.up) {
        (None, _) if !r.note.is_empty() => (false, r.note.clone()),
        (None, _) => (
            false,
            format!(
                "did not come back – there: devcmd service status (or devcmd wake {})",
                r.slug
            ),
        ),
        (Some(v), _) if newer(latest, v) && !r.note.is_empty() => (false, r.note.clone()),
        (Some(v), _) if r.before.as_deref() == Some(v.as_str()) && newer(latest, v) => (
            false,
            format!("still {v} – the service did not restart: there devcmd service install"),
        ),
        (Some(v), _) if newer(latest, v) => {
            (false, format!("{v}, not {latest} – there: devcmd update"))
        }
        (Some(_), Some(false)) => (
            false,
            "the background service does not answer – devcmd service install".into(),
        ),
        _ => (true, String::new()),
    }
}

fn print_summary(rows: &[Row], latest: &str) {
    println!(
        "\x1b[1m{:<24} {:<10} {:<10} {:<9}\x1b[0m",
        "DEVICE", "BEFORE", "NOW", "SERVICE"
    );
    let mut problems = Vec::new();
    for r in rows {
        let (fine, what) = verdict(r, latest);
        let service = match r.up {
            Some(true) => "\x1b[32m● up\x1b[0m     ",
            Some(false) => "\x1b[31m○ down\x1b[0m   ",
            None => "–        ",
        };
        let now = r.now.clone().unwrap_or_else(|| "–".into());
        let now = if fine {
            format!("\x1b[32m{now:<10}\x1b[0m")
        } else {
            format!("\x1b[33m{now:<10}\x1b[0m")
        };
        println!(
            "{:<24} {:<10} {now} {service}",
            r.device,
            r.before.as_deref().unwrap_or("–")
        );
        if !fine {
            problems.push(format!("{}: {what}", r.device));
        }
    }
    if problems.is_empty() {
        println!("\x1b[32m✓\x1b[0m All devices run devcmd {latest}.");
    }
    for p in problems {
        println!("\x1b[33m!\x1b[0m {p}");
    }
}

/// One line when paired devices run another devcmd than this one (`versions`:
/// device name and version), with what to do; `None` when they all match.
pub fn mismatch_note(versions: &[(String, String)]) -> Option<String> {
    let other: Vec<&(String, String)> = versions
        .iter()
        .filter(|(_, v)| !v.is_empty() && v != VERSION)
        .collect();
    if other.is_empty() {
        return None;
    }
    let list = other
        .iter()
        .map(|(n, v)| format!("{n} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let fix = if other.iter().any(|(_, v)| newer(v, VERSION)) {
        "devcmd update, then devcmd update --all"
    } else {
        "devcmd update --all"
    };
    Some(format!(
        "\x1b[33m!\x1b[0m devcmd versions differ: {VERSION} here, {list} – {fix}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.0.0-beta.1"), Some((1, 0, 0)));
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("v1.0.0", "0.10.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("garbage", "0.1.0"));
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn waiting_for_restart() {
        use std::cell::Cell;
        // The old process answers first, then nothing (restarting), then the new one.
        let seq = ["0.5.2", "", "", "0.5.3"];
        let n = Cell::new(0);
        let fetch = || {
            let v = seq.get(n.get()).copied().unwrap_or("0.5.3");
            n.set(n.get() + 1);
            (!v.is_empty()).then(|| v.to_string())
        };
        assert_eq!(
            wait_version(fetch, "0.5.3", Duration::from_secs(5), Duration::ZERO).as_deref(),
            Some("0.5.3")
        );
        assert_eq!(n.get(), 4);
        // Never comes back / stays old: the last answer (or none) after the deadline.
        assert_eq!(
            wait_version(
                || None,
                "0.5.3",
                Duration::from_millis(5),
                Duration::from_millis(1)
            ),
            None
        );
        assert_eq!(
            wait_version(
                || Some("0.5.2".into()),
                "0.5.3",
                Duration::from_millis(5),
                Duration::from_millis(1)
            )
            .as_deref(),
            Some("0.5.2")
        );
    }

    #[test]
    fn summary_verdicts() {
        let row = |before: Option<&str>, now: Option<&str>, up: Option<bool>, note: &str| Row {
            device: "Mac Book".into(),
            slug: "mac-book".into(),
            before: before.map(Into::into),
            now: now.map(Into::into),
            up,
            note: note.into(),
        };
        assert!(verdict(&row(Some("0.5.2"), Some("0.5.3"), Some(true), ""), "0.5.3").0);
        assert!(verdict(&row(Some("0.5.3"), Some("0.5.3"), None, ""), "0.5.3").0);
        let (fine, what) = verdict(&row(Some("0.5.2"), None, Some(false), ""), "0.5.3");
        assert!(!fine && what.contains("devcmd wake mac-book"), "{what}");
        assert!(
            verdict(&row(Some("0.5.2"), Some("0.5.2"), Some(true), ""), "0.5.3")
                .1
                .contains("service install")
        );
        assert_eq!(
            verdict(
                &row(
                    Some("0.5.2"),
                    Some("0.5.2"),
                    Some(true),
                    "installed with Homebrew"
                ),
                "0.5.3"
            )
            .1,
            "installed with Homebrew"
        );
        assert!(
            verdict(&row(Some("0.5.3"), Some("0.5.3"), Some(false), ""), "0.5.3")
                .1
                .contains("service install")
        );
        assert!(
            verdict(&row(None, None, None, "offline – update it later"), "0.5.3")
                .1
                .starts_with("offline")
        );
    }

    #[test]
    fn mismatches() {
        assert_eq!(
            mismatch_note(&[("a".into(), VERSION.into()), ("b".into(), String::new())]),
            None
        );
        let n = mismatch_note(&[("a".into(), "0.0.1".into())]).unwrap();
        assert!(
            n.contains("a 0.0.1") && n.ends_with("devcmd update --all"),
            "{n}"
        );
        assert!(
            mismatch_note(&[("a".into(), "999.0.0".into())])
                .unwrap()
                .contains("devcmd update, then")
        );
    }
}
