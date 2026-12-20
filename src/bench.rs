//! `devcmd bench`: the same benchmark on several devices, side by side.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};

use crate::build::{self, Action, Console, Lang, Opts, TAG_COLORS};
use crate::config::Config;

/// Device name, platform, results, error.
type Column = (String, String, BTreeMap<String, f64>, Option<String>);

pub struct BenchOpts {
    pub on: Option<String>,
    pub lang: Option<Lang>,
    /// Measure the wall time of a command instead of the language's benchmarks.
    pub time: bool,
    pub runs: u32,
    pub args: Vec<String>,
}

/// The benchmark command of a language (run in the project directory).
fn command(lang: Lang, args: &[String]) -> Result<String> {
    let a = build::sh_args(args);
    Ok(match lang {
        Lang::Go => format!("go test -run=^$ -bench=. -benchmem {} ./...", a),
        Lang::Rust => format!("cargo bench {a}"),
        Lang::Python => format!("if [ -x .venv/bin/python ]; then P=.venv/bin/python; else P=python3; fi; $P -m pytest --benchmark-only --benchmark-columns=mean -q {a}"),
        Lang::Node => format!("npm run bench {}", if a.is_empty() { String::new() } else { format!("-- {a}") }),
        Lang::Java => "if [ -f gradlew ]; then sh ./gradlew --console=plain jmh; else gradle --console=plain jmh; fi".into(),
        _ => bail!("no standard benchmarks for {} – measure a command: devcmd bench --time -- <command>", lang.label()),
    })
}

fn unit_ns(unit: &str) -> Option<f64> {
    Some(match unit {
        "ns" => 1.0,
        "µs" | "us" | "μs" => 1e3,
        "ms" => 1e6,
        "s" => 1e9,
        _ => return None,
    })
}

/// Benchmark name → nanoseconds per iteration, from Go, Rust (libtest and
/// criterion) and pytest-benchmark output.
pub fn parse(out: &str) -> BTreeMap<String, f64> {
    let mut res = BTreeMap::new();
    let mut last_name = String::new();
    // Go: "pkg: example.com/x/a" precedes the benchmarks of each package.
    let mut pkg = String::new();
    for line in out.lines() {
        let line = crate::util::strip_ansi(line);
        let t = line.trim();
        let f: Vec<&str> = t.split_whitespace().collect();
        if let Some(p) = t.strip_prefix("pkg: ") {
            pkg = p.rsplit('/').next().unwrap_or(p).to_string();
            continue;
        }
        // Go: BenchmarkX-8   1000   1234 ns/op ...
        if f.first().is_some_and(|n| n.starts_with("Benchmark")) && f.len() >= 4 && f[3] == "ns/op"
        {
            let name = f[0].trim_start_matches("Benchmark");
            let name = name
                .rsplit_once('-')
                .filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit()))
                .map(|(a, _)| a)
                .unwrap_or(name);
            let name = if pkg.is_empty() {
                name.to_string()
            } else {
                format!("{pkg}.{name}")
            };
            if let Ok(v) = f[2].parse::<f64>() {
                res.insert(name, v);
            }
            continue;
        }
        // libtest: test name ... bench:   1,234 ns/iter (+/- 5)
        if let Some(rest) = t.strip_prefix("test ")
            && let Some((name, after)) = rest.split_once(" ... bench:")
        {
            if let Some(v) = after
                .split_whitespace()
                .next()
                .and_then(|n| n.replace(',', "").parse::<f64>().ok())
            {
                res.insert(name.trim().to_string(), v);
            }
            continue;
        }
        // criterion: "name   time:   [1.2 µs 1.3 µs 1.4 µs]" (name may be on the line before)
        if let Some(i) = t.find("time:") {
            let name = t[..i].trim();
            let name = if name.is_empty() {
                last_name.clone()
            } else {
                name.to_string()
            };
            let nums: Vec<&str> = t[i + 5..]
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split_whitespace()
                .collect();
            if nums.len() >= 4
                && let (Ok(v), Some(u)) = (nums[2].parse::<f64>(), unit_ns(nums[3]))
                && !name.is_empty()
            {
                res.insert(name, v * u);
            }
            continue;
        }
        // pytest-benchmark (mean column, -q): "test_x   123.4567 (1.0)"
        if f.len() >= 2
            && f[0].starts_with("test_")
            && f[1].parse::<f64>().is_ok()
            && t.contains('(')
        {
            // Unit is in the header "(time in us)"; assume µs, the default.
            if let Ok(v) = f[1].parse::<f64>() {
                res.insert(f[0].to_string(), v * 1e3);
            }
            continue;
        }
        if !t.is_empty() && !t.contains(':') && f.len() <= 3 {
            last_name = t.to_string();
        }
    }
    res
}

pub fn human_ns(ns: f64) -> String {
    match ns {
        n if n >= 1e9 => format!("{:.2} s", n / 1e9),
        n if n >= 1e6 => format!("{:.2} ms", n / 1e6),
        n if n >= 1e3 => format!("{:.2} µs", n / 1e3),
        n => format!("{n:.1} ns"),
    }
}

pub fn run(o: BenchOpts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let opts = Opts {
        on: None,
        action: if o.time { Action::Exec } else { Action::Test },
        release: false,
        lang: o.lang,
        args: Vec::new(),
    };
    let p = build::prepare(&opts)?;
    let (shell, lang_needed) = if o.time {
        if o.args.is_empty() {
            bail!("which command? devcmd bench --time -- <command>");
        }
        (
            if o.args.len() == 1 {
                o.args[0].clone()
            } else {
                build::sh_args(&o.args)
            },
            None,
        )
    } else {
        let here = std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let lang = p.lang.ok_or_else(|| anyhow!("no supported project in {here} – run it in a project (or --lang), or time any command: devcmd bench --time -- <command>"))?;
        (command(lang, &o.args)?, Some(lang))
    };
    let targets = build::select_targets(&mut cfg, o.on.as_deref(), lang_needed)?;
    let runs = if o.time { o.runs.max(1) } else { 1 };
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1mbenchmark\x1b[0m on {} \x1b[2m($ {shell}{})\x1b[0m",
        targets
            .iter()
            .map(|t| format!("{} {}", t.name, t.info.platform()))
            .collect::<Vec<_>>()
            .join(", "),
        if runs > 1 {
            format!(", {runs} runs")
        } else {
            String::new()
        }
    );
    let width = targets
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(0);
    // Devices run one after another: benchmarks in parallel would disturb
    // each other only on the same machine, but this keeps the output readable.
    let mut columns: Vec<Column> = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let con = Console::Capture(
            format!(
                "\x1b[{}m{:<width$} │",
                TAG_COLORS[i % TAG_COLORS.len()],
                t.name
            ),
            buf.clone(),
        );
        let job = Opts {
            on: None,
            action: Action::Exec,
            release: false,
            lang: p.lang,
            args: vec![shell.clone()],
        };
        let mut times = Vec::new();
        let mut error = None;
        for _ in 0..runs {
            match build::run_on_timed(t, &p, &job, &con, &|_| {}) {
                Ok((0, secs)) => times.push(secs),
                Ok((c, _)) => {
                    error = Some(format!("exit code {c}"));
                    break;
                }
                Err(e) => {
                    error = Some(format!("{e:#}"));
                    break;
                }
            }
        }
        let out = String::from_utf8_lossy(&buf.lock().unwrap()).to_string();
        let mut results = if o.time { BTreeMap::new() } else { parse(&out) };
        if o.time && !times.is_empty() {
            times.sort_by(|a, b| a.total_cmp(b));
            results.insert("wall time (median)".into(), times[times.len() / 2] * 1e9);
            results.insert("wall time (best)".into(), times[0] * 1e9);
        }
        if !o.time && results.is_empty() && error.is_none() {
            let tail: Vec<&str> = out.lines().rev().take(8).collect();
            error = Some(format!(
                "no benchmark results found in the output:\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            ));
        }
        columns.push((t.name.clone(), t.info.platform(), results, error));
    }
    print_table(&columns);
    Ok(if columns.iter().all(|c| c.3.is_none()) {
        0
    } else {
        1
    })
}

fn print_table(columns: &[Column]) {
    let names: std::collections::BTreeSet<&String> =
        columns.iter().flat_map(|c| c.2.keys()).collect();
    let nw = names
        .iter()
        .map(|n| n.chars().count())
        .max()
        .unwrap_or(9)
        .clamp(9, 48);
    let cw = columns
        .iter()
        .map(|c| c.0.chars().count().max(c.1.chars().count()))
        .max()
        .unwrap_or(10)
        .max(16);
    eprintln!();
    let mut head = format!("{:<nw$}", "BENCHMARK");
    let mut sub = format!("{:<nw$}", "");
    for c in columns {
        head.push_str(&format!("  {:>cw$}", c.0));
        sub.push_str(&format!("  {:>cw$}", c.1));
    }
    println!("\x1b[1m{head}\x1b[0m");
    println!("\x1b[2m{sub}\x1b[0m");
    for n in &names {
        let vals: Vec<Option<f64>> = columns.iter().map(|c| c.2.get(*n).copied()).collect();
        let best = vals.iter().flatten().copied().fold(f64::INFINITY, f64::min);
        let mut line = format!("{:<nw$}", n.chars().take(48).collect::<String>());
        for v in &vals {
            let cell = match v {
                Some(v) if (*v - best).abs() < f64::EPSILON => {
                    format!("\x1b[32m{:>cw$}\x1b[0m", human_ns(*v))
                }
                Some(v) => format!("{:>cw$}", format!("{} ×{:.2}", human_ns(*v), v / best)),
                None => format!("\x1b[2m{:>cw$}\x1b[0m", "–"),
            };
            line.push_str("  ");
            line.push_str(&cell);
        }
        println!("{line}");
    }
    for c in columns {
        if let Some(e) = &c.3 {
            eprintln!("\x1b[31m✗\x1b[0m {}: {e}", c.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        let go = "BenchmarkParse-8   \t 1000000\t      1234 ns/op\t  48 B/op\nBenchmarkX \t 10 \t 5.5 ns/op";
        let r = parse(go);
        assert_eq!(r["Parse"], 1234.0);
        assert_eq!(r["X"], 5.5);
        let lt = "test bench_add ... bench:       1,234 ns/iter (+/- 12)";
        assert_eq!(parse(lt)["bench_add"], 1234.0);
        let cr = "fib 20                  time:   [26.1 µs 26.3 µs 26.6 µs]\nsort/long-name\n                        time:   [1.0 ms 1.5 ms 2.0 ms]";
        let r = parse(cr);
        assert_eq!(r["fib 20"], 26300.0);
        assert_eq!(r["sort/long-name"], 1.5e6);
    }
}
