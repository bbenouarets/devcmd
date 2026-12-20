//! `devcmd schedule`: devcmd commands the background service runs on a
//! schedule – nightly tests on another device, cleanup, mirror updates.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, ScheduleConfig};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunState {
    pub last: u64,
    pub code: Option<i32>,
    pub secs: u64,
}

fn dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("devcmd")
        .join("schedule")
}

pub fn load_state() -> BTreeMap<String, RunState> {
    fs::read_to_string(dir().join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(s: &BTreeMap<String, RunState>) {
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(
        dir().join("state.json"),
        serde_json::to_string_pretty(s).unwrap_or_default(),
    );
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "30m", "6h", "1d", "1w" → seconds.
pub fn parse_every(s: &str) -> Result<u64> {
    let s = s.trim();
    let i = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: u64 = s[..i]
        .parse()
        .map_err(|_| anyhow!("interval like 30m, 6h, 1d or 1w"))?;
    let mult = match &s[i..] {
        "m" | "min" => 60,
        "h" => 3600,
        "" | "d" => 86_400,
        "w" => 7 * 86_400,
        u => bail!("unknown unit '{u}' – use m, h, d or w"),
    };
    if n == 0 || n * mult < 300 {
        bail!("at least 5 minutes");
    }
    Ok(n * mult)
}

fn parse_at(s: &str) -> Result<u64> {
    let (h, m) = s
        .split_once(':')
        .ok_or_else(|| anyhow!("time like 03:00"))?;
    let (h, m): (u64, u64) = (h.parse()?, m.parse()?);
    if h > 23 || m > 59 {
        bail!("time like 03:00");
    }
    Ok(h * 3600 + m * 60)
}

/// Is `s` due at `now` (unix time; `offset`: local UTC offset in seconds)?
pub fn due(s: &ScheduleConfig, last: u64, now: u64, offset: i64) -> bool {
    match s.at.as_deref().and_then(|a| parse_at(a).ok()) {
        None => now >= last + s.every,
        Some(at) => {
            let local = now as i64 + offset;
            let midnight = local - local.rem_euclid(86_400);
            // The most recent planned time (today's, or yesterday's if not reached yet).
            let mut slot = midnight + at as i64;
            if slot > local {
                slot -= 86_400;
            }
            let slot_utc = (slot - offset) as u64;
            // Longer intervals: not before `every` (minus slack) has passed.
            last < slot_utc && now + 3600 >= last + s.every && now - slot_utc < 6 * 3600
        }
    }
}

fn human_every(secs: u64) -> String {
    match secs {
        s if s % 604_800 == 0 => format!("{}w", s / 604_800),
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s => format!("{}m", s / 60),
    }
}

/// Runs one job now: output into its log file. Exit code.
pub fn run_job(s: &ScheduleConfig) -> i32 {
    let _ = fs::create_dir_all(dir());
    let log = dir().join(format!("{}.log", crate::util::slug(&s.name)));
    let started = now();
    let out = std::process::Command::new(crate::util::self_exe())
        .args(&s.args)
        .current_dir(&s.dir)
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output();
    let (code, text) = match out {
        Ok(o) => (
            o.status.code().unwrap_or(-1),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        ),
        Err(e) => (-1, format!("cannot start devcmd: {e}\n")),
    };
    let (d, h) = crate::util::local_datetime(started);
    let mut all = fs::read_to_string(&log).unwrap_or_default();
    // Keep the log small: the last ~200 KB.
    if all.len() > 200_000 {
        all = all[all.len() - 150_000..].to_string();
    }
    all.push_str(&format!(
        "===== {d} {h} · devcmd {} · exit {code}\n{}\n",
        s.args.join(" "),
        crate::util::strip_ansi(&text)
    ));
    let _ = fs::write(&log, all);
    let mut st = load_state();
    st.insert(
        s.name.clone(),
        RunState {
            last: started,
            code: Some(code),
            secs: now() - started,
        },
    );
    save_state(&st);
    code
}

/// The service: checks every minute for due jobs.
pub fn watch(log: fn(String)) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(90));
        loop {
            let cfg = Config::load().unwrap_or_default();
            let state = load_state();
            let offset = crate::server::local_utc_offset_secs();
            for s in cfg.schedules.iter().filter(|s| !s.paused) {
                let last = state.get(&s.name).map(|r| r.last).unwrap_or(0);
                if !due(s, last, now(), offset) {
                    continue;
                }
                log(format!(
                    "schedule: {} – devcmd {}",
                    s.name,
                    s.args.join(" ")
                ));
                let code = run_job(s);
                if code == 0 {
                    log(format!("schedule: {} done", s.name));
                } else {
                    log(format!("schedule: {} failed (exit code {code})", s.name));
                    crate::notify::send(
                        &format!("{} failed", s.name),
                        &format!(
                            "devcmd {} – exit code {code}; devcmd schedule log {}",
                            s.args.join(" "),
                            s.name
                        ),
                    );
                }
            }
            std::thread::sleep(Duration::from_secs(60));
        }
    });
}

pub enum Action {
    Add {
        name: String,
        every: String,
        at: Option<String>,
        dir: Option<PathBuf>,
        args: Vec<String>,
    },
    List,
    Remove {
        name: String,
    },
    Pause {
        name: String,
        paused: bool,
    },
    Run {
        name: String,
    },
    Log {
        name: String,
    },
}

/// Pauses or resumes the job `name` (not saved).
pub fn set_paused(cfg: &mut Config, name: &str, paused: bool) -> Result<()> {
    let s = cfg
        .schedules
        .iter_mut()
        .find(|s| s.name == name)
        .ok_or_else(|| anyhow!("no scheduled job '{name}'"))?;
    s.paused = paused;
    Ok(())
}

/// Output of the last run of `name`, if it ran.
pub fn last_log(name: &str) -> Option<String> {
    let text = fs::read_to_string(dir().join(format!("{}.log", crate::util::slug(name)))).ok()?;
    Some(
        text.rfind("===== ")
            .map(|i| text[i..].to_string())
            .unwrap_or(text),
    )
}

/// "1d", "6h", … for an interval in seconds.
pub fn every_label(secs: u64) -> String {
    human_every(secs)
}

pub fn run(a: Action) -> Result<()> {
    let mut cfg = Config::load()?;
    match a {
        Action::Add {
            name,
            every,
            at,
            dir,
            args,
        } => {
            if args.is_empty() {
                bail!(
                    "which devcmd command? devcmd schedule add nightly-tests --every 1d --at 03:00 -- test --on mac"
                );
            }
            if args[0] == "devcmd" {
                bail!(
                    "give the arguments without `devcmd`: -- {}",
                    args[1..].join(" ")
                );
            }
            if [
                "shell",
                "tui",
                "debug",
                "forward",
                "expose",
                "dashboard",
                "schedule",
                "pair",
            ]
            .contains(&args[0].as_str())
            {
                bail!(
                    "`{}` is interactive or runs forever – not schedulable",
                    args[0]
                );
            }
            let every = parse_every(&every)?;
            if let Some(a) = &at {
                parse_at(a)?;
                if every < 86_400 {
                    bail!("--at needs an interval of a day or more");
                }
            }
            let dir = dir.unwrap_or(std::env::current_dir()?).canonicalize()?;
            cfg.schedules.retain(|s| s.name != name);
            cfg.schedules.push(ScheduleConfig {
                name: name.clone(),
                args: args.clone(),
                dir: dir.clone(),
                every,
                at: at.clone(),
                paused: false,
            });
            cfg.save()?;
            println!(
                "\x1b[32m✓\x1b[0m {name}: devcmd {} every {}{} in {}",
                args.join(" "),
                human_every(every),
                at.map(|a| format!(" at {a}")).unwrap_or_default(),
                dir.display()
            );
            if !crate::sync::service::installed() {
                println!(
                    "  \x1b[33m!\x1b[0m runs in the background service: devcmd service install"
                );
            }
        }
        Action::List => {
            if cfg.schedules.is_empty() {
                println!(
                    "No scheduled jobs. Add one: devcmd schedule add nightly --every 1d --at 03:00 -- test --on mac"
                );
                return Ok(());
            }
            let st = load_state();
            println!(
                "\x1b[1m{:<18} {:<12} {:<22} COMMAND\x1b[0m",
                "NAME", "WHEN", "LAST RUN"
            );
            for s in &cfg.schedules {
                let when = format!(
                    "{}{}{}",
                    human_every(s.every),
                    s.at.as_deref().map(|a| format!(" {a}")).unwrap_or_default(),
                    if s.paused { " ⏸" } else { "" }
                );
                let last = st.get(&s.name).map(|r| {
                    let (d, h) = crate::util::local_datetime(r.last);
                    let mark = match r.code {
                        Some(0) => "\x1b[32m✓\x1b[0m",
                        _ => "\x1b[31m✗\x1b[0m",
                    };
                    format!("{mark} {d} {h}")
                });
                let last = last.unwrap_or_else(|| "\x1b[2m–\x1b[0m".into());
                let pad = if last.contains('\x1b') { 22 + 9 } else { 22 };
                println!(
                    "{:<18} {:<12} {last:<pad$} devcmd {}  \x1b[2m({})\x1b[0m",
                    s.name,
                    when,
                    s.args.join(" "),
                    s.dir.display()
                );
            }
        }
        Action::Remove { name } => {
            let before = cfg.schedules.len();
            cfg.schedules.retain(|s| s.name != name);
            if cfg.schedules.len() == before {
                bail!("no scheduled job '{name}'");
            }
            cfg.save()?;
            println!("Removed {name}.");
        }
        Action::Pause { name, paused } => {
            set_paused(&mut cfg, &name, paused)?;
            cfg.save()?;
            println!(
                "{name} {}.",
                if paused {
                    "paused – the service skips it until devcmd schedule resume"
                } else {
                    "resumed"
                }
            );
        }
        Action::Run { name } => {
            let s = cfg
                .schedules
                .iter()
                .find(|s| s.name == name)
                .ok_or_else(|| anyhow!("no scheduled job '{name}'"))?;
            println!("Running {name} … (output: devcmd schedule log {name})");
            let code = run_job(s);
            println!(
                "{} exit code {code}",
                if code == 0 {
                    "\x1b[32m✓\x1b[0m"
                } else {
                    "\x1b[31m✗\x1b[0m"
                }
            );
        }
        Action::Log { name } => {
            let log = dir().join(format!("{}.log", crate::util::slug(&name)));
            let text = fs::read_to_string(&log).map_err(|_| anyhow!("{name} has not run yet"))?;
            // The last run.
            let last = text.rfind("===== ").map(|i| &text[i..]).unwrap_or(&text);
            print!("{last}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_and_due() {
        assert_eq!(parse_every("6h").unwrap(), 21_600);
        assert_eq!(parse_every("1d").unwrap(), 86_400);
        assert!(parse_every("1m").is_err());
        let s = ScheduleConfig {
            name: "x".into(),
            every: 3600,
            ..Default::default()
        };
        assert!(due(&s, 0, 10_000, 0));
        assert!(!due(&s, 9_000, 10_000, 0));
        // Daily at 03:00 UTC.
        let d = ScheduleConfig {
            every: 86_400,
            at: Some("03:00".into()),
            ..s
        };
        let day = 20_000 * 86_400;
        // Before 03:00 yesterday's slot is too old to catch up.
        assert!(!due(&d, 0, day + 3 * 3600 + 7 * 3600, 0));
        assert!(due(&d, day - 86_400 + 3 * 3600, day + 3 * 3600 + 60, 0));
        assert!(!due(&d, day + 3 * 3600 + 60, day + 3 * 3600 + 120, 0));
        assert!(!due(&d, day - 86_400 + 3 * 3600, day + 2 * 3600, 0));
    }
}
