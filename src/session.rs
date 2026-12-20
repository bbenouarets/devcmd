//! `devcmd session --to <device>`: hands a tmux (or zellij) session over to
//! another device – the same windows in the same folders, each pane with its
//! scrollback. Uses the shell share of the target device.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;

pub struct SessionOpts {
    pub to: Option<String>,
    pub session: Option<String>,
    pub lines: usize,
    pub no_attach: bool,
    pub kill: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    pub window: String,
    pub window_name: String,
    pub pane: String,
    pub path: String,
    pub layout: String,
}

/// Single-quotes for sh.
pub fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A local path as it is likely called on the other device: below the home
/// folder relative to its home, otherwise its home.
pub fn remote_path(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if path == home {
        return "$HOME".into();
    }
    match path.strip_prefix(&format!("{home}/")) {
        Some(rel) => format!("\"$HOME\"/{}", sq(rel)),
        None => "$HOME".into(),
    }
}

fn tmux(args: &[&str]) -> Result<String> {
    let o = Command::new("tmux")
        .args(args)
        .output()
        .context("tmux not found")?;
    if !o.status.success() {
        bail!(
            "tmux {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

pub fn parse_panes(text: &str) -> Vec<Pane> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 5).then(|| Pane {
                window: f[0].into(),
                window_name: f[1].into(),
                pane: f[2].into(),
                path: f[3].into(),
                layout: f[4].into(),
            })
        })
        .collect()
}

/// The shell script that rebuilds the session on the other device.
pub fn tmux_script(name: &str, panes: &[Pane], history: &[String], home: &str) -> String {
    let mut s = String::from(
        "set -e\ncommand -v tmux >/dev/null || { echo 'tmux is not installed on this device' >&2; exit 3; }\n",
    );
    s.push_str(&format!("N={}\n", sq(name)));
    s.push_str("if tmux has-session -t \"=$N\" 2>/dev/null; then echo \"a session $N already exists here\" >&2; exit 4; fi\n");
    s.push_str(
        "D=\"${XDG_CACHE_HOME:-$HOME/.cache}/devcmd/session/$N\"; rm -rf \"$D\"; mkdir -p \"$D\"\n",
    );
    for (i, h) in history.iter().enumerate() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(h);
        s.push_str(&format!(
            "printf %s {} | (base64 -d 2>/dev/null || base64 -D) > \"$D/{i}\"\n",
            sq(&b64)
        ));
    }
    let mut last_window: Option<&str> = None;
    let mut layout = "";
    for (i, p) in panes.iter().enumerate() {
        let dir = remote_path(&p.path, home);
        // Show the old scrollback, then a normal shell.
        let cmd = format!(
            "\"cat \\\"$D/{i}\\\" 2>/dev/null; rm -f \\\"$D/{i}\\\"; exec \\\"\\${{SHELL:-/bin/sh}}\\\" -l\""
        );
        s.push_str(&format!("[ -d {dir} ] && C={dir} || C=\"$HOME\"\n"));
        match last_window {
            None => s.push_str(&format!(
                "tmux new-session -d -s \"$N\" -n {} -c \"$C\" -x 200 -y 50 {cmd}\n",
                sq(&p.window_name)
            )),
            Some(w) if w == p.window => {
                s.push_str(&format!("tmux split-window -t \"=$N:\" -c \"$C\" {cmd}\n"));
                // Keep room for further splits.
                s.push_str("tmux select-layout -t \"=$N:\" tiled >/dev/null\n");
            }
            Some(_) => {
                // The finished window gets its original arrangement back.
                s.push_str(&format!(
                    "tmux select-layout -t \"=$N:\" {} >/dev/null 2>&1 || true\n",
                    sq(layout)
                ));
                s.push_str(&format!(
                    "tmux new-window -t \"=$N:\" -n {} -c \"$C\" {cmd}\n",
                    sq(&p.window_name)
                ));
            }
        }
        last_window = Some(&p.window);
        layout = &p.layout;
    }
    s.push_str(&format!(
        "tmux select-layout -t \"=$N:\" {} >/dev/null 2>&1 || true\n",
        sq(layout)
    ));
    s.push_str("tmux select-window -t \"=$N:^\" 2>/dev/null || true\necho ok\n");
    s
}

pub fn run(o: SessionOpts) -> Result<()> {
    let cfg = crate::config::Config::load()?;
    let peer = crate::transfer::pick_peer(&cfg, o.to.as_deref())?;
    let home = dirs::home_dir()
        .map(|h| h.display().to_string())
        .unwrap_or_default();
    let zellij = o.session.is_none()
        && std::env::var_os("TMUX").is_none()
        && std::env::var_os("ZELLIJ").is_some();
    if zellij {
        return zellij_handover(&peer, &home, &o);
    }
    let name = match &o.session {
        Some(n) => n.clone(),
        None if std::env::var_os("TMUX").is_some() => {
            tmux(&["display-message", "-p", "#S"])?.trim().to_string()
        }
        None => {
            let list = tmux(&["list-sessions", "-F", "#S"]).unwrap_or_default();
            let names: Vec<&str> = list.lines().collect();
            match names.as_slice() {
                [one] => one.to_string(),
                [] => bail!(
                    "no tmux or zellij session found – start devcmd session inside one, or name it: --session NAME"
                ),
                many => bail!(
                    "several tmux sessions – which one? --session {}",
                    many.join(" | --session ")
                ),
            }
        }
    };
    let panes = parse_panes(&tmux(&[
        "list-panes",
        "-s",
        "-t",
        &format!("={name}"),
        "-F",
        "#{window_index}\t#{window_name}\t#{pane_index}\t#{pane_current_path}\t#{window_layout}",
    ])?);
    if panes.is_empty() {
        bail!("tmux session {name} has no panes");
    }
    let mut history = Vec::new();
    for p in &panes {
        let target = format!("={name}:{}.{}", p.window, p.pane);
        let h = tmux(&[
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-S",
            &format!("-{}", o.lines),
            "-t",
            &target,
        ])
        .unwrap_or_default();
        history.push(trim_trailing_blank(&h));
    }
    let windows = panes
        .iter()
        .map(|p| &p.window)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    println!(
        "Handing over tmux session \x1b[1m{name}\x1b[0m to {}: {windows} window(s), {} pane(s) …",
        peer.name,
        panes.len()
    );
    let script = tmux_script(&name, &panes, &history, &home);
    run_remote_script(&peer.slug, &script)?;
    println!(
        "\x1b[32m✓\x1b[0m {name} is running on {} (with its scrollback)",
        peer.name
    );
    let away: Vec<&Pane> = panes
        .iter()
        .filter(|p| !p.path.starts_with(&home))
        .collect();
    if !away.is_empty() {
        println!(
            "  \x1b[2m{} pane(s) outside your home folder start in the home folder there\x1b[0m",
            away.len()
        );
    }
    let dirty = dirty_repos(&panes);
    if !dirty.is_empty() {
        println!(
            "  \x1b[33m!\x1b[0m uncommitted changes in {} – bring them along: devcmd handoff --to {}",
            dirty.join(", "),
            peer.slug
        );
    }
    if o.kill {
        tmux(&["kill-session", "-t", &format!("={name}")])?;
        println!("  ended the session here");
    }
    if o.no_attach || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        println!(
            "  attach there: tmux attach -t {name}   ·   from here: devcmd shell --on {} -- tmux attach -t {name}",
            peer.slug
        );
        return Ok(());
    }
    if std::env::var_os("TMUX").is_some() && !o.kill {
        println!(
            "  attach from here (nested in this tmux): devcmd shell --on {} -- tmux attach -t {name}",
            peer.slug
        );
        return Ok(());
    }
    let code = crate::tunnel::shell(
        Some(peer.slug.clone()),
        vec!["tmux".into(), "attach".into(), "-t".into(), sq(&name)],
    )?;
    std::process::exit(code);
}

fn trim_trailing_blank(s: &str) -> String {
    let mut lines: Vec<&str> = s.lines().collect();
    while lines
        .last()
        .is_some_and(|l| crate::util::strip_ansi(l).trim().is_empty())
    {
        lines.pop();
    }
    let mut out = lines.join("\r\n");
    if !out.is_empty() {
        out.push_str("\x1b[0m\r\n");
    }
    out
}

fn dirty_repos(panes: &[Pane]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for p in panes {
        let Ok(o) = Command::new("git")
            .args(["-C", &p.path, "rev-parse", "--show-toplevel"])
            .output()
        else {
            continue;
        };
        if !o.status.success() {
            continue;
        }
        let top = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if seen.contains(&top) {
            continue;
        }
        let dirty = Command::new("git")
            .args(["-C", &top, "status", "--porcelain"])
            .output()
            .map(|o| !o.stdout.is_empty())
            .unwrap_or(false);
        if dirty {
            seen.insert(top);
        }
    }
    seen.into_iter()
        .map(|t| {
            Path::new(&t)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(t)
        })
        .collect()
}

/// Runs a script through `devcmd shell` (piped: plain sh, exit code at the end).
fn run_remote_script(slug: &str, script: &str) -> Result<()> {
    let mut child = Command::new(crate::util::self_exe())
        .args(["shell", "--on", slug])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("no stdin"))?
        .write_all(script.as_bytes())?;
    let o = child.wait_with_output()?;
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    if !o.status.success() || !out.contains("ok") {
        let msg = out
            .lines()
            .filter(|l| !l.trim().is_empty() && l.trim() != "ok")
            .collect::<Vec<_>>()
            .join("\n");
        bail!(
            "{}",
            if msg.is_empty() {
                "the other device did not accept the session".to_string()
            } else {
                msg
            }
        );
    }
    Ok(())
}

/// zellij: its layout (tabs, panes, folders) moves over; zellij keeps no
/// readable scrollback per pane, so only the focused pane's screen comes along.
fn zellij_handover(peer: &crate::config::Peer, home: &str, o: &SessionOpts) -> Result<()> {
    let name = std::env::var("ZELLIJ_SESSION_NAME").unwrap_or_else(|_| "devcmd".into());
    let out = Command::new("zellij")
        .args(["action", "dump-layout"])
        .output()
        .context("zellij not found")?;
    if !out.status.success() {
        bail!(
            "zellij action dump-layout: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let layout = String::from_utf8_lossy(&out.stdout)
        .replace(&format!("\"{home}/"), "\"@@HOME@@/")
        .replace(&format!("\"{home}\""), "\"@@HOME@@\"");
    let tmp = std::env::temp_dir().join(format!("devcmd-zellij-{}.txt", std::process::id()));
    let _ = Command::new("zellij")
        .args(["action", "dump-screen", "--full"])
        .arg(&tmp)
        .status();
    let screen = std::fs::read_to_string(&tmp).unwrap_or_default();
    let _ = std::fs::remove_file(&tmp);
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let script = format!(
        "set -e\ncommand -v zellij >/dev/null || {{ echo 'zellij is not installed on this device' >&2; exit 3; }}\n\
         D=\"${{XDG_CACHE_HOME:-$HOME/.cache}}/devcmd/session/{n}\"; mkdir -p \"$D\"\n\
         printf %s {l} | (base64 -d 2>/dev/null || base64 -D) | sed \"s|@@HOME@@|$HOME|g\" > \"$D/layout.kdl\"\n\
         printf %s {s} | (base64 -d 2>/dev/null || base64 -D) > \"$D/screen.txt\"\necho ok\n",
        n = crate::util::slug(&name),
        l = sq(&b64(&layout)),
        s = sq(&b64(&screen)),
    );
    println!(
        "Handing over zellij session \x1b[1m{name}\x1b[0m to {} …",
        peer.name
    );
    run_remote_script(&peer.slug, &script)?;
    let dir = format!(
        "\"${{XDG_CACHE_HOME:-$HOME/.cache}}/devcmd/session/{}\"",
        crate::util::slug(&name)
    );
    println!(
        "\x1b[32m✓\x1b[0m layout copied; the focused pane's screen is in {dir}/screen.txt there"
    );
    let open = format!("zellij -s {} -n {dir}/layout.kdl", sq(&name));
    if o.no_attach || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        println!("  start it there: {open}");
        return Ok(());
    }
    println!(
        "  \x1b[2mzellij cannot nest – open it from a terminal outside zellij: devcmd shell --on {} -- {open}\x1b[0m",
        peer.slug
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_script() {
        assert_eq!(
            remote_path("/home/a/src/x y", "/home/a"),
            "\"$HOME\"/'src/x y'"
        );
        assert_eq!(remote_path("/home/a", "/home/a/"), "$HOME");
        assert_eq!(remote_path("/opt/x", "/home/a"), "$HOME");
        let panes = parse_panes(
            "0\tedit\t0\t/home/a/p\tlay0\n0\tedit\t1\t/home/a/p\tlay0\n1\tlogs\t0\t/tmp\tlay1\n",
        );
        assert_eq!(panes.len(), 3);
        let s = tmux_script(
            "work",
            &panes,
            &["one".into(), "two".into(), String::new()],
            "/home/a",
        );
        assert!(s.contains("new-session -d -s \"$N\" -n 'edit'"));
        assert!(s.contains("split-window"));
        assert!(s.contains("new-window -t \"=$N:\" -n 'logs'"));
    }

    #[test]
    fn script_runs_in_sh() {
        // Without tmux the script stops early with a clear message, but the syntax must be valid.
        let panes = parse_panes("0\tw\t0\t/home/a/it's\tl\n");
        let s = tmux_script("o'neil", &panes, &["x".into()], "/home/a");
        let ok = Command::new("sh").args(["-n", "-c", &s]).status().unwrap();
        assert!(ok.success());
    }
}
