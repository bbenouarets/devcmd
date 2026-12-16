//! Installs the sync daemon as a background service of the current user
//! (systemd user unit on Linux, LaunchAgent on macOS).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

const UNIT: &str = "devcmd-sync.service";
const LABEL: &str = "dev.devcmd.sync";

fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("cannot determine the devcmd binary")
}

fn run(cmd: &str, args: &[&str]) -> Result<()> {
    let st = Command::new(cmd).args(args).status().with_context(|| format!("running {cmd}"))?;
    if !st.success() {
        bail!("`{cmd} {}` failed", args.join(" "));
    }
    Ok(())
}

pub fn install(serve: bool) -> Result<()> {
    let exe = exe()?;
    let mut args = vec!["vault".to_string(), "daemon".into()];
    if serve {
        args.push("--serve".into());
    }
    if cfg!(target_os = "macos") {
        let dir = dirs::home_dir().context("no home directory")?.join("Library/LaunchAgents");
        fs::create_dir_all(&dir)?;
        let plist = dir.join(format!("{LABEL}.plist"));
        let log = dirs::home_dir().unwrap().join("Library/Logs/devcmd-sync.log");
        let program_args = std::iter::once(exe.display().to_string())
            .chain(args.iter().cloned())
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
        let _ = Command::new("launchctl").args(["unload", &plist.to_string_lossy()]).status();
        run("launchctl", &["load", "-w", &plist.to_string_lossy()])?;
        println!("✓ LaunchAgent installed: {}\n  Logs: {}", plist.display(), log.display());
        return Ok(());
    }
    if cfg!(windows) {
        let cmdline = format!("\"{}\" {}", exe.display(), args.join(" "));
        run("schtasks", &["/Create", "/F", "/SC", "ONLOGON", "/RL", "LIMITED", "/TN", "devcmd-sync", "/TR", &cmdline])?;
        let _ = Command::new("schtasks").args(["/Run", "/TN", "devcmd-sync"]).status();
        println!("✓ Scheduled task 'devcmd-sync' installed (starts at logon).");
        return Ok(());
    }
    let dir = dirs::config_dir().context("no config directory")?.join("systemd/user");
    fs::create_dir_all(&dir)?;
    let unit = dir.join(UNIT);
    fs::write(
        &unit,
        format!(
            "[Unit]\nDescription=devcmd vault sync{}\nAfter=network-online.target\nWants=network-online.target\n\n\
[Service]\nType=simple\nExecStart=\"{}\" {}\nRestart=on-failure\nRestartSec=10\nNice=10\nIOSchedulingClass=idle\n\n\
[Install]\nWantedBy=default.target\n",
            if serve { " + git server" } else { "" },
            exe.display(),
            args.join(" ")
        ),
    )?;
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", "--now", UNIT])?;
    let _ = Command::new("systemctl").args(["--user", "restart", UNIT]).status();
    println!("✓ systemd user service installed and started: {}", unit.display());
    println!("  Logs:    journalctl --user -u devcmd-sync -f");
    println!("  Status:  systemctl --user status devcmd-sync");
    println!("  Tip: `loginctl enable-linger $USER` keeps it running without a login session.");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    if cfg!(target_os = "macos") {
        let plist = dirs::home_dir().context("no home directory")?.join(format!("Library/LaunchAgents/{LABEL}.plist"));
        let _ = Command::new("launchctl").args(["unload", "-w", &plist.to_string_lossy()]).status();
        let _ = fs::remove_file(&plist);
    } else if cfg!(windows) {
        let _ = Command::new("schtasks").args(["/Delete", "/F", "/TN", "devcmd-sync"]).status();
    } else {
        let _ = Command::new("systemctl").args(["--user", "disable", "--now", UNIT]).status();
        if let Some(d) = dirs::config_dir() {
            let _ = fs::remove_file(d.join("systemd/user").join(UNIT));
        }
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).status();
    }
    println!("✓ devcmd sync service removed.");
    Ok(())
}
