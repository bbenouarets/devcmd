//! `devcmd profile`: run the project under a sampling profiler on another
//! device and open the result here (flamegraph, Instruments trace, …).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::build::{self, Action, Console, Lang, sh_args};
use crate::config::Config;

pub struct ProfileOpts {
    pub on: Option<String>,
    pub lang: Option<Lang>,
    /// Stop profiling after this many seconds (servers).
    pub seconds: u32,
    pub open: bool,
    pub args: Vec<String>,
}

/// Runs "$@" under perf (Linux) or xctrace (macOS) for at most `secs`.
fn native_profiler(secs: u32) -> String {
    format!(
        "prof() {{ \
           if [ \"$(uname)\" = Darwin ]; then \
             xcrun xctrace version >/dev/null 2>&1 || {{ echo 'profiling on macOS needs Xcode (xctrace)' >&2; exit 127; }}; \
             echo \"devcmd: profiling $1 for up to {secs}s\" >&2; \
             xcrun xctrace record --quiet --template 'Time Profiler' --output \"$DEVCMD_OUT/profile.trace\" --time-limit {secs}s --launch -- \"$@\" >&2; \
           else \
             command -v perf >/dev/null 2>&1 || {{ echo 'perf is not installed on this device (Debian/Ubuntu: apt install linux-tools-common linux-tools-generic)' >&2; exit 127; }}; \
             echo \"devcmd: profiling $1 for up to {secs}s\" >&2; \
             T=$(mktemp); timeout -s INT {secs} perf record -q -F 997 -g -o \"$T\" -- \"$@\" >&2; \
             perf script -i \"$T\" > \"$DEVCMD_OUT/perf.txt\" 2>/dev/null; rm -f \"$T\"; \
             [ -s \"$DEVCMD_OUT/perf.txt\" ] || {{ echo 'perf recorded nothing – check /proc/sys/kernel/perf_event_paranoid (1 or lower)' >&2; exit 1; }}; \
           fi; }}; "
    )
}

fn script(lang: Lang, secs: u32, args: &[String]) -> Result<String> {
    let a = sh_args(args);
    Ok(match lang {
        Lang::Rust => format!(
            "{}export CARGO_PROFILE_RELEASE_DEBUG=true; cargo build --release >&2 || exit $?; \
             BIN=$(cargo build --release --message-format=json 2>/dev/null | sed -n 's/.*\"executable\":\"\\([^\"]*\\)\".*/\\1/p' | tail -1); \
             [ -n \"$BIN\" ] || {{ echo 'no executable was built' >&2; exit 1; }}; prof \"$BIN\" {a}",
            native_profiler(secs)
        ),
        Lang::Go => format!(
            "{}BIN=$(mktemp -d)/app; go build -o \"$BIN\" . >&2 || exit $?; prof \"$BIN\" {a}",
            native_profiler(secs)
        ),
        Lang::Swift => format!(
            "{}swift build -c release -Xswiftc -g >&2 || exit $?; D=$(swift build -c release --show-bin-path); \
             BIN=$(find \"$D\" -maxdepth 1 -type f -perm -u+x ! -name '*.*' | head -1); [ -n \"$BIN\" ] || {{ echo 'no executable was built' >&2; exit 1; }}; prof \"$BIN\" {a}",
            native_profiler(secs)
        ),
        Lang::Python => {
            let entry = if args.is_empty() {
                "set -- $(for f in main.py app.py manage.py __main__.py; do [ -f \"$f\" ] && { echo \"$f\"; break; }; done)".to_string()
            } else {
                format!("set -- {a}")
            };
            format!(
                "PY=python3; [ -x .venv/bin/python ] && PY=.venv/bin/python; [ -x venv/bin/python ] && PY=venv/bin/python; {entry}; \
                 [ $# -gt 0 ] || {{ echo 'which script? devcmd profile -- main.py' >&2; exit 2; }}; \
                 if command -v py-spy >/dev/null 2>&1; then py-spy record -d {secs} -o \"$DEVCMD_OUT/profile.svg\" -- $PY \"$@\" >&2; \
                 else echo 'py-spy not installed there (pip install py-spy) – using cProfile' >&2; \
                   $PY -m cProfile -o \"$DEVCMD_OUT/profile.prof\" \"$@\"; \
                   $PY -c \"import pstats; pstats.Stats('$DEVCMD_OUT/profile.prof').sort_stats('cumulative').print_stats(25)\"; fi"
            )
        }
        Lang::Node => {
            let entry = if args.is_empty() {
                "$(node -p \"require('./package.json').main || 'index.js'\")".to_string()
            } else {
                a
            };
            format!(
                "[ -d node_modules ] || npm install --no-audit --no-fund >&2; echo \"devcmd: profiling for up to {secs}s\" >&2; \
                 TO=; command -v timeout >/dev/null 2>&1 && TO=\"timeout -s INT {secs}\"; \
                 $TO node --cpu-prof --cpu-prof-dir=\"$DEVCMD_OUT\" -e \"process.on('SIGINT',()=>process.exit(130));require(require('path').resolve(process.argv[1]))\" {entry}"
            )
        }
        _ => bail!(
            "profiling {} is not supported yet – use `devcmd remote` with your profiler and write the result to $DEVCMD_OUT",
            lang.label()
        ),
    })
}

/// perf script output → folded stacks ("main;run;work" → samples).
pub fn collapse_perf(text: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let mut comm = String::new();
    let mut frames: Vec<String> = Vec::new();
    let mut flush = |comm: &str, frames: &mut Vec<String>| {
        if !comm.is_empty() {
            let mut stack = vec![comm.to_string()];
            stack.extend(frames.iter().rev().cloned());
            *out.entry(stack.join(";")).or_insert(0) += 1;
        }
        frames.clear();
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&comm, &mut frames);
            comm.clear();
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            comm = line.split_whitespace().next().unwrap_or("").to_string();
            continue;
        }
        // "\t  55d3c1a2b3c4 work+0x1c (/path/bin)"
        let mut parts = line.split_whitespace();
        let _addr = parts.next();
        let rest: Vec<&str> = parts.collect();
        let (sym, dso) = match rest.as_slice() {
            [] => continue,
            [one] => (one.to_string(), ""),
            many => (many[..many.len() - 1].join(" "), many[many.len() - 1]),
        };
        let sym = sym.rsplit_once("+0x").map(|(s, _)| s).unwrap_or(&sym);
        let sym = if sym == "[unknown]" {
            let base = dso
                .trim_matches(|c| c == '(' || c == ')')
                .rsplit('/')
                .next()
                .unwrap_or("");
            if base.is_empty() {
                "[unknown]".to_string()
            } else {
                format!("[{base}]")
            }
        } else {
            sym.replace(';', ":")
        };
        frames.push(sym);
    }
    flush(&comm, &mut frames);
    out
}

struct Node {
    name: String,
    value: u64,
    children: Vec<Node>,
}

fn insert(node: &mut Node, path: &[&str], n: u64) {
    node.value += n;
    if let Some((first, rest)) = path.split_first() {
        let i = match node.children.iter().position(|c| c.name == *first) {
            Some(i) => i,
            None => {
                node.children.push(Node {
                    name: first.to_string(),
                    value: 0,
                    children: Vec::new(),
                });
                node.children.len() - 1
            }
        };
        insert(&mut node.children[i], rest, n);
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Folded stacks → a flamegraph as SVG (hover shows the share).
pub fn flamegraph(folded: &BTreeMap<String, u64>, title: &str) -> String {
    let mut root = Node {
        name: "all".into(),
        value: 0,
        children: Vec::new(),
    };
    for (stack, n) in folded {
        let parts: Vec<&str> = stack.split(';').collect();
        insert(&mut root, &parts, *n);
    }
    fn depth(n: &Node) -> usize {
        1 + n.children.iter().map(depth).max().unwrap_or(0)
    }
    let width = 1200.0;
    let row = 17.0;
    let levels = depth(&root);
    let height = (levels as f64 + 3.0) * row;
    let total = root.value.max(1) as f64;
    let mut body = String::new();
    fn color(name: &str) -> String {
        let h = name
            .bytes()
            .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
        format!(
            "rgb({},{},{})",
            205 + (h % 50),
            80 + (h / 50 % 120),
            40 + (h / 6000 % 50)
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn draw(
        n: &Node,
        x: f64,
        level: usize,
        total: f64,
        width: f64,
        row: f64,
        height: f64,
        out: &mut String,
    ) {
        let w = n.value as f64 / total * width;
        if w < 0.3 {
            return;
        }
        let y = height - (level as f64 + 2.0) * row;
        let pct = n.value as f64 / total * 100.0;
        let label = if w > 30.0 {
            esc(&n.name.chars().take((w / 7.0) as usize).collect::<String>())
        } else {
            String::new()
        };
        out.push_str(&format!(
            "<g><title>{} – {} samples ({:.2}%)</title><rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{:.1}\" fill=\"{}\" rx=\"2\"/><text x=\"{:.1}\" y=\"{:.1}\">{label}</text></g>\n",
            esc(&n.name),
            n.value,
            pct,
            row - 1.0,
            color(&n.name),
            x + 3.0,
            y + row - 5.0
        ));
        let mut cx = x;
        let mut kids: Vec<&Node> = n.children.iter().collect();
        kids.sort_by(|a, b| a.name.cmp(&b.name));
        for c in kids {
            draw(c, cx, level + 1, total, width, row, height, out);
            cx += c.value as f64 / total * width;
        }
    }
    draw(&root, 0.0, 0, total, width, row, height, &mut body);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" font-family=\"monospace\" font-size=\"11\">\
         <rect width=\"100%\" height=\"100%\" fill=\"#fdfaf4\"/>\
         <text x=\"{:.0}\" y=\"18\" text-anchor=\"middle\" font-size=\"14\">{}</text>\n{body}</svg>\n",
        width / 2.0,
        esc(title)
    )
}

fn open(path: &Path) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

pub fn run(o: ProfileOpts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let probe = build::Opts {
        on: o.on.clone(),
        action: Action::Build,
        release: true,
        lang: o.lang,
        args: Vec::new(),
    };
    let p = build::prepare(&probe)?;
    let Some(lang) = p.lang else {
        bail!("no supported project here")
    };
    let script = script(lang, o.seconds.max(1), &o.args)?;
    let target = build::choose_target(&mut cfg, o.on.as_deref(), Some(lang))?;
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{} profile\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({}, up to {}s)\x1b[0m",
        lang.label(),
        target.name,
        target.info.platform(),
        o.seconds
    );
    let opts = build::Opts {
        on: None,
        action: Action::Exec,
        release: true,
        lang: Some(lang),
        args: vec![script],
    };
    let code = build::run_on(&target, &p, &opts, &Console::Direct, &|_| {})?;
    let got = p.root.join(".devcmd").join("out").join(&target.slug);
    let dir = p.root.join(".devcmd").join("profile");
    fs::create_dir_all(&dir)?;
    let stamp = chrono_stamp();
    let base = format!("{}-{stamp}", target.slug);
    let mut result: Option<PathBuf> = None;
    if let Ok(text) = fs::read_to_string(got.join("perf.txt")) {
        let folded = collapse_perf(&text);
        if folded.is_empty() {
            bail!("the profile is empty");
        }
        let svg = dir.join(format!("{base}.svg"));
        fs::write(
            &svg,
            flamegraph(
                &folded,
                &format!(
                    "{} on {} ({} samples)",
                    p.root
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    target.name,
                    folded.values().sum::<u64>()
                ),
            ),
        )?;
        let txt = dir.join(format!("{base}.folded"));
        fs::write(
            &txt,
            folded
                .iter()
                .map(|(k, v)| format!("{k} {v}\n"))
                .collect::<String>(),
        )?;
        result = Some(svg);
    }
    for (file, ext) in [("profile.svg", "svg"), ("profile.prof", "prof")] {
        if got.join(file).is_file() {
            let dest = dir.join(format!("{base}.{ext}"));
            fs::rename(got.join(file), &dest)?;
            result.get_or_insert(dest);
        }
    }
    if got.join("profile.trace").is_dir() {
        let dest = dir.join(format!("{base}.trace"));
        fs::rename(got.join("profile.trace"), &dest)?;
        result = Some(dest);
    }
    for e in fs::read_dir(&got).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "cpuprofile") {
            let dest = dir.join(format!("{base}.cpuprofile"));
            fs::rename(e.path(), &dest)?;
            result = Some(dest);
        }
    }
    let Some(r) = result else {
        if code == 0 {
            bail!("no profile came back from {}", target.name);
        }
        return Ok(code);
    };
    let shown = r
        .strip_prefix(&p.root)
        .map(|x| x.display().to_string())
        .unwrap_or_else(|_| r.display().to_string());
    eprintln!("\x1b[32m●\x1b[0m profile: \x1b[1m{shown}\x1b[0m");
    match r.extension().and_then(|x| x.to_str()) {
        Some("svg") if o.open => open(&r),
        Some("svg") => {}
        Some("trace") if cfg!(target_os = "macos") && o.open => open(&r),
        Some("trace") => eprintln!("  \x1b[2mopen it in Instruments on a Mac\x1b[0m"),
        Some("cpuprofile") => eprintln!(
            "  \x1b[2mopen it in Chrome DevTools (Performance → Load profile) or VS Code\x1b[0m"
        ),
        Some("prof") => {
            eprintln!("  \x1b[2mview it with: snakeviz {shown}  (pip install snakeviz)\x1b[0m")
        }
        _ => {}
    }
    Ok(code)
}

/// "20261218-153012" in local time.
fn chrono_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (d, h) = crate::util::local_datetime(now);
    format!("{}-{}", d.replace('-', ""), h.replace(':', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_and_render() {
        let perf = "app 123 4567.89: 1001 cycles:\n\t5555 work+0x1c (/x/app)\n\t5556 main+0x10 (/x/app)\n\napp 123 4567.90: 1001 cycles:\n\t5557 [unknown] (/usr/lib/libc.so.6)\n\t5556 main+0x10 (/x/app)\n\napp 123 4567.91: 1001 cycles:\n\t5555 work+0x1c (/x/app)\n\t5556 main+0x10 (/x/app)\n";
        let f = collapse_perf(perf);
        assert_eq!(f.get("app;main;work"), Some(&2));
        assert_eq!(f.get("app;main;[libc.so.6]"), Some(&1));
        let svg = flamegraph(&f, "t");
        assert!(svg.starts_with("<svg") && svg.contains("main") && svg.contains("66.67%"));
    }
}
