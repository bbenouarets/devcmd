//! `devcmd mcp`: a Model Context Protocol server on stdio, so coding agents
//! (Claude Code, Cursor, …) can use paired devices as tools. Every tool runs
//! this devcmd binary with the matching command and returns its output.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::Result;
use serde_json::{Value, json};

const PROTOCOL: &str = "2025-06-18";

struct Tool {
    name: &'static str,
    description: &'static str,
    /// (name, type, description, required)
    params: &'static [(&'static str, &'static str, &'static str, bool)],
}

const DIR: (&str, &str, &str, bool) = (
    "dir",
    "string",
    "Project or repository directory (absolute path; default: the server's working directory)",
    false,
);
const DEVICE: (&str, &str, &str, bool) = (
    "device",
    "string",
    "Paired device name (see devcmd_devices); default: the only suitable one",
    false,
);
const DEVICE_REQ: (&str, &str, &str, bool) = (
    "device",
    "string",
    "Paired device name (see devcmd_devices)",
    true,
);

const TOOLS: &[Tool] = &[
    Tool {
        name: "devcmd_devices",
        description: "List this device and the paired devices: online state, repositories, what they share (builds with toolchains, docker, ports, shell, clipboard).",
        params: &[],
    },
    Tool {
        name: "devcmd_status",
        description: "CPU load, memory, free disk and uptime of this and the paired devices.",
        params: &[("device", "string", "Only this device", false)],
    },
    Tool {
        name: "devcmd_repos",
        description: "List the git repositories served by a device (default: this one).",
        params: &[("device", "string", "Paired device name", false)],
    },
    Tool {
        name: "devcmd_build",
        description: "Build the project in `dir` on a paired device (Go, Rust, C#, Swift, Xcode, Node.js, Python, Java/Kotlin). Local files are synced; artifacts come back to .devcmd/out.",
        params: &[
            DIR,
            DEVICE,
            ("release", "boolean", "Optimised build", false),
            (
                "lang",
                "string",
                "Language if it cannot be detected: go, rust, csharp, swift, xcode, node, python, java",
                false,
            ),
            ("args", "array", "Extra arguments for the build tool", false),
        ],
    },
    Tool {
        name: "devcmd_test",
        description: "Run the tests of the project in `dir` on a paired device (device \"all\": on every build device at once, e.g. Linux and macOS).",
        params: &[
            DIR,
            DEVICE,
            ("release", "boolean", "Optimised build", false),
            ("lang", "string", "Language if it cannot be detected", false),
            ("args", "array", "Extra arguments for the test tool", false),
        ],
    },
    Tool {
        name: "devcmd_remote",
        description: "Run a shell command in the synced copy of the project in `dir` on a paired device that accepts builds.",
        params: &[DIR, DEVICE, ("command", "string", "Shell command", true)],
    },
    Tool {
        name: "devcmd_shell",
        description: "Run a command in the home directory of a paired device that shares its shell (not in a project copy). Returns output and exit code.",
        params: &[DEVICE, ("command", "string", "Shell command", true)],
    },
    Tool {
        name: "devcmd_send",
        description: "Send files or folders to the download folder of a paired device.",
        params: &[
            ("paths", "array", "Absolute paths of files or folders", true),
            DEVICE,
        ],
    },
    Tool {
        name: "devcmd_clipboard_get",
        description: "Read the clipboard of a paired device (it must share its clipboard).",
        params: &[DEVICE_REQ],
    },
    Tool {
        name: "devcmd_clipboard_set",
        description: "Put text on the clipboard of a paired device.",
        params: &[DEVICE_REQ, ("text", "string", "Text to copy", true)],
    },
    Tool {
        name: "devcmd_handoff",
        description: "Hand the repository in `dir` off to another device: branch, staged and unstaged changes and new files (the working tree here stays as it is). Continue there with devcmd_pickup.",
        params: &[
            DIR,
            DEVICE_REQ,
            ("env", "boolean", "Also send ignored .env files", false),
        ],
    },
    Tool {
        name: "devcmd_t3_move",
        description: "Move a T3 Code thread (by default the one this agent runs in) to another device: thread, transcript, attachments and repository state. It appears in T3 Code there and continues with its context. Only when the user asks for it.",
        params: &[
            DEVICE_REQ,
            (
                "thread",
                "string",
                "Thread id or part of its title (default: this thread)",
                false,
            ),
            (
                "project",
                "string",
                "Move all threads of this T3 project (title or folder; \"\" = the thread's project)",
                false,
            ),
            ("env", "boolean", "Also send ignored .env files", false),
            (
                "full",
                "boolean",
                "Copy the thread 1:1 incl. tool calls instead of T3 Code's session import",
                false,
            ),
        ],
    },
    Tool {
        name: "devcmd_t3_pull",
        description: "Fetch a T3 Code thread (or all threads of a project) from another device into T3 Code here, with transcript, attachments and repository state; it is archived there. Only when the user asks for it.",
        params: &[
            DEVICE_REQ,
            (
                "thread",
                "string",
                "Thread id or part of its title on that device (devcmd t3 list --on <device>)",
                false,
            ),
            (
                "project",
                "string",
                "Pull all threads of this T3 project there (title or folder)",
                false,
            ),
            ("env", "boolean", "Also fetch ignored .env files", false),
            (
                "full",
                "boolean",
                "Copy the thread 1:1 incl. tool calls instead of T3 Code's session import",
                false,
            ),
        ],
    },
    Tool {
        name: "devcmd_pickup",
        description: "Take over a handoff from another device in the repository `dir` (or list waiting handoffs with list=true).",
        params: &[
            DIR,
            (
                "name",
                "string",
                "Repository or device, if several handoffs wait",
                false,
            ),
            ("list", "boolean", "Only list waiting handoffs", false),
        ],
    },
    Tool {
        name: "devcmd_compose",
        description: "Run `docker compose` with the project in `dir` on a paired device (e.g. args [\"up\",\"-d\"] or [\"ps\"]).",
        params: &[
            DIR,
            DEVICE,
            ("args", "array", "Arguments for docker compose", true),
        ],
    },
    Tool {
        name: "devcmd_wake",
        description: "Wake a sleeping paired device (Wake-on-LAN) and wait until it is online.",
        params: &[DEVICE_REQ],
    },
    Tool {
        name: "devcmd_clean_scan",
        description: "Show which build output and dependency folders (target, node_modules, .venv, …) and tool caches take disk space below `dir`. Only lists them; deleting is up to the user (devcmd clean).",
        params: &[
            DIR,
            (
                "older_than",
                "string",
                "Only projects untouched for this long, e.g. 30d",
                false,
            ),
            ("caches", "boolean", "Include tool caches", false),
        ],
    },
    Tool {
        name: "devcmd_ports",
        description: "Show the dev servers running on this or a paired device: port, program (Vite, Next.js, Django, …), project folder, Docker container, and how to reach them.",
        params: &[
            (
                "device",
                "string",
                "Paired device name, or \"all\" (default: this device)",
                false,
            ),
            (
                "all",
                "boolean",
                "Also other programs and system services",
                false,
            ),
        ],
    },
    Tool {
        name: "devcmd_logs",
        description: "Read the last lines of a log on this or a paired device: the devcmd service, a Docker container (docker:<name>) or a user service (unit:<name>). With list=true: which logs exist.",
        params: &[
            (
                "device",
                "string",
                "Paired device name (default: this device)",
                false,
            ),
            (
                "source",
                "string",
                "devcmd (default), docker:<container> or unit:<service>",
                false,
            ),
            ("lines", "integer", "Number of lines (default 100)", false),
            ("list", "boolean", "List the available logs", false),
        ],
    },
    Tool {
        name: "devcmd_mirror_list",
        description: "Show which repositories of other devices are mirrored here as backups.",
        params: &[],
    },
];

fn schema(t: &Tool) -> Value {
    let mut props = serde_json::Map::new();
    let mut required = Vec::new();
    for (name, ty, desc, req) in t.params {
        let mut p = json!({ "type": ty, "description": desc });
        if *ty == "array" {
            p["items"] = json!({ "type": "string" });
        }
        props.insert(name.to_string(), p);
        if *req {
            required.push(*name);
        }
    }
    json!({ "type": "object", "properties": props, "required": required })
}

/// The devcmd command line for a tool call: (args, working dir, stdin).
/// (devcmd arguments, working directory, stdin)
type Invocation = (Vec<String>, Option<PathBuf>, Option<String>);

fn command_for(name: &str, a: &Value) -> Result<Invocation, String> {
    let s = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
    let list = |k: &str| {
        a.get(k)
            .and_then(Value::as_array)
            .map(|v| {
                v.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let need = |k: &str| {
        s(k).filter(|v| !v.is_empty())
            .ok_or_else(|| format!("missing argument: {k}"))
    };
    let dir = s("dir").map(PathBuf::from);
    let mut args: Vec<String> = Vec::new();
    let on = |args: &mut Vec<String>, flag: &str| {
        if let Some(d) = s("device") {
            args.extend([flag.to_string(), d]);
        }
    };
    let mut stdin = None;
    match name {
        "devcmd_devices" => args.push("devices".into()),
        "devcmd_status" => {
            args.push("status".into());
            args.extend(s("device"));
        }
        "devcmd_repos" => {
            args.push("repos".into());
            args.extend(s("device"));
        }
        "devcmd_build" | "devcmd_test" => {
            args.push(
                if name == "devcmd_build" {
                    "build"
                } else {
                    "test"
                }
                .into(),
            );
            on(&mut args, "--on");
            if b("release") {
                args.push("--release".into());
            }
            if let Some(l) = s("lang") {
                args.extend(["--lang".into(), l]);
            }
            let extra = list("args");
            if !extra.is_empty() {
                args.push("--".into());
                args.extend(extra);
            }
        }
        "devcmd_remote" => {
            args.push("remote".into());
            on(&mut args, "--on");
            args.extend(["--".into(), need("command")?]);
        }
        "devcmd_shell" => {
            args.push("shell".into());
            on(&mut args, "--on");
            args.extend(["--".into(), need("command")?]);
        }
        "devcmd_send" => {
            let paths = list("paths");
            if paths.is_empty() {
                return Err("missing argument: paths".into());
            }
            args.push("send".into());
            args.extend(paths);
            on(&mut args, "--to");
        }
        "devcmd_clipboard_get" => args.extend([
            "clip".into(),
            "--text".into(),
            "--from".into(),
            need("device")?,
        ]),
        "devcmd_clipboard_set" => {
            args.extend([
                "clip".into(),
                "--text".into(),
                "--to".into(),
                need("device")?,
            ]);
            stdin = Some(need("text")?);
        }
        "devcmd_handoff" => {
            args.extend(["handoff".into(), need("device")?]);
            if b("env") {
                args.push("--env".into());
            }
        }
        "devcmd_t3_move" | "devcmd_t3_pull" => {
            let pull = name == "devcmd_t3_pull";
            args.extend(["t3".into(), if pull { "pull" } else { "move" }.into()]);
            args.extend(s("thread"));
            args.extend([if pull { "--from" } else { "--to" }.into(), need("device")?]);
            if let Some(p) = s("project") {
                args.push(format!("--project={p}"));
            }
            if b("env") {
                args.push("--env".into());
            }
            if b("full") {
                args.push("--full".into());
            }
        }
        "devcmd_pickup" => {
            args.push("pickup".into());
            if b("list") {
                args.push("--list".into());
            }
            args.extend(s("name"));
        }
        "devcmd_compose" => {
            let extra = list("args");
            if extra.is_empty() {
                return Err("missing argument: args".into());
            }
            args.push("compose".into());
            on(&mut args, "--on");
            args.extend(extra);
        }
        "devcmd_wake" => args.extend(["wake".into(), need("device")?]),
        "devcmd_mirror_list" => args.extend(["mirror".into(), "list".into()]),
        "devcmd_logs" => {
            args.push("logs".into());
            on(&mut args, "--on");
            if b("list") {
                args.push("--list".into());
            } else {
                args.extend(s("source"));
                if let Some(n) = a.get("lines").and_then(Value::as_u64) {
                    args.extend(["-n".into(), n.to_string()]);
                }
            }
        }
        "devcmd_ports" => {
            args.push("ports".into());
            on(&mut args, "--on");
            if b("all") {
                args.push("--all".into());
            }
        }
        "devcmd_clean_scan" => {
            args.extend(["clean".into(), "--dry-run".into()]);
            if let Some(a) = s("older_than") {
                args.extend(["--older-than".into(), a]);
            }
            if b("caches") {
                args.push("--caches".into());
            }
        }
        _ => return Err(format!("unknown tool {name}")),
    }
    Ok((args, dir, stdin))
}

fn call(name: &str, a: &Value) -> Value {
    let (args, dir, stdin) = match command_for(name, a) {
        Ok(c) => c,
        Err(e) => return json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    };
    if let Some(d) = &dir
        && !d.is_dir()
    {
        return json!({ "content": [{ "type": "text", "text": format!("{} is not a directory", d.display()) }], "isError": true });
    }
    let result = (|| -> io::Result<std::process::Output> {
        let mut c = Command::new(std::env::current_exe()?);
        c.args(&args)
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(d) = &dir {
            c.current_dir(d);
        }
        let mut child = c.spawn()?;
        if let Some(text) = &stdin {
            let mut i = child.stdin.take().expect("stdin");
            i.write_all(text.as_bytes())?;
        }
        child.wait_with_output()
    })();
    match result {
        Ok(out) => {
            let mut text = crate::util::strip_ansi(&String::from_utf8_lossy(&out.stdout));
            let err = crate::util::strip_ansi(&String::from_utf8_lossy(&out.stderr));
            if !err.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            let code = out.status.code().unwrap_or(-1);
            if code != 0 {
                text.push_str(&format!("\n[exit code {code}]"));
            }
            if text.trim().is_empty() {
                text = "done".into();
            }
            json!({ "content": [{ "type": "text", "text": text }], "isError": code != 0 })
        }
        Err(e) => {
            json!({ "content": [{ "type": "text", "text": format!("could not run devcmd: {e}") }], "isError": true })
        }
    }
}

fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    // Notifications get no answer.
    let id = id?;
    let result = match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "devcmd", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "devcmd connects the user's own paired devices (laptop, desktop, Mac, Linux box). Use devcmd_devices first to see which devices exist and what they share. Builds, tests and commands run on another device with the local project files synced there."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(
            json!({ "tools": TOOLS.iter().map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": schema(t) })).collect::<Vec<_>>() }),
        ),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if TOOLS.iter().any(|t| t.name == name) {
                Ok(call(name, params.get("arguments").unwrap_or(&Value::Null)))
            } else {
                Err((-32602, format!("unknown tool {name}")))
            }
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

pub fn run() -> Result<()> {
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let r: Vec<Value> = batch.iter().filter_map(handle).collect();
                (!r.is_empty()).then_some(Value::Array(r))
            }
            Ok(msg) => handle(&msg),
            Err(_) => Some(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }),
            ),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol() {
        let init = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let list = handle(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 10);
        let bad = handle(&json!({"jsonrpc":"2.0","id":3,"method":"nope"})).unwrap();
        assert_eq!(bad["error"]["code"], -32601);
        let (args, _, stdin) =
            command_for("devcmd_clipboard_set", &json!({"device":"mac","text":"hi"})).unwrap();
        assert_eq!(args, ["clip", "--text", "--to", "mac"]);
        assert_eq!(stdin.as_deref(), Some("hi"));
        let (args, _, _) = command_for(
            "devcmd_build",
            &json!({"device":"pc","release":true,"args":["--bin","x"]}),
        )
        .unwrap();
        assert_eq!(
            args,
            ["build", "--on", "pc", "--release", "--", "--bin", "x"]
        );
        assert!(command_for("devcmd_shell", &json!({})).is_err());
    }
}
