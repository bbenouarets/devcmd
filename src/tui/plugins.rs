//! Plugins in the TUI: `devcmd.plugins({ … })` in init.lua, loading plugins
//! into Lua (their `lua/` on `package.path`, `plugin/*.lua`, `config`/`opts`),
//! lazy loading on events, keys, commands and `require`, ownership of what a
//! plugin registers – and the Plugin Explorer tool (`<leader>P`, `:Plugins`)
//! that installs, updates, syncs, cleans, restores and checks them in the
//! background (git work: crate::plugins).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use mlua::{Function, Lua, RegistryKey, Table, Value};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::lua::{OptVal, Req, Runtime, Shared, caller, fmt_err};
use super::*;
use crate::plugins::{self as pm, LazyKey, Op, Outcome, Progress, Spec, Status};
use crate::tui::theme::{
    self as th, ACCENT, GREEN, MAUVE, OVERLAY, PEACH, RED, TEAL, TEXT, YELLOW,
};
use crate::tui::ui;

thread_local! {
    /// The plugin root, stripped from `file:line` in messages.
    pub static ROOT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// `config` of a spec.
#[derive(Default, Clone)]
pub enum Config {
    #[default]
    None,
    /// `config = true`: `require(main).setup(opts)`.
    Setup,
    Fn(Rc<RegistryKey>),
}

#[derive(Default, Clone)]
pub struct Hooks {
    pub config: Config,
    pub opts: Option<Rc<RegistryKey>>,
}

/// What loading a plugin did.
#[derive(Default, Clone, Debug)]
pub struct LoadInfo {
    pub loaded: bool,
    /// Milliseconds its `plugin/*.lua` and `config` took.
    pub ms: f64,
    pub errors: Vec<String>,
    /// `startup`, `event ToolEnter`, `keys <leader>x`, `cmd Foo`, `require x`, `reload`.
    pub trigger: String,
}

/// Plugin state of a Lua runtime (in [`Shared`]).
#[derive(Default)]
pub struct PluginRt {
    pub specs: Vec<Spec>,
    pub hooks: BTreeMap<String, Hooks>,
    pub info: BTreeMap<String, LoadInfo>,
    /// The plugin whose code runs right now: owns what gets registered.
    pub owner: Option<String>,
    pub root: PathBuf,
    /// The config directory (its `lua/` stays first on `package.path`).
    pub cfg_dir: PathBuf,
    /// Load plugins (false: only read the spec, for `devcmd plugins`).
    pub load: bool,
    /// Invalid specs, with `file:line`.
    pub warnings: Vec<String>,
}

/// Lazy-loading stubs and the `require` searcher, in Lua.
pub const PRELUDE: &str = r##"
local r = devcmd._r
function r.lazy(name, keys, cmds, events)
  for _, k in ipairs(keys) do
    devcmd.keymap.set(k.mode, k.lhs, function()
      local now = r.plugin_load(name, "keys " .. k.lhs)
      if now == nil then return end
      if not now then devcmd.notify(name .. " is loaded but maps nothing on " .. k.lhs, "warn") return end
      r.feed(k.lhs)
    end, { desc = k.desc ~= "" and k.desc or (name .. " (lazy)") })
  end
  for _, c in ipairs(cmds) do
    devcmd.api.create_user_command(c, function()
      local now = r.plugin_load(name, "cmd " .. c)
      if now == nil then return end
      if not now then devcmd.notify(name .. " is loaded but has no command " .. c, "warn") return end
      devcmd.cmd(c)
    end, { desc = name .. " (lazy)" })
  end
  for _, e in ipairs(events) do
    local ev, pat = e:match("^(%S+)%s*(.*)$")
    devcmd.api.create_autocmd(ev, { pattern = pat ~= "" and pat or nil, callback = function() r.plugin_load(name, "event " .. e) end })
  end
end
-- require() of a module of a lazy plugin loads the plugin first.
table.insert(package.searchers, 2, function(mod)
  local name = r.plugin_for_module(mod)
  if not name then return nil end
  r.plugin_load(name, "require " .. mod)
  local path = package.searchpath(mod, package.path)
  if path then return loadfile(path), path end
  return nil
end)
"##;

fn rt_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

fn strings(v: Value) -> mlua::Result<Vec<String>> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::String(s) => Ok(vec![s.to_string_lossy()]),
        Value::Table(t) => t.sequence_values::<String>().collect(),
        _ => Err(rt_err("a string or a list of strings")),
    }
}

/// One entry of `devcmd.plugins({ … })`.
fn parse(lua: &Lua, v: Value) -> mlua::Result<(Spec, Hooks)> {
    let t = match v {
        Value::String(s) => {
            return Ok((
                Spec::new(&s.to_string_lossy(), None, None).map_err(|e| rt_err(e.to_string()))?,
                Hooks::default(),
            ));
        }
        Value::Table(t) => t,
        _ => {
            return Err(rt_err(
                "a string \"user/repo\" or a table { \"user/repo\", … }",
            ));
        }
    };
    let s = |k: &str| t.get::<Option<String>>(k);
    let src = t
        .get::<Option<String>>(1)?
        .or(s("url")?)
        .unwrap_or_default();
    let dev = s("dev")?.or(s("dir")?);
    let mut spec = Spec::new(&src, dev.as_deref(), s("name")?.as_deref())
        .map_err(|e| rt_err(e.to_string()))?;
    spec.branch = s("branch")?;
    spec.tag = s("tag")?.or(s("version")?);
    spec.commit = s("commit")?;
    spec.main = s("main")?;
    spec.enabled = match t.get::<Value>("enabled")? {
        Value::Nil => true,
        Value::Boolean(b) => b,
        Value::Function(f) => f.call::<bool>(())?,
        _ => return Err(rt_err("enabled: true, false or a function")),
    };
    spec.lazy.events = strings(t.get("event")?).map_err(|e| rt_err(format!("event: {e}")))?;
    spec.lazy.cmds = strings(t.get("cmd")?).map_err(|e| rt_err(format!("cmd: {e}")))?;
    let key = |v: Value| -> mlua::Result<LazyKey> {
        match v {
            Value::String(s) => Ok(LazyKey {
                lhs: s.to_string_lossy(),
                mode: "normal".into(),
                desc: String::new(),
            }),
            Value::Table(k) => Ok(LazyKey {
                lhs: k
                    .get::<Option<String>>(1)?
                    .ok_or_else(|| rt_err("keys: { \"<lhs>\", mode = …, desc = … }"))?,
                mode: k
                    .get::<Option<String>>("mode")?
                    .filter(|m| !m.is_empty() && m != "n")
                    .unwrap_or_else(|| "normal".into()),
                desc: k.get::<Option<String>>("desc")?.unwrap_or_default(),
            }),
            _ => Err(rt_err("keys: a string or { \"<lhs>\", mode = … }")),
        }
    };
    spec.lazy.keys = match t.get::<Value>("keys")? {
        Value::Nil => Vec::new(),
        Value::Table(k) => k
            .sequence_values::<Value>()
            .map(|v| v.and_then(key))
            .collect::<mlua::Result<_>>()?,
        v => vec![key(v)?],
    };
    match t.get::<Option<bool>>("lazy")? {
        Some(true) => spec.lazy.explicit = true,
        Some(false) => spec.lazy = Default::default(),
        None => {}
    }
    let config = match t.get::<Value>("config")? {
        Value::Function(f) => Config::Fn(Rc::new(lua.create_registry_value(f)?)),
        Value::Boolean(true) => Config::Setup,
        Value::Nil | Value::Boolean(false) => Config::None,
        _ => return Err(rt_err("config: a function or true")),
    };
    let opts = match t.get::<Option<Table>>("opts")? {
        Some(o) => Some(Rc::new(lua.create_registry_value(o)?)),
        None => None,
    };
    let hooks = Hooks { config, opts };
    spec.has_config = !matches!(hooks.config, Config::None);
    spec.has_opts = hooks.opts.is_some();
    spec.validate().map_err(|e| rt_err(e.to_string()))?;
    Ok((spec, hooks))
}

/// Puts a plugin's `lua/` on `package.path`, after the config's own `lua/`.
fn add_path(lua: &Lua, cfg_dir: &Path, dir: &Path) -> mlua::Result<()> {
    let package: Table = lua.globals().get("package")?;
    let path: String = package.get("path")?;
    let add = format!("{0}/lua/?.lua;{0}/lua/?/init.lua;", dir.display());
    if path.contains(&add) {
        return Ok(());
    }
    let own = format!("{0}/lua/?.lua;{0}/lua/?/init.lua;", cfg_dir.display());
    let new = match path.strip_prefix(&own) {
        Some(rest) => format!("{own}{add}{rest}"),
        None => format!("{add}{path}"),
    };
    package.set("path", new)
}

fn notify(sh: &Rc<RefCell<Shared>>, level: Level, msg: String) {
    sh.borrow_mut().reqs.push(Req::Notify(level, msg));
}

/// Loads a plugin: `plugin/*.lua`, then `config(plugin, opts)` or
/// `require(main).setup(opts)`. `Some(true)`: loaded now, `Some(false)`:
/// was loaded already, `None`: cannot be loaded. Errors become notices and
/// stay in the plugin's info.
pub fn load(lua: &Lua, sh: &Rc<RefCell<Shared>>, name: &str, why: &str) -> Option<bool> {
    let (spec, root, cfg_dir, hooks) = {
        let s = sh.borrow();
        let p = &s.plugins;
        if p.info.get(name).is_some_and(|i| i.loaded) {
            return Some(false);
        }
        (
            p.specs.iter().find(|x| x.name == name).cloned(),
            p.root.clone(),
            p.cfg_dir.clone(),
            p.hooks.get(name).cloned().unwrap_or_default(),
        )
    };
    let Some(spec) = spec else {
        notify(
            sh,
            Level::Error,
            format!("no plugin \"{name}\" in the spec"),
        );
        return None;
    };
    let dir = spec.dir(&root);
    if !spec.enabled || !dir.is_dir() {
        let msg = if spec.enabled {
            format!("plugin {name} is not installed – <leader>P, I installs it")
        } else {
            format!("plugin {name} is disabled")
        };
        notify(sh, Level::Error, msg);
        return None;
    }
    let t0 = Instant::now();
    let prev = {
        let mut s = sh.borrow_mut();
        s.plugins.info.insert(
            name.to_string(),
            LoadInfo {
                loaded: true,
                trigger: why.to_string(),
                ..Default::default()
            },
        );
        s.plugins.owner.replace(name.to_string())
    };
    let mut errors = Vec::new();
    let short = |e: &mlua::Error| fmt_err(e, &root);
    if let Err(e) = add_path(lua, &cfg_dir, &dir) {
        errors.push(short(&e));
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("plugin"))
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "lua"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        match std::fs::read_to_string(&f) {
            Ok(code) => {
                if let Err(e) = lua.load(code).set_name(format!("@{}", f.display())).exec() {
                    errors.push(short(&e));
                }
            }
            Err(e) => errors.push(format!("{}: {e}", f.display())),
        }
    }
    let setup = || -> mlua::Result<()> {
        let opts: Value = match &hooks.opts {
            Some(k) => lua.registry_value(k)?,
            None => Value::Nil,
        };
        match &hooks.config {
            Config::Fn(f) => {
                let p = lua.create_table()?;
                p.set("name", spec.name.clone())?;
                p.set("dir", dir.display().to_string())?;
                p.set("url", spec.url.clone())?;
                lua.registry_value::<Function>(f)?.call::<()>((p, opts))
            }
            Config::Setup | Config::None
                if matches!(hooks.config, Config::Setup) || hooks.opts.is_some() =>
            {
                let m = lua
                    .globals()
                    .get::<Function>("require")?
                    .call::<Value>(spec.module())?;
                let setup = match &m {
                    Value::Table(t) => t.get::<Option<Function>>("setup")?,
                    _ => None,
                };
                let setup = setup.ok_or_else(|| rt_err(format!("{name}: module \"{}\" has no setup() for opts – set main = \"…\" or config", spec.module())))?;
                let opts = if opts.is_nil() {
                    Value::Table(lua.create_table()?)
                } else {
                    opts
                };
                setup.call::<()>(opts)
            }
            _ => Ok(()),
        }
    };
    if let Err(e) = setup() {
        errors.push(short(&e));
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut s = sh.borrow_mut();
    s.plugins.owner = prev;
    for e in &errors {
        s.reqs
            .push(Req::Notify(Level::Error, format!("plugin {name}: {e}")));
    }
    s.plugins.info.insert(
        name.to_string(),
        LoadInfo {
            loaded: true,
            ms,
            errors,
            trigger: why.to_string(),
        },
    );
    Some(true)
}

/// Mappings, commands and autocommands that load a lazy plugin.
fn stubs(lua: &Lua, sh: &Rc<RefCell<Shared>>, spec: &Spec) -> mlua::Result<()> {
    let f: Function = lua
        .globals()
        .get::<Table>("devcmd")?
        .get::<Table>("_r")?
        .get("lazy")?;
    let keys = lua.create_table()?;
    for k in &spec.lazy.keys {
        let t = lua.create_table()?;
        t.set("lhs", k.lhs.clone())?;
        t.set("mode", k.mode.clone())?;
        t.set("desc", k.desc.clone())?;
        keys.push(t)?;
    }
    let prev = sh.borrow_mut().plugins.owner.replace(spec.name.clone());
    let r = f.call::<()>((
        spec.name.clone(),
        keys,
        spec.lazy.cmds.clone(),
        spec.lazy.events.clone(),
    ));
    sh.borrow_mut().plugins.owner = prev;
    r
}

/// `devcmd.plugins` and the helpers of the prelude.
pub fn api(
    lua: &Lua,
    devcmd: &Table,
    r: &Table,
    sh: &Rc<RefCell<Shared>>,
    dir: &Path,
) -> mlua::Result<()> {
    sh.borrow_mut().plugins.cfg_dir = dir.to_path_buf();
    let (s, d) = (sh.clone(), dir.to_path_buf());
    devcmd.set(
        "plugins",
        lua.create_function(move |lua, specs: Table| {
            let at = caller(lua, &d);
            let mut added = Vec::new();
            for (i, v) in specs.sequence_values::<Value>().enumerate() {
                match v.and_then(|v| parse(lua, v)) {
                    Ok((spec, hooks)) => {
                        let mut sh = s.borrow_mut();
                        if sh.plugins.specs.iter().any(|p| p.name == spec.name) {
                            let w = format!("{at}: plugin {} is in the spec twice", spec.name);
                            sh.plugins.warnings.push(w.clone());
                            sh.reqs.push(Req::Notify(Level::Error, w));
                            continue;
                        }
                        sh.plugins.hooks.insert(spec.name.clone(), hooks);
                        sh.plugins.specs.push(spec.clone());
                        added.push(spec);
                    }
                    Err(e) => {
                        let w = format!("{at}: plugin #{}: {}", i + 1, fmt_err(&e, &d));
                        let mut sh = s.borrow_mut();
                        sh.plugins.warnings.push(w.clone());
                        sh.reqs.push(Req::Notify(Level::Error, w));
                    }
                }
            }
            if !s.borrow().plugins.load {
                return Ok(());
            }
            let root = s.borrow().plugins.root.clone();
            let mut missing = Vec::new();
            for spec in added.iter().filter(|p| p.enabled) {
                if !spec.installed(&root) {
                    missing.push(spec.name.clone());
                } else if spec.is_lazy() {
                    if let Err(e) = stubs(lua, &s, spec) {
                        let mut sh = s.borrow_mut();
                        sh.plugins
                            .info
                            .entry(spec.name.clone())
                            .or_default()
                            .errors
                            .push(fmt_err(&e, &d));
                        sh.reqs.push(Req::Notify(
                            Level::Error,
                            format!("plugin {}: {}", spec.name, fmt_err(&e, &d)),
                        ));
                    }
                } else {
                    load(lua, &s, &spec.name, "startup");
                }
            }
            if !missing.is_empty() {
                let n = missing.len();
                notify(
                    &s,
                    Level::Info,
                    format!(
                        "{n} plugin{} not installed ({}) – <leader>P, then I installs",
                        if n == 1 { "" } else { "s" },
                        missing.join(", ")
                    ),
                );
            }
            Ok(())
        })?,
    )?;
    let s = sh.clone();
    r.set(
        "plugin_load",
        lua.create_function(move |lua, (name, why): (String, Option<String>)| {
            Ok(load(lua, &s, &name, why.as_deref().unwrap_or("lazy")))
        })?,
    )?;
    let s = sh.clone();
    r.set(
        "plugin_for_module",
        lua.create_function(move |_, m: String| {
            let sh = s.borrow();
            let p = &sh.plugins;
            if !p.load || m.contains("..") {
                return Ok(None);
            }
            let rel = m.replace('.', "/");
            Ok(p.specs
                .iter()
                .find(|x| {
                    let d = x.dir(&p.root).join("lua");
                    x.enabled
                        && !p.info.get(&x.name).is_some_and(|i| i.loaded)
                        && (d.join(format!("{rel}.lua")).is_file()
                            || d.join(&rel).join("init.lua").is_file())
                })
                .map(|x| x.name.clone()))
        })?,
    )?;
    let s = sh.clone();
    r.set(
        "feed",
        lua.create_function(move |_, lhs: String| {
            s.borrow_mut().reqs.push(Req::Feed(lhs));
            Ok(())
        })?,
    )?;
    Ok(())
}

/// Reads the plugin spec from `<dir>/init.lua` without loading plugins
/// (`devcmd plugins`); warnings: invalid specs, init.lua errors.
pub fn read_specs(dir: &Path) -> (Vec<Spec>, Vec<String>) {
    let rt = match Runtime::new(dir, " ", Vec::new()) {
        Ok(rt) => rt,
        Err(e) => return (Vec::new(), vec![format!("Lua: {e}")]),
    };
    let path = dir.join("init.lua");
    let mut warnings = Vec::new();
    if path.exists()
        && let Err(e) = rt.exec_file(&path)
    {
        warnings.push(format!(
            "init.lua stopped early ({e}) – only plugins listed before that were read"
        ));
    }
    let sh = rt.sh.borrow();
    warnings.splice(0..0, sh.plugins.warnings.iter().cloned());
    (sh.plugins.specs.clone(), warnings)
}

/// Inserts `"src",` after the `-- devcmd:plugins` line of init.lua.
pub fn add_to_block(text: &str, src: &str) -> Result<String, String> {
    if text.contains(&format!("\"{src}\"")) || text.contains(&format!("'{src}'")) {
        return Err(format!("{src} is in init.lua already"));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let marks: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim_start().starts_with("-- devcmd:plugins"))
        .map(|(i, _)| i)
        .collect();
    let [i] = marks[..] else {
        return Err("no single `-- devcmd:plugins` line in init.lua".into());
    };
    let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    out.insert(i + 1, format!("{indent}\"{src}\","));
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------- explorer

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Error,
    Update,
    Missing,
    Loaded,
    Lazy,
    Idle,
    Disabled,
    Stray,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            State::Error => "error",
            State::Update => "update",
            State::Missing => "not installed",
            State::Loaded => "loaded",
            State::Lazy => "lazy",
            State::Idle => "not loaded",
            State::Disabled => "disabled",
            State::Stray => "not in spec",
        }
    }
    fn heading(self) -> &'static str {
        match self {
            State::Error => "Errors",
            State::Update => "Updates available",
            State::Missing => "Not installed – I installs",
            State::Loaded => "Loaded",
            State::Lazy => "Lazy – loads on its event, keys or command",
            State::Idle => "Installed, not loaded – r loads",
            State::Disabled => "Disabled",
            State::Stray => "Not in the spec – X removes",
        }
    }
    fn color(self) -> ratatui::style::Color {
        match self {
            State::Error => RED,
            State::Update => YELLOW,
            State::Missing => PEACH,
            State::Loaded => GREEN,
            State::Lazy => TEAL,
            State::Idle => ACCENT,
            State::Disabled | State::Stray => OVERLAY,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Header(State, usize),
    Plugin(String, State),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum View {
    #[default]
    Plugin,
    Profile,
    Log,
}

pub struct PluginsState {
    pub pane: Pane,
    pub root: PathBuf,
    pub rows: Vec<Row>,
    pub progress: Progress,
    pub busy: Option<Op>,
    /// The last operation's result per plugin.
    pub results: BTreeMap<String, Outcome>,
    /// New commits per plugin (check).
    pub updates: BTreeMap<String, Vec<String>>,
    /// What the last update or check found: (plugin, message, commits).
    pub log: Vec<(String, String, Vec<String>)>,
    pub view: View,
    /// Milliseconds init.lua took (plugins loaded at startup included).
    pub init_ms: f64,
}

impl Default for PluginsState {
    fn default() -> Self {
        // Tests never look at the real data directory.
        let root = if cfg!(test) {
            std::env::temp_dir().join("devcmd-test-no-plugins")
        } else {
            pm::root()
        };
        PluginsState {
            pane: Pane::default(),
            root,
            rows: Vec::new(),
            progress: Default::default(),
            busy: None,
            results: BTreeMap::new(),
            updates: BTreeMap::new(),
            log: Vec::new(),
            view: View::Plugin,
            init_ms: 0.0,
        }
    }
}

impl App {
    /// The spec and load info of the running init.lua.
    fn plugin_specs(&self) -> Vec<Spec> {
        self.lua
            .as_ref()
            .map(|rt| rt.sh.borrow().plugins.specs.clone())
            .unwrap_or_default()
    }

    fn plugin_info(&self, name: &str) -> LoadInfo {
        self.lua
            .as_ref()
            .and_then(|rt| rt.sh.borrow().plugins.info.get(name).cloned())
            .unwrap_or_default()
    }

    fn plugin_state(&self, s: &Spec) -> State {
        let info = self.plugin_info(&s.name);
        if !s.enabled {
            State::Disabled
        } else if !info.errors.is_empty()
            || self
                .plugins
                .results
                .get(&s.name)
                .is_some_and(|o| o.status == Status::Failed)
        {
            State::Error
        } else if !s.installed(&self.plugins.root) {
            State::Missing
        } else if self.plugins.updates.contains_key(&s.name) {
            State::Update
        } else if info.loaded {
            State::Loaded
        } else if s.is_lazy() {
            State::Lazy
        } else {
            State::Idle
        }
    }

    pub(super) fn plugins_rebuild(&mut self) {
        let sel = self.plugins.rows.get(self.plugins.pane.selected()).cloned();
        let specs = self.plugin_specs();
        let mut items: Vec<(State, String)> = specs
            .iter()
            .map(|s| (self.plugin_state(s), s.name.clone()))
            .collect();
        if !specs.is_empty() {
            for p in pm::clean_candidates(&self.plugins.root, &specs) {
                let n = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !n.starts_with('.') {
                    items.push((State::Stray, n));
                }
            }
        }
        items.sort();
        let mut rows = Vec::new();
        for (st, name) in items {
            if !matches!(rows.iter().rev().find(|r| matches!(r, Row::Header(..))), Some(Row::Header(h, _)) if *h == st)
            {
                rows.push(Row::Header(st, 0));
            }
            if let Some(Row::Header(_, n)) =
                rows.iter_mut().rev().find(|r| matches!(r, Row::Header(..)))
            {
                *n += 1;
            }
            rows.push(Row::Plugin(name, st));
        }
        self.plugins.rows = rows;
        self.plugins.pane.set_len(self.plugins.rows.len());
        let first = self
            .plugins
            .rows
            .iter()
            .position(|r| matches!(r, Row::Plugin(..)));
        let keep = sel.and_then(|s| match s {
            Row::Plugin(n, _) => self
                .plugins
                .rows
                .iter()
                .position(|r| matches!(r, Row::Plugin(m, _) if *m == n)),
            Row::Header(..) => None,
        });
        if let Some(i) = keep.or(first) {
            self.plugins.pane.select(i);
        }
        if self.tab == Tab::Plugins {
            self.reload_detail(true);
        }
    }

    fn plugin_selected(&self) -> Option<(String, State)> {
        match self.plugins.rows.get(self.plugins.pane.selected())? {
            Row::Plugin(n, s) => Some((n.clone(), *s)),
            Row::Header(..) => None,
        }
    }

    /// Runs `op` in the background (asks first for installs, removals and restores).
    pub(super) fn plugins_op(&mut self, op: Op, only: Option<String>) {
        if let Some(b) = self.plugins.busy {
            return self.toast(Level::Info, format!("Plugins: {} is running", b.name()));
        }
        let Some(dir) = self.lua_dir.clone() else {
            return self.toast(Level::Info, "Started with --clean: no init.lua, no plugins");
        };
        let specs = self.plugin_specs();
        if specs.is_empty() {
            return self.toast(
                Level::Info,
                "No plugins in init.lua – a adds one (docs/plugins.md)",
            );
        }
        let root = self.plugins.root.clone();
        let mut ask = Vec::new();
        if matches!(op, Op::Install | Op::Sync) {
            let new: Vec<String> = pm::missing(&specs, &root)
                .iter()
                .filter(|s| only.as_ref().is_none_or(|o| *o == s.name))
                .map(|s| format!("  {}  {}", s.name, s.url))
                .collect();
            if !new.is_empty() {
                ask.push("Plugins run code with your permissions. Install:".to_string());
                ask.extend(new);
            } else if op == Op::Install {
                return self.toast(Level::Info, "Every plugin is installed");
            }
        }
        if matches!(op, Op::Clean | Op::Sync) && only.is_none() {
            let gone = pm::clean_candidates(&root, &specs);
            if !gone.is_empty() {
                ask.push("Remove (not in the spec):".into());
                ask.extend(gone.iter().map(|p| format!("  {}", p.display())));
            } else if op == Op::Clean {
                return self.toast(Level::Info, "Nothing to clean");
            }
        }
        if op == Op::Restore {
            ask.push(format!(
                "Check out the commits of {}?",
                dir.join(pm::LOCKFILE).display()
            ));
        }
        let start = move |app: &mut App| app.plugins_start(op, only, specs, false);
        if ask.is_empty() {
            start(self);
        } else {
            let danger = matches!(op, Op::Clean | Op::Sync | Op::Restore);
            self.ask_yes(
                &format!("Plugins: {}", op.name()),
                &ask.join("\n"),
                danger,
                start,
            );
        }
    }

    fn plugins_start(&mut self, op: Op, only: Option<String>, specs: Vec<Spec>, quiet: bool) {
        let Some(dir) = self.lua_dir.clone() else {
            return;
        };
        self.plugins.busy = Some(op);
        if let Ok(mut p) = self.plugins.progress.lock() {
            p.clear();
        }
        let (root, progress) = (self.plugins.root.clone(), self.plugins.progress.clone());
        self.spawn(&format!("plugins {}", op.name()), move || {
            let out = pm::run(
                op,
                &specs,
                only.as_deref(),
                &root,
                &dir.join(pm::LOCKFILE),
                &progress,
            );
            JobResult::Tool(Box::new(move |app: &mut App| {
                app.plugins_done(op, out, quiet)
            }))
        });
        self.plugins_rebuild();
    }

    fn plugins_done(&mut self, op: Op, out: Vec<Outcome>, quiet: bool) {
        self.plugins.busy = None;
        let count = |s: Status| out.iter().filter(|o| o.status == s).count();
        if matches!(op, Op::Check) {
            self.plugins.updates.clear();
        }
        let mut log = Vec::new();
        for o in &out {
            match o.status {
                Status::UpdateAvailable => {
                    self.plugins.updates.insert(o.name.clone(), o.log.clone());
                }
                Status::Updated | Status::Installed | Status::Restored => {
                    self.plugins.updates.remove(&o.name);
                }
                _ => {}
            }
            if matches!(o.status, Status::Updated | Status::UpdateAvailable) {
                log.push((o.name.clone(), o.msg.clone(), o.log.clone()));
            }
            self.plugins.results.insert(o.name.clone(), o.clone());
        }
        if matches!(op, Op::Update | Op::Sync | Op::Check) {
            self.plugins.log = log;
        }
        let mut parts = Vec::new();
        for (s, w) in [
            (Status::Installed, "installed"),
            (Status::Updated, "updated"),
            (Status::Restored, "restored"),
            (Status::Removed, "removed"),
            (Status::UpdateAvailable, "with updates"),
            (Status::Failed, "failed"),
        ] {
            let n = count(s);
            if n > 0 {
                parts.push(format!("{n} {w}"));
            }
        }
        let summary = format!(
            "Plugins {}: {}",
            op.name(),
            if parts.is_empty() {
                "nothing changed".to_string()
            } else {
                parts.join(", ")
            }
        );
        let reload = out
            .iter()
            .any(|o| o.changed() && o.status != Status::Removed);
        if reload && self.lua_dir.is_some() {
            self.lua_reload();
        }
        let level = if count(Status::Failed) > 0 {
            Level::Error
        } else {
            Level::Success
        };
        if !quiet {
            self.toast(level, summary);
        } else if !self.plugins.updates.is_empty() {
            let n = self.plugins.updates.len();
            self.toast(
                Level::Info,
                format!(
                    "{n} plugin update{} available – <leader>P, U updates",
                    if n == 1 { "" } else { "s" }
                ),
            );
        }
        self.plugins_rebuild();
    }

    /// After init.lua at startup: `devcmd.o.plugins_autocheck` looks for updates.
    pub fn plugins_startup(&mut self) {
        if matches!(
            self.lua_opts.get("plugins_autocheck"),
            Some(OptVal::Bool(true))
        ) {
            let specs = self.plugin_specs();
            if specs.iter().any(|s| s.managed() && s.enabled) {
                self.plugins_start(Op::Check, None, specs, true);
            }
        }
    }

    /// Unloads what a plugin registered (keymaps, commands, autocommands,
    /// tools, its modules) and loads it again.
    pub(super) fn plugin_reload(&mut self, name: &str) {
        let Some(rt) = &self.lua else { return };
        let Some(spec) = rt
            .sh
            .borrow()
            .plugins
            .specs
            .iter()
            .find(|s| s.name == name)
            .cloned()
        else {
            return;
        };
        let dir = spec.dir(&self.plugins.root);
        {
            let mut sh = rt.sh.borrow_mut();
            sh.commands.retain(|_, c| c.plugin.as_deref() != Some(name));
            sh.autocmds.retain(|a| a.plugin.as_deref() != Some(name));
            sh.maps.retain(|m| m.plugin.as_deref() != Some(name));
            sh.plugins.info.remove(name);
        }
        self.lua_maps.retain(|m| m.plugin.as_deref() != Some(name));
        self.lua_tools.retain(|t| t.plugin.as_deref() != Some(name));
        let Some(rt) = &self.lua else { return };
        let res = rt.guard(|| {
            let unload: Function = rt.lua.load(UNLOAD).set_name("=devcmd.plugins").eval()?;
            unload.call::<()>(dir.display().to_string())?;
            load(&rt.lua, &rt.sh, name, "reload");
            Ok(())
        });
        if let Err(e) = res {
            self.toast(Level::Error, format!("Lua: {e}"));
        }
        self.lua_apply(false);
        let w = self.rebuild_keymaps();
        if !w.is_empty() {
            self.toast(Level::Error, w.join(" · "));
        }
        self.lua_drain();
        let info = self.plugin_info(name);
        if info.loaded && info.errors.is_empty() {
            self.toast(
                Level::Success,
                format!("Reloaded {name} ({:.1} ms)", info.ms),
            );
        }
        self.plugins_rebuild();
    }

    fn plugins_add(&mut self) {
        let Some(dir) = self.lua_dir.clone() else {
            return self.toast(Level::Info, "Started with --clean: no init.lua");
        };
        self.ask_text("Add a plugin", "user/repo or a git URL – added to init.lua at -- devcmd:plugins", "", move |app, src| {
            if src.is_empty() {
                return;
            }
            if src.contains(['"', '\'', '\\']) {
                return app.toast(Level::Error, "no quotes or backslashes, please");
            }
            if let Err(e) = pm::resolve_url(&src) {
                return app.toast(Level::Error, e.to_string());
            }
            let path = dir.join("init.lua");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            match add_to_block(&text, &src) {
                Ok(new) => match std::fs::write(&path, new) {
                    Ok(()) => {
                        app.lua_reload();
                        app.toast(Level::Success, format!("Added \"{src}\" to init.lua – I installs it"));
                        app.plugins_rebuild();
                    }
                    Err(e) => app.toast(Level::Error, format!("{}: {e}", path.display())),
                },
                Err(e) if e.contains("already") => app.toast(Level::Info, e),
                Err(_) => {
                    let lines = [
                        format!("init.lua has no `-- devcmd:plugins` line, so nothing was changed. Add this line to the devcmd.plugins({{ … }}) list in {}:", path.display()),
                        String::new(),
                        format!("  \"{src}\","),
                        String::new(),
                        "To let the Plugin Explorer add plugins, put a line `-- devcmd:plugins` inside that list (see docs/plugins.md).".into(),
                    ];
                    app.modal = Some(Modal::Output { title: "Add a plugin".into(), lines: lines.into_iter().map(Line::raw).collect(), scroll: 0 });
                }
            }
        });
    }

    /// Lines about what a plugin registered.
    fn plugin_owned(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mine = |p: &Option<String>| p.as_deref() == Some(name);
        for m in self.lua_maps.iter().filter(|m| mine(&m.plugin)) {
            if let super::lua::Op::Set(map) = &m.op {
                let desc = if map.desc.is_empty() {
                    map.target()
                } else {
                    map.desc.clone()
                };
                out.push(format!(
                    "keymap   {} {} → {desc}",
                    m.mode,
                    self.keys.notation(&m.lhs)
                ));
            }
        }
        if let Some(rt) = &self.lua {
            let sh = rt.sh.borrow();
            for (n, c) in sh.commands.iter().filter(|(_, c)| mine(&c.plugin)) {
                out.push(format!("command  :{n} {}", c.desc));
            }
            for a in sh.autocmds.iter().filter(|a| mine(&a.plugin)) {
                out.push(format!(
                    "autocmd  {}{}",
                    a.event,
                    a.pattern
                        .as_ref()
                        .map(|p| format!(" {p}"))
                        .unwrap_or_default()
                ));
            }
        }
        for t in self.lua_tools.iter().filter(|t| mine(&t.plugin)) {
            out.push(format!("tool     {} ({})", t.title, t.id));
        }
        out
    }
}

const UNLOAD: &str = r#"return function(dir)
  local p = dir .. "/lua/?.lua;" .. dir .. "/lua/?/init.lua"
  for k in pairs(package.loaded) do
    if type(k) == "string" and package.searchpath(k, p) then package.loaded[k] = nil end
  end
end"#;

fn readme(dir: &Path) -> Vec<String> {
    for n in ["README.md", "README", "readme.md", "README.txt"] {
        if let Ok(t) = std::fs::read_to_string(dir.join(n)) {
            return t.lines().take(60).map(str::to_string).collect();
        }
    }
    Vec::new()
}

pub fn open(app: &mut App) {
    app.plugins_rebuild();
}

pub fn refresh(app: &mut App) {
    app.plugins_rebuild();
}

fn field(k: &str, v: impl Into<String>, c: ratatui::style::Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k:<10}"), th::subtle()),
        Span::styled(v.into(), Style::new().fg(c)),
    ])
}

fn heading(t: &str) -> Line<'static> {
    Line::styled(t.to_string(), th::bold(MAUVE))
}

pub fn detail(app: &mut App, force: bool) {
    let sel = app.plugin_selected();
    let key = format!(
        "plugins:{:?}:{:?}:{:?}:{}",
        app.plugins.view,
        sel,
        app.plugins.busy,
        app.plugins.results.len()
    );
    if !force && app.detail.key == key {
        return;
    }
    let mut lines = Vec::new();
    let mut title = "Plugins".to_string();
    let specs = app.plugin_specs();
    match app.plugins.view {
        View::Profile => {
            title = "Startup profile".into();
            let mut loaded: Vec<(String, LoadInfo)> = specs
                .iter()
                .map(|s| (s.name.clone(), app.plugin_info(&s.name)))
                .filter(|(_, i)| i.loaded)
                .collect();
            loaded.sort_by(|a, b| b.1.ms.total_cmp(&a.1.ms));
            let total: f64 = loaded
                .iter()
                .filter(|(_, i)| i.trigger == "startup")
                .map(|(_, i)| i.ms)
                .sum();
            lines.push(field(
                "init.lua",
                format!(
                    "{:.1} ms (plugins loaded at startup: {total:.1} ms)",
                    app.plugins.init_ms
                ),
                TEXT,
            ));
            lines.push(Line::raw(""));
            let max = loaded.first().map(|(_, i)| i.ms).unwrap_or(0.0).max(0.001);
            for (n, i) in &loaded {
                let w = ((i.ms / max) * 30.0).round() as usize;
                lines.push(Line::from(vec![
                    Span::styled(format!("{:<22}", ui::truncate(n, 22)), th::text()),
                    Span::styled(format!("{:>8.2} ms ", i.ms), th::subtle()),
                    Span::styled(
                        "█".repeat(w.max(1)),
                        Style::new().fg(if i.trigger == "startup" { PEACH } else { TEAL }),
                    ),
                    Span::styled(format!("  {}", i.trigger), th::subtle()),
                ]));
            }
            let lazy: Vec<&str> = specs
                .iter()
                .filter(|s| s.enabled && s.is_lazy() && !app.plugin_info(&s.name).loaded)
                .map(|s| s.name.as_str())
                .collect();
            if !lazy.is_empty() {
                lines.push(Line::raw(""));
                lines.push(field(
                    "not yet",
                    format!("{} (lazy, cost nothing until loaded)", lazy.join(", ")),
                    TEAL,
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled("orange: loaded at startup · teal: loaded later (event, keys, command, require). p: back", th::subtle()));
        }
        View::Log => {
            title = "Update log".into();
            if app.plugins.log.is_empty() {
                lines.push(Line::styled(
                    "No updates yet – C checks for updates, U updates (L: back).",
                    th::text(),
                ));
            }
            for (n, msg, commits) in &app.plugins.log {
                lines.push(Line::from(vec![
                    Span::styled(n.clone(), th::bold(ACCENT)),
                    Span::styled(format!("  {msg}"), th::subtle()),
                ]));
                for c in commits {
                    lines.push(Line::styled(format!("  {c}"), th::text()));
                }
                lines.push(Line::raw(""));
            }
        }
        View::Plugin => match &sel {
            None if specs.is_empty() => {
                lines.push(Line::styled("No plugins yet.", th::bold(TEXT)));
                lines.push(Line::raw(""));
                for l in [
                    "Plugins are git repositories with Lua code for this TUI – tools, keymaps, commands. List them in init.lua:",
                    "",
                    "  devcmd.plugins({",
                    "    -- devcmd:plugins",
                    "    \"user/repo\",",
                    "    { \"user/other\", tag = \"v1.*\", event = \"ToolEnter\" },",
                    "  })",
                    "",
                    "a adds one by URL (at the -- devcmd:plugins line), I installs, U updates. Plugins run code with your permissions – install only what you trust. docs/plugins.md",
                ] {
                    lines.push(Line::styled(l.to_string(), th::text()));
                }
            }
            None => {
                lines.push(Line::styled(
                    format!("{} plugins · {}", specs.len(), app.plugins.root.display()),
                    th::text(),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled("I install · U update · S sync · X clean · C check · R restore (lockfile) · L log · p profile · r reload · a add", th::subtle()));
            }
            Some((name, st)) => {
                title = name.clone();
                let spec = specs.iter().find(|s| s.name == *name).cloned();
                let dir = spec
                    .as_ref()
                    .map(|s| s.dir(&app.plugins.root))
                    .unwrap_or_else(|| app.plugins.root.join(name));
                lines.push(field("state", st.label(), st.color()));
                if let Some(s) = &spec {
                    if s.managed() {
                        lines.push(field("url", s.url.clone(), ACCENT));
                    } else {
                        lines.push(field(
                            "dev",
                            "local directory, not managed by git here",
                            MAUVE,
                        ));
                    }
                    lines.push(field("dir", dir.display().to_string(), TEXT));
                    lines.push(field("wants", s.wants(), TEXT));
                    if s.is_lazy() {
                        lines.push(field(
                            "lazy",
                            if s.lazy.is_empty() {
                                "on require".to_string()
                            } else {
                                s.lazy.describe()
                            },
                            TEAL,
                        ));
                    }
                }
                if dir.is_dir() {
                    if let Some(c) = pm::describe(&dir, "HEAD") {
                        lines.push(field("commit", c, TEXT));
                    }
                    if let Some(l) = app
                        .lua_dir
                        .as_ref()
                        .map(|d| pm::read_lock(&d.join(pm::LOCKFILE)))
                        .and_then(|l| l.get(name).cloned())
                    {
                        let b = if l.branch.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", l.branch)
                        };
                        lines.push(field(
                            "locked",
                            format!("{}{b}", pm::short(&l.commit)),
                            TEXT,
                        ));
                    }
                }
                let info = app.plugin_info(name);
                if info.loaded {
                    lines.push(field(
                        "loaded",
                        format!("{:.2} ms · {}", info.ms, info.trigger),
                        GREEN,
                    ));
                }
                if let Some(p) = app
                    .plugins
                    .progress
                    .lock()
                    .ok()
                    .and_then(|p| p.get(name).cloned())
                    .filter(|_| app.plugins.busy.is_some())
                {
                    lines.push(field("now", p, YELLOW));
                } else if let Some(o) = app.plugins.results.get(name) {
                    lines.push(field(
                        "last",
                        format!("{} {}", pm::mark(o.status), o.msg),
                        if o.status == Status::Failed {
                            RED
                        } else {
                            TEXT
                        },
                    ));
                }
                if let Some(c) = app.plugins.updates.get(name) {
                    lines.push(Line::raw(""));
                    lines.push(heading(&format!(
                        "{} new commit{} (U updates)",
                        c.len(),
                        if c.len() == 1 { "" } else { "s" }
                    )));
                    lines.extend(c.iter().map(|c| Line::styled(format!("  {c}"), th::text())));
                }
                if !info.errors.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(heading("Errors"));
                    lines.extend(
                        info.errors
                            .iter()
                            .map(|e| Line::styled(format!("  {e}"), Style::new().fg(RED))),
                    );
                }
                let owned = app.plugin_owned(name);
                if !owned.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(heading("Registered"));
                    lines.extend(
                        owned
                            .into_iter()
                            .map(|o| Line::styled(format!("  {o}"), th::text())),
                    );
                }
                let rm = readme(&dir);
                if !rm.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(heading("README"));
                    lines.extend(rm.into_iter().map(|l| Line::styled(l, th::text())));
                }
            }
        },
    }
    let scroll = if app.detail.key == key {
        app.detail.scroll
    } else {
        0
    };
    app.detail = Detail {
        key,
        title,
        lines,
        height: app.detail.height,
        wrap: true,
        scroll,
        ..Default::default()
    };
}

pub fn key(app: &mut App, key: KeyEvent) {
    let sel = app.plugin_selected();
    let toggle = |app: &mut App, v: View| {
        app.plugins.view = if app.plugins.view == v {
            View::Plugin
        } else {
            v
        };
        app.reload_detail(true);
    };
    match key.code {
        KeyCode::Char('I') => app.plugins_op(Op::Install, None),
        KeyCode::Char('U') => app.plugins_op(Op::Update, None),
        KeyCode::Char('u') => match sel {
            Some((n, st)) if st != State::Stray => app.plugins_op(Op::Update, Some(n)),
            _ => app.toast(Level::Info, "Select a plugin (U updates all)"),
        },
        KeyCode::Char('S') => app.plugins_op(Op::Sync, None),
        KeyCode::Char('X') => app.plugins_op(Op::Clean, None),
        KeyCode::Char('C') => app.plugins_op(Op::Check, None),
        KeyCode::Char('R') => app.plugins_op(Op::Restore, None),
        KeyCode::Char('L') => toggle(app, View::Log),
        KeyCode::Char('p') => toggle(app, View::Profile),
        KeyCode::Enter => {
            app.plugins.view = View::Plugin;
            app.reload_detail(true);
            app.focus = Focus::Detail;
        }
        KeyCode::Char('r') => match sel {
            Some((n, State::Loaded | State::Error | State::Idle | State::Lazy | State::Update)) => {
                app.plugin_reload(&n)
            }
            Some((n, _)) => app.toast(
                Level::Info,
                format!("{n} cannot be loaded (not installed, disabled or not in the spec)"),
            ),
            None => {}
        },
        KeyCode::Char('a') => app.plugins_add(),
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let mut h = vec![
        hint("I", "install", KeyCode::Char('I')),
        hint("U", "update", KeyCode::Char('U')),
        hint("S", "sync", KeyCode::Char('S')),
        hint("X", "clean", KeyCode::Char('X')),
        hint("C", "check", KeyCode::Char('C')),
        hint("R", "restore", KeyCode::Char('R')),
        hint("L", "log", KeyCode::Char('L')),
        hint("p", "profile", KeyCode::Char('p')),
    ];
    if app.plugin_selected().is_some() {
        h.extend([
            hint("⏎", "details", KeyCode::Enter),
            hint("u", "update this", KeyCode::Char('u')),
            hint("r", "reload", KeyCode::Char('r')),
        ]);
    }
    h.push(hint("a", "add", KeyCode::Char('a')));
    h
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let (list_area, detail_area) = ui::split(area, 50);
    let focused = app.focus == Focus::List;
    let progress = if app.plugins.busy.is_some() {
        app.plugins
            .progress
            .lock()
            .map(|p| p.clone())
            .unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let spin = ui::SPINNER[app.spinner % ui::SPINNER.len()];
    let specs = app.plugin_specs();
    let items: Vec<ListItem> = app
        .plugins
        .rows
        .iter()
        .map(|r| match r {
            Row::Header(st, n) => ListItem::new(Line::from(vec![
                Span::styled(st.heading().to_string(), th::bold(st.color())),
                Span::styled(format!(" ({n})"), th::subtle()),
            ])),
            Row::Plugin(name, st) => {
                let info = app.plugin_info(name);
                let spec = specs.iter().find(|s| s.name == *name);
                let mut spans = vec![
                    Span::styled("  ● ", Style::new().fg(st.color())),
                    Span::styled(format!("{:<24}", ui::truncate(name, 24)), th::text()),
                ];
                spans.push(Span::styled(
                    if info.loaded {
                        format!("{:>7.1} ms ", info.ms)
                    } else {
                        " ".repeat(11)
                    },
                    th::subtle(),
                ));
                let (text, c) = if let Some(p) = progress.get(name) {
                    let busy = !p.starts_with(['✓', '·', '!', '-', '↑', '✗']);
                    (
                        if busy {
                            format!("{spin} {p}")
                        } else {
                            p.clone()
                        },
                        if busy { YELLOW } else { OVERLAY },
                    )
                } else if let Some(c) = app.plugins.updates.get(name) {
                    (
                        format!(
                            "{} new commit{}",
                            c.len(),
                            if c.len() == 1 { "" } else { "s" }
                        ),
                        YELLOW,
                    )
                } else if !info.errors.is_empty() {
                    (info.errors[0].clone(), RED)
                } else {
                    match (st, spec) {
                        (State::Lazy, Some(s)) => (
                            if s.lazy.is_empty() {
                                "on require".into()
                            } else {
                                s.lazy.describe()
                            },
                            TEAL,
                        ),
                        (State::Missing, Some(s)) => (s.url.clone(), OVERLAY),
                        (_, Some(s)) if !s.managed() => ("dev".into(), MAUVE),
                        (_, Some(s)) => (s.wants(), OVERLAY),
                        _ => (String::new(), OVERLAY),
                    }
                };
                spans.push(Span::styled(text, Style::new().fg(c)));
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let loaded = specs
        .iter()
        .filter(|s| app.plugin_info(&s.name).loaded)
        .count();
    let extra = match app.plugins.busy {
        Some(op) => format!("{spin} {}", op.name()),
        None => format!(
            "{loaded}/{} loaded",
            specs.iter().filter(|s| s.enabled).count()
        ),
    };
    let block = ui::pane_block(ui::title_line("Plugins", Some(extra), focused), focused);
    let empty = if app.lua.is_none() {
        "Started with --clean: no init.lua"
    } else {
        "No plugins – a adds one, or devcmd.plugins({ … }) in init.lua"
    };
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Plugins),
        list_area,
        block,
        items,
        focused,
        empty,
    );
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::tests::{fake_remote, push_commit};
    use ratatui::crossterm::event::KeyModifiers;
    use std::time::Duration;

    fn press(app: &mut App, c: char) {
        app.feed_key(
            crate::tui::keys::event(KeyCode::Char(c), KeyModifiers::NONE),
            Instant::now(),
        );
    }

    fn wait(app: &mut App) {
        let t = Instant::now();
        while app.plugins.busy.is_some() && t.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
            app.tick();
        }
        assert!(app.plugins.busy.is_none(), "operation did not finish");
    }

    fn errors(app: &App) -> Vec<String> {
        app.notes
            .items
            .iter()
            .filter(|n| n.level == Level::Error)
            .map(|n| n.text.clone())
            .collect()
    }

    fn screen(app: &mut App) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 44)).unwrap();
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

    #[test]
    fn add_to_block_inserts_at_the_marker() {
        let text = "devcmd.plugins({\n  -- devcmd:plugins\n  \"a/b\",\n})\n";
        let new = add_to_block(text, "c/d").unwrap();
        assert_eq!(
            new,
            "devcmd.plugins({\n  -- devcmd:plugins\n  \"c/d\",\n  \"a/b\",\n})\n"
        );
        assert!(add_to_block(text, "a/b").unwrap_err().contains("already"));
        assert!(add_to_block("devcmd.plugins({})", "c/d").is_err());
    }

    /// A full round trip with fake remotes: spec, install from the explorer,
    /// loading (plugin/*.lua, opts → setup, config), lazy keys / commands /
    /// require, ownership, errors with file:line, reload, check and update.
    #[test]
    fn explorer_installs_loads_and_updates() {
        let base = std::env::temp_dir().join(format!("devcmd-tui-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (repo, cfg) = (base.join("repo"), base.join("cfg"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .output()
            .unwrap();
        let hello = fake_remote(
            &base,
            "devcmd-hello",
            &[
                (
                    "lua/hello.lua",
                    "local M = {}\nfunction M.setup(o) devcmd.api.create_user_command('Hello', function() devcmd.notify('hello ' .. o.who) end, { desc = 'greets' }) end\nreturn M\n",
                ),
                (
                    "plugin/keys.lua",
                    "devcmd.keymap.set('normal', '<leader>H', 'Hello', { desc = 'say hello' })\n",
                ),
                ("README.md", "# hello\nA greeting plugin.\n"),
            ],
        );
        let lazy = fake_remote(
            &base,
            "lazyone",
            &[
                (
                    "lua/lazyone.lua",
                    "local M = {}\nM.loaded = true\nreturn M\n",
                ),
                (
                    "plugin/a.lua",
                    "devcmd.keymap.set('normal', 'Q', function() devcmd.notify('lazy Q') end)\ndevcmd.tool.register({ id = 'lz', title = 'Lazy tool', render = function() return {} end })\n",
                ),
            ],
        );
        let broken = fake_remote(&base, "broken", &[("plugin/x.lua", "\nerror('boom')\n")]);
        let viareq = fake_remote(
            &base,
            "viareq",
            &[("lua/viareq/init.lua", "return { ok = 42 }\n")],
        );
        let init = format!(
            "devcmd.plugins({{\n  -- devcmd:plugins\n  {{ {hello:?}, opts = {{ who = 'you' }} }},\n  {{ {lazy:?}, keys = {{ 'Q' }}, cmd = 'Lz' }},\n  {{ {broken:?}, config = function() error('cfg failed') end }},\n  {{ {viareq:?}, lazy = true }},\n  {{ 'someone/off', enabled = false }},\n}})\n"
        );
        std::fs::write(cfg.join("init.lua"), &init).unwrap();
        let mut app = App::new(repo);
        app.cfg.tui = Default::default();
        app.plugins.root = base.join("plugins");
        app.apply_tui_config();
        app.load_init(&cfg);
        assert!(errors(&app).is_empty(), "{:?}", errors(&app));
        assert!(
            app.notes
                .items
                .iter()
                .any(|n| n.text.contains("4 plugins not installed")),
            "no auto install, a notice"
        );
        assert!(!app.plugins.root.exists());

        // <leader>P opens the explorer; I asks with the URLs, then installs in the background.
        press(&mut app, ' ');
        press(&mut app, 'P');
        assert_eq!(app.tab, Tab::Plugins);
        let s = screen(&mut app);
        assert!(
            s.contains("Not installed") && s.contains("devcmd-hello") && s.contains("Disabled"),
            "{s}"
        );
        press(&mut app, 'I');
        let Some(Modal::Confirm { message, .. }) = &app.modal else {
            panic!("asks before installing")
        };
        assert!(
            message.contains(&hello) && message.contains("permissions"),
            "{message}"
        );
        app.on_key(crate::tui::keys::event(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        ));
        assert!(app.plugins.busy.is_some());
        wait(&mut app);
        assert!(cfg.join(pm::LOCKFILE).exists());
        let lock = pm::read_lock(&cfg.join(pm::LOCKFILE));
        assert_eq!(lock.len(), 4, "{lock:?}");

        // Installed → init.lua reloaded: hello loaded with opts → setup, its keymap owned.
        let info = app.plugin_info("devcmd-hello");
        assert!(
            info.loaded && info.errors.is_empty() && info.trigger == "startup",
            "{info:?}"
        );
        app.run_action("Hello");
        assert_eq!(app.toast.as_ref().unwrap().text, "hello you");
        assert!(
            app.plugin_owned("devcmd-hello")
                .iter()
                .any(|o| o.contains("<leader>H") && o.contains("say hello")),
            "{:?}",
            app.plugin_owned("devcmd-hello")
        );
        assert!(
            app.plugin_owned("devcmd-hello")
                .iter()
                .any(|o| o.contains(":Hello"))
        );
        // Errors keep file:line relative to the plugin root.
        let b = app.plugin_info("broken");
        assert!(
            b.errors
                .iter()
                .any(|e| e.contains("broken/plugin/x.lua:2: boom")),
            "{b:?}"
        );
        assert!(b.errors.iter().any(|e| e.contains("cfg failed")), "{b:?}");
        // Lazy: not loaded until its key; the key then runs the plugin's own mapping.
        assert!(!app.plugin_info("lazyone").loaded);
        app.set_tab(Tab::Status);
        press(&mut app, 'Q');
        assert!(app.plugin_info("lazyone").loaded);
        assert_eq!(app.plugin_info("lazyone").trigger, "keys Q");
        assert_eq!(app.toast.as_ref().unwrap().text, "lazy Q");
        assert!(
            app.plugin_owned("lazyone")
                .iter()
                .any(|o| o.contains("Lazy tool"))
        );
        // lazy = true: loaded by require.
        assert!(!app.plugin_info("viareq").loaded);
        app.lua_exec("devcmd.notify('req ' .. require('viareq').ok)");
        assert_eq!(app.toast.as_ref().unwrap().text, "req 42");
        assert_eq!(app.plugin_info("viareq").trigger, "require viareq");

        // Explorer: states, details with README and registrations, profile.
        app.set_tab(Tab::Plugins);
        let i = app
            .plugins
            .rows
            .iter()
            .position(|r| matches!(r, Row::Plugin(n, _) if n == "devcmd-hello"))
            .unwrap();
        app.plugins.pane.select(i);
        app.reload_detail(true);
        let s = screen(&mut app);
        assert!(
            s.contains("Errors")
                && s.contains("Loaded")
                && s.contains("A greeting plugin")
                && s.contains("Registered"),
            "{s}"
        );
        press(&mut app, 'p');
        let s = screen(&mut app);
        assert!(
            s.contains("Startup profile") && s.contains("init.lua"),
            "{s}"
        );
        press(&mut app, 'p');

        // r reloads one plugin: its registrations are replaced, not doubled.
        press(&mut app, 'r');
        assert_eq!(app.plugin_info("devcmd-hello").trigger, "reload");
        assert_eq!(
            app.plugin_owned("devcmd-hello")
                .iter()
                .filter(|o| o.contains("<leader>H"))
                .count(),
            1
        );
        app.run_action("Hello");
        assert_eq!(app.toast.as_ref().unwrap().text, "hello you");

        // C finds a new upstream commit, L shows it, U updates and reloads.
        push_commit(&base, "devcmd-hello", "better greeting");
        press(&mut app, 'C');
        wait(&mut app);
        assert!(app.plugins.updates.contains_key("devcmd-hello"));
        assert_eq!(
            app.plugin_state(
                &app.plugin_specs()
                    .into_iter()
                    .find(|s| s.name == "devcmd-hello")
                    .unwrap()
            ),
            State::Update
        );
        press(&mut app, 'L');
        let s = screen(&mut app);
        assert!(s.contains("better greeting"), "{s}");
        press(&mut app, 'U');
        wait(&mut app);
        assert!(app.plugins.updates.is_empty());
        assert!(app.plugins.results["devcmd-hello"].status == Status::Updated);

        // a adds a plugin at the marker; X removes directories not in the spec.
        press(&mut app, 'a');
        for c in "me/extra".chars() {
            app.on_key(crate::tui::keys::event(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            ));
        }
        app.on_key(crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            std::fs::read_to_string(cfg.join("init.lua"))
                .unwrap()
                .contains("  -- devcmd:plugins\n  \"me/extra\",\n")
        );
        assert!(app.plugin_specs().iter().any(|s| s.name == "extra"));
        std::fs::create_dir_all(app.plugins.root.join("stray")).unwrap();
        app.plugins_rebuild();
        assert!(
            app.plugins
                .rows
                .iter()
                .any(|r| matches!(r, Row::Plugin(n, State::Stray) if n == "stray"))
        );
        press(&mut app, 'X');
        app.on_key(crate::tui::keys::event(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        ));
        wait(&mut app);
        assert!(!app.plugins.root.join("stray").exists());

        // The CLI reads the same spec without loading anything.
        let (specs, warnings) = read_specs(&cfg);
        assert_eq!(specs.len(), 6, "{warnings:?}");
        assert!(
            specs
                .iter()
                .any(|s| !s.enabled && s.url == "https://github.com/someone/off.git")
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
