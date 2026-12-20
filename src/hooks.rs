//! `devcmd hooks install|uninstall|status`: tests on every push – a git
//! `pre-push` hook starts `devcmd test --on <device>` in the background (the
//! push never waits for it or fails because of it); the result arrives as a
//! desktop notification and in `.devcmd/hooks/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

const BEGIN: &str = "# >>> devcmd: tests on push >>>";
const END: &str = "# <<< devcmd: tests on push <<<";

/// Result of the last run, in `.devcmd/hooks/last-test.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LastRun {
    pub device: String,
    /// Unix seconds.
    pub started: u64,
    pub seconds: u64,
    /// None while it runs.
    pub code: Option<i32>,
    pub commit: String,
}

impl LastRun {
    pub fn running(&self) -> bool {
        self.code.is_none()
    }
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("git is not installed")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn repo_root(dir: &Path) -> Result<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .map_err(|_| anyhow!("not inside a git repository"))
}

/// The pre-push hook file (respects core.hooksPath) and whether it is shared
/// by other repositories (core.hooksPath set globally or system-wide).
fn hook_path(root: &Path) -> Result<(PathBuf, bool)> {
    let p = PathBuf::from(git(root, &["rev-parse", "--git-path", "hooks/pre-push"])?);
    let p = if p.is_absolute() { p } else { root.join(p) };
    let local =
        git(root, &["config", "--local", "--get", "core.hooksPath"]).is_ok_and(|v| !v.is_empty());
    let any = git(root, &["config", "--get", "core.hooksPath"]).is_ok_and(|v| !v.is_empty());
    Ok((p, any && !local))
}

fn state_dir(root: &Path) -> PathBuf {
    root.join(".devcmd/hooks")
}

/// The block inserted into the hook. `devcmd` from PATH, else this binary.
fn block(device: &str) -> String {
    let exe = crate::util::self_exe();
    let device = device.replace(['\'', '"', '\\', '$', '`'], "");
    format!(
        "{BEGIN}\n# Runs the tests on {device} in the background; the push does not wait. (devcmd hooks uninstall)\nDEVCMD=\"$(command -v devcmd || echo '{}')\"\n( \"$DEVCMD\" hooks run --on '{device}' </dev/null >/dev/null 2>&1 & ) || true\n{END}\n",
        exe.display().to_string().replace('\'', "")
    )
}

/// Inserts (or replaces) the block right after the shebang, so an `exit` later
/// in an existing hook cannot skip it.
fn with_block(existing: Option<&str>, device: &str) -> String {
    let base = existing.map(without_block).unwrap_or_default();
    let (shebang, rest) = match base.split_once('\n') {
        Some((first, rest)) if first.starts_with("#!") => (first.to_string(), rest.to_string()),
        _ if base.starts_with("#!") => (base.clone(), String::new()),
        _ => ("#!/bin/sh".to_string(), base.clone()),
    };
    let mut out = format!("{shebang}\n{}", block(device));
    if !rest.trim().is_empty() {
        out.push_str(&rest);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn without_block(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim() == BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == END {
            inside = false;
            continue;
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Device named in an installed block.
fn installed_device(text: &str) -> Option<String> {
    let start = text.find(BEGIN)?;
    let block = &text[start..];
    let i = block.find("--on '")? + 6;
    Some(block[i..].split('\'').next()?.to_string())
}

pub fn install(dir: &Path, device: Option<String>, shared: bool) -> Result<()> {
    let root = repo_root(dir)?;
    let device = device.unwrap_or_else(|| "auto".into());
    let (path, is_shared) = hook_path(&root)?;
    if is_shared && !shared {
        bail!(
            "git uses the hooks in {} for all repositories (core.hooksPath) – \
             `devcmd hooks install --shared` adds the tests there (every repository then tests on push), \
             or set a hooks folder for this repository only: git config core.hooksPath .git/hooks",
            path.parent().unwrap_or(&path).display()
        );
    }
    let existing = fs::read_to_string(&path).ok();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    fs::write(&path, with_block(existing.as_deref(), &device))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    crate::build::exclude_devcmd_dir(&root);
    println!(
        "\x1b[32m✓\x1b[0m Tests run on {device} after every push ({})",
        path.display()
    );
    println!(
        "  \x1b[2mThe push does not wait; the result comes as a notification · devcmd hooks status · devcmd hooks uninstall\x1b[0m"
    );
    Ok(())
}

pub fn uninstall(dir: &Path) -> Result<()> {
    let root = repo_root(dir)?;
    let (path, _) = hook_path(&root)?;
    let Ok(text) = fs::read_to_string(&path) else {
        println!("No pre-push hook installed.");
        return Ok(());
    };
    if !text.contains(BEGIN) {
        println!("The pre-push hook does not run devcmd – left as it is.");
        return Ok(());
    }
    let rest = without_block(&text);
    if rest
        .lines()
        .all(|l| l.trim().is_empty() || l.starts_with("#!"))
    {
        fs::remove_file(&path)?;
    } else {
        fs::write(&path, rest)?;
    }
    println!("\x1b[32m✓\x1b[0m Tests on push removed");
    Ok(())
}

pub fn last_run(root: &Path) -> Option<LastRun> {
    fs::read_to_string(state_dir(root).join("last-test.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// One line for the TUI: "push tests ✓ passed on ws 3 min ago" (`root`: the repository).
pub fn summary(root: &Path) -> Option<String> {
    let r = last_run(root)?;
    let state = match r.code {
        None => "running".to_string(),
        Some(0) => "✓ passed".to_string(),
        Some(c) => format!("✗ failed ({c})"),
    };
    Some(format!(
        "push tests {state} on {} {}",
        r.device,
        ago(r.started)
    ))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn ago(t: u64) -> String {
    let s = now().saturating_sub(t);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86400 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86400),
    }
}

pub fn status(dir: &Path) -> Result<()> {
    let root = repo_root(dir)?;
    let (path, shared) = hook_path(&root)?;
    match fs::read_to_string(&path)
        .ok()
        .as_deref()
        .and_then(installed_device)
    {
        Some(d) => println!(
            "\x1b[32m●\x1b[0m Tests on push: on {d}{}",
            if shared {
                format!(" (shared hook in {}, all repositories)", path.display())
            } else {
                String::new()
            }
        ),
        None => {
            println!("\x1b[2m○\x1b[0m Tests on push: off – devcmd hooks install [--on <device>]")
        }
    }
    if let Some(r) = last_run(&root) {
        let state = match r.code {
            None => "\x1b[33mrunning\x1b[0m".to_string(),
            Some(0) => "\x1b[32m✓ passed\x1b[0m".to_string(),
            Some(c) => format!("\x1b[31m✗ failed\x1b[0m (exit code {c})"),
        };
        let short = &r.commit[..r.commit.len().min(8)];
        println!(
            "  last run: {state} on {} · {} · {}s · {short}",
            r.device,
            ago(r.started),
            r.seconds
        );
        println!(
            "  \x1b[2moutput: {}\x1b[0m",
            state_dir(&root).join("last-test.log").display()
        );
    }
    Ok(())
}

/// `devcmd hooks run --on <device>` (started by the hook): runs the tests,
/// keeps the output and notifies. A run still going is left alone.
pub fn run(dir: &Path, device: String) -> Result<()> {
    let root = repo_root(dir)?;
    let state = state_dir(&root);
    fs::create_dir_all(&state)?;
    if let Some(prev) = last_run(&root)
        && prev.running()
        && now().saturating_sub(prev.started) < 3600
    {
        return Ok(());
    }
    let commit = git(&root, &["rev-parse", "HEAD"]).unwrap_or_default();
    let started = now();
    let mut rec = LastRun {
        device: device.clone(),
        started,
        seconds: 0,
        code: None,
        commit,
    };
    fs::write(state.join("last-test.json"), serde_json::to_string(&rec)?)?;
    let log = fs::File::create(state.join("last-test.log"))?;
    let status = Command::new(crate::util::self_exe())
        .args(["test", "--on", &device])
        .current_dir(&root)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .status();
    rec.code = Some(status.ok().and_then(|s| s.code()).unwrap_or(1));
    rec.seconds = now().saturating_sub(started);
    fs::write(state.join("last-test.json"), serde_json::to_string(&rec)?)?;
    let repo = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if rec.ok() {
        crate::notify::send(
            &format!("{repo}: tests passed"),
            &format!("on {device} after {}s", rec.seconds),
        );
    } else {
        crate::notify::send(
            &format!("{repo}: tests failed"),
            &format!(
                "on {device} (exit code {}) – devcmd hooks status",
                rec.code.unwrap_or(1)
            ),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_is_inserted_after_shebang_and_removed_again() {
        let existing = "#!/bin/bash\necho checks\nexit 0\n";
        let with = with_block(Some(existing), "ws");
        assert!(with.starts_with("#!/bin/bash\n# >>> devcmd"));
        assert!(with.contains("echo checks\nexit 0\n"));
        assert_eq!(installed_device(&with).as_deref(), Some("ws"));
        // Installing again replaces the block.
        let again = with_block(Some(&with), "mac");
        assert_eq!(again.matches(BEGIN).count(), 1);
        assert_eq!(installed_device(&again).as_deref(), Some("mac"));
        assert_eq!(without_block(&again), existing);
        let fresh = with_block(None, "auto");
        assert!(fresh.starts_with("#!/bin/sh\n"));
    }

    #[test]
    fn install_and_uninstall_in_a_repo() {
        let dir = std::env::temp_dir().join(format!("devcmd-hooks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&dir)
                .status()
                .unwrap()
                .success()
        );
        // A hooks folder of this repository only – never the user's global core.hooksPath.
        let hooks = dir.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        assert!(
            Command::new("git")
                .arg("config")
                .arg("core.hooksPath")
                .arg(&hooks)
                .current_dir(&dir)
                .status()
                .unwrap()
                .success()
        );
        let hook = hooks.join("pre-push");
        fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();
        install(&dir, Some("ws".into()), false).unwrap();
        let text = fs::read_to_string(&hook).unwrap();
        assert!(text.contains(BEGIN) && text.contains("echo mine"));
        uninstall(&dir).unwrap();
        assert_eq!(fs::read_to_string(&hook).unwrap(), "#!/bin/sh\necho mine\n");
        fs::remove_file(&hook).unwrap();
        install(&dir, None, false).unwrap();
        uninstall(&dir).unwrap();
        assert!(!hook.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
