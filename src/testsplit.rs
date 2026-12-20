//! `devcmd test --split`: one test suite divided between all build devices.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};

use crate::build::{self, Action, Console, Lang, Opts, TAG_COLORS};
use crate::config::Config;

/// A part of the test suite: the arguments that select it and its weight.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub args: Vec<String>,
    pub weight: u64,
}

const SKIP: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    ".venv",
    "venv",
    "build",
    "dist",
    ".devcmd",
    "vendor",
    ".build",
    "__pycache__",
    "bin",
    "obj",
];

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 12 {
        return;
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
                walk(&e.path(), depth + 1, out);
            }
        } else if t.is_file() {
            out.push(e.path());
        }
    }
}

fn rel(base: &Path, p: &Path) -> String {
    p.strip_prefix(base)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

fn size(p: &Path) -> u64 {
    fs::metadata(p).map(|m| m.len()).unwrap_or(1).max(1)
}

/// The parts of the test suite in `dir`, by language.
pub fn units(dir: &Path, lang: Lang) -> Result<Vec<Unit>> {
    let mut files = Vec::new();
    walk(dir, 0, &mut files);
    let mut units: Vec<Unit> = Vec::new();
    match lang {
        Lang::Go => {
            // One unit per package with tests.
            let mut pkgs: std::collections::BTreeMap<String, u64> = Default::default();
            for f in files
                .iter()
                .filter(|f| f.to_string_lossy().ends_with("_test.go"))
            {
                let d = rel(dir, f.parent().unwrap_or(dir));
                let pkg = if d.is_empty() {
                    ".".to_string()
                } else {
                    format!("./{d}")
                };
                *pkgs.entry(pkg).or_default() += size(f);
            }
            units = pkgs
                .into_iter()
                .map(|(p, w)| Unit {
                    args: vec![p],
                    weight: w,
                })
                .collect();
        }
        Lang::Rust => {
            let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
            if manifest.contains("[workspace]") {
                for f in files.iter().filter(|f| {
                    f.file_name().is_some_and(|n| n == "Cargo.toml") && f.parent() != Some(dir)
                }) {
                    let text = fs::read_to_string(f).unwrap_or_default();
                    let name = text
                        .lines()
                        .skip_while(|l| l.trim() != "[package]")
                        .find_map(|l| {
                            l.trim().strip_prefix("name").map(|r| {
                                r.trim_start_matches([' ', '='])
                                    .trim()
                                    .trim_matches('"')
                                    .to_string()
                            })
                        });
                    if let Some(n) = name.filter(|n| !n.is_empty()) {
                        let mut w = 0;
                        let mut sub = Vec::new();
                        walk(f.parent().unwrap_or(dir), 0, &mut sub);
                        for s in sub
                            .iter()
                            .filter(|s| s.extension().is_some_and(|x| x == "rs"))
                        {
                            w += size(s);
                        }
                        units.push(Unit {
                            args: vec!["-p".into(), n],
                            weight: w,
                        });
                    }
                }
            } else {
                let src: u64 = files
                    .iter()
                    .filter(|f| {
                        f.starts_with(dir.join("src")) && f.extension().is_some_and(|x| x == "rs")
                    })
                    .map(|f| size(f))
                    .sum();
                if dir.join("src/lib.rs").is_file() {
                    units.push(Unit {
                        args: vec!["--lib".into()],
                        weight: src,
                    });
                    units.push(Unit {
                        args: vec!["--doc".into()],
                        weight: src / 4,
                    });
                }
                if dir.join("src/main.rs").is_file() || dir.join("src/bin").is_dir() {
                    units.push(Unit {
                        args: vec!["--bins".into()],
                        weight: src,
                    });
                }
                for f in files.iter().filter(|f| {
                    f.parent() == Some(&dir.join("tests"))
                        && f.extension().is_some_and(|x| x == "rs")
                }) {
                    let stem = f
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    units.push(Unit {
                        args: vec!["--test".into(), stem],
                        weight: size(f),
                    });
                }
            }
        }
        Lang::Python => {
            for f in &files {
                let n = f
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if n.ends_with(".py") && (n.starts_with("test_") || n.ends_with("_test.py")) {
                    units.push(Unit {
                        args: vec![rel(dir, f)],
                        weight: size(f),
                    });
                }
            }
        }
        Lang::Node => {
            for f in &files {
                let n = f
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let code = [".js", ".ts", ".mjs", ".cjs", ".jsx", ".tsx"]
                    .iter()
                    .any(|e| n.ends_with(e));
                if code && (n.contains(".test.") || n.contains(".spec.")) {
                    units.push(Unit {
                        args: vec![rel(dir, f)],
                        weight: size(f),
                    });
                }
            }
        }
        Lang::Java => {
            let maven = dir.join("pom.xml").is_file()
                && !dir.join("build.gradle").is_file()
                && !dir.join("build.gradle.kts").is_file();
            for f in &files {
                let r = rel(dir, f);
                let Some((_, after)) = r
                    .split_once("src/test/")
                    .and_then(|(a, b)| b.split_once('/').map(|(_, rest)| (a, rest)))
                else {
                    continue;
                };
                let Some(class) = after
                    .strip_suffix(".java")
                    .or_else(|| after.strip_suffix(".kt"))
                else {
                    continue;
                };
                let simple = class.rsplit('/').next().unwrap_or(class);
                if !(simple.ends_with("Test")
                    || simple.ends_with("Tests")
                    || simple.starts_with("Test"))
                {
                    continue;
                }
                let fq = class.replace('/', ".");
                let args = if maven {
                    vec![format!("-Dtest={simple}")]
                } else {
                    vec!["--tests".into(), fq]
                };
                units.push(Unit {
                    args,
                    weight: size(f),
                });
            }
        }
        Lang::Swift => {
            for e in fs::read_dir(dir.join("Tests"))
                .into_iter()
                .flatten()
                .flatten()
            {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    let mut sub = Vec::new();
                    walk(&e.path(), 0, &mut sub);
                    let w = sub.iter().map(|s| size(s)).sum();
                    units.push(Unit {
                        args: vec![
                            "--filter".into(),
                            e.file_name().to_string_lossy().to_string(),
                        ],
                        weight: w,
                    });
                }
            }
        }
        Lang::CSharp | Lang::Xcode => bail!(
            "--split does not support {} yet – run the whole suite with --on all",
            lang.label()
        ),
    }
    if units.is_empty() {
        bail!("no tests found to split");
    }
    Ok(units)
}

/// Spreads the units over `n` devices: biggest first, onto the lightest device.
pub fn distribute(mut units: Vec<Unit>, n: usize) -> Vec<Vec<Unit>> {
    units.sort_by(|a, b| b.weight.cmp(&a.weight).then(a.args.cmp(&b.args)));
    let mut parts: Vec<(u64, Vec<Unit>)> = vec![(0, Vec::new()); n.max(1)];
    for u in units {
        let i = parts
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| p.0)
            .map(|(i, _)| i)
            .unwrap_or(0);
        parts[i].0 += u.weight;
        parts[i].1.push(u);
    }
    parts
        .into_iter()
        .map(|p| p.1)
        .filter(|p| !p.is_empty())
        .collect()
}

/// Joins the arguments of `units` (Maven: one -Dtest=A,B).
fn args_for(units: &[Unit]) -> Vec<String> {
    let mut maven: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for u in units {
        match u.args.first().and_then(|a| a.strip_prefix("-Dtest=")) {
            Some(c) => maven.push(c.to_string()),
            None => out.extend(u.args.iter().cloned()),
        }
    }
    if !maven.is_empty() {
        out.push(format!("-Dtest={}", maven.join(",")));
    }
    out
}

pub fn run(opts: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let p = build::prepare(&opts)?;
    let lang = p.lang.ok_or_else(|| anyhow!("no supported project here"))?;
    let dir = p.root.join(&p.rel);
    let units = units(&dir, lang)?;
    let mut targets = build::select_targets(&mut cfg, opts.on.as_deref(), Some(lang))?;
    let n_units = units.len();
    let parts = distribute(units, targets.len());
    targets.truncate(parts.len());
    let width = targets
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(0);
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{} tests\x1b[0m split into {n_units} part(s) on \x1b[1m{}\x1b[0m",
        lang.label(),
        targets
            .iter()
            .zip(&parts)
            .map(|(t, p)| format!("{} ({})", t.name, p.len()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let results: Vec<(String, usize, Result<i32>)> = std::thread::scope(|s| {
        let hs: Vec<_> = targets
            .iter()
            .zip(parts.iter())
            .enumerate()
            .map(|(i, (t, part))| {
                let con = Console::Tagged(format!(
                    "\x1b[{}m{:<width$} │",
                    TAG_COLORS[i % TAG_COLORS.len()],
                    t.name
                ));
                let mut args = args_for(part);
                args.extend(opts.args.iter().cloned());
                let o = Opts {
                    on: None,
                    action: Action::Test,
                    release: opts.release,
                    lang: opts.lang,
                    args,
                };
                let p = &p;
                (
                    t.name.clone(),
                    part.len(),
                    s.spawn(move || build::run_on(t, p, &o, &con, &|_| {})),
                )
            })
            .collect();
        hs.into_iter()
            .map(|(n, c, h)| (n, c, h.join().unwrap_or_else(|_| Err(anyhow!("crashed")))))
            .collect()
    });
    eprintln!();
    let mut code = 0;
    for (name, count, r) in &results {
        match r {
            Ok(0) => eprintln!("  \x1b[32m✓\x1b[0m {name:<width$}  \x1b[2m{count} part(s)\x1b[0m"),
            Ok(c) => {
                eprintln!(
                    "  \x1b[31m✗\x1b[0m {name:<width$}  \x1b[2m{count} part(s)\x1b[0m  exit code {c}"
                );
                code = if code == 0 { *c } else { code };
            }
            Err(e) => {
                eprintln!("  \x1b[31m✗\x1b[0m {name:<width$}  {e:#}");
                code = if code == 0 { 1 } else { code };
            }
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribution() {
        let u = |a: &str, w| Unit {
            args: vec![a.into()],
            weight: w,
        };
        let parts = distribute(vec![u("a", 10), u("b", 9), u("c", 2), u("d", 1)], 2);
        let sums: Vec<u64> = parts
            .iter()
            .map(|p| p.iter().map(|x| x.weight).sum())
            .collect();
        assert_eq!(sums, vec![11, 11]);
        assert_eq!(distribute(vec![u("a", 1)], 3).len(), 1);
        assert_eq!(
            args_for(&[
                Unit {
                    args: vec!["-Dtest=A".into()],
                    weight: 1
                },
                Unit {
                    args: vec!["-Dtest=B".into()],
                    weight: 1
                }
            ]),
            vec!["-Dtest=A,B"]
        );
    }

    #[test]
    fn go_and_rust_units() {
        let d = std::env::temp_dir().join(format!("devcmd-split-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("pkg/a")).unwrap();
        fs::write(d.join("x_test.go"), "x").unwrap();
        fs::write(d.join("pkg/a/a_test.go"), "xx").unwrap();
        let u = units(&d, Lang::Go).unwrap();
        assert_eq!(
            u.iter().map(|u| u.args[0].as_str()).collect::<Vec<_>>(),
            vec![".", "./pkg/a"]
        );
        fs::create_dir_all(d.join("src")).unwrap();
        fs::create_dir_all(d.join("tests")).unwrap();
        fs::write(d.join("Cargo.toml"), "[package]\nname='x'").unwrap();
        fs::write(d.join("src/lib.rs"), "").unwrap();
        fs::write(d.join("tests/it.rs"), "").unwrap();
        let u = units(&d, Lang::Rust).unwrap();
        assert!(u.iter().any(|u| u.args == ["--test", "it"]));
        assert!(u.iter().any(|u| u.args == ["--lib"]));
        let _ = fs::remove_dir_all(&d);
    }
}
