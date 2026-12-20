//! `devcmd up` / `devcmd down`: a project's environment from `.devcmd.toml` –
//! the compose stack on a device, its ports forwarded here and its logs
//! followed, with one command.
//!
//! ```toml
//! device = "workstation"          # where it runs (default: this device)
//! ports = ["5432", "8080:80"]     # forwarded to localhost (LOCAL:REMOTE)
//! logs = ["compose:api", "docker:redis", "unit:nginx"]
//!
//! [compose]
//! file = "compose.yaml"           # default: docker compose finds it
//! services = ["db", "api"]        # default: all
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

pub const FILE: &str = ".devcmd.toml";

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    /// Device that runs the stack; None or "local": this device.
    pub device: Option<String>,
    /// Ports to forward: `5432` or `15432:5432`.
    pub ports: Vec<String>,
    /// Logs to follow: `compose:<service>`, `docker:<container>`, `unit:<service>`, `devcmd`.
    pub logs: Vec<String>,
    pub compose: Option<Compose>,
    /// The dev server for `devcmd dev`: `dev = "pnpm dev"` or `[dev] command, ports`.
    pub dev: Option<Dev>,
}

/// `dev = "pnpm dev"` or a table with the command and the ports to forward.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Dev {
    Command(String),
    Full {
        command: String,
        #[serde(default)]
        ports: Vec<u16>,
    },
}

impl Dev {
    pub fn command(&self) -> &str {
        match self {
            Dev::Command(c) | Dev::Full { command: c, .. } => c,
        }
    }
    pub fn ports(&self) -> &[u16] {
        match self {
            Dev::Command(_) => &[],
            Dev::Full { ports, .. } => ports,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Compose {
    pub file: Option<String>,
    pub services: Vec<String>,
}

pub fn parse(text: &str) -> Result<Profile> {
    let p: Profile = toml::from_str(text).map_err(|e| anyhow!("{FILE}: {e}"))?;
    for s in &p.ports {
        crate::tunnel::parse_forward(s).with_context(|| format!("{FILE}: ports"))?;
    }
    Ok(p)
}

/// The folder with `.devcmd.toml`, from `start` upwards.
pub fn find(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|d| d.join(FILE).is_file())
        .map(Path::to_path_buf)
}

pub fn load(dir: &Path) -> Result<Profile> {
    let text = std::fs::read_to_string(dir.join(FILE))
        .with_context(|| format!("{}", dir.join(FILE).display()))?;
    parse(&text)
}

/// Compose project name: the folder's name (compose wants it in lower case).
pub fn project_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| crate::util::slug(&n.to_string_lossy()).to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "devcmd".into())
}

/// `docker compose -p <name> [-f file] <args>` for `dir`.
pub fn compose_command(dir: &Path, file: Option<&str>, args: &[String]) -> Vec<String> {
    let mut full = vec!["docker".to_string(), "compose".to_string()];
    if !args
        .iter()
        .any(|a| a == "-p" || a.starts_with("--project-name"))
    {
        full.extend(["-p".to_string(), project_name(dir)]);
    }
    if let Some(f) = file {
        full.extend(["-f".to_string(), f.to_string()]);
    }
    full.extend(args.iter().cloned());
    full
}

/// `compose:api` → `docker:<project>-api-1`; others unchanged.
fn log_source(dir: &Path, spec: &str) -> String {
    match spec.strip_prefix("compose:") {
        Some(service) => format!("docker:{}-{service}-1", project_name(dir)),
        None => spec.to_string(),
    }
}

fn is_local(device: Option<&str>) -> bool {
    device.is_none_or(|d| d.is_empty() || d == "local")
}

/// Runs docker compose with `args` here or on `device` (the project is sent first).
fn compose(dir: &Path, device: Option<&str>, file: Option<&str>, args: &[String]) -> Result<i32> {
    let full = compose_command(dir, file, args);
    if is_local(device) {
        let status = Command::new(&full[0])
            .args(&full[1..])
            .current_dir(dir)
            .status()
            .context("docker is not installed here")?;
        return Ok(status.code().unwrap_or(1));
    }
    std::env::set_current_dir(dir)?;
    crate::build::run(crate::build::Opts {
        on: device.map(String::from),
        action: crate::build::Action::Exec,
        release: false,
        lang: None,
        args: full,
    })
}

pub struct Opts {
    pub on: Option<String>,
    pub init: bool,
    pub force: bool,
    /// Start the stack and forward, but do not follow the logs.
    pub no_logs: bool,
}

/// `devcmd up`
pub fn up(o: Opts) -> Result<()> {
    let cwd = std::env::current_dir()?;
    if o.init {
        return init(&cwd, o.force);
    }
    let dir = find(&cwd).ok_or_else(|| {
        anyhow!("no {FILE} in this folder or above – devcmd up --init writes one")
    })?;
    let p = load(&dir)?;
    let device = o.on.clone().or(p.device.clone());
    let local = is_local(device.as_deref());
    let where_ = if local {
        "this device".to_string()
    } else {
        device.clone().unwrap_or_default()
    };

    // 1. The compose stack.
    if let Some(c) = &p.compose {
        println!("\x1b[1m▶ compose up\x1b[0m on {where_}");
        let mut args = vec!["up".to_string(), "-d".to_string()];
        args.extend(c.services.iter().cloned());
        let code = compose(&dir, device.as_deref(), c.file.as_deref(), &args)?;
        if code != 0 {
            bail!("docker compose up failed (exit code {code})");
        }
    }

    // 2. Ports.
    let mut waits = Vec::new();
    if !p.ports.is_empty() {
        if local {
            for s in &p.ports {
                let (_, remote) = crate::tunnel::parse_forward(s)?;
                println!("\x1b[32m●\x1b[0m localhost:{remote} (runs here)");
            }
        } else {
            waits = crate::tunnel::start_forwards(device.clone(), &p.ports)?;
        }
    }

    // 3. Logs.
    let logs: Vec<String> = p.logs.iter().map(|l| log_source(&dir, l)).collect();
    if !logs.is_empty() && !o.no_logs {
        println!(
            "\x1b[2mFollowing {} – Ctrl-C ends this (and the forwards); devcmd down stops the stack.\x1b[0m",
            logs.join(", ")
        );
        let on = if local { None } else { device.clone() };
        let threads: Vec<_> = logs
            .into_iter()
            .map(|source| {
                let on = on.clone();
                std::thread::spawn(move || {
                    if let Err(e) = crate::logs::run(crate::logs::Opts {
                        source: Some(source.clone()),
                        on,
                        follow: true,
                        lines: 20,
                        list: false,
                    }) {
                        eprintln!("\x1b[33m!\x1b[0m {source}: {e:#}");
                    }
                })
            })
            .collect();
        for t in threads {
            let _ = t.join();
        }
    } else if !waits.is_empty() {
        println!("\x1b[2mCtrl-C ends the forwards; devcmd down stops the stack.\x1b[0m");
    } else {
        println!("\x1b[32m✓\x1b[0m up · devcmd down stops it");
        return Ok(());
    }
    for w in waits {
        let _ = w.join();
    }
    Ok(())
}

/// `devcmd down`: stops the compose stack of the profile.
pub fn down(on: Option<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let dir = find(&cwd).ok_or_else(|| anyhow!("no {FILE} in this folder or above"))?;
    let p = load(&dir)?;
    let Some(c) = &p.compose else {
        bail!("{FILE} has no [compose] stack to stop")
    };
    let device = on.or(p.device.clone());
    let code = compose(
        &dir,
        device.as_deref(),
        c.file.as_deref(),
        &["down".to_string()],
    )?;
    if code != 0 {
        bail!("docker compose down failed (exit code {code})");
    }
    Ok(())
}

const COMPOSE_FILES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yml",
    "docker-compose.yaml",
];

/// Services and published host ports of a compose file – a simple line scan,
/// good enough for a starting point.
pub fn scan_compose(text: &str) -> (Vec<String>, Vec<u16>) {
    let mut services = Vec::new();
    let mut ports = Vec::new();
    let mut in_services = false;
    let mut in_ports = false;
    let mut svc_indent = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if indent == 0 {
            in_services = trimmed.starts_with("services:");
            in_ports = false;
            svc_indent = None;
            continue;
        }
        if !in_services {
            continue;
        }
        let svc_indent = *svc_indent.get_or_insert(indent);
        if indent == svc_indent {
            if let Some(name) = trimmed.strip_suffix(':') {
                services.push(name.trim_matches(['"', '\'']).to_string());
            }
            in_ports = false;
            continue;
        }
        if trimmed.starts_with("ports:") {
            in_ports = true;
            continue;
        }
        if in_ports {
            if let Some(item) = trimmed.strip_prefix('-') {
                // "8080:80", "127.0.0.1:5432:5432", "5432", "5432:5432/tcp"
                let item = item.trim().trim_matches(['"', '\'']);
                let item = item.split('/').next().unwrap_or(item);
                let parts: Vec<&str> = item.split(':').collect();
                let host = match parts.len() {
                    1 => parts[0],
                    2 => parts[0],
                    _ => parts[parts.len() - 2],
                };
                if let Ok(p) = host.parse::<u16>()
                    && !ports.contains(&p)
                {
                    ports.push(p);
                }
            } else if !trimmed.starts_with('-') {
                in_ports = false;
            }
        }
    }
    (services, ports)
}

/// `devcmd up --init`: a commented starting point.
fn init(dir: &Path, force: bool) -> Result<()> {
    let path = dir.join(FILE);
    if path.exists() && !force {
        bail!("{} exists already (--force overwrites it)", path.display());
    }
    let compose = COMPOSE_FILES.iter().find(|f| dir.join(f).is_file());
    let (services, ports) = compose
        .and_then(|f| std::fs::read_to_string(dir.join(f)).ok())
        .map(|t| scan_compose(&t))
        .unwrap_or_default();
    let mut s =
        String::from("# devcmd up: starts this project's environment (devcmd down stops it).\n\n");
    s.push_str("# Where it runs – a paired device that accepts builds (default: this device).\n");
    s.push_str("# device = \"workstation\"\n\n");
    s.push_str("# Ports forwarded to localhost here: \"5432\" or \"LOCAL:REMOTE\".\n");
    if ports.is_empty() {
        s.push_str("ports = []\n\n");
    } else {
        s.push_str(&format!(
            "ports = [{}]\n\n",
            ports
                .iter()
                .map(|p| format!("\"{p}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    s.push_str(
        "# Logs to follow: \"compose:<service>\", \"docker:<container>\", \"unit:<service>\".\n",
    );
    match services.first() {
        Some(svc) => s.push_str(&format!("logs = [\"compose:{svc}\"]\n")),
        None => s.push_str("logs = []\n"),
    }
    s.push_str("\n# The dev server for `devcmd dev --on <device>` (default: detected – the dev script of\n# package.json, Django, Rails, Go with Air). With ports: dev = { command = \"pnpm dev\", ports = [3000] }\n# dev = \"pnpm dev\"\n");
    if let Some(f) = compose {
        s.push_str("\n[compose]\n");
        s.push_str(&format!("file = \"{f}\"\n"));
        s.push_str(&format!(
            "# Only some services (default: all): {}\n",
            services
                .iter()
                .map(|x| format!("\"{x}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        s.push_str("services = []\n");
    } else {
        s.push_str("\n# A compose stack to start:\n# [compose]\n# file = \"compose.yaml\"\n# services = [\"db\"]\n");
    }
    parse(&s).context("generated file does not parse")?;
    std::fs::write(&path, s)?;
    println!(
        "\x1b[32m✓\x1b[0m {} written{} – edit it, then: devcmd up",
        path.display(),
        compose.map(|f| format!(" from {f}")).unwrap_or_default()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_profile() {
        let p = parse("device = \"ws\"\nports = [\"5432\", \"8080:80\"]\nlogs = [\"compose:api\"]\n[compose]\nfile = \"c.yaml\"\nservices = [\"db\"]\n").unwrap();
        assert_eq!(p.device.as_deref(), Some("ws"));
        assert_eq!(p.ports, vec!["5432", "8080:80"]);
        assert_eq!(p.compose.unwrap().services, vec!["db"]);
        assert!(parse("ports = [\"x\"]").is_err());
        let p = parse("dev = \"pnpm dev\"").unwrap();
        assert_eq!(p.dev.as_ref().map(|d| d.command()), Some("pnpm dev"));
        let p = parse("[dev]\ncommand = \"bin/dev\"\nports = [3000]").unwrap();
        assert_eq!(p.dev.as_ref().map(|d| d.ports().to_vec()), Some(vec![3000]));
        assert!(parse("unknown = 1").is_err());
        assert_eq!(parse("").unwrap(), Profile::default());
    }

    #[test]
    fn compose_scan() {
        let yaml = "services:\n  db:\n    image: postgres\n    ports:\n      - \"5432:5432\"\n  api:\n    build: .\n    ports:\n      - 127.0.0.1:8080:80\n      - 9000\n    environment:\n      - A=1\nvolumes:\n  data:\n";
        let (s, p) = scan_compose(yaml);
        assert_eq!(s, vec!["db", "api"]);
        assert_eq!(p, vec![5432, 8080, 9000]);
    }

    #[test]
    fn sources_and_commands() {
        let dir = Path::new("/x/My App");
        assert_eq!(log_source(dir, "compose:api"), "docker:my-app-api-1");
        assert_eq!(log_source(dir, "unit:nginx"), "unit:nginx");
        assert_eq!(
            compose_command(dir, Some("c.yaml"), &["up".into()]),
            vec!["docker", "compose", "-p", "my-app", "-f", "c.yaml", "up"]
        );
    }

    #[test]
    fn init_writes_parsable_file() {
        let dir = std::env::temp_dir().join(format!("devcmd-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("compose.yaml"),
            "services:\n  db:\n    ports:\n      - \"5432:5432\"\n",
        )
        .unwrap();
        init(&dir, false).unwrap();
        let p = load(&dir).unwrap();
        assert_eq!(p.ports, vec!["5432"]);
        assert_eq!(p.logs, vec!["compose:db"]);
        assert!(init(&dir, false).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
