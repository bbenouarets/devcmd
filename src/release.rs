//! `devcmd release`: optimised builds for every platform among the build
//! devices, in parallel, collected in one folder.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};

use crate::build::{self, Action, Console, Lang, Opts, TAG_COLORS};
use crate::config::Config;

pub struct ReleaseOpts {
    pub on: Option<String>,
    pub lang: Option<Lang>,
    pub out: Option<PathBuf>,
    /// Pack every platform into <project>-<os>-<arch>.tar.gz.
    pub archive: bool,
    pub args: Vec<String>,
}

fn copy_dir(from: &Path, to: &Path) -> Result<u64> {
    let mut n = 0;
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)?.flatten() {
        let dest = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            n += copy_dir(&e.path(), &dest)?;
        } else {
            fs::copy(e.path(), &dest)?;
            n += 1;
        }
    }
    Ok(n)
}

pub fn run(o: ReleaseOpts) -> Result<i32> {
    let mut cfg = Config::load()?;
    let opts = Opts {
        on: None,
        action: Action::Build,
        release: true,
        lang: o.lang,
        args: o.args.clone(),
    };
    let p = build::prepare(&opts)?;
    let lang = p.lang.ok_or_else(|| anyhow!("no supported project here"))?;
    let targets = build::select_targets(&mut cfg, o.on.as_deref(), Some(lang))?;
    // One device per platform.
    let mut chosen: Vec<build::Target> = Vec::new();
    for t in targets {
        if !chosen
            .iter()
            .any(|c| c.info.platform() == t.info.platform())
        {
            chosen.push(t);
        }
    }
    let width = chosen
        .iter()
        .map(|t| t.name.chars().count())
        .max()
        .unwrap_or(0);
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{} release build\x1b[0m for {}",
        lang.label(),
        chosen
            .iter()
            .map(|t| format!("{} (on {})", t.info.platform(), t.name))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let results: Vec<Result<i32>> = std::thread::scope(|s| {
        let hs: Vec<_> = chosen
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let con = Console::Tagged(format!(
                    "\x1b[{}m{:<width$} │",
                    TAG_COLORS[i % TAG_COLORS.len()],
                    t.name
                ));
                let (p, opts) = (&p, &opts);
                s.spawn(move || build::run_on(t, p, opts, &con, &|_| {}))
            })
            .collect();
        hs.into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("crashed"))))
            .collect()
    });
    let project = p
        .root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "app".into());
    let dist = o.out.clone().unwrap_or_else(|| p.root.join("dist"));
    eprintln!();
    let mut code = 0;
    for (t, r) in chosen.iter().zip(results) {
        let plat = format!("{}-{}", t.info.os, t.info.arch);
        match r {
            Ok(0) => {
                let src = p.root.join(".devcmd").join("out").join(&t.slug);
                let dest = dist.join(&plat);
                let _ = fs::remove_dir_all(&dest);
                let n = if src.is_dir() {
                    copy_dir(&src, &dest)?
                } else {
                    0
                };
                if n == 0 {
                    eprintln!(
                        "  \x1b[33m!\x1b[0m {plat:<16} built on {}, but no binaries came back",
                        t.name
                    );
                    continue;
                }
                let shown = dest
                    .strip_prefix(&p.root)
                    .map(|r| r.display().to_string())
                    .unwrap_or_else(|_| dest.display().to_string());
                if o.archive {
                    let file = dist.join(format!("{project}-{plat}.tar.gz"));
                    let st = std::process::Command::new("tar")
                        .arg("-czf")
                        .arg(&file)
                        .arg("-C")
                        .arg(&dest)
                        .arg(".")
                        .status();
                    if st.is_ok_and(|s| s.success()) {
                        eprintln!(
                            "  \x1b[32m✓\x1b[0m {plat:<16} {n} file(s) → {shown}/  \x1b[2m+ {}\x1b[0m",
                            file.file_name()
                                .map(|f| f.to_string_lossy().to_string())
                                .unwrap_or_default()
                        );
                        continue;
                    }
                }
                eprintln!("  \x1b[32m✓\x1b[0m {plat:<16} {n} file(s) → {shown}/");
            }
            Ok(c) => {
                eprintln!(
                    "  \x1b[31m✗\x1b[0m {plat:<16} failed on {} (exit code {c})",
                    t.name
                );
                code = if code == 0 { c } else { code };
            }
            Err(e) => {
                eprintln!("  \x1b[31m✗\x1b[0m {plat:<16} {}: {e:#}", t.name);
                code = if code == 0 { 1 } else { code };
            }
        }
    }
    if chosen.len() == 1 {
        eprintln!(
            "\x1b[2m  only one platform among the build devices – pair a device with another OS or CPU for more\x1b[0m"
        );
    }
    if code == 0 && !dist.exists() {
        bail!("nothing was built");
    }
    Ok(code)
}
