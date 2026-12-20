//! Conflicts the sync service could not resolve on its own.
//!
//! Each conflict lives in `<vault>/.devcmd-sync/conflicts/<id>/` with
//! `meta.json`, `current` (the version kept in the vault), `other` and – if
//! known – `base`. The folder is synced, so every device sees open conflicts
//! and any of them can resolve them.

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::{STORE, commit_all, now_secs, sync_once};
use crate::config::{Config, VaultConfig};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conflict {
    pub id: String,
    pub path: String,
    pub reason: String,
    pub created: u64,
    /// Device whose version is currently in the vault.
    pub current_device: String,
    /// Device whose version was set aside.
    pub other_device: String,
    pub has_base: bool,
    #[serde(skip)]
    pub record_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Current,
    Other,
    Both,
}

fn conflicts_dir(vault: &Path) -> PathBuf {
    vault.join(STORE).join("conflicts")
}

#[allow(clippy::too_many_arguments)]
pub fn record(
    vault: &Path,
    path: &str,
    reason: &str,
    base: Option<&[u8]>,
    current: &[u8],
    other: &[u8],
    device: &str,
    other_device: &str,
) -> Result<Conflict> {
    let id = crate::util::random_token()[..6].to_string();
    let dir = conflicts_dir(vault).join(&id);
    fs::create_dir_all(&dir)?;
    let c = Conflict {
        id,
        path: path.to_string(),
        reason: reason.to_string(),
        created: now_secs(),
        current_device: device.to_string(),
        other_device: other_device.to_string(),
        has_base: base.is_some(),
        record_dir: dir.clone(),
    };
    fs::write(dir.join("current"), current)?;
    fs::write(dir.join("other"), other)?;
    if let Some(b) = base {
        fs::write(dir.join("base"), b)?;
    }
    fs::write(dir.join("meta.json"), serde_json::to_string_pretty(&c)?)?;
    fs::write(
        conflicts_dir(vault).parent().unwrap().join("README.md"),
        README,
    )?;
    Ok(c)
}

const README: &str = "# devcmd sync\n\nThis hidden folder holds sync conflicts that need a decision.\nList and resolve them with `devcmd vault resolve`.\n";

pub fn list(vault: &Path) -> Vec<Conflict> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(conflicts_dir(vault)) else {
        return out;
    };
    for e in entries.flatten() {
        let meta = e.path().join("meta.json");
        if let Some(mut c) = fs::read_to_string(&meta)
            .ok()
            .and_then(|s| serde_json::from_str::<Conflict>(&s).ok())
        {
            c.record_dir = e.path();
            out.push(c);
        }
    }
    out.sort_by_key(|c| c.created);
    out
}

/// Open conflicts of all vaults, the dotfiles store included.
pub fn list_all(cfg: &Config) -> Vec<(VaultConfig, Conflict)> {
    cfg.vaults
        .iter()
        .cloned()
        .chain(crate::dotfiles::vault(cfg))
        .flat_map(|v| list(&v.path).into_iter().map(move |c| (v.clone(), c)))
        .collect()
}

/// `list_all`, only the vault named `only` (if given).
fn list_in(cfg: &Config, only: Option<&str>) -> Vec<(VaultConfig, Conflict)> {
    list_all(cfg)
        .into_iter()
        .filter(|(v, _)| only.is_none_or(|o| v.name == o))
        .collect()
}

fn find(cfg: &Config, only: Option<&str>, id: &str) -> Result<(VaultConfig, Conflict)> {
    let matches: Vec<_> = list_in(cfg, only)
        .into_iter()
        .filter(|(_, c)| c.id.starts_with(id))
        .collect();
    match matches.len() {
        0 => bail!("no conflict with id '{id}' – see `devcmd vault conflicts`"),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => bail!("id '{id}' is ambiguous"),
    }
}

/// Name for the second copy when both versions are kept:
/// `Note (conflict laptop 2026-12-16).md`.
fn copy_name(path: &str, device: &str, created: u64) -> String {
    let (dir, file) = match path.rsplit_once('/') {
        Some((d, f)) => (format!("{d}/"), f),
        None => (String::new(), path),
    };
    let (stem, ext) = match file.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (file, String::new()),
    };
    let (date, _) = crate::util::local_datetime(created);
    format!(
        "{dir}{stem} (conflict {} {date}){ext}",
        crate::util::slug(device)
    )
}

/// Applies a decision, commits it and pushes it (if the server is reachable).
pub fn apply(
    vault: &VaultConfig,
    c: &Conflict,
    choice: Choice,
    merged: Option<Vec<u8>>,
    device: &str,
) -> Result<String> {
    let lock = super::Lock::acquire(&vault.path, Duration::from_secs(30))?;
    let target = vault.path.join(&c.path);
    let other = fs::read(c.record_dir.join("other")).context("conflict record is incomplete")?;
    let msg = match (choice, merged) {
        (_, Some(bytes)) => {
            super::write_file(&vault.path, &c.path, &bytes)?;
            format!("{} merged by hand", c.path)
        }
        (Choice::Current, None) => format!("kept the version from {}", c.current_device),
        (Choice::Other, None) => {
            super::write_file(&vault.path, &c.path, &other)?;
            format!("took the version from {}", c.other_device)
        }
        (Choice::Both, None) => {
            let name = copy_name(&c.path, &c.other_device, c.created);
            super::write_file(&vault.path, &name, &other)?;
            if !target.exists() {
                // The current version vanished meanwhile: restore it as well.
                let cur = fs::read(c.record_dir.join("current"))?;
                super::write_file(&vault.path, &c.path, &cur)?;
            }
            format!("kept both, other version saved as \"{name}\"")
        }
    };
    fs::remove_dir_all(&c.record_dir)?;
    let rest = conflicts_dir(&vault.path);
    if fs::read_dir(&rest)
        .map(|mut d| d.next().is_none())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir_all(vault.path.join(STORE));
    }
    commit_all(
        &vault.path,
        device,
        Some(&format!("sync: resolved conflict in {} ({msg})", c.path)),
    )?;
    drop(lock);
    match sync_once(vault, device, Duration::from_secs(30)) {
        Ok(_) => Ok(msg),
        Err(e) => Ok(format!(
            "{msg} – not yet sent: {}",
            super::first_line(&e.to_string())
        )),
    }
}

// ---------------------------------------------------------------- CLI

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";
const GREEN: &str = "\x1b[32m";

fn when(ts: u64) -> String {
    let (d, t) = crate::util::local_datetime(ts);
    format!("{d} {t}")
}

pub fn cli_list() -> Result<()> {
    cli_list_in(None)
}

/// Lists the open conflicts (of the vault named `only`, if given).
pub fn cli_list_in(only: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let all = list_in(&cfg, only);
    if all.is_empty() {
        println!("{GREEN}✓{RESET} No open conflicts.");
        return Ok(());
    }
    println!("{BOLD}{} open conflict(s){RESET}\n", all.len());
    for (v, c) in &all {
        println!(
            "  {YELLOW}{}{RESET}  {BOLD}{}{RESET}  {DIM}in {}{RESET}",
            c.id, c.path, v.name
        );
        println!(
            "          {DIM}{} · {} vs. {} · {}{RESET}",
            when(c.created),
            c.current_device,
            c.other_device,
            c.reason
        );
    }
    let cmd = if only == Some(crate::dotfiles::NAME) {
        "dotfiles"
    } else {
        "vault"
    };
    println!(
        "\n{DIM}Compare: devcmd {cmd} diff <id>   Resolve: devcmd {cmd} resolve [<id>] [--current|--other|--both]{RESET}"
    );
    Ok(())
}

fn is_text(p: &Path) -> bool {
    fs::read(p)
        .map(|b| !b.contains(&0) && std::str::from_utf8(&b).is_ok())
        .unwrap_or(false)
}

/// The version currently in the vault (falls back to the recorded snapshot).
fn current_file(vault: &VaultConfig, c: &Conflict) -> PathBuf {
    let live = vault.path.join(&c.path);
    if live.exists() {
        live
    } else {
        c.record_dir.join("current")
    }
}

pub fn print_diff(vault: &VaultConfig, c: &Conflict, words: bool) -> Result<()> {
    let cur = current_file(vault, c);
    let oth = c.record_dir.join("other");
    println!(
        "{BOLD}{}{RESET}  {DIM}[{}] in {}{RESET}",
        c.path, c.id, vault.name
    );
    println!("{DIM}{} · {}{RESET}", when(c.created), c.reason);
    println!(
        "  {CYAN}─ current{RESET}  {}  {DIM}(in the vault now){RESET}",
        c.current_device
    );
    println!("  {GREEN}+ other  {RESET}  {}", c.other_device);
    if fs::read(c.record_dir.join("current")).ok() != fs::read(&cur).ok() {
        println!("  {YELLOW}note: the file was edited after the conflict was recorded{RESET}");
    }
    println!();
    if !is_text(&cur) || !is_text(&oth) {
        let size = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        println!(
            "  binary file – current {} bytes, other {} bytes",
            size(&cur),
            size(&oth)
        );
        return Ok(());
    }
    let mut cmd = Command::new("git");
    cmd.args(["diff", "--no-index", "--no-ext-diff", "--color=always"]);
    if words {
        cmd.arg("--word-diff=color");
    }
    let out = cmd
        .arg("--")
        .arg(&cur)
        .arg(&oth)
        .stderr(Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    // Skip git's file header, the hunks are what matters.
    let body: Vec<&str> = text.lines().skip_while(|l| !l.contains("@@")).collect();
    if body.is_empty() {
        println!("  {DIM}(no differences){RESET}");
    }
    for l in body {
        println!("  {l}");
    }
    println!();
    Ok(())
}

pub fn cli_diff(id: &str, lines: bool) -> Result<()> {
    let cfg = Config::load()?;
    let (v, c) = find(&cfg, None, id)?;
    print_diff(&v, &c, !lines)
}

pub fn cli_resolve(id: Option<&str>, choice: Option<Choice>) -> Result<()> {
    cli_resolve_in(None, id, choice)
}

/// Resolves conflicts (of the vault named `only`, if given).
pub fn cli_resolve_in(only: Option<&str>, id: Option<&str>, choice: Option<Choice>) -> Result<()> {
    let cfg = Config::load()?;
    let device = cfg.device_name();
    let todo = match id {
        Some(id) => vec![find(&cfg, only, id)?],
        None => list_in(&cfg, only),
    };
    if todo.is_empty() {
        println!("{GREEN}✓{RESET} No open conflicts.");
        return Ok(());
    }
    if let Some(choice) = choice {
        for (v, c) in &todo {
            let msg = apply(v, c, choice, None, &device)?;
            println!("{GREEN}✓{RESET} {}: {msg}", c.path);
        }
        return Ok(());
    }

    let total = todo.len();
    let mut words = true;
    let stdin = std::io::stdin();
    let mut i = 0;
    while i < todo.len() {
        let (v, c) = &todo[i];
        println!(
            "{DIM}──────────────────────────────── conflict {}/{total}{RESET}",
            i + 1
        );
        print_diff(v, c, words)?;
        let text = is_text(&current_file(v, c)) && is_text(&c.record_dir.join("other"));
        print!(
            "{BOLD}[c]{RESET} keep current ({})  {BOLD}[o]{RESET} take other ({})  {BOLD}[b]{RESET} keep both  {}{BOLD}[s]{RESET} skip  {BOLD}[q]{RESET} quit\n> ",
            c.current_device,
            c.other_device,
            if text {
                format!(
                    "{BOLD}[e]{RESET} merge in editor  {BOLD}[w]{RESET} {} diff  ",
                    if words { "line" } else { "word" }
                )
            } else {
                String::new()
            }
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        if stdin.lock().read_line(&mut answer)? == 0 {
            break;
        }
        let result = match answer.trim().to_lowercase().as_str() {
            "c" | "current" => Some(apply(v, c, Choice::Current, None, &device)),
            "o" | "other" => Some(apply(v, c, Choice::Other, None, &device)),
            "b" | "both" => Some(apply(v, c, Choice::Both, None, &device)),
            "e" | "edit" if text => match edit_merge(v, c)? {
                Some(bytes) => Some(apply(v, c, Choice::Current, Some(bytes), &device)),
                None => {
                    println!("{YELLOW}Editing cancelled.{RESET}");
                    continue;
                }
            },
            "w" if text => {
                words = !words;
                continue;
            }
            "s" | "skip" | "" => None,
            "q" | "quit" => break,
            _ => {
                println!("{YELLOW}Unknown choice.{RESET}");
                continue;
            }
        };
        if let Some(r) = result {
            println!("{GREEN}✓{RESET} {}: {}\n", c.path, r?);
        }
        i += 1;
    }
    let left = list_in(&Config::load()?, only).len();
    if left > 0 {
        println!("{left} conflict(s) still open.");
    }
    Ok(())
}

/// Opens both versions with conflict markers in `$EDITOR`.
pub fn edit_merge(v: &VaultConfig, c: &Conflict) -> Result<Option<Vec<u8>>> {
    let dir = v.path.join(".git").join("devcmd-edit");
    fs::create_dir_all(&dir)?;
    let file_name = c.path.rsplit('/').next().unwrap_or("note.md");
    let work = dir.join(file_name);
    let base = c.record_dir.join("base");
    let base_tmp = dir.join(".base");
    fs::copy(current_file(v, c), &work)?;
    if base.exists() {
        fs::copy(&base, &base_tmp)?;
    } else {
        fs::write(&base_tmp, "")?;
    }
    let _ = Command::new("git")
        .args([
            "merge-file",
            "-L",
            &format!("current ({})", c.current_device),
            "-L",
            "base",
            "-L",
            &format!("other ({})", c.other_device),
        ])
        .arg(&work)
        .arg(&base_tmp)
        .arg(c.record_dir.join("other"))
        .status()?;
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| {
            if cfg!(windows) {
                "notepad".into()
            } else {
                "nano".into()
            }
        });
    let mut parts = editor.split_whitespace();
    let bin = parts
        .next()
        .ok_or_else(|| anyhow!("no editor configured"))?;
    let status = Command::new(bin)
        .args(parts)
        .arg(&work)
        .status()
        .with_context(|| format!("starting {bin}"))?;
    let bytes = fs::read(&work)?;
    let _ = fs::remove_dir_all(&dir);
    if !status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&bytes);
    if text
        .lines()
        .any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> "))
    {
        print!("{YELLOW}The file still contains conflict markers. Use it anyway? [y/N]{RESET} ");
        std::io::stdout().flush()?;
        let mut a = String::new();
        std::io::stdin().lock().read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            return Ok(None);
        }
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_names() {
        assert!(
            copy_name("daily/2026-12-16.md", "Laptop X", 0)
                .starts_with("daily/2026-12-16 (conflict Laptop-X ")
        );
        assert!(copy_name("img.png", "pc", 0).ends_with(").png"));
        assert!(copy_name(".hidden", "pc", 0).starts_with(".hidden (conflict"));
    }
}
