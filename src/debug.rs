//! `devcmd debug`: run the project under a debugger on another device and
//! attach the local editor – the debugger port is forwarded to localhost, and
//! source paths are mapped between the two devices.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::build::{self, Action, Console, Lang, sh_args, sh_quote};
use crate::config::Config;
use crate::tunnel::Forwarding;

pub struct Opts {
    pub on: Option<String>,
    pub lang: Option<Lang>,
    pub port: Option<u16>,
    /// Add the attach configuration to .vscode/launch.json.
    pub vscode: bool,
    pub args: Vec<String>,
}

/// Debugger and default port for a language.
fn default_port(lang: Lang) -> Result<u16> {
    Ok(match lang {
        Lang::Go => 2345,
        Lang::Python => 5678,
        Lang::Node => 9229,
        Lang::Rust | Lang::Swift => 1234,
        Lang::Java => 5005,
        Lang::CSharp => bail!(
            "remote debugging of .NET is not supported (vsdbg cannot be redistributed) – run `dotnet run` there and attach over `devcmd shell`"
        ),
        Lang::Xcode => bail!(
            "Xcode projects: debug in Xcode on the Mac itself; for Swift packages use Package.swift"
        ),
    })
}

/// The shell script that starts the program under the debugger on the build device.
fn script(lang: Lang, port: u16, args: &[String], java_maven: bool) -> Result<String> {
    let a = sh_args(args);
    let need = |tool: &str, hint: &str| {
        format!(
            "command -v {tool} >/dev/null 2>&1 || {{ echo \"{tool} is not installed on this device – {hint}\" >&2; exit 127; }}; "
        )
    };
    Ok(match lang {
        Lang::Go => format!(
            "{}echo \"devcmd: debugger waits on port {port}\" >&2; exec dlv debug --headless --listen=127.0.0.1:{port} --api-version=2 --accept-multiclient . -- {a}",
            need("dlv", "go install github.com/go-delve/delve/cmd/dlv@latest")
        ),
        Lang::Python => {
            let entry = if args.is_empty() {
                "set -- $(for f in main.py app.py manage.py __main__.py; do [ -f \"$f\" ] && { echo \"$f\"; break; }; done)".to_string()
            } else {
                format!("set -- {a}")
            };
            format!(
                "PY=python3; [ -x .venv/bin/python ] && PY=.venv/bin/python; [ -x venv/bin/python ] && PY=venv/bin/python; \
                 $PY -c 'import debugpy' 2>/dev/null || $PY -m pip install -q debugpy || exit 1; \
                 {entry}; [ $# -gt 0 ] || {{ echo 'which script? devcmd debug -- main.py (or -m package)' >&2; exit 2; }}; \
                 echo \"devcmd: debugger waits on port {port}\" >&2; exec $PY -m debugpy --listen 127.0.0.1:{port} --wait-for-client \"$@\""
            )
        }
        Lang::Node => {
            let entry = if args.is_empty() {
                "$(node -p \"require('./package.json').main || 'index.js'\")".to_string()
            } else {
                a
            };
            format!(
                "{}[ -d node_modules ] || npm install --no-audit --no-fund >&2; exec node --inspect-brk=127.0.0.1:{port} {entry}",
                need("node", "install Node.js")
            )
        }
        Lang::Rust | Lang::Swift => {
            let build = if lang == Lang::Rust {
                "cargo build >&2 || exit $?; BIN=$(cargo build --message-format=json 2>/dev/null | sed -n 's/.*\"executable\":\"\\([^\"]*\\)\".*/\\1/p' | tail -1)"
            } else {
                "swift build >&2 || exit $?; D=$(swift build --show-bin-path); BIN=$(find \"$D\" -maxdepth 1 -type f -perm -u+x ! -name '*.*' | head -1)"
            };
            format!(
                "{build}; [ -n \"$BIN\" ] || {{ echo 'no executable was built' >&2; exit 1; }}; \
                 echo \"devcmd: debugger waits on port {port} for $BIN\" >&2; \
                 if command -v gdbserver >/dev/null 2>&1; then exec gdbserver 127.0.0.1:{port} \"$BIN\" {a}; \
                 elif command -v lldb-server >/dev/null 2>&1; then exec lldb-server gdbserver 127.0.0.1:{port} -- \"$BIN\" {a}; \
                 else DS=$(ls /Library/Developer/CommandLineTools/Library/PrivateFrameworks/LLDB.framework/Resources/debugserver \
                   /Applications/Xcode.app/Contents/SharedFrameworks/LLDB.framework/Resources/debugserver 2>/dev/null | head -1); \
                   [ -n \"$DS\" ] && exec \"$DS\" 127.0.0.1:{port} \"$BIN\" {a}; \
                   echo 'no debug server on this device – install gdbserver or lldb (Linux) or the Xcode command line tools (macOS)' >&2; exit 127; fi"
            )
        }
        Lang::Java if java_maven => bail!(
            "Maven projects: start the program with -agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:{port} via `devcmd remote`, then `devcmd forward {port}`"
        ),
        Lang::Java => format!(
            "G=gradle; [ -x ./gradlew ] && G=./gradlew; echo \"devcmd: debugger waits on port {port}\" >&2; exec $G run --debug-jvm {}",
            if args.is_empty() {
                String::new()
            } else {
                format!("--args={}", sh_quote(&args.join(" ")))
            }
        ),
        _ => unreachable!("checked by default_port"),
    })
}

/// VS Code attach configuration: localhost:`port`, remote sources at `remote`.
fn vscode_config(lang: Lang, device: &str, port: u16, local: &str, remote: &str) -> Value {
    let name = format!("devcmd: {device}");
    match lang {
        Lang::Go => {
            json!({ "name": name, "type": "go", "request": "attach", "mode": "remote", "host": "127.0.0.1", "port": port, "substitutePath": [{ "from": local, "to": remote }] })
        }
        Lang::Python => {
            json!({ "name": name, "type": "debugpy", "request": "attach", "connect": { "host": "127.0.0.1", "port": port }, "pathMappings": [{ "localRoot": local, "remoteRoot": remote }] })
        }
        Lang::Node => {
            json!({ "name": name, "type": "node", "request": "attach", "address": "127.0.0.1", "port": port, "localRoot": local, "remoteRoot": remote })
        }
        Lang::Rust | Lang::Swift => {
            json!({ "name": name, "type": "lldb", "request": "custom", "processCreateCommands": [format!("gdb-remote 127.0.0.1:{port}")], "sourceMap": { remote: local } })
        }
        _ => {
            json!({ "name": name, "type": "java", "request": "attach", "hostName": "127.0.0.1", "port": port })
        }
    }
}

/// Debuggers on the command line.
fn cli_hint(lang: Lang, port: u16) -> Option<String> {
    match lang {
        Lang::Go => Some(format!("dlv connect 127.0.0.1:{port}")),
        Lang::Rust | Lang::Swift => Some(format!(
            "lldb -o 'gdb-remote 127.0.0.1:{port}'   or   gdb -ex 'target remote 127.0.0.1:{port}'"
        )),
        Lang::Node => {
            Some("chrome://inspect (Configure → localhost:port)".replace("port", &port.to_string()))
        }
        Lang::Java => Some(format!("jdb -attach 127.0.0.1:{port}")),
        _ => None,
    }
}

/// Adds or replaces the configuration with the same name in .vscode/launch.json.
fn write_launch(root: &Path, cfg: &Value) -> Result<()> {
    let path = root.join(".vscode").join("launch.json");
    let mut doc: Value = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "{} has comments or is not plain JSON – add the configuration above by hand",
                path.display()
            )
        })?,
        Err(_) => json!({ "version": "0.2.0", "configurations": [] }),
    };
    let list = doc
        .get_mut("configurations")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| anyhow::anyhow!("{} has no configurations list", path.display()))?;
    list.retain(|c| c.get("name") != cfg.get("name"));
    list.push(cfg.clone());
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, serde_json::to_string_pretty(&doc)? + "\n")?;
    Ok(())
}

pub fn run(o: Opts) -> Result<i32> {
    let mut cfg = Config::load()?;
    // Find the project like a build does.
    let probe = build::Opts {
        on: o.on.clone(),
        action: Action::Build,
        release: false,
        lang: o.lang,
        args: Vec::new(),
    };
    let p = build::prepare(&probe)?;
    let Some(lang) = p.lang else {
        bail!("no supported project here")
    };
    let port = match o.port {
        Some(p) => p,
        None => default_port(lang)?,
    };
    // Java: Gradle's --debug-jvm always uses 5005.
    let port = if lang == Lang::Java { 5005 } else { port };
    let maven = lang == Lang::Java
        && !p.root.join(&p.rel).join("build.gradle").exists()
        && !p.root.join(&p.rel).join("build.gradle.kts").exists();
    let script = script(lang, port, &o.args, maven)?;
    let target = build::choose_target(&mut cfg, o.on.as_deref(), Some(lang))?;
    // The debugger port is reached through the ports share.
    if let Ok(info) = crate::server::fetch_info(&target.http.ep)
        && info.access.is_some_and(|a| !a.ports)
        && !target
            .slug
            .eq_ignore_ascii_case(&crate::util::slug(&cfg.device_name()))
    {
        bail!(
            "debugging on {} also needs `devcmd allow ports` there (the debugger port is forwarded through it)",
            target.name
        );
    }
    eprintln!(
        "\x1b[1;34m▶\x1b[0m \x1b[1m{} debug\x1b[0m on \x1b[1m{}\x1b[0m \x1b[2m({})\x1b[0m",
        lang.label(),
        target.name,
        target.info.platform()
    );

    let forwarding: Mutex<Option<Forwarding>> = Mutex::new(None);
    let local_dir = p
        .root
        .join(&p.rel)
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    // Same machine (`--on self`): the debugger itself holds the port.
    let host = target
        .http
        .ep
        .addr
        .rsplit_once(':')
        .map(|(h, _)| h.to_string())
        .unwrap_or_default();
    let local_pref = if crate::util::is_local_host(&host) {
        port.saturating_add(10000)
    } else {
        port
    };
    let root = p.root.clone();
    let device = target.name.clone();
    let slug = target.slug.clone();
    let vscode = o.vscode;
    let on_start = |remote_dir: &str| {
        if remote_dir.is_empty() {
            eprintln!(
                "\x1b[33m!\x1b[0m {device} runs an older devcmd – update it (devcmd update --all) for path mapping"
            );
        }
        let f = match Forwarding::start(&slug, local_pref, port) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("\x1b[31m✗\x1b[0m forwarding the debugger port: {e:#}");
                return;
            }
        };
        let local_port = f.local;
        let cfg = vscode_config(lang, &device, local_port, &local_dir, remote_dir);
        eprintln!(
            "\x1b[32m●\x1b[0m debugger: \x1b[1m127.0.0.1:{local_port}\x1b[0m → {device} port {port}"
        );
        if let Some(h) = cli_hint(lang, local_port) {
            eprintln!("  \x1b[2mattach:\x1b[0m {h}");
        }
        if vscode {
            match write_launch(&root, &cfg) {
                Ok(()) => eprintln!(
                    "  \x1b[2mVS Code:\x1b[0m “{}” in .vscode/launch.json – start it in Run and Debug",
                    cfg["name"].as_str().unwrap_or("")
                ),
                Err(e) => eprintln!(
                    "  \x1b[33m!\x1b[0m {e:#}\n{}",
                    serde_json::to_string_pretty(&cfg).unwrap_or_default()
                ),
            }
        } else {
            eprintln!(
                "  \x1b[2mVS Code (or --vscode to add it to .vscode/launch.json):\x1b[0m\n{}",
                serde_json::to_string_pretty(&cfg).unwrap_or_default()
            );
        }
        *forwarding.lock().unwrap() = Some(f);
    };
    let opts = build::Opts {
        on: o.on,
        action: Action::Exec,
        release: false,
        lang: Some(lang),
        args: vec![script],
    };
    let code = build::run_on(&target, &p, &opts, &Console::Direct, &on_start)?;
    drop(forwarding);
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_and_configs() {
        let s = script(Lang::Go, 2345, &["--port".into(), "8080".into()], false).unwrap();
        assert!(
            s.contains("dlv debug --headless --listen=127.0.0.1:2345")
                && s.ends_with("-- --port 8080")
        );
        let s = script(Lang::Python, 5678, &["-m".into(), "app".into()], false).unwrap();
        assert!(
            s.contains("--listen 127.0.0.1:5678 --wait-for-client \"$@\"")
                && s.contains("set -- -m app")
        );
        assert!(default_port(Lang::CSharp).is_err());
        let c = vscode_config(Lang::Python, "pc", 5678, "/home/me/app", "/data/ws/src");
        assert_eq!(c["pathMappings"][0]["remoteRoot"], "/data/ws/src");
        let c = vscode_config(Lang::Rust, "pc", 1234, "/l", "/r");
        assert_eq!(c["sourceMap"]["/r"], "/l");
    }
}
