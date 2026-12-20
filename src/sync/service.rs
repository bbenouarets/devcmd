//! The devcmd background service: git server, vault sync and peer discovery
//! in one small process. Installed for the current user (systemd user unit on
//! Linux, LaunchAgent on macOS, scheduled task on Windows) – automatically on
//! first use, so every installation is server and client by default.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

const UNIT: &str = "devcmd.service";
const LABEL: &str = "dev.devcmd";
const TASK: &str = "devcmd";
// Names used by earlier versions (sync only); replaced on install.
const OLD_UNIT: &str = "devcmd-sync.service";
const OLD_LABEL: &str = "dev.devcmd.sync";
const OLD_TASK: &str = "devcmd-sync";

fn exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot determine the devcmd binary")?;
    // Homebrew: use the stable link, not the versioned Cellar path that
    // `brew upgrade` removes.
    let real = fs::canonicalize(&exe).unwrap_or_else(|_| exe.clone());
    let s = real.to_string_lossy();
    if let Some(i) = s.find("/Cellar/") {
        let link = PathBuf::from(&s[..i]).join("bin").join("devcmd");
        if link.exists() {
            return Ok(link);
        }
    }
    Ok(exe)
}

fn run(cmd: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {cmd}"))?;
    if !out.status.success() {
        bail!(
            "`{cmd} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn quiet(cmd: &str, args: &[&str]) {
    let _ = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn launch_agent(label: &str) -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(format!("Library/LaunchAgents/{label}.plist")))
}

fn systemd_unit(name: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("systemd/user").join(name))
}

/// Whether the service is installed for the current user.
pub fn installed() -> bool {
    if cfg!(target_os = "macos") {
        launch_agent(LABEL).is_some_and(|p| p.exists())
    } else if cfg!(windows) {
        Command::new("schtasks")
            .args(["/Query", "/TN", TASK])
            .output()
            .is_ok_and(|o| o.status.success())
    } else {
        systemd_unit(UNIT).is_some_and(|p| p.exists())
    }
}

/// Installs the service unless it is installed already or the user opted out
/// (`DEVCMD_NO_SERVICE=1` or `[service] auto = false`). Never fails: problems
/// are reported and devcmd continues without background service.
pub fn ensure() {
    if std::env::var_os("DEVCMD_NO_SERVICE").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    if !crate::config::Config::load()
        .map(|c| c.service.auto)
        .unwrap_or(true)
        || installed()
    {
        return;
    }
    match install_quiet() {
        Ok(()) => eprintln!(
            "\x1b[32m✓\x1b[0m devcmd now runs in the background (git server + sync). Stop it with `devcmd service uninstall`."
        ),
        Err(e) => eprintln!(
            "\x1b[33m!\x1b[0m Could not set up the background service ({e:#}).\n  Run it manually with `devcmd service run`, or disable this check: [service] auto = false"
        ),
    }
}

/// Installs (or refreshes) the service and starts it.
pub fn install() -> Result<()> {
    install_quiet()?;
    if cfg!(target_os = "macos") {
        println!("✓ LaunchAgent installed and started.\n  Logs: ~/Library/Logs/devcmd.log");
    } else if cfg!(windows) {
        println!("✓ Scheduled task '{TASK}' installed (starts at logon) and started.");
    } else {
        println!("✓ Background service installed and started.");
        println!("  Logs:    journalctl --user -u devcmd -f");
        println!("  Status:  devcmd service status");
        println!("  Tip: `loginctl enable-linger $USER` keeps it running without a login session.");
    }
    Ok(())
}

fn install_quiet() -> Result<()> {
    let mut cfg = crate::config::Config::load()?;
    cfg.ensure_device_id()?;
    cfg.ensure_token()?;
    if !cfg.service.auto {
        cfg.service.auto = true;
        cfg.save()?;
    }
    let exe = exe()?;
    let args = ["service", "run"];
    if cfg!(target_os = "macos") {
        if let Some(old) = launch_agent(OLD_LABEL).filter(|p| p.exists()) {
            quiet("launchctl", &["unload", "-w", &old.to_string_lossy()]);
            let _ = fs::remove_file(old);
        }
        let plist = launch_agent(LABEL).context("no home directory")?;
        fs::create_dir_all(plist.parent().unwrap())?;
        let log = dirs::home_dir().unwrap().join("Library/Logs/devcmd.log");
        let program_args = std::iter::once(exe.display().to_string())
            .chain(args.iter().map(|a| a.to_string()))
            .map(|a| format!("    <string>{a}</string>"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(
            &plist,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{LABEL}</string>\n  <key>ProgramArguments</key><array>\n{program_args}\n  </array>\n\
  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n  <key>ProcessType</key><string>Background</string>\n  <key>LowPriorityIO</key><true/>\n\
  <key>StandardOutPath</key><string>{}</string>\n  <key>StandardErrorPath</key><string>{}</string>\n</dict></plist>\n",
                log.display(),
                log.display()
            ),
        )?;
        quiet("launchctl", &["unload", &plist.to_string_lossy()]);
        run("launchctl", &["load", "-w", &plist.to_string_lossy()])?;
        return Ok(());
    }
    if cfg!(windows) {
        quiet("schtasks", &["/Delete", "/F", "/TN", OLD_TASK]);
        let cmdline = format!("\"{}\" {}", exe.display(), args.join(" "));
        run(
            "schtasks",
            &[
                "/Create", "/F", "/SC", "ONLOGON", "/RL", "LIMITED", "/TN", TASK, "/TR", &cmdline,
            ],
        )?;
        quiet("schtasks", &["/Run", "/TN", TASK]);
        return Ok(());
    }
    if Command::new("systemctl")
        .args(["--user", "--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| !s.success())
        .unwrap_or(true)
    {
        bail!("systemd user services are not available");
    }
    if systemd_unit(OLD_UNIT).is_some_and(|p| p.exists()) {
        quiet("systemctl", &["--user", "disable", "--now", OLD_UNIT]);
        let _ = fs::remove_file(systemd_unit(OLD_UNIT).unwrap());
    }
    let unit = systemd_unit(UNIT).context("no config directory")?;
    fs::create_dir_all(unit.parent().unwrap())?;
    fs::write(
        &unit,
        format!(
            "[Unit]\nDescription=devcmd (git server, vault sync)\nAfter=network-online.target\nWants=network-online.target\n\n\
[Service]\nType=simple\nExecStart=\"{}\" {}\nRestart=on-failure\nRestartSec=10\nNice=10\nIOSchedulingClass=idle\n\n\
[Install]\nWantedBy=default.target\n",
            exe.display(),
            args.join(" ")
        ),
    )?;
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", UNIT])?;
    run("systemctl", &["--user", "restart", UNIT])?;
    Ok(())
}

pub fn uninstall() -> Result<()> {
    if cfg!(target_os = "macos") {
        for l in [LABEL, OLD_LABEL] {
            if let Some(p) = launch_agent(l) {
                quiet("launchctl", &["unload", "-w", &p.to_string_lossy()]);
                let _ = fs::remove_file(&p);
            }
        }
    } else if cfg!(windows) {
        for t in [TASK, OLD_TASK] {
            quiet("schtasks", &["/End", "/TN", t]);
            quiet("schtasks", &["/Delete", "/F", "/TN", t]);
        }
    } else {
        for u in [UNIT, OLD_UNIT] {
            quiet("systemctl", &["--user", "disable", "--now", u]);
            if let Some(p) = systemd_unit(u) {
                let _ = fs::remove_file(p);
            }
        }
        quiet("systemctl", &["--user", "daemon-reload"]);
    }
    // Do not come back on the next command.
    let mut cfg = crate::config::Config::load()?;
    cfg.service.auto = false;
    cfg.save()?;
    println!(
        "✓ Background service removed. devcmd still works; this device is only reachable while the TUI runs."
    );
    println!("  Re-enable with `devcmd service install`.");
    Ok(())
}

/// Whether this device's server answers locally (the service, or `devcmd service run`).
pub fn running() -> bool {
    let port = crate::config::Config::load()
        .map(|c| c.server.port)
        .unwrap_or(9420);
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    )
    .is_ok()
}

/// Prints whether the service and the server are up.
pub fn status() -> Result<()> {
    let cfg = crate::config::Config::load()?;
    let up = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], cfg.server.port)),
        std::time::Duration::from_millis(300),
    )
    .is_ok();
    println!("device    {}", cfg.device_name());
    println!(
        "service   {}",
        if installed() {
            "installed"
        } else {
            "not installed (devcmd service install)"
        }
    );
    println!(
        "server    {}",
        if up {
            format!("running on port {}", cfg.server.port)
        } else {
            "not running".into()
        }
    );
    println!("devices   {} paired", cfg.peers.len());
    println!("vaults    {}", cfg.vaults.len());
    Ok(())
}
