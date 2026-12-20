//! `init.lua`: the TUI's Lua configuration, modelled on Neovim's API under
//! the global `devcmd` (see docs/lua.md).
//!
//! Lua never touches the [`App`] directly: API functions record keymap
//! changes and requests in [`Shared`], and the app applies them after every
//! call into Lua ([`App::lua_drain`]). Queries (`devcmd.api.current()`) read a
//! snapshot taken before the call. Errors in user code become error notices
//! with `file:line`; a call that runs longer than five seconds is stopped.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, Lua, RegistryKey, Table, Value, VmState};
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::tui::keymap::{self, Key, Mapping, Rhs, Source};
use crate::tui::theme as th;
use crate::tui::ui;

/// Events for `devcmd.api.create_autocmd`.
pub const EVENTS: [&str; 5] = [
    "UIEnter",
    "ToolEnter",
    "RepoChanged",
    "RunFinished",
    "JobDone",
];

/// Options of `devcmd.o` (the `[tui]` keys plus timeouts).
pub const OPTIONS: [&str; 14] = [
    "timeoutlen",
    "whichkey_delay",
    "theme",
    "border",
    "statusline",
    "icons",
    "transparent",
    "density",
    "cursorline",
    "toolbar",
    "colors",
    "startscreen",
    "plugins_autocheck",
    "layout",
];

/// Longest a single call into Lua may run.
const CALL_LIMIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(5)
};

pub struct MapOp {
    pub mode: String,
    pub lhs: Vec<Key>,
    pub op: Op,
    /// The plugin that made it (None: init.lua and its modules).
    pub plugin: Option<String>,
}

pub enum Op {
    Set(Mapping),
    Del(String),
    Group(String),
}

pub struct UserCmd {
    pub func: Rc<RegistryKey>,
    pub desc: String,
    pub plugin: Option<String>,
}

pub struct Autocmd {
    pub id: i64,
    pub event: String,
    pub pattern: Option<String>,
    pub func: Rc<RegistryKey>,
    pub plugin: Option<String>,
}

/// A tool registered with `devcmd.tool.register`.
pub struct LuaTool {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub desc: String,
    pub needs_repo: bool,
    pub render: Rc<RegistryKey>,
    pub plugin: Option<String>,
    /// `layout = { ratio = 40 }`: the list's share next to the detail.
    pub ratio: Option<u16>,
}

/// What Lua asked the app to do.
pub enum Req {
    Notify(Level, String),
    Action(String),
    Run {
        title: String,
        args: Vec<String>,
    },
    Shell {
        title: String,
        cmd: String,
    },
    Select {
        prompt: String,
        labels: Vec<String>,
        cb: Rc<RegistryKey>,
    },
    Input {
        prompt: String,
        default: String,
        cb: Rc<RegistryKey>,
    },
    Refresh,
    /// Keys to press (a lazy plugin's key after loading it).
    Feed(String),
}

/// The app's state as Lua sees it during a call.
#[derive(Default, Clone)]
pub struct Ctx {
    pub tool: String,
    pub mode: String,
    pub focus: String,
    pub repo: Option<String>,
    pub repo_name: String,
    pub branch: String,
    pub cwd: String,
    pub selection: Vec<(&'static str, String)>,
    /// Custom tool: its rendered items and the selected index (0-based).
    pub items: Option<(Rc<RegistryKey>, usize)>,
}

#[derive(Default)]
pub struct Shared {
    pub reqs: Vec<Req>,
    pub maps: Vec<MapOp>,
    pub commands: BTreeMap<String, UserCmd>,
    pub autocmds: Vec<Autocmd>,
    pub tools: Vec<LuaTool>,
    /// `devcmd.startscreen.set` (applied after the call).
    pub startscreen: Option<super::start::Custom>,
    pub ctx: Ctx,
    /// The keymaps in effect (for `devcmd.keymap.list`).
    pub keymaps: Rc<keymap::Keymaps>,
    pub plugins: super::plugins::PluginRt,
    next_id: i64,
}

pub struct Runtime {
    pub lua: Lua,
    pub sh: Rc<RefCell<Shared>>,
    deadline: Rc<Cell<Option<Instant>>>,
    /// The config directory (init.lua, lua/).
    pub dir: PathBuf,
}

/// The prelude: option proxies, helpers written in Lua.
const PRELUDE: &str = r##"
local r = devcmd._r
devcmd._o_dirty = false
local known = {}
for _, k in ipairs(r.options) do known[k] = true end
devcmd.o = setmetatable({}, {
  __index = function(_, k) return devcmd._o[k] end,
  __newindex = function(_, k, v)
    if not known[k] then error("unknown option '" .. tostring(k) .. "'", 2) end
    devcmd._o[k] = v
    devcmd._o_dirty = true
  end,
})
devcmd.opt = devcmd.o
function devcmd.inspect(v, depth)
  depth = depth or 0
  if type(v) == "string" then return string.format("%q", v) end
  if type(v) ~= "table" then return tostring(v) end
  if depth > 3 then return "{…}" end
  local parts = {}
  for k, x in pairs(v) do
    local key = type(k) == "string" and k:match("^[%a_][%w_]*$") and k or ("[" .. devcmd.inspect(k, depth + 1) .. "]")
    parts[#parts + 1] = key .. " = " .. devcmd.inspect(x, depth + 1)
  end
  table.sort(parts)
  return "{ " .. table.concat(parts, ", ") .. " }"
end
function devcmd.ui.select(items, opts, on_choice)
  opts = opts or {}
  local labels = {}
  for i, it in ipairs(items) do
    labels[i] = opts.format_item and tostring(opts.format_item(it)) or (type(it) == "table" and (it.text or it.label or devcmd.inspect(it)) or tostring(it))
  end
  r.select(opts.prompt or "Select", labels, function(i) on_choice(items[i], i) end)
end
function devcmd.ui.input(opts, on_confirm)
  if type(opts) == "string" then opts = { prompt = opts } end
  opts = opts or {}
  r.input(opts.prompt or "Input", opts.default or "", on_confirm)
end
devcmd.notify = devcmd.api.notify
print = function(...)
  local t = {}
  for i = 1, select("#", ...) do t[i] = tostring((select(i, ...))) end
  devcmd.api.notify(table.concat(t, " "))
end
"##;

/// `file:line` of the Lua code calling into Rust.
pub(super) fn caller(lua: &Lua, dir: &Path) -> String {
    lua.inspect_stack(1, |d| {
        // The full chunk name: short_src cuts long paths to "...tail" (60 bytes).
        let src = d
            .source()
            .source
            .map(|s| s.trim_start_matches(['@', '=']).to_string())
            .unwrap_or_default();
        format!("{}:{}", shorten(&src, dir), d.current_line().unwrap_or(0))
    })
    .unwrap_or_else(|| "lua".into())
}

fn shorten(s: &str, dir: &Path) -> String {
    let d = format!("{}/", dir.display());
    let s = s.replace(&d, "");
    super::plugins::ROOT.with(|r| {
        if r.borrow().is_empty() {
            s.clone()
        } else {
            s.replace(&format!("{}/", r.borrow()), "")
        }
    })
}

/// A Lua error as one line: `init.lua:12: message`.
pub fn fmt_err(e: &mlua::Error, dir: &Path) -> String {
    let text = match e {
        mlua::Error::CallbackError { cause, .. } => return fmt_err(cause, dir),
        mlua::Error::WithContext { cause, .. } => return fmt_err(cause, dir),
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    let first = text
        .split("\nstack traceback")
        .next()
        .unwrap_or(&text)
        .trim();
    shorten(first, dir).replace('\n', " ")
}

fn rt_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

fn level(s: Option<String>) -> Level {
    match s.as_deref().map(str::to_lowercase).as_deref() {
        Some("error") => Level::Error,
        Some("warn" | "warning") => Level::Error,
        Some("success" | "ok") => Level::Success,
        _ => Level::Info,
    }
}

/// Mode names: `"n"`/`""` are `normal`; a table means several modes.
fn modes(v: Value) -> mlua::Result<Vec<String>> {
    let one = |s: String| {
        if s.is_empty() || s == "n" {
            "normal".to_string()
        } else {
            s
        }
    };
    match v {
        Value::String(s) => Ok(vec![one(s.to_string_lossy())]),
        Value::Table(t) => t.sequence_values::<String>().map(|s| s.map(one)).collect(),
        Value::Nil => Ok(vec!["normal".into()]),
        _ => Err(rt_err("mode must be a string or a list of strings")),
    }
}

impl Runtime {
    /// A fresh Lua state with the `devcmd` API; `opts` fills `devcmd.o`.
    pub fn new(
        dir: &Path,
        leader: &str,
        opts: Vec<(&'static str, OptVal)>,
    ) -> mlua::Result<Runtime> {
        let lua = Lua::new();
        let sh = Rc::new(RefCell::new(Shared::default()));
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let dl = deadline.clone();
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(20_000),
            move |_, _| match dl.get() {
                Some(t) if Instant::now() > t => Err(rt_err(format!(
                    "stopped: took longer than {} s",
                    CALL_LIMIT.as_secs_f32()
                ))),
                _ => Ok(VmState::Continue),
            },
        )?;
        let g = lua.globals();
        let devcmd = lua.create_table()?;
        let api = lua.create_table()?;
        let km = lua.create_table()?;
        let ui_t = lua.create_table()?;
        let tool = lua.create_table()?;
        let startscreen = lua.create_table()?;
        let r = lua.create_table()?;
        let gvars = lua.create_table()?;
        gvars.set("mapleader", leader)?;
        let o = lua.create_table()?;
        for (k, v) in opts {
            match v {
                OptVal::Bool(b) => o.set(k, b)?,
                OptVal::Int(i) => o.set(k, i)?,
                OptVal::Str(s) => o.set(k, s)?,
                OptVal::List(l) => o.set(k, l)?,
                OptVal::Map(m) => o.set(k, m)?,
            }
        }
        r.set("options", OPTIONS.to_vec())?;
        devcmd.set("version", env!("CARGO_PKG_VERSION"))?;
        devcmd.set("config_dir", dir.display().to_string())?;
        devcmd.set("g", gvars)?;
        devcmd.set("_o", o)?;
        let d = dir.to_path_buf();

        // keymap.set / del / group / list
        let (s, dd) = (sh.clone(), d.clone());
        km.set(
            "set",
            lua.create_function(
                move |lua, (mode, lhs, rhs, opts): (Value, String, Value, Option<Table>)| {
                    let at = caller(lua, &dd);
                    let leader = leader_of(lua)?;
                    let seq = keymap::parse_seq(&lhs, &leader).map_err(rt_err)?;
                    if seq.is_empty() {
                        return Err(rt_err("empty lhs"));
                    }
                    let desc = opts
                        .as_ref()
                        .and_then(|o| o.get::<Option<String>>("desc").ok().flatten());
                    let rhs = match rhs {
                        Value::String(a) => Rhs::Action(a.to_string_lossy()),
                        Value::Function(f) => Rhs::Lua(Rc::new(lua.create_registry_value(f)?)),
                        _ => return Err(rt_err("rhs must be an action name or a function")),
                    };
                    // Empty: described by its action when the keymaps are built.
                    let desc = desc.unwrap_or_default();
                    let plugin = s.borrow().plugins.owner.clone();
                    for mode in modes(mode)? {
                        let m = Mapping {
                            rhs: rhs.clone(),
                            desc: desc.clone(),
                            source: Source::User(at.clone()),
                        };
                        s.borrow_mut().maps.push(MapOp {
                            mode,
                            lhs: seq.clone(),
                            op: Op::Set(m),
                            plugin: plugin.clone(),
                        });
                    }
                    Ok(())
                },
            )?,
        )?;
        let (s, dd) = (sh.clone(), d.clone());
        km.set(
            "del",
            lua.create_function(move |lua, (mode, lhs): (Value, String)| {
                let at = caller(lua, &dd);
                let seq = keymap::parse_seq(&lhs, &leader_of(lua)?).map_err(rt_err)?;
                let plugin = s.borrow().plugins.owner.clone();
                for mode in modes(mode)? {
                    s.borrow_mut().maps.push(MapOp {
                        mode,
                        lhs: seq.clone(),
                        op: Op::Del(at.clone()),
                        plugin: plugin.clone(),
                    });
                }
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        km.set(
            "group",
            lua.create_function(move |lua, (mode, lhs, name): (Value, String, String)| {
                let seq = keymap::parse_seq(&lhs, &leader_of(lua)?).map_err(rt_err)?;
                let plugin = s.borrow().plugins.owner.clone();
                for mode in modes(mode)? {
                    s.borrow_mut().maps.push(MapOp {
                        mode,
                        lhs: seq.clone(),
                        op: Op::Group(name.clone()),
                        plugin: plugin.clone(),
                    });
                }
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        km.set(
            "list",
            lua.create_function(move |lua, mode: Option<String>| {
                let out = lua.create_table()?;
                let km = s.borrow().keymaps.clone();
                for (m, lhs, map) in km.list() {
                    if mode.as_ref().is_some_and(|x| *x != m) {
                        continue;
                    }
                    let t = lua.create_table()?;
                    t.set("mode", m)?;
                    t.set("lhs", lhs)?;
                    t.set("rhs", map.target())?;
                    t.set("desc", map.desc)?;
                    t.set("source", map.source.label())?;
                    out.push(t)?;
                }
                Ok(out)
            })?,
        )?;

        // Actions, commands, runs.
        let s = sh.clone();
        let action = lua.create_function(move |_, name: String| {
            s.borrow_mut().reqs.push(Req::Action(name));
            Ok(())
        })?;
        devcmd.set("action", action.clone())?;
        devcmd.set("cmd", action)?;
        let s = sh.clone();
        devcmd.set(
            "run",
            lua.create_function(move |_, (args, opts): (Vec<String>, Option<Table>)| {
                if args.is_empty() {
                    return Err(rt_err(
                        "devcmd.run: no arguments (e.g. {\"build\", \"--on\", \"mac\"})",
                    ));
                }
                let title = opts
                    .and_then(|o| o.get::<Option<String>>("title").ok().flatten())
                    .unwrap_or_else(|| format!("devcmd {}", args.join(" ")));
                s.borrow_mut().reqs.push(Req::Run { title, args });
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        devcmd.set(
            "system",
            lua.create_function(move |_, cmd: Value| {
                let dir = s
                    .borrow()
                    .ctx
                    .repo
                    .clone()
                    .unwrap_or_else(|| s.borrow().ctx.cwd.clone());
                let mut c = match cmd {
                    Value::String(sh) => {
                        let mut c = std::process::Command::new("sh");
                        c.arg("-c").arg(sh.to_string_lossy());
                        c
                    }
                    Value::Table(t) => {
                        let argv: Vec<String> =
                            t.sequence_values::<String>().collect::<mlua::Result<_>>()?;
                        let (p, rest) = argv
                            .split_first()
                            .ok_or_else(|| rt_err("devcmd.system: empty command"))?;
                        let mut c = std::process::Command::new(p);
                        c.args(rest);
                        c
                    }
                    _ => return Err(rt_err("devcmd.system: a string or a list")),
                };
                if !dir.is_empty() {
                    c.current_dir(dir);
                }
                let o = c
                    .stdin(std::process::Stdio::null())
                    .output()
                    .map_err(|e| rt_err(e.to_string()))?;
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
                Ok((text, o.status.code().unwrap_or(-1)))
            })?,
        )?;

        // api
        let s = sh.clone();
        api.set(
            "notify",
            lua.create_function(move |_, (msg, lvl): (Value, Option<String>)| {
                let text = match msg {
                    Value::String(s) => s.to_string_lossy(),
                    other => format!("{other:?}"),
                };
                s.borrow_mut().reqs.push(Req::Notify(level(lvl), text));
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "current",
            lua.create_function(move |lua, ()| ctx_table(lua, &s.borrow().ctx))?,
        )?;
        let s = sh.clone();
        api.set(
            "open_tool",
            lua.create_function(move |_, id: String| {
                s.borrow_mut()
                    .reqs
                    .push(Req::Action(format!("tool.open:{id}")));
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "shell",
            lua.create_function(move |_, (cmd, opts): (String, Option<Table>)| {
                let title = opts
                    .and_then(|o| o.get::<Option<String>>("title").ok().flatten())
                    .unwrap_or_else(|| cmd.clone());
                s.borrow_mut().reqs.push(Req::Shell { title, cmd });
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "refresh",
            lua.create_function(move |_, ()| {
                s.borrow_mut().reqs.push(Req::Refresh);
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "create_user_command",
            lua.create_function(
                move |lua, (name, f, opts): (String, Function, Option<Table>)| {
                    if name.is_empty() || name.contains(char::is_whitespace) {
                        return Err(rt_err(format!("invalid command name \"{name}\"")));
                    }
                    let desc = opts
                        .and_then(|o| o.get::<Option<String>>("desc").ok().flatten())
                        .unwrap_or_default();
                    let func = Rc::new(lua.create_registry_value(f)?);
                    let plugin = s.borrow().plugins.owner.clone();
                    s.borrow_mut()
                        .commands
                        .insert(name, UserCmd { func, desc, plugin });
                    Ok(())
                },
            )?,
        )?;
        let s = sh.clone();
        api.set(
            "del_user_command",
            lua.create_function(move |_, name: String| {
                s.borrow_mut().commands.remove(&name);
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "create_autocmd",
            lua.create_function(move |lua, (events, opts): (Value, Table)| {
                let events = match events {
                    Value::String(e) => vec![e.to_string_lossy()],
                    Value::Table(t) => {
                        t.sequence_values::<String>().collect::<mlua::Result<_>>()?
                    }
                    _ => return Err(rt_err("event must be a string or a list")),
                };
                let f: Function = opts
                    .get::<Option<Function>>("callback")?
                    .ok_or_else(|| rt_err("create_autocmd: callback missing"))?;
                let pattern: Option<String> = opts.get("pattern")?;
                let func = Rc::new(lua.create_registry_value(f)?);
                let mut sh = s.borrow_mut();
                sh.next_id += 1;
                let id = sh.next_id;
                for e in events {
                    if !EVENTS.contains(&e.as_str()) {
                        return Err(rt_err(format!(
                            "unknown event \"{e}\" (events: {})",
                            EVENTS.join(", ")
                        )));
                    }
                    let plugin = sh.plugins.owner.clone();
                    sh.autocmds.push(Autocmd {
                        id,
                        event: e,
                        pattern: pattern.clone(),
                        func: func.clone(),
                        plugin,
                    });
                }
                Ok(id)
            })?,
        )?;
        let s = sh.clone();
        api.set(
            "del_autocmd",
            lua.create_function(move |_, id: i64| {
                s.borrow_mut().autocmds.retain(|a| a.id != id);
                Ok(())
            })?,
        )?;

        // ui (wrapped by the prelude)
        let s = sh.clone();
        r.set(
            "select",
            lua.create_function(
                move |lua, (prompt, labels, cb): (String, Vec<String>, Function)| {
                    let cb = Rc::new(lua.create_registry_value(cb)?);
                    s.borrow_mut().reqs.push(Req::Select { prompt, labels, cb });
                    Ok(())
                },
            )?,
        )?;
        let s = sh.clone();
        r.set(
            "input",
            lua.create_function(
                move |lua, (prompt, default, cb): (String, String, Function)| {
                    let cb = Rc::new(lua.create_registry_value(cb)?);
                    s.borrow_mut().reqs.push(Req::Input {
                        prompt,
                        default,
                        cb,
                    });
                    Ok(())
                },
            )?,
        )?;

        // tool.register
        let (s, dd) = (sh.clone(), d.clone());
        tool.set(
            "register",
            lua.create_function(move |lua, spec: Table| {
                let at = caller(lua, &dd);
                let id: String = spec
                    .get::<Option<String>>("id")?
                    .ok_or_else(|| rt_err("tool.register: id missing"))?;
                if id.is_empty()
                    || !id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err(rt_err(format!(
                        "tool.register: invalid id \"{id}\" (letters, digits, - and _)"
                    )));
                }
                if crate::tui::tools::TOOLS.iter().any(|t| t.id == id)
                    || crate::tui::tools::panel_tab(&id).is_some()
                    || keymap::OVERLAYS.contains(&id.as_str())
                    || id == "normal"
                {
                    return Err(rt_err(format!(
                        "tool.register: \"{id}\" is a built-in name"
                    )));
                }
                let render: Function = spec
                    .get::<Option<Function>>("render")?
                    .ok_or_else(|| rt_err("tool.register: render function missing"))?;
                let title = spec
                    .get::<Option<String>>("title")?
                    .unwrap_or_else(|| id.clone());
                let icon = spec
                    .get::<Option<String>>("icon")?
                    .unwrap_or_else(|| "•".into());
                let desc = spec.get::<Option<String>>("desc")?.unwrap_or_default();
                let needs_repo = spec.get::<Option<bool>>("needs_repo")?.unwrap_or(false);
                let ratio = match spec.get::<Option<Table>>("layout")? {
                    Some(l) => l.get::<Option<u16>>("ratio")?.map(|r| r.clamp(10, 90)),
                    None => None,
                };
                let leader = leader_of(lua)?;
                let mut sh = s.borrow_mut();
                if let Some(keys) = spec.get::<Option<Table>>("keys")? {
                    for pair in keys.pairs::<String, Value>() {
                        let (lhs, v) = pair?;
                        let (rhs, desc) = match v {
                            Value::Function(f) => (
                                Rhs::Lua(Rc::new(lua.create_registry_value(f)?)),
                                String::new(),
                            ),
                            Value::String(a) => (Rhs::Action(a.to_string_lossy()), String::new()),
                            Value::Table(t) => {
                                let desc = t.get::<Option<String>>("desc")?.unwrap_or_default();
                                match t.get::<Value>(1)? {
                                    Value::Function(f) => {
                                        (Rhs::Lua(Rc::new(lua.create_registry_value(f)?)), desc)
                                    }
                                    Value::String(a) => (Rhs::Action(a.to_string_lossy()), desc),
                                    _ => {
                                        return Err(rt_err(format!(
                                            "tool {id}: key {lhs}: {{ function, desc = … }}"
                                        )));
                                    }
                                }
                            }
                            _ => {
                                return Err(rt_err(format!(
                                    "tool {id}: key {lhs}: a function or an action name"
                                )));
                            }
                        };
                        let seq = keymap::parse_seq(&lhs, &leader).map_err(rt_err)?;
                        let plugin = sh.plugins.owner.clone();
                        sh.maps.push(MapOp {
                            mode: id.clone(),
                            lhs: seq,
                            op: Op::Set(Mapping {
                                rhs,
                                desc,
                                source: Source::User(at.clone()),
                            }),
                            plugin,
                        });
                    }
                }
                let render = Rc::new(lua.create_registry_value(render)?);
                sh.tools.retain(|t| t.id != id);
                let plugin = sh.plugins.owner.clone();
                sh.tools.push(LuaTool {
                    id,
                    title,
                    icon,
                    desc,
                    needs_repo,
                    render,
                    plugin,
                    ratio,
                });
                Ok(())
            })?,
        )?;

        // startscreen.set / open
        let s = sh.clone();
        startscreen.set(
            "set",
            lua.create_function(move |lua, spec: Table| {
                let leader = leader_of(lua)?;
                let mut c = s.borrow().startscreen.clone().unwrap_or_default();
                match spec.get::<Value>("header")? {
                    Value::Nil => {}
                    v => c.header = Some(lines_of(v).ok_or_else(|| rt_err("startscreen.set: header must be a string or a list of strings"))?),
                }
                if let Some(list) = spec.get::<Option<Table>>("buttons")? {
                    let mut out = Vec::new();
                    for b in list.sequence_values::<Table>() {
                        let b = b?;
                        let key: String = b.get::<Option<String>>("key")?.ok_or_else(|| rt_err("startscreen.set: a button needs a key"))?;
                        let seq = keymap::parse_seq(&key, &leader).map_err(rt_err)?;
                        let [k] = seq[..] else { return Err(rt_err(format!("startscreen.set: button key \"{key}\" must be a single key"))) };
                        let desc = b.get::<Option<String>>("desc")?.unwrap_or_default();
                        let act = match b.get::<Value>("action")? {
                            Value::String(a) => super::start::Act::Action(a.to_string_lossy()),
                            Value::Function(f) => super::start::Act::Lua(Rc::new(lua.create_registry_value(f)?)),
                            _ => return Err(rt_err(format!("startscreen.set: button {key}: action must be an action name or a function"))),
                        };
                        out.push(super::start::Button { key: k, icon: b.get::<Option<String>>("icon")?.unwrap_or_default(), desc, act });
                    }
                    c.buttons = Some(out);
                }
                match spec.get::<Value>("footer")? {
                    Value::Nil => {}
                    Value::Function(f) => c.footer = Some(super::start::Footer::Lua(Rc::new(lua.create_registry_value(f)?))),
                    v => c.footer = Some(super::start::Footer::Lines(lines_of(v).ok_or_else(|| rt_err("startscreen.set: footer must be a string, a list or a function"))?)),
                }
                s.borrow_mut().startscreen = Some(c);
                Ok(())
            })?,
        )?;
        let s = sh.clone();
        startscreen.set(
            "open",
            lua.create_function(move |_, ()| {
                s.borrow_mut()
                    .reqs
                    .push(Req::Action("tool.open:start".into()));
                Ok(())
            })?,
        )?;
        devcmd.set("startscreen", startscreen)?;
        devcmd.set("keymap", km)?;
        devcmd.set("api", api)?;
        devcmd.set("ui", ui_t)?;
        devcmd.set("tool", tool)?;
        super::plugins::api(&lua, &devcmd, &r, &sh, dir)?;
        devcmd.set("_r", r)?;
        g.set("devcmd", devcmd)?;
        // require() finds modules in <config>/lua, like Neovim's runtimepath.
        let package: Table = g.get("package")?;
        let path: String = package.get("path")?;
        let lua_dir = dir.join("lua");
        package.set(
            "path",
            format!("{0}/?.lua;{0}/?/init.lua;{path}", lua_dir.display()),
        )?;
        lua.load(PRELUDE).set_name("=devcmd").exec()?;
        lua.load(super::plugins::PRELUDE)
            .set_name("=devcmd.plugins")
            .exec()?;
        Ok(Runtime {
            lua,
            sh,
            deadline,
            dir: dir.to_path_buf(),
        })
    }

    /// Runs a file (init.lua).
    pub fn exec_file(&self, path: &Path) -> Result<(), String> {
        let code = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Relative to the config dir, so messages say `init.lua:12` however
        // long the path is (Lua cuts chunk names beyond 60 bytes).
        let name = format!(
            "@{}",
            path.strip_prefix(&self.dir).unwrap_or(path).display()
        );
        self.guard(|| self.lua.load(code).set_name(name).exec())
    }

    /// Runs Lua code (tests).
    #[cfg(test)]
    pub fn exec(&self, code: &str, name: &str) -> Result<(), String> {
        self.guard(|| self.lua.load(code).set_name(format!("={name}")).exec())
    }

    /// Calls a stored function.
    pub fn call(&self, f: &RegistryKey, args: impl mlua::IntoLuaMulti) -> Result<Value, String> {
        self.guard(|| self.lua.registry_value::<Function>(f)?.call::<Value>(args))
    }

    /// Runs `f` with the time limit (unless a call is running already).
    pub fn guard<R>(&self, f: impl FnOnce() -> mlua::Result<R>) -> Result<R, String> {
        let outer = self.deadline.get();
        if outer.is_none() {
            self.deadline.set(Some(Instant::now() + CALL_LIMIT));
        }
        let r = f().map_err(|e| fmt_err(&e, &self.dir));
        self.deadline.set(outer);
        r
    }

    /// `devcmd.g.mapleader`.
    pub fn leader(&self) -> Option<String> {
        let d: Table = self.lua.globals().get("devcmd").ok()?;
        d.get::<Table>("g").ok()?.get::<String>("mapleader").ok()
    }

    /// The options set since the last call (`devcmd.o.x = …`), if any.
    pub fn take_options(&self) -> Option<Vec<(String, Value)>> {
        let d: Table = self.lua.globals().get("devcmd").ok()?;
        if !d.get::<bool>("_o_dirty").unwrap_or(false) {
            return None;
        }
        let _ = d.set("_o_dirty", false);
        let o: Table = d.get("_o").ok()?;
        Some(o.pairs::<String, Value>().filter_map(Result::ok).collect())
    }

    pub fn ctx(&self) -> mlua::Result<Table> {
        ctx_table(&self.lua, &self.sh.borrow().ctx)
    }
}

fn leader_of(lua: &Lua) -> mlua::Result<Vec<Key>> {
    let d: Table = lua.globals().get("devcmd")?;
    let l: String = d
        .get::<Table>("g")?
        .get::<Option<String>>("mapleader")?
        .unwrap_or_else(|| " ".into());
    keymap::parse_seq(&l, &[]).map_err(rt_err)
}

fn ctx_table(lua: &Lua, c: &Ctx) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("tool", c.tool.clone())?;
    t.set("mode", c.mode.clone())?;
    t.set("focus", c.focus.clone())?;
    t.set("repo", c.repo.clone())?;
    t.set("repo_name", c.repo_name.clone())?;
    t.set("branch", c.branch.clone())?;
    t.set("cwd", c.cwd.clone())?;
    let sel = lua.create_table()?;
    for (k, v) in &c.selection {
        sel.set(*k, v.clone())?;
    }
    t.set("selection", sel)?;
    if let Some((items, i)) = &c.items {
        let items: Table = lua.registry_value(items)?;
        t.set("index", i + 1)?;
        t.set("item", items.get::<Value>(i + 1)?)?;
    }
    Ok(t)
}

/// A commented starter init.lua (`devcmd tui --init`): options, examples of
/// the API, and every default mapping as a line to copy.
pub fn starter() -> String {
    let mut out = String::from(STARTER);
    out.push_str("\n-- Default mappings (built in; uncomment and change a line to remap, or\n-- use devcmd.keymap.del to remove one). Modes: \"normal\" (everywhere), a tool id\n-- (devices, run …), \"git\" and its panels (status, branches, log, stash, worktrees),\n-- sub-modes storage/jobs, git overlays (hunks, rebase …).\n");
    let km = keymap::Keymaps::builtin(" ");
    let mut last = String::new();
    for (mode, lhs, m) in km.list() {
        if mode != last {
            out.push_str(&format!("\n-- {mode}\n"));
            last = mode.clone();
        }
        out.push_str(&format!(
            "-- devcmd.keymap.set({mode:?}, {lhs:?}, {:?}, {{ desc = {:?} }})\n",
            m.target(),
            m.desc
        ));
    }
    out
}

const STARTER: &str = r##"-- devcmd TUI configuration (Lua 5.4). Runs when `devcmd` / `devcmd tui` starts;
-- `:reload` in the command palette runs it again, `devcmd tui --clean` skips it.
-- It runs with your permissions like any program you start – see docs/lua.md.
-- Modules: require("x") loads ~/.config/devcmd/lua/x.lua.

-- Leader key for the default sequences (<leader>g = Git …). Set it first:
-- mappings use the leader in effect when they are defined.
devcmd.g.mapleader = " "

-- Options ([tui] in config.toml; these win).
-- devcmd.o.timeoutlen = 1000      -- ms an ambiguous sequence waits for more keys
-- devcmd.o.whichkey_delay = 300   -- ms before the which-key popup shows
-- devcmd.o.theme = "tokyonight-storm"
-- devcmd.o.border = "rounded"     -- rounded · plain · double · thick · none
-- devcmd.o.statusline = "powerline"
-- devcmd.o.icons = "nerd"
-- devcmd.o.transparent = true
-- devcmd.o.density = "compact"
-- devcmd.o.cursorline = true
-- devcmd.o.toolbar = { "git", "devices", "run", "ports", "docker" }
-- devcmd.o.startscreen = true     -- the start screen when the TUI starts

-- Start screen (header, buttons, footer; :Start or <leader>h shows it again):
-- devcmd.startscreen.set({
--   header = { "my machines" },
--   buttons = {
--     { key = "g", icon = "±", desc = "Git", action = "tool.open:git" },
--     { key = "b", desc = "Build on the Mac", action = function() devcmd.run({ "build", "--on", "mac" }) end },
--   },
--   footer = function() return "have a nice day" end,
-- })

-- Plugins (docs/plugins.md): git repositories with Lua code, managed in the
-- Plugin Explorer (<leader>P) or with `devcmd plugins`. They run with your
-- permissions; nothing is installed until you press I there.
-- devcmd.plugins({
--   -- devcmd:plugins (the explorer's `a` adds plugins below this line)
--   "user/repo",
--   { "user/other", tag = "v1.*", event = "ToolEnter", opts = { … } },
-- })
-- devcmd.o.plugins_autocheck = true   -- look for plugin updates at startup (never installs)

-- Mappings: an action name or a Lua function.
-- devcmd.keymap.set("normal", "<C-s>", "git.push", { desc = "push" })
-- devcmd.keymap.set("status", "S", "status.stage_all")
-- devcmd.keymap.set("normal", "<leader>B", function()
--   devcmd.run({ "build", "--on", "mac" }, { title = "build on mac" })
-- end, { desc = "build on the Mac" })
-- devcmd.keymap.del("normal", "q")             -- no more quitting with q
-- devcmd.keymap.group("normal", "<leader>o", "+mine")

-- Commands for the palette (:)
-- devcmd.api.create_user_command("Hello", function(ctx)
--   devcmd.notify("Hello from " .. (ctx.repo_name or "?"))
-- end, { desc = "say hello" })

-- Events: UIEnter, ToolEnter, RepoChanged, RunFinished, JobDone
-- devcmd.api.create_autocmd("RunFinished", {
--   callback = function(ev) if ev.ok ~= "true" then devcmd.notify(ev.title .. " failed", "error") end end,
-- })

-- A tool of your own (list on the left, detail on the right):
-- devcmd.tool.register({
--   id = "todo", title = "TODO", icon = "✓", desc = "TODO comments of the repository",
--   render = function(ctx)
--     local out = devcmd.system({ "git", "grep", "-n", "TODO" })
--     local items = {}
--     for line in out:gmatch("[^\n]+") do items[#items + 1] = { text = line, detail = line } end
--     return { title = "TODO", items = items, empty = "no TODOs" }
--   end,
--   keys = { ["<CR>"] = { function(ctx) devcmd.notify(ctx.item.text) end, desc = "show" } },
-- })
-- devcmd.keymap.set("normal", "<leader>o", "tool.open:todo", { desc = "TODO" })
"##;

// ---------------------------------------------------------------- custom tools

/// A rendered custom tool.
#[derive(Default)]
pub struct LuaView {
    pub pane: Pane,
    /// Tool id the items belong to.
    pub tool: String,
    pub title: String,
    pub rows: Vec<(String, Option<ratatui::style::Color>)>,
    pub details: Vec<Option<Vec<String>>>,
    pub detail: Option<Vec<String>>,
    pub items: Option<Rc<RegistryKey>>,
    pub empty: String,
    pub stale: bool,
}

fn lines_of(v: Value) -> Option<Vec<String>> {
    match v {
        Value::String(s) => Some(s.to_string_lossy().lines().map(str::to_string).collect()),
        Value::Table(t) => Some(
            t.sequence_values::<String>()
                .filter_map(Result::ok)
                .collect(),
        ),
        _ => None,
    }
}

fn color(name: &str) -> Option<ratatui::style::Color> {
    Some(match name {
        "green" | "ok" => th::GREEN,
        "red" | "error" => th::RED,
        "yellow" | "warn" => th::YELLOW,
        "accent" | "blue" => th::ACCENT,
        "mauve" => th::MAUVE,
        "teal" => th::TEAL,
        "peach" => th::PEACH,
        "subtle" | "dim" => th::OVERLAY,
        _ => return None,
    })
}

/// The custom tool shown in `tab`.
pub fn tool_id(tab: Tab) -> Option<String> {
    match tab {
        Tab::Lua(_) => Some(tab.tool().id.to_string()),
        _ => None,
    }
}

/// A Lua table as dotted keys (`{ tools = { git = { ratio = 40 } } }` →
/// `tools.git.ratio = "40"`): `devcmd.o.layout`.
fn flatten_table(t: &Table) -> std::collections::BTreeMap<String, String> {
    fn walk(
        prefix: &str,
        t: &Table,
        out: &mut std::collections::BTreeMap<String, String>,
        depth: usize,
    ) {
        for (k, v) in t.pairs::<Value, Value>().filter_map(Result::ok) {
            let key = match k {
                Value::String(s) => s.to_string_lossy(),
                Value::Integer(i) => i.to_string(),
                _ => continue,
            };
            let key = format!("{prefix}{key}");
            match v {
                Value::Table(t) if depth < 4 => walk(&format!("{key}."), &t, out, depth + 1),
                Value::Boolean(b) => drop(out.insert(key, b.to_string())),
                Value::Integer(i) => drop(out.insert(key, i.to_string())),
                Value::Number(n) => drop(out.insert(key, (n as i64).to_string())),
                Value::String(s) => drop(out.insert(key, s.to_string_lossy())),
                _ => {}
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk("", t, &mut out, 0);
    out
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    app.lua_render_if_stale();
    let v = &app.lua_view;
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = v
        .rows
        .iter()
        .map(|(t, c)| {
            ListItem::new(Line::from(Span::styled(
                t.clone(),
                c.map(|c| Style::new().fg(c)).unwrap_or_else(th::text),
            )))
        })
        .collect();
    let has_detail = v.detail.is_some() || v.details.iter().any(Option::is_some);
    let ratio = app
        .lua_tools
        .iter()
        .find(|t| t.id == v.tool)
        .and_then(|t| t.ratio)
        .unwrap_or(50);
    let (list_area, detail_area) = if has_detail {
        ui::split(area, ratio)
    } else {
        (area, Rect::default())
    };
    let block = ui::pane_block(
        ui::title_line(&v.title, Some(v.rows.len().to_string()), focused),
        focused,
    );
    let empty = if v.empty.is_empty() {
        "Nothing to show".to_string()
    } else {
        v.empty.clone()
    };
    ui::render_list(
        f,
        app,
        ListId::Tool(app.tab),
        list_area,
        block,
        items,
        focused,
        &empty,
    );
    if has_detail {
        ui::draw_detail(f, app, detail_area);
    }
}

/// Keys of custom tools are mappings in the tool's mode (keymap engine).
pub fn key(_app: &mut App, _key: KeyEvent) {}

/// Their keys show in `?` and the launcher preview.
pub fn hints(_app: &App) -> Vec<Hint> {
    Vec::new()
}

pub fn open(app: &mut App) {
    app.lua_view.stale = true;
    app.lua_render_if_stale();
}

pub fn refresh(app: &mut App) {
    open(app)
}

pub fn detail(app: &mut App, _force: bool) {
    let v = &app.lua_view;
    let i = v.pane.selected();
    let lines = v
        .details
        .get(i)
        .cloned()
        .flatten()
        .or_else(|| v.detail.clone())
        .unwrap_or_default();
    let title = v
        .rows
        .get(i)
        .map(|r| r.0.trim().to_string())
        .unwrap_or_else(|| v.title.clone());
    let key = format!("lua:{}:{i}:{title}", v.tool);
    if app.detail.key != key {
        app.detail.scroll = 0;
    }
    app.detail.key = key;
    app.detail.title = title;
    app.detail.lines = lines
        .into_iter()
        .map(|l| Line::styled(l, th::text()))
        .collect();
    app.detail.wrap = true;
    app.detail.stats = None;
}

impl App {
    /// Loads `init.lua` from `dir` (if it exists) and applies it; errors become notices.
    pub fn load_init(&mut self, dir: &Path) {
        self.lua_dir = Some(dir.to_path_buf());
        self.lua = None;
        crate::tui::tools::clear_custom();
        let path = dir.join("init.lua");
        let leader = if self.cfg.tui.leader.is_empty() {
            " ".to_string()
        } else {
            self.cfg.tui.leader.clone()
        };
        let opts = self.option_seed();
        let rt = match Runtime::new(dir, &leader, opts) {
            Ok(rt) => rt,
            Err(e) => return self.toast(Level::Error, format!("Lua: {e}")),
        };
        self.lua_opts.clear();
        self.lua_maps.clear();
        self.lua_tools.clear();
        self.start.custom = Default::default();
        self.lua = Some(rt);
        if let Some(rt) = &self.lua {
            let mut sh = rt.sh.borrow_mut();
            sh.ctx = self.lua_snapshot();
            sh.plugins.root = self.plugins.root.clone();
            sh.plugins.load = true;
            super::plugins::ROOT
                .with(|r| *r.borrow_mut() = self.plugins.root.display().to_string());
        }
        let t0 = Instant::now();
        if path.exists() {
            let res = self
                .lua
                .as_ref()
                .map(|rt| rt.exec_file(&path))
                .unwrap_or(Ok(()));
            if let Err(e) = res {
                self.toast(Level::Error, format!("Lua: {e}"));
            }
        }
        self.plugins.init_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.lua_apply(true);
        self.lua_drain();
    }

    /// `:reload`: runs init.lua again in a fresh Lua state.
    pub fn lua_reload(&mut self) {
        let Some(dir) = self.lua_dir.clone() else {
            return self.toast(Level::Info, "Started with --clean: no init.lua");
        };
        let tab_id = self.tab.tool().id.to_string();
        self.load_init(&dir);
        self.apply_tui_config();
        if let Tab::Lua(_) = self.tab {
            match crate::tui::tools::find(&tab_id).and_then(|t| t.tab()) {
                Some(t) => self.tab = t,
                None => self.set_tab(if self.repo.is_some() {
                    Tab::Status
                } else {
                    Tab::Server
                }),
            }
            self.lua_view.stale = true;
        }
        self.toast(
            Level::Success,
            format!("Reloaded {}", dir.join("init.lua").display()),
        );
    }

    /// `devcmd.o` before init.lua runs: the values of `[tui]`.
    fn option_seed(&self) -> Vec<(&'static str, OptVal)> {
        let t = &self.cfg.tui;
        let mut v = vec![
            (
                "timeoutlen",
                OptVal::Int(self.timeoutlen.as_millis() as i64),
            ),
            (
                "whichkey_delay",
                OptVal::Int(self.whichkey_delay.as_millis() as i64),
            ),
        ];
        for (k, s) in [
            ("theme", &t.theme),
            ("border", &t.border),
            ("statusline", &t.statusline),
            ("icons", &t.icons),
            ("density", &t.density),
        ] {
            if !s.is_empty() {
                v.push((k, OptVal::Str(s.clone())));
            }
        }
        v.extend(t.transparent.map(|b| ("transparent", OptVal::Bool(b))));
        v.extend(t.cursorline.map(|b| ("cursorline", OptVal::Bool(b))));
        v.extend(t.startscreen.map(|b| ("startscreen", OptVal::Bool(b))));
        if !t.toolbar.is_empty() {
            v.push(("toolbar", OptVal::List(t.toolbar.clone())));
        }
        if !t.colors.is_empty() {
            v.push(("colors", OptVal::Map(t.colors.clone())));
        }
        v
    }

    /// Applies keymap changes, options and tools recorded by Lua.
    /// `all`: apply `[tui]` and rebuild the keymaps even if nothing changed.
    pub(super) fn lua_apply(&mut self, all: bool) {
        let Some(rt) = &self.lua else { return };
        let leader_changed = rt
            .leader()
            .and_then(|l| keymap::parse_seq(&l, &[]).ok())
            .is_some_and(|l| l != self.keys.leader);
        let opts = rt.take_options();
        let mut changed_tools = false;
        {
            let mut sh = rt.sh.borrow_mut();
            if let Some(c) = sh.startscreen.take() {
                self.start.custom = c;
            }
            for t in std::mem::take(&mut sh.tools) {
                crate::tui::tools::register_custom(&t.id, &t.title, &t.icon, &t.desc, t.needs_repo);
                self.lua_tools.retain(|x| x.id != t.id);
                self.lua_tools.push(t);
                changed_tools = true;
            }
        }
        let has_maps = !rt.sh.borrow().maps.is_empty();
        let opts_changed = opts.is_some();
        if let Some(opts) = opts {
            for (k, v) in opts {
                let val = match v {
                    Value::Boolean(b) => OptVal::Bool(b),
                    Value::Integer(i) => OptVal::Int(i),
                    Value::Number(n) => OptVal::Int(n as i64),
                    Value::String(s) => OptVal::Str(s.to_string_lossy()),
                    Value::Table(t) => {
                        if k == "colors" {
                            OptVal::Map(
                                t.pairs::<String, String>().filter_map(Result::ok).collect(),
                            )
                        } else if k == "layout" {
                            OptVal::Map(flatten_table(&t))
                        } else {
                            OptVal::List(
                                t.sequence_values::<String>()
                                    .filter_map(Result::ok)
                                    .collect(),
                            )
                        }
                    }
                    _ => continue,
                };
                self.lua_opts.insert(k, val);
            }
        }
        if opts_changed || all {
            self.apply_tui_config();
        } else if has_maps || changed_tools || leader_changed {
            let w = self.rebuild_keymaps();
            if !w.is_empty() {
                self.toast(Level::Error, w.join(" · "));
            }
        }
    }

    /// `[tui]` with the options set in init.lua on top.
    pub fn effective_tui(&self) -> crate::config::TuiConfig {
        let mut t = self.cfg.tui.clone();
        for (k, v) in &self.lua_opts {
            match (k.as_str(), v) {
                ("theme", OptVal::Str(s)) => t.theme = s.clone(),
                ("border", OptVal::Str(s)) => t.border = s.clone(),
                ("statusline", OptVal::Str(s)) => t.statusline = s.clone(),
                ("icons", OptVal::Str(s)) => t.icons = s.clone(),
                ("density", OptVal::Str(s)) => t.density = s.clone(),
                ("transparent", OptVal::Bool(b)) => t.transparent = Some(*b),
                ("cursorline", OptVal::Bool(b)) => t.cursorline = Some(*b),
                ("startscreen", OptVal::Bool(b)) => t.startscreen = Some(*b),
                ("toolbar", OptVal::List(l)) => t.toolbar = l.clone(),
                ("colors", OptVal::Map(m)) => t.colors.extend(m.clone()),
                ("layout", OptVal::Map(m)) => t.layout.extend(
                    m.iter()
                        .map(|(k, v)| (k.clone(), toml::Value::String(v.clone()))),
                ),
                ("timeoutlen", OptVal::Int(n)) => t.timeoutlen = Some((*n).max(0) as u64),
                ("whichkey_delay", OptVal::Int(n)) => t.whichkey_delay = Some((*n).max(0) as u64),
                _ => {}
            }
        }
        t
    }

    /// Keymaps: built-in, `[tui.keys]`, then everything init.lua changed.
    pub fn rebuild_keymaps(&mut self) -> Vec<String> {
        let leader = self
            .lua
            .as_ref()
            .and_then(Runtime::leader)
            .unwrap_or_else(|| {
                if self.cfg.tui.leader.is_empty() {
                    " ".into()
                } else {
                    self.cfg.tui.leader.clone()
                }
            });
        let mut km = keymap::Keymaps::builtin(&leader);
        let mut warnings = km.apply_config(&self.cfg.tui.keys.clone());
        if let Some(rt) = &self.lua {
            let mut sh = rt.sh.borrow_mut();
            let ops = std::mem::take(&mut sh.maps);
            self.lua_maps.extend(ops);
            for op in &self.lua_maps {
                match &op.op {
                    Op::Set(m) => {
                        if let Rhs::Action(a) = &m.rhs
                            && !keymap::known_action(a)
                            && !sh.commands.contains_key(a.as_str())
                        {
                            warnings.push(format!(
                                "{}: unknown action \"{a}\" for {}",
                                m.source.label(),
                                km.notation(&op.lhs)
                            ));
                        }
                        let mut m = m.clone();
                        if let (true, Rhs::Action(a)) = (m.desc.is_empty(), &m.rhs) {
                            m.desc = keymap::describe(a);
                        }
                        km.set(&op.mode, &op.lhs, m)
                    }
                    Op::Del(at) => {
                        if !km.del(&op.mode, &op.lhs) {
                            warnings.push(format!(
                                "{at}: no mapping {} in mode {}",
                                km.notation(&op.lhs),
                                op.mode
                            ));
                        }
                    }
                    Op::Group(name) => km.group(&op.mode, &op.lhs, name),
                }
            }
        }
        let km = Rc::new(km);
        if let Some(rt) = &self.lua {
            rt.sh.borrow_mut().keymaps = km.clone();
        }
        self.keys = km;
        self.seq.clear();
        warnings
    }

    /// The snapshot `devcmd.api.current()` returns.
    pub(in crate::tui) fn lua_snapshot(&self) -> Ctx {
        let (chain, _) = self.key_chain();
        let mut sel: Vec<(&'static str, String)> = Vec::new();
        match self.tab {
            Tab::Status => {
                if let Some(f) = self.selected_file() {
                    sel.push(("path", f.path.clone()));
                    sel.push(("section", format!("{:?}", f.section).to_lowercase()));
                }
            }
            Tab::Log => sel.extend(self.selected_commit().map(|h| ("commit", h))),
            Tab::Branches => sel.extend(self.selected_branch().map(|b| ("branch", b.name.clone()))),
            Tab::Worktrees => {
                sel.extend(self.selected_worktree().map(|w| ("path", w.path.clone())))
            }
            Tab::Server => {
                if let Some(s) = self.selected_server() {
                    sel.push(("device", s.name.clone()));
                    sel.extend(s.slug.clone().map(|s| ("slug", s)));
                }
            }
            Tab::Docker => sel.extend(super::docker::selected(self)),
            Tab::Run => sel.extend(
                self.procs
                    .get(self.proc_pane.selected())
                    .map(|p| ("run", p.title.clone())),
            ),
            _ => {}
        }
        let items = match self.tab {
            Tab::Lua(_) => self
                .lua_view
                .items
                .clone()
                .map(|i| (i, self.lua_view.pane.selected())),
            _ => None,
        };
        Ctx {
            tool: self.tab.tool().id.to_string(),
            mode: chain.first().cloned().unwrap_or_default(),
            focus: if self.focus == Focus::Detail {
                "detail".into()
            } else {
                "list".into()
            },
            repo: self.repo.as_ref().map(|r| r.display().to_string()),
            repo_name: self.repo_name.clone(),
            branch: self.status.branch.clone(),
            cwd: self.cwd.display().to_string(),
            selection: sel,
            items,
        }
    }

    /// Calls a stored Lua function with `args` built from the runtime (after
    /// the snapshot is taken), then applies what it asked for.
    pub fn lua_call(
        &mut self,
        f: &Rc<RegistryKey>,
        args: impl FnOnce(&Runtime) -> mlua::Result<mlua::MultiValue>,
    ) {
        let Some(rt) = &self.lua else { return };
        rt.sh.borrow_mut().ctx = self.lua_snapshot();
        let res = match args(rt) {
            Ok(a) => rt.call(f, a).map(|_| ()),
            Err(e) => Err(fmt_err(&e, &rt.dir)),
        };
        if let Err(e) = res {
            self.toast(Level::Error, format!("Lua: {e}"));
        }
        if self.tab_is_lua() {
            self.lua_view.stale = true;
        }
        self.lua_apply(false);
        self.lua_drain();
    }

    fn tab_is_lua(&self) -> bool {
        matches!(self.tab, Tab::Lua(_))
    }

    /// Runs Lua code (tests; the snapshot is taken first).
    #[cfg(test)]
    pub fn lua_exec(&mut self, code: &str) {
        let Some(rt) = &self.lua else { return };
        rt.sh.borrow_mut().ctx = self.lua_snapshot();
        if let Err(e) = rt.exec(code, "lua") {
            self.toast(Level::Error, format!("Lua: {e}"));
        }
        self.lua_apply(false);
        self.lua_drain();
    }

    /// Carries out what Lua asked for.
    pub fn lua_drain(&mut self) {
        if self.lua_depth > 8 {
            return;
        }
        self.lua_depth += 1;
        for _ in 0..100 {
            let req = match &self.lua {
                Some(rt) if !rt.sh.borrow().reqs.is_empty() => rt.sh.borrow_mut().reqs.remove(0),
                _ => break,
            };
            match req {
                Req::Notify(level, text) => self.toast(level, text),
                Req::Action(name) => self.run_action(&name),
                Req::Run { title, args } => self.run_devcmd(title, args, false),
                Req::Shell { title, cmd } => {
                    match devtabs::Proc::shell(title, &self.run_dir(), &cmd) {
                        Ok(p) => self.push_proc(p),
                        Err(e) => self.toast(Level::Error, e),
                    }
                }
                Req::Select { prompt, labels, cb } => {
                    let items = labels
                        .iter()
                        .enumerate()
                        .map(|(i, l)| PickItem::new(l.clone(), "", (i + 1).to_string()))
                        .collect();
                    self.ask_pick(&prompt, items, move |app, v| {
                        let i: i64 = v.parse().unwrap_or(0);
                        app.lua_call(&cb, move |rt| (i,).into_lua_multi(&rt.lua));
                    });
                }
                Req::Input {
                    prompt,
                    default,
                    cb,
                } => self.ask_text(&prompt, "", &default, move |app, text| {
                    app.lua_call(&cb, move |rt| (text,).into_lua_multi(&rt.lua));
                }),
                Req::Feed(lhs) => match keymap::parse_seq(&lhs, &self.keys.leader) {
                    Ok(seq) => {
                        let now = Instant::now();
                        for k in seq {
                            self.feed_key(k.event(), now);
                        }
                    }
                    Err(e) => self.toast(Level::Error, e),
                },
                Req::Refresh => {
                    if let Tab::Lua(_) = self.tab {
                        self.lua_view.stale = true;
                    } else if let Some(r) = crate::tui::tools::view(self.tab).refresh {
                        r(self)
                    } else {
                        self.after_change();
                    }
                }
            }
        }
        self.lua_depth -= 1;
    }

    /// Runs the autocommands of `event` (`pattern` matches `target`, e.g. a tool id).
    pub fn fire(&mut self, event: &str, target: &str, data: Vec<(&'static str, String)>) {
        let Some(rt) = &self.lua else { return };
        // ToolEnter of a Git panel (target "log"): pattern "git" matches too.
        let git = event == "ToolEnter" && crate::tui::tools::panel_tab(target).is_some();
        let fns: Vec<Rc<RegistryKey>> = rt
            .sh
            .borrow()
            .autocmds
            .iter()
            .filter(|a| {
                a.event == event
                    && a.pattern
                        .as_ref()
                        .is_none_or(|p| p == "*" || p == target || (git && p == "git"))
            })
            .map(|a| a.func.clone())
            .collect();
        for f in fns {
            let data = data.clone();
            let event = event.to_string();
            self.lua_call(&f, move |rt| {
                let t = rt.lua.create_table()?;
                t.set("event", event)?;
                for (k, v) in data {
                    t.set(k, v)?;
                }
                (t,).into_lua_multi(&rt.lua)
            });
        }
    }

    /// Runs a user command; false if there is none by that name.
    pub fn run_user_command(&mut self, name: &str) -> bool {
        let f = self
            .lua
            .as_ref()
            .and_then(|rt| rt.sh.borrow().commands.get(name).map(|c| c.func.clone()));
        match f {
            Some(f) => {
                let name = name.to_string();
                self.lua_call(&f, move |rt| {
                    let t = rt.ctx()?;
                    t.set("name", name)?;
                    (t,).into_lua_multi(&rt.lua)
                });
                true
            }
            None => false,
        }
    }

    /// User commands for the palette: (name, description).
    pub fn user_commands(&self) -> Vec<(String, String)> {
        self.lua
            .as_ref()
            .map(|rt| {
                rt.sh
                    .borrow()
                    .commands
                    .iter()
                    .map(|(k, v)| (k.clone(), v.desc.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Runs a Lua mapping with the context (`devcmd.api.current()` plus `item`).
    pub fn run_lua_mapping(&mut self, f: &Rc<RegistryKey>) {
        self.lua_call(f, |rt| (rt.ctx()?,).into_lua_multi(&rt.lua));
    }

    /// Calls the custom tool's `render` when its items may have changed.
    pub fn lua_render_if_stale(&mut self) {
        let Some(id) = tool_id(self.tab) else { return };
        if self.lua_view.tool == id && !self.lua_view.stale {
            return;
        }
        let Some(t) = self.lua_tools.iter().find(|t| t.id == id) else {
            return;
        };
        let (render, title) = (t.render.clone(), t.title.clone());
        if self.lua_view.tool != id {
            self.lua_view = LuaView {
                tool: id.clone(),
                ..Default::default()
            };
        }
        self.lua_view.stale = false;
        self.lua_view.title = title;
        let Some(rt) = &self.lua else { return };
        rt.sh.borrow_mut().ctx = self.lua_snapshot();
        let res = (|| -> mlua::Result<Value> {
            let ctx = rt.ctx()?;
            ctx.set("width", 0)?;
            rt.lua
                .registry_value::<Function>(&render)?
                .call::<Value>(ctx)
        })();
        let res = res.map_err(|e| fmt_err(&e, &rt.dir));
        match res {
            Ok(v) => self.lua_take_render(v),
            Err(e) => {
                self.lua_view.rows.clear();
                self.lua_view.empty = format!("render failed: {e}");
                self.toast(Level::Error, format!("Lua: {e}"));
            }
        }
        self.lua_view.pane.set_len(self.lua_view.rows.len());
        detail(self, true);
        self.lua_apply(false);
        if self.lua_depth == 0 {
            self.lua_drain();
        }
    }

    fn lua_take_render(&mut self, v: Value) {
        let Some(rt) = &self.lua else { return };
        let lv = &mut self.lua_view;
        lv.rows.clear();
        lv.details.clear();
        lv.detail = None;
        lv.items = None;
        let t = match v {
            Value::Table(t) => t,
            Value::String(s) => {
                lv.rows = s
                    .to_string_lossy()
                    .lines()
                    .map(|l| (l.to_string(), None))
                    .collect();
                lv.details = vec![None; lv.rows.len()];
                return;
            }
            _ => return,
        };
        let items = match t.get::<Option<Table>>("items") {
            Ok(Some(items)) => {
                if let Ok(Some(title)) = t.get::<Option<String>>("title") {
                    lv.title = title;
                }
                if let Ok(Some(empty)) = t.get::<Option<String>>("empty") {
                    lv.empty = empty;
                }
                lv.detail = t.get::<Value>("detail").ok().and_then(lines_of);
                items
            }
            _ => t,
        };
        for it in items.sequence_values::<Value>().filter_map(Result::ok) {
            match it {
                Value::Table(x) => {
                    let text = x
                        .get::<Option<String>>("text")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let hl = x
                        .get::<Option<String>>("hl")
                        .ok()
                        .flatten()
                        .and_then(|c| color(&c));
                    lv.rows.push((text, hl));
                    lv.details
                        .push(x.get::<Value>("detail").ok().and_then(lines_of));
                }
                Value::String(s) => {
                    lv.rows.push((s.to_string_lossy(), None));
                    lv.details.push(None);
                }
                other => {
                    lv.rows.push((format!("{other:?}"), None));
                    lv.details.push(None);
                }
            }
        }
        lv.items = rt.lua.create_registry_value(items).ok().map(Rc::new);
    }
}

/// Value of an option in `devcmd.o`.
#[derive(Debug, Clone, PartialEq)]
pub enum OptVal {
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<String>),
    Map(BTreeMap<String, String>),
}

use mlua::IntoLuaMulti;

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};

    fn key(app: &mut App, c: char, now: Instant) {
        app.feed_key(
            crate::tui::keys::event(KeyCode::Char(c), KeyModifiers::NONE),
            now,
        );
    }

    fn screen(app: &mut App) -> String {
        let mut term = Terminal::new(TestBackend::new(150, 44)).unwrap();
        term.draw(|f| crate::tui::ui::draw(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn last_toast(app: &App) -> String {
        app.toast
            .as_ref()
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    /// A repository with an untracked file, and a config dir with init.lua.
    fn setup(name: &str, init: &str) -> (PathBuf, App) {
        let base = std::env::temp_dir().join(format!("devcmd-lua-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (repo, cfg) = (base.join("repo"), base.join("cfg"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(cfg.join("lua")).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .output()
            .unwrap();
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        std::fs::write(cfg.join("init.lua"), init).unwrap();
        std::fs::write(cfg.join("lua/mymod.lua"), "local M = {}\nfunction M.setup() devcmd.keymap.set('normal', '<leader>K', 'keymaps', { desc = 'from a module' }) end\nreturn M\n").unwrap();
        let mut app = App::new(repo);
        app.cfg.tui = Default::default();
        app.tui_config_path = Some(base.join("config.toml"));
        app.apply_tui_config();
        app.load_init(&cfg);
        (base, app)
    }

    const INIT: &str = r#"
local m = require("mymod")
devcmd.g.mapleader = ","
devcmd.o.timeoutlen = 500
devcmd.o.theme = "nord"
devcmd.keymap.set("normal", "<leader>gs", "tool.open:log", { desc = "log instead" })
devcmd.keymap.set("status", "dd", function(ctx) devcmd.notify("dd on " .. (ctx.selection.path or "?")) end, { desc = "double d" })
devcmd.keymap.del("normal", "q")
devcmd.api.create_user_command("Hello", function(ctx) devcmd.notify("hello " .. ctx.tool) end, { desc = "greets" })
devcmd.api.create_autocmd("ToolEnter", { pattern = "log", callback = function(ev) devcmd.notify("entered " .. ev.panel) end })
devcmd.tool.register({ id = "todo", title = "TODO", icon = "T", desc = "test tool",
  render = function(ctx) return { title = "Todos", items = { { text = "one", detail = "first item" }, "two" } } end,
  keys = { ["<CR>"] = { function(ctx) devcmd.notify("picked " .. ctx.item.text) end, desc = "pick" } } })
devcmd.keymap.set("normal", "<leader>o", "tool.open:todo")
m.setup()
"#;

    #[test]
    fn init_lua_keymaps_whichkey_tools_commands() {
        let (base, mut app) = setup("init", INIT);
        let errors: Vec<_> = app
            .notes
            .items
            .iter()
            .filter(|n| n.level == Level::Error)
            .map(|n| n.text.clone())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(keymap::fmt_seq(&app.keys.leader), ",");
        assert_eq!(app.timeoutlen, Duration::from_millis(500));
        assert_eq!(app.effective_tui().theme, "nord");

        // Leader: the which-key popup shows after the delay, with groups and tools.
        let t0 = Instant::now();
        app.tab = Tab::Status;
        key(&mut app, ',', t0);
        assert!(!app.keys_tick(t0 + Duration::from_millis(100)));
        assert!(app.whichkey().is_none());
        assert!(app.keys_tick(t0 + Duration::from_millis(400)));
        let s = screen(&mut app);
        assert!(
            s.contains("+git")
                && s.contains("TODO")
                && s.contains("Devices")
                && s.contains("from a module"),
            "{s}"
        );
        // <leader>gs is remapped to the Log; ToolEnter fires there.
        key(&mut app, 'g', t0);
        key(&mut app, 's', t0);
        assert_eq!(app.tab, Tab::Log);
        assert_eq!(last_toast(&app), "entered log");
        // esc cancels a pending sequence.
        key(&mut app, ',', t0);
        app.feed_key(
            crate::tui::keys::event(KeyCode::Esc, KeyModifiers::NONE),
            t0,
        );
        assert!(app.seq.is_empty() && app.tab == Tab::Log);

        // Ambiguous `d` / `dd` in Status: the timeout runs `d` (discard asks), `dd` the Lua function.
        app.set_tab(Tab::Status);
        let t1 = Instant::now();
        key(&mut app, 'd', t1);
        assert!(!app.seq.is_empty() && app.modal.is_none());
        assert!(!app.keys_tick(t1 + Duration::from_millis(450)) || app.modal.is_none());
        app.keys_tick(t1 + Duration::from_millis(600));
        assert!(
            matches!(app.modal, Some(Modal::Confirm { .. })),
            "timeout runs status.discard"
        );
        app.modal = None;
        key(&mut app, 'd', t1);
        key(&mut app, 'd', t1);
        assert_eq!(last_toast(&app), "dd on a.txt");
        // Unmapped q does nothing; enter still stages (the leader took space).
        key(&mut app, 'q', t1);
        assert!(!app.quit);

        // User command in the palette, run by name.
        key(&mut app, ':', t1);
        assert!(
            app.palette
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|a| a.label == "Hello" && a.detail.contains("greets"))
        );
        app.palette = None;
        app.run_action("Hello");
        assert_eq!(last_toast(&app), "hello git");

        // The custom tool: launcher, render, detail, its key gets the item.
        key(&mut app, ',', t1);
        key(&mut app, 'o', t1);
        assert_eq!(app.tab.tool().id, "todo");
        let s = screen(&mut app);
        assert!(
            s.contains("Todos")
                && s.contains("one")
                && s.contains("two")
                && s.contains("first item"),
            "{s}"
        );
        assert!(
            s.contains("o T TODO") || s.contains("T TODO"),
            "temporary toolbar slot: {s}"
        );
        app.feed_key(
            crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE),
            t1,
        );
        assert_eq!(last_toast(&app), "picked one");
        key(&mut app, '/', t1);
        assert!(
            app.launcher
                .as_ref()
                .unwrap()
                .matches
                .iter()
                .any(|t| t.id == "todo")
        );
        app.launcher = None;

        // Help lists the active mappings with their source; :Keymaps every mode.
        app.set_tab(Tab::Status);
        key(&mut app, '?', t1);
        let s = screen(&mut app);
        assert!(
            s.contains("double d") && s.contains("init.lua:7") && s.contains("Leader"),
            "{s}"
        );
        key(&mut app, 'x', t1);
        assert!(!app.help);
        app.run_action("keymaps");
        let s = screen(&mut app);
        assert!(s.contains("Keymaps") && s.contains("leader = ,"), "{s}");
        let Some(crate::tui::gitx::View::Text(t)) = &app.gx.view else {
            panic!("keymaps view")
        };
        let text: Vec<String> = t
            .lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(
            text.iter()
                .any(|l| l.contains("from a module  [lua/mymod.lua:2]")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|l| l.contains("<leader>gs")
                && l.contains("tool.open:log")
                && l.contains("init.lua:6")),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|l| l.contains("<CR>") && l.contains("status.stage"))
        );
        assert!(
            text.iter()
                .any(|l| l.contains("Hello") && l.contains("greets"))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn errors_become_notices_and_reload_applies() {
        let (base, mut app) = setup(
            "errors",
            "devcmd.keymap.set('normal', 'Z', 'no.such.action')\nlocal x = \n",
        );
        let notes: Vec<String> = app.notes.items.iter().map(|n| n.text.clone()).collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("init.lua:3:") || n.contains("init.lua:2:")),
            "syntax error with file:line: {notes:?}"
        );
        // Runtime errors in callbacks, unknown actions, endless loops: notices, no crash.
        let cfg = base.join("cfg");
        std::fs::write(cfg.join("init.lua"), "devcmd.keymap.set('normal', 'Z', 'no.such.action')\ndevcmd.keymap.set('normal', 'Y', function() error('boom') end)\ndevcmd.api.create_user_command('Spin', function() while true do end end)\ndevcmd.o.bogus = 1\n").unwrap();
        app.run_action("reload");
        let notes: Vec<String> = app.notes.items.iter().map(|n| n.text.clone()).collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("init.lua:4: unknown option 'bogus'")),
            "{notes:?}"
        );
        let t = Instant::now();
        app.set_tab(Tab::Status);
        key(&mut app, 'Y', t);
        assert!(
            last_toast(&app).contains("init.lua:2: boom"),
            "{}",
            last_toast(&app)
        );
        key(&mut app, 'Z', t);
        assert!(
            last_toast(&app).contains("unknown action \"no.such.action\""),
            "{}",
            last_toast(&app)
        );
        app.run_action("Spin");
        assert!(last_toast(&app).contains("stopped"), "{}", last_toast(&app));
        // Reload with a fixed file: the new mapping applies, the old ones are gone.
        std::fs::write(
            cfg.join("init.lua"),
            "devcmd.keymap.set('normal', 'Z', 'tool.open:devices')\n",
        )
        .unwrap();
        app.run_action("reload");
        assert!(last_toast(&app).contains("Reloaded"));
        key(&mut app, 'Z', t);
        assert_eq!(app.tab, Tab::Server);
        key(&mut app, 'Y', t);
        assert_eq!(app.tab, Tab::Server);
        // --clean: no Lua at all, built-in keys.
        let mut clean = App::new(base.join("repo"));
        clean.cfg.tui = Default::default();
        clean.apply_tui_config();
        assert!(clean.lua.is_none());
        key(&mut clean, ' ', t);
        key(&mut clean, 'd', t);
        assert_eq!(clean.tab, Tab::Server);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn api_select_input_current_shell_events() {
        let (base, mut app) = setup("api", "");
        app.set_tab(Tab::Status);
        app.lua_exec(r#"
            local c = devcmd.api.current()
            devcmd.notify(c.tool .. " " .. c.selection.path .. " " .. c.repo_name .. " " .. #devcmd.keymap.list("status"))
        "#);
        assert!(
            last_toast(&app).starts_with("git a.txt repo "),
            "{}",
            last_toast(&app)
        );
        // ui.select: a pick dialog; the callback gets the item and its index.
        app.lua_exec(r#"devcmd.ui.select({ "red", { text = "green" } }, { prompt = "Colour" }, function(item, i) devcmd.notify("chose " .. i .. " " .. (type(item) == "table" and item.text or item)) end)"#);
        assert!(
            matches!(&app.modal, Some(Modal::Pick { title, items, .. }) if title == "Colour" && items.len() == 2)
        );
        app.on_key(crate::tui::keys::event(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(last_toast(&app), "chose 2 green");
        app.lua_exec(r#"devcmd.ui.input({ prompt = "Name", default = "x" }, function(t) devcmd.notify("typed " .. t) end)"#);
        app.on_key(crate::tui::keys::event(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        ));
        app.on_key(crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(last_toast(&app), "typed xy");
        // A shell command as a Run entry; RunFinished reports it.
        app.lua_exec(r#"
            devcmd.api.create_autocmd("RunFinished", { callback = function(ev) devcmd.notify("finished " .. ev.title .. " " .. ev.ok) end })
            devcmd.api.shell("echo hi", { title = "greet" })
        "#);
        assert_eq!(app.tab, Tab::Run);
        let t = Instant::now();
        while !last_toast(&app).starts_with("finished") && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
            app.tick();
        }
        assert_eq!(last_toast(&app), "finished greet true");
        let out = app.procs[0].lines.lock().unwrap().join("\n");
        assert!(out.contains("$ echo hi") && out.contains("hi"), "{out}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn layout_option() {
        let (base, app) = setup(
            "layout",
            "devcmd.o.layout = { narrow = 110, stack = \"tabs\", tools = { git = { ratio = 40 }, run = { aside = false } } }\n",
        );
        let errors: Vec<_> = app
            .notes
            .items
            .iter()
            .filter(|n| n.level == Level::Error)
            .map(|n| n.text.clone())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        let o = &app.layout.opts;
        assert_eq!((o.narrow, o.stack), (110, crate::tui::layout::Stack::Tabs));
        assert_eq!(
            (o.tools["git"].ratio, o.tools["run"].aside),
            (Some(40), Some(false))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn starter_runs_cleanly() {
        let (base, app) = setup("starter", &starter());
        let errors: Vec<_> = app
            .notes
            .items
            .iter()
            .filter(|n| n.level == Level::Error)
            .map(|n| n.text.clone())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            starter()
                .contains("devcmd.keymap.set(\"normal\", \"<leader>gs\", \"tool.open:status\"")
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
