//! `devcmd devcontainer`: run the project's dev container on another
//! device's Docker engine, with the project files synced there.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::build::{self, Action, Console};
use crate::config::Config;
use crate::dockerx::Engine;

pub enum DcCmd {
    Up { rebuild: bool },
    Shell { command: Vec<String> },
    Sync,
    Down,
}

/// devcontainer.json is JSON with comments and trailing commas.
pub fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let b: Vec<char> = text.chars().collect();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match (c, b.get(i + 1)) {
            ('"', _) => {
                in_str = true;
                out.push(c);
                i += 1;
            }
            ('/', Some('/')) => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            (',', _) => {
                // Drop a trailing comma before } or ].
                let next = b[i + 1..].iter().find(|c| !c.is_whitespace());
                if !matches!(next, Some('}') | Some(']')) {
                    out.push(c);
                }
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

struct Spec {
    root: PathBuf,
    file: PathBuf,
    json: Value,
    name: String,
}

fn find_spec() -> Result<Spec> {
    let cwd = std::env::current_dir()?;
    for d in cwd.ancestors() {
        for f in [".devcontainer/devcontainer.json", ".devcontainer.json"] {
            let file = d.join(f);
            if file.is_file() {
                let text = fs::read_to_string(&file)?;
                let json: Value = serde_json::from_str(&strip_jsonc(&text))
                    .with_context(|| format!("{} is not valid JSON", file.display()))?;
                let base = d
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "project".into());
                let name = format!("devcmd-dc-{}", crate::util::slug(&base));
                return Ok(Spec {
                    root: d.to_path_buf(),
                    file,
                    json,
                    name,
                });
            }
        }
    }
    bail!("no .devcontainer/devcontainer.json here or above")
}

fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| {
                x.as_str()
                    .map(String::from)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Sends the project files to the device; its folder there.
fn sync_files(cfg: &mut Config, on: Option<&str>, root: &Path) -> Result<(String, String)> {
    std::env::set_current_dir(root)?;
    let opts = build::Opts {
        on: on.map(String::from),
        action: Action::Exec,
        release: false,
        lang: None,
        args: vec!["true".into()],
    };
    let p = build::prepare(&opts)?;
    let target = build::choose_target(cfg, on, None)?;
    let dir = Mutex::new(String::new());
    let code = build::run_on(
        &target,
        &p,
        &opts,
        &Console::Tagged(format!("\x1b[36m{} │", target.name)),
        &|d| *dir.lock().unwrap() = d.to_string(),
    )?;
    if code != 0 {
        bail!("syncing the project to {} failed", target.name);
    }
    let d = dir.into_inner().unwrap();
    if d.is_empty() {
        bail!(
            "{} runs an older devcmd – update it (devcmd update --all)",
            target.name
        );
    }
    Ok((target.slug, d))
}

pub fn run(on: Option<String>, cmd: DcCmd) -> Result<()> {
    let mut cfg = Config::load()?;
    let spec = find_spec()?;
    let device = on
        .clone()
        .or_else(|| (cfg.peers.len() == 1).then(|| cfg.peers[0].slug.clone()))
        .ok_or_else(|| anyhow!("which device? --on <device>"))?;
    let engine = Engine::open(&cfg, Some(&device))?;
    let folder = spec
        .json
        .get("workspaceFolder")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| {
            format!(
                "/workspaces/{}",
                spec.root
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            )
        });
    let user = spec
        .json
        .get("remoteUser")
        .or_else(|| spec.json.get("containerUser"))
        .and_then(Value::as_str)
        .map(String::from);
    let exists = || {
        engine
            .docker()
            .args(["container", "inspect", &spec.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    match cmd {
        DcCmd::Down => {
            let st = engine
                .docker()
                .args(["rm", "-f", &spec.name])
                .stdout(Stdio::null())
                .status()?;
            if !st.success() {
                bail!("removing {} failed", spec.name);
            }
            println!("\x1b[32m✓\x1b[0m {} removed on {}", spec.name, engine.name);
        }
        DcCmd::Sync => {
            sync_files(&mut cfg, Some(&device), &spec.root)?;
            println!(
                "\x1b[32m✓\x1b[0m project files synced to {} – the container sees them at {folder}",
                engine.name
            );
        }
        DcCmd::Shell { command } => {
            if !exists() {
                bail!("not running – devcmd devcontainer up --on {device}");
            }
            let mut c = engine.docker();
            c.args(["exec", "-it", "-w", &folder]);
            if let Some(u) = &user {
                c.args(["-u", u]);
            }
            c.arg(&spec.name);
            if command.is_empty() {
                c.args([
                    "sh",
                    "-c",
                    "command -v bash >/dev/null && exec bash -l || exec sh -l",
                ]);
            } else {
                c.args(&command);
            }
            let st = c.status()?;
            std::process::exit(st.code().unwrap_or(0));
        }
        DcCmd::Up { rebuild } => {
            if spec.json.get("dockerComposeFile").is_some() {
                bail!(
                    "compose-based dev containers: use devcmd compose --on {device} up -d with the compose file"
                );
            }
            if exists() {
                if !rebuild {
                    println!(
                        "\x1b[32m●\x1b[0m {} already runs on {} – devcmd devcontainer shell (or up --rebuild)",
                        spec.name, engine.name
                    );
                    return Ok(());
                }
                let _ = engine
                    .docker()
                    .args(["rm", "-f", &spec.name])
                    .stdout(Stdio::null())
                    .status();
            }
            let (_, remote_dir) = sync_files(&mut cfg, Some(&device), &spec.root)?;
            // The image: given, or built from the Dockerfile (context sent from here).
            let image = match spec.json.get("image").and_then(Value::as_str) {
                Some(i) => i.to_string(),
                None => {
                    let b = spec.json.get("build").ok_or_else(|| {
                        anyhow!("{} has neither image nor build", spec.file.display())
                    })?;
                    let base = spec.file.parent().unwrap_or(&spec.root);
                    let dockerfile = base.join(
                        b.get("dockerfile")
                            .or_else(|| b.get("dockerFile"))
                            .and_then(Value::as_str)
                            .unwrap_or("Dockerfile"),
                    );
                    let context =
                        base.join(b.get("context").and_then(Value::as_str).unwrap_or("."));
                    let tag = format!("{}:latest", spec.name);
                    eprintln!("\x1b[1;34m▶\x1b[0m building {tag} on {}", engine.name);
                    let mut c = engine.docker();
                    c.args(["build", "-t", &tag, "-f"]).arg(&dockerfile);
                    for (k, v) in b
                        .get("args")
                        .and_then(Value::as_object)
                        .into_iter()
                        .flatten()
                    {
                        c.args([
                            "--build-arg",
                            &format!("{k}={}", v.as_str().unwrap_or_default()),
                        ]);
                    }
                    c.arg(&context);
                    if !c.status()?.success() {
                        bail!("docker build failed");
                    }
                    tag
                }
            };
            let mut c = engine.docker();
            c.args([
                "run",
                "-d",
                "--name",
                &spec.name,
                "--label",
                "devcmd.devcontainer=1",
                "-v",
                &format!("{remote_dir}:{folder}"),
                "-w",
                &folder,
            ]);
            for (k, v) in spec
                .json
                .get("containerEnv")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                c.args(["-e", &format!("{k}={}", v.as_str().unwrap_or_default())]);
            }
            let ports: Vec<String> = strings(spec.json.get("forwardPorts"))
                .into_iter()
                .filter(|p| p.parse::<u16>().is_ok())
                .collect();
            for p in &ports {
                // Only on the device's localhost: reached through devcmd forward.
                c.args(["-p", &format!("127.0.0.1:{p}:{p}")]);
            }
            for a in strings(spec.json.get("runArgs")) {
                c.arg(a);
            }
            c.args([
                "--entrypoint",
                "sh",
                &image,
                "-c",
                "trap 'exit 0' TERM INT; while :; do sleep 3600 & wait $!; done",
            ]);
            eprintln!(
                "\x1b[1;34m▶\x1b[0m starting {} ({image}) on {}",
                spec.name, engine.name
            );
            let out = c.stdin(Stdio::null()).output()?;
            if !out.status.success() {
                bail!(
                    "docker run failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            for key in ["onCreateCommand", "postCreateCommand", "postStartCommand"] {
                let cmd = match spec.json.get(key) {
                    Some(Value::String(s)) => vec!["sh".to_string(), "-c".into(), s.clone()],
                    Some(Value::Array(_)) => strings(spec.json.get(key)),
                    Some(Value::Object(m)) => vec![
                        "sh".into(),
                        "-c".into(),
                        m.values()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" && "),
                    ],
                    _ => continue,
                };
                eprintln!("\x1b[2m  {key}: {}\x1b[0m", cmd.join(" "));
                let mut e = engine.docker();
                e.args(["exec", "-w", &folder]);
                if let Some(u) = &user {
                    e.args(["-u", u]);
                }
                e.arg(&spec.name).args(&cmd);
                if !e.status()?.success() {
                    eprintln!("\x1b[33m!\x1b[0m {key} failed");
                }
            }
            println!(
                "\x1b[32m✓\x1b[0m {} runs on {} – project at {folder}",
                spec.name, engine.name
            );
            println!("  shell:   devcmd devcontainer shell --on {device}");
            println!("  files:   edit here, then devcmd devcontainer sync --on {device}");
            if !ports.is_empty() {
                println!(
                    "  ports:   devcmd forward --on {device} {}",
                    ports.join(" ")
                );
            }
            println!("  stop:    devcmd devcontainer down --on {device}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc() {
        let t =
            "{\n // comment\n \"image\": \"x//y\", /* block */ \"forwardPorts\": [3000, 5432,],\n}";
        let v: Value = serde_json::from_str(&strip_jsonc(t)).unwrap();
        assert_eq!(v["image"], "x//y");
        assert_eq!(strings(v.get("forwardPorts")), vec!["3000", "5432"]);
    }
}
