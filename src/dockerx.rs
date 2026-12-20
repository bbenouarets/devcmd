//! Docker across devices: `devcmd image push|pull` (images without a
//! registry) and `devcmd db dump|restore|copy` (database snapshots).

use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::config::Config;
use crate::tunnel::{DockerProxy, docker_sock_path};

/// The Docker engine of this device or of a paired one.
pub struct Engine {
    pub name: String,
    /// `unix://…` for a paired device; None: the local engine.
    host: Option<String>,
    _proxy: Option<DockerProxy>,
}

impl Engine {
    /// `None`, "this", "local" or the device name: this device.
    pub fn open(cfg: &Config, device: Option<&str>) -> Result<Engine> {
        let is_self = |s: &str| {
            ["self", "this", "local"].contains(&s)
                || s.eq_ignore_ascii_case(&cfg.device_name())
                || s.eq_ignore_ascii_case(&crate::util::slug(&cfg.device_name()))
        };
        let Some(d) = device.filter(|d| !is_self(d)) else {
            return Ok(Engine {
                name: cfg.device_name(),
                host: None,
                _proxy: None,
            });
        };
        let p = cfg
            .peer(d)
            .ok_or_else(|| anyhow!("'{d}' is not paired – see `devcmd devices`"))?;
        let path = docker_sock_path(&p.slug);
        // The service may already serve it (`devcmd docker connect`).
        let alive = std::os::unix::net::UnixStream::connect(&path).is_ok();
        let proxy = if alive {
            None
        } else {
            Some(DockerProxy::start(&p.slug)?)
        };
        Ok(Engine {
            name: p.name.clone(),
            host: Some(format!("unix://{}", path.display())),
            _proxy: proxy,
        })
    }

    pub fn docker(&self) -> Command {
        let mut c = Command::new("docker");
        if let Some(h) = &self.host {
            c.args(["-H", h]);
        }
        c
    }

    pub(crate) fn output(&self, args: &[&str]) -> Result<String> {
        let out = self
            .docker()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .context("docker is not installed here")?;
        if !out.status.success() {
            bail!(
                "{} ({}): {}",
                args.join(" "),
                self.name,
                String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .trim_start_matches("Error response from daemon: ")
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// "device:name" or "name" (this device).
fn split_target(s: &str) -> (Option<&str>, &str) {
    match s.split_once(':') {
        Some((d, n)) if !d.is_empty() && !n.is_empty() && !n.contains('/') => (Some(d), n),
        _ => (None, s),
    }
}

/// Pipes `docker save` from one engine into `docker load` on another.
fn transfer(from: &Engine, to: &Engine, image: &str) -> Result<()> {
    let size: u64 = from
        .output(&["image", "inspect", "--format", "{{.Size}}", image])
        .map_err(|_| anyhow!("{image} does not exist on {}", from.name))?
        .parse()
        .unwrap_or(0);
    eprintln!(
        "\x1b[1;34m▶\x1b[0m {image} \x1b[2m({})\x1b[0m: {} → {}",
        crate::sysinfo::human_bytes(size),
        from.name,
        to.name
    );
    let mut save = from
        .docker()
        .args(["save", image])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut load = to
        .docker()
        .args(["load"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut src = save.stdout.take().unwrap();
    let mut dst = load.stdin.take().unwrap();
    let started = std::time::Instant::now();
    let mut buf = vec![0u8; 1 << 20];
    let mut sent = 0u64;
    let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])
            .context("the receiving engine stopped reading")?;
        sent += n as u64;
        if tty {
            eprint!(
                "\r  {} sent \x1b[2m({:.1} MB/s)\x1b[0m   ",
                crate::sysinfo::human_bytes(sent),
                sent as f64 / 1e6 / started.elapsed().as_secs_f64().max(0.01)
            );
        }
    }
    drop(dst);
    if tty {
        eprintln!();
    }
    let s = save.wait_with_output()?;
    let l = load.wait_with_output()?;
    if !s.status.success() {
        bail!("docker save: {}", String::from_utf8_lossy(&s.stderr).trim());
    }
    if !l.status.success() {
        bail!(
            "docker load on {}: {}",
            to.name,
            String::from_utf8_lossy(&l.stderr).trim()
        );
    }
    eprintln!(
        "\x1b[32m✓\x1b[0m {} on {} \x1b[2m({:.0}s)\x1b[0m",
        String::from_utf8_lossy(&l.stdout).trim(),
        to.name,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

/// `devcmd image push <image…> --to D` / `pull --from D`.
pub fn image(push: bool, images: Vec<String>, device: String) -> Result<()> {
    let cfg = Config::load()?;
    let local = Engine::open(&cfg, None)?;
    let remote = Engine::open(&cfg, Some(&device))?;
    for img in &images {
        if push {
            transfer(&local, &remote, img)?
        } else {
            transfer(&remote, &local, img)?
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Db {
    Postgres,
    Mysql,
    Mongo,
}

fn detect(e: &Engine, container: &str) -> Result<Db> {
    let image = e
        .output(&["inspect", "--format", "{{.Config.Image}}", container])
        .map_err(|_| anyhow!("no container {container} on {}", e.name))?
        .to_lowercase();
    if [
        "postgres",
        "postgis",
        "timescale",
        "pgvector",
        "supabase/postgres",
    ]
    .iter()
    .any(|k| image.contains(k))
    {
        Ok(Db::Postgres)
    } else if image.contains("mysql") || image.contains("mariadb") || image.contains("percona") {
        Ok(Db::Mysql)
    } else if image.contains("mongo") {
        Ok(Db::Mongo)
    } else {
        bail!("{container} runs {image} – db supports PostgreSQL, MySQL/MariaDB and MongoDB images")
    }
}

/// The shell commands (inside the container) that dump and restore.
fn commands(db: Db, database: Option<&str>) -> (String, String) {
    let q = |s: &str| crate::build::sh_quote(s);
    match (db, database) {
        (Db::Postgres, None) => (
            "pg_dumpall -U \"${POSTGRES_USER:-postgres}\" --clean --if-exists".into(),
            "psql -q -v ON_ERROR_STOP=0 -U \"${POSTGRES_USER:-postgres}\" -d postgres >/dev/null"
                .into(),
        ),
        (Db::Postgres, Some(d)) => (
            format!(
                "pg_dump -U \"${{POSTGRES_USER:-postgres}}\" --clean --if-exists --create -d {}",
                q(d)
            ),
            "psql -q -U \"${POSTGRES_USER:-postgres}\" -d postgres >/dev/null".into(),
        ),
        (Db::Mysql, d) => {
            let pass = "P=${MYSQL_ROOT_PASSWORD:-$MARIADB_ROOT_PASSWORD}; ";
            let what = d
                .map(|d| format!("--databases {}", q(d)))
                .unwrap_or_else(|| "--all-databases".into());
            (
                format!(
                    "{pass}D=$(command -v mysqldump || command -v mariadb-dump); \"$D\" -uroot ${{P:+-p\"$P\"}} --single-transaction --routines --events {what}"
                ),
                format!(
                    "{pass}M=$(command -v mysql || command -v mariadb); \"$M\" -uroot ${{P:+-p\"$P\"}}"
                ),
            )
        }
        (Db::Mongo, d) => {
            let auth = "A=; [ -n \"$MONGO_INITDB_ROOT_USERNAME\" ] && A=\"--username $MONGO_INITDB_ROOT_USERNAME --password $MONGO_INITDB_ROOT_PASSWORD --authenticationDatabase admin\"; ";
            let what = d.map(|d| format!(" --db {}", q(d))).unwrap_or_default();
            (
                format!("{auth}mongodump --quiet --archive $A{what}"),
                format!("{auth}mongorestore --quiet --archive --drop $A"),
            )
        }
    }
}

fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (d, h) = crate::util::local_datetime(now);
    format!("{}-{}", d.replace('-', ""), h.replace(':', ""))
}

/// Streams `docker exec <container> sh -c <cmd>` stdout into `w`.
fn dump_into(e: &Engine, container: &str, cmd: &str, w: &mut dyn Write) -> Result<u64> {
    let mut child = e
        .docker()
        .args(["exec", container, "sh", "-c", cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut out = child.stdout.take().unwrap();
    let n = std::io::copy(&mut out, w)?;
    let res = child.wait_with_output()?;
    if !res.status.success() {
        bail!(
            "dump on {} failed: {}",
            e.name,
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    Ok(n)
}

fn restore_from(e: &Engine, container: &str, cmd: &str, r: &mut dyn Read) -> Result<()> {
    let mut child = e
        .docker()
        .args(["exec", "-i", container, "sh", "-c", cmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    std::io::copy(r, &mut input).context("the database stopped reading")?;
    drop(input);
    let res = child.wait_with_output()?;
    if !res.status.success() {
        bail!(
            "restore on {} failed: {}",
            e.name,
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    Ok(())
}

pub enum DbAction {
    Dump {
        from: String,
        out: Option<PathBuf>,
    },
    Restore {
        to: String,
        file: PathBuf,
        yes: bool,
    },
    Copy {
        from: String,
        to: String,
        yes: bool,
    },
}

pub(crate) fn confirm(what: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        bail!("{what} – run again with --yes");
    }
    eprint!("{what}. Continue? [y/N] ");
    let mut l = String::new();
    std::io::stdin().read_line(&mut l)?;
    if !matches!(l.trim(), "y" | "Y" | "yes" | "j" | "ja") {
        bail!("cancelled");
    }
    Ok(())
}

pub fn db(action: DbAction, database: Option<String>) -> Result<()> {
    let cfg = Config::load()?;
    match action {
        DbAction::Dump { from, out } => {
            let (dev, c) = split_target(&from);
            let e = Engine::open(&cfg, dev)?;
            let kind = detect(&e, c)?;
            let ext = if kind == Db::Mongo { "archive" } else { "sql" };
            let path = out.unwrap_or_else(|| {
                PathBuf::from(format!(
                    "{}-{c}-{}.{ext}",
                    crate::util::slug(&e.name),
                    stamp()
                ))
            });
            let mut f = File::create(&path).with_context(|| path.display().to_string())?;
            let n = dump_into(&e, c, &commands(kind, database.as_deref()).0, &mut f).inspect_err(
                |_| {
                    let _ = std::fs::remove_file(&path);
                },
            )?;
            eprintln!(
                "\x1b[32m✓\x1b[0m {c} on {} → {} \x1b[2m({})\x1b[0m",
                e.name,
                path.display(),
                crate::sysinfo::human_bytes(n)
            );
        }
        DbAction::Restore { to, file, yes } => {
            let (dev, c) = split_target(&to);
            let e = Engine::open(&cfg, dev)?;
            let kind = detect(&e, c)?;
            confirm(
                &format!(
                    "This replaces the data of {c} on {} with {}",
                    e.name,
                    file.display()
                ),
                yes,
            )?;
            let mut f = File::open(&file).with_context(|| file.display().to_string())?;
            restore_from(&e, c, &commands(kind, database.as_deref()).1, &mut f)?;
            eprintln!(
                "\x1b[32m✓\x1b[0m {} restored into {c} on {}",
                file.display(),
                e.name
            );
        }
        DbAction::Copy { from, to, yes } => {
            let (fd, fc) = split_target(&from);
            let (td, tc) = split_target(&to);
            let src = Engine::open(&cfg, fd)?;
            let dst = Engine::open(&cfg, td)?;
            let (a, b) = (detect(&src, fc)?, detect(&dst, tc)?);
            if a != b {
                bail!("{fc} and {tc} run different databases");
            }
            confirm(
                &format!(
                    "This replaces the data of {tc} on {} with {fc} from {}",
                    dst.name, src.name
                ),
                yes,
            )?;
            // Through a temporary file: the dump must be complete before anything is replaced.
            let tmp = std::env::temp_dir().join(format!("devcmd-db-{}.dump", std::process::id()));
            let res = (|| {
                let mut f = File::create(&tmp)?;
                let n = dump_into(&src, fc, &commands(a, database.as_deref()).0, &mut f)?;
                drop(f);
                eprintln!(
                    "  dumped {} from {fc} on {}",
                    crate::sysinfo::human_bytes(n),
                    src.name
                );
                restore_from(
                    &dst,
                    tc,
                    &commands(b, database.as_deref()).1,
                    &mut File::open(&tmp)?,
                )
            })();
            let _ = std::fs::remove_file(&tmp);
            res?;
            eprintln!(
                "\x1b[32m✓\x1b[0m {fc} ({}) copied into {tc} ({})",
                src.name, dst.name
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_and_commands() {
        assert_eq!(split_target("mac:db"), (Some("mac"), "db"));
        assert_eq!(split_target("db"), (None, "db"));
        let (d, r) = commands(Db::Postgres, Some("app"));
        assert!(d.contains("pg_dump") && d.contains("-d app") && r.contains("psql"));
        assert!(commands(Db::Mysql, None).0.contains("--all-databases"));
    }
}
