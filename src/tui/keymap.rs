//! Keymap engine: modes, key sequences in vim notation, a leader key and the
//! which-key popup.
//!
//! Every built-in action has a stable name (`status.stage`, `git.push`,
//! `tool.open:devices`); the defaults live in [`GLOBAL_DEFS`] (mode `normal`)
//! and `keydefs::TOOL_DEFS` (tool-local modes, named by tool id, sub-modes like
//! `storage`, git overlays like `hunks`). Users add or remove mappings with
//! `[tui.keys]` (translated here) and `devcmd.keymap.set/del` in init.lua.
//!
//! Lookup: the active modes form a chain – a tool mode plus `normal`, or one
//! overlay mode (`palette`, `launcher`, `prompt`, `form`, `editor`, …) where
//! unmapped keys are typed. Within the chain user mappings win over built-in
//! ones, and the tool mode wins over `normal`. A key that starts a longer
//! sequence waits (the which-key popup shows the continuations); after
//! `timeoutlen` the shorter mapping runs if there is one, `<Esc>` cancels.

use std::collections::HashMap;
use std::rc::Rc;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub use super::keydefs::Def;
use super::keydefs::TOOL_DEFS;

/// A key with its modifiers, normalised like terminals report it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl Key {
    pub fn new(code: KeyCode, mods: KeyModifiers) -> Key {
        let (code, mods) = super::keys::normalize(code, mods);
        Key { code, mods }
    }

    pub fn of(ev: KeyEvent) -> Key {
        Key::new(ev.code, ev.modifiers)
    }

    pub fn event(self) -> KeyEvent {
        let mods = match self.code {
            KeyCode::Char(c) if c.is_uppercase() => self.mods | KeyModifiers::SHIFT,
            _ => self.mods,
        };
        super::keys::event(self.code, mods)
    }
}

/// What a mapping does.
#[derive(Clone)]
pub enum Rhs {
    /// A built-in action or user command by name.
    Action(String),
    /// A Lua function (init.lua).
    Lua(Rc<mlua::RegistryKey>),
}

/// Where a mapping comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Builtin,
    /// `[tui.keys]` in config.toml.
    Config,
    /// Lua, with `file:line`.
    User(String),
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::Builtin => "built-in".into(),
            Source::Config => "config.toml".into(),
            Source::User(at) => at.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Mapping {
    pub rhs: Rhs,
    pub desc: String,
    pub source: Source,
}

impl Mapping {
    /// The action name, or `<Lua function>`.
    pub fn target(&self) -> String {
        match &self.rhs {
            Rhs::Action(a) => a.clone(),
            Rhs::Lua(_) => "<Lua function>".into(),
        }
    }
}

/// Global defaults (mode `normal`). `key` is the key the global handler knows
/// (`App::global_key`); empty: the action is implemented by name.
pub static GLOBAL_DEFS: &[Def] = &[
    d("q", "quit", "quit", "q"),
    d("<C-c>", "quit", "quit", "q"),
    d("?", "help", "help: active keys", "?"),
    d(":", "palette", "command palette", ""),
    d("<C-p>", "palette", "command palette", ""),
    d("/", "launcher", "tool launcher", ""),
    d(
        "<C-f>",
        "search",
        "search the Log / filter the Security log",
        "",
    ),
    d("N", "notifications", "notification center", ""),
    d("]", "toolbar.next", "next tool on the toolbar", "]"),
    d("[", "toolbar.prev", "previous tool on the toolbar", "["),
    d(
        "<Tab>",
        "pane.switch",
        "switch between list and detail",
        "<Tab>",
    ),
    d(
        "<S-Tab>",
        "pane.switch",
        "switch between list and detail",
        "<Tab>",
    ),
    d("h", "pane.list", "focus the list", "h"),
    d("<Left>", "pane.list", "focus the list", "h"),
    d("l", "pane.detail", "focus the detail", "l"),
    d("<Right>", "pane.detail", "focus the detail", "l"),
    d("<Esc>", "pane.back", "back to the list / clear", ""),
    d("R", "refresh", "refresh", "R"),
    d("J", "detail.down", "scroll the detail down", "J"),
    d("K", "detail.up", "scroll the detail up", "K"),
    d(
        "<C-d>",
        "detail.half_down",
        "detail half a page down",
        "<C-d>",
    ),
    d("<C-u>", "detail.half_up", "detail half a page up", "<C-u>"),
    d("j", "move.down", "down", "j"),
    d("<Down>", "move.down", "down", "j"),
    d("k", "move.up", "up", "k"),
    d("<Up>", "move.up", "up", "k"),
    d("g", "move.top", "top", "g"),
    d("<Home>", "move.top", "top", "g"),
    d("G", "move.bottom", "bottom", "G"),
    d("<End>", "move.bottom", "bottom", "G"),
    d("<PageDown>", "move.page_down", "page down", "<PageDown>"),
    d("<PageUp>", "move.page_up", "page up", "<PageUp>"),
    // Windows (layout.rs): focus, size, maximise, zen.
    d("<C-w>h", "win.left", "focus the left / upper pane", ""),
    d("<C-w>l", "win.right", "focus the right / lower pane", ""),
    d("<C-w>j", "win.down", "pane below (Git: next panel)", ""),
    d("<C-w>k", "win.up", "pane above (Git: previous panel)", ""),
    d("<C-w>w", "win.next", "next pane", ""),
    d("<C-w><C-w>", "win.next", "next pane", ""),
    d("<C-w>>", "win.grow", "grow the focused pane", ""),
    d("<C-w>+", "win.grow", "grow the focused pane", ""),
    d("<C-w><lt>", "win.shrink", "shrink the focused pane", ""),
    d("<C-w>-", "win.shrink", "shrink the focused pane", ""),
    d("<C-w>=", "win.equal", "reset the layout of this tool", ""),
    d(
        "<C-w>o",
        "win.only",
        "maximise / restore the focused pane",
        "",
    ),
    d("<C-w>z", "win.zen", "zen: hide the bars", ""),
    d("<C-b>", "win.sidebar", "sidebar: expanded / icons", ""),
    d(
        "<C-w>b",
        "win.sidebar_cycle",
        "sidebar: expanded → icons → hidden",
        "",
    ),
    d(
        "<C-w>e",
        "win.explorer",
        "keyboard into the sidebar and back",
        "",
    ),
    d("<C-w>c", "win.fold", "fold / unfold the Git panel", ""),
    d("<C-w>a", "win.aside", "the Keys column on / off", ""),
    // Leader: tools and git.
    d("<leader><leader>", "launcher", "tool launcher", ""),
    d("<leader>n", "notifications", "notification center", ""),
    d("<leader>?", "keymaps", "all keymaps", ""),
    d("<leader>g", "tool.open:git", "Git", ""),
    d("<leader>gg", "tool.open:git", "Git", ""),
    d("<leader>gs", "tool.open:status", "Git: files (status)", ""),
    d("<leader>gl", "tool.open:log", "Git: commits (log)", ""),
    d("<leader>gb", "tool.open:branches", "Git: branches", ""),
    d("<leader>gw", "tool.open:worktrees", "Git: worktrees", ""),
    d("<leader>gz", "tool.open:stash", "Git: stash", ""),
    d("<leader>gf", "git.fetch", "fetch all remotes", ""),
    d("<leader>gp", "git.pull", "pull (fast-forward)", ""),
    d("<leader>gP", "git.push", "push", ""),
    d("<leader>d", "tool.open:devices", "Devices", ""),
    d("<leader>r", "tool.open:run", "Run", ""),
    d("<leader>p", "tool.open:ports", "Ports", ""),
    d("<leader>k", "tool.open:docker", "Docker", ""),
    d("<leader>v", "tool.open:sync", "Sync (vaults)", ""),
    d("<leader>m", "tool.open:monitor", "Monitor", ""),
    d("<leader>s", "tool.open:security", "Security", ""),
    d("<leader>R", "tool.open:repos", "Repos", ""),
    d("<leader>c", "tool.open:clean", "Clean", ""),
    d("<leader>.", "tool.open:dotfiles", "Dotfiles", ""),
    d("<leader>t", "tool.open:t3", "T3 Code", ""),
    d("<leader>a", "tool.open:t3chat", "T3 chat", ""),
    d("<leader>b", "tool.open:backups", "Backups", ""),
    d("<leader>S", "tool.open:skills", "Skills", ""),
    d("<leader>C", "tool.open:cache", "Build cache", ""),
    d("<leader>u", "tool.open:updates", "Updates", ""),
    d("<leader>x", "tool.open:commands", "Commands", ""),
    d("<leader>T", "tool.open:themes", "Themes", ""),
    d("<leader>h", "tool.open:start", "Start screen", ""),
    d("<leader>P", "tool.open:plugins", "Plugins", ""),
    d("<leader>ed", "tool.open:db", "Databases", ""),
    d("<leader>ei", "tool.open:image", "Docker images", ""),
    d("<leader>ee", "tool.open:expose", "Expose", ""),
    d("<leader>ec", "tool.open:devcontainer", "Dev container", ""),
    d("<leader>eb", "tool.open:bench", "Benchmarks", ""),
    d("<leader>er", "tool.open:release", "Release builds", ""),
    d("<leader>ep", "tool.open:profile", "Profile", ""),
    d("<leader>es", "tool.open:schedule", "Schedule", ""),
];

const fn d(lhs: &'static str, action: &'static str, desc: &'static str, key: &'static str) -> Def {
    Def {
        mode: "normal",
        lhs,
        action,
        desc,
        key,
    }
}

/// Git remote keys of the git tools (`f`/`p`/`P` there; `<leader>g…` everywhere).
const GIT_MODES: [&str; 5] = ["status", "log", "branches", "worktrees", "stash"];

/// Names of key groups for the which-key popup.
const GROUPS: [(&str, &str); 4] = [
    ("<leader>", "leader"),
    ("<leader>g", "+git"),
    ("<leader>e", "+extra commands"),
    ("<C-w>", "+window"),
];

/// Overlay modes: typing goes to the input, only explicit mappings apply.
pub const OVERLAYS: [&str; 15] = [
    "palette",
    "launcher",
    "picker",
    "prompt",
    "help",
    "form",
    "editor",
    "filter",
    "hunks",
    "rebase",
    "conflicts",
    "reflog",
    "tags",
    "prs",
    "text",
];

/// Actions implemented by name (not by a key of a tool).
pub const NAMED: [(&str, &str); 7] = [
    ("keymaps", "list every mapping"),
    ("reload", "reload init.lua"),
    ("git.fetch", "git fetch --all --prune"),
    ("git.pull", "git pull --ff-only"),
    ("git.push", "git push"),
    ("git.force_push", "git push --force-with-lease (asks first)"),
    ("nop", "does nothing (disable a key)"),
];

/// The definition of a built-in action (first row with that name).
pub fn def(action: &str) -> Option<&'static Def> {
    GLOBAL_DEFS
        .iter()
        .chain(TOOL_DEFS)
        .find(|d| d.action == action && (d.mode != "normal" || !d.key.is_empty()))
}

/// Every built-in action name with its mode and description (palette, docs).
pub fn actions() -> Vec<(&'static str, &'static str, &'static str)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in GLOBAL_DEFS.iter().chain(TOOL_DEFS) {
        if seen.insert(d.action) {
            out.push((d.mode, d.action, d.desc));
        }
    }
    for (a, desc) in NAMED {
        if seen.insert(a) {
            out.push(("normal", a, desc));
        }
    }
    out
}

/// Whether `name` is something a mapping can run.
pub fn known_action(name: &str) -> bool {
    name.strip_prefix("tool.open:")
        .is_some_and(|id| super::tools::find(id).is_some())
        || actions().iter().any(|a| a.1 == name)
}

/// The mapping store: built-in defaults, then `[tui.keys]`, then user changes.
#[derive(Clone, Default)]
pub struct Keymaps {
    pub leader: Vec<Key>,
    maps: HashMap<String, HashMap<Vec<Key>, Mapping>>,
    groups: HashMap<String, HashMap<Vec<Key>, String>>,
}

/// One result of feeding a key.
pub enum Out {
    /// Run this mapping.
    Run(Mapping),
    /// No mapping: the key goes to the view as typed.
    Pass(Key),
    /// A longer sequence may follow.
    Wait,
    /// A sequence that leads nowhere (dropped).
    Drop(Vec<Key>),
}

/// A continuation shown by the which-key popup.
#[derive(Debug, Clone, PartialEq)]
pub struct Next {
    pub key: Key,
    pub desc: String,
    pub group: bool,
}

impl Keymaps {
    /// The built-in defaults with `leader` (vim notation, e.g. `" "` or `","`).
    pub fn builtin(leader: &str) -> Keymaps {
        let leader = parse_seq(leader, &[])
            .ok()
            .filter(|l| !l.is_empty())
            .unwrap_or(vec![Key::new(KeyCode::Char(' '), KeyModifiers::NONE)]);
        let mut k = Keymaps {
            leader,
            ..Default::default()
        };
        for d in GLOBAL_DEFS
            .iter()
            .chain(TOOL_DEFS)
            .filter(|d| !d.lhs.is_empty())
        {
            k.put(d.mode, d.lhs, d.action, d.desc);
        }
        for m in GIT_MODES {
            k.put(m, "f", "git.fetch", "fetch all remotes");
            if m != "worktrees" {
                k.put(m, "p", "git.pull", "pull (fast-forward)");
            }
            k.put(m, "P", "git.push", "push");
            if m == "status" || m == "branches" {
                k.put(m, "F", "git.force_push", "push --force-with-lease (asks)");
            }
        }
        for (lhs, name) in GROUPS {
            let seq = parse_seq(lhs, &k.leader.clone()).unwrap_or_default();
            k.groups
                .entry("normal".into())
                .or_default()
                .insert(seq, name.into());
        }
        k
    }

    fn put(&mut self, mode: &str, lhs: &str, action: &str, desc: &str) {
        let seq = parse_seq(lhs, &self.leader).expect("built-in lhs parses");
        let m = Mapping {
            rhs: Rhs::Action(action.into()),
            desc: desc.into(),
            source: Source::Builtin,
        };
        self.maps.entry(mode.into()).or_default().insert(seq, m);
    }

    /// `[tui.keys]`: old action names and `ctrl+k` style keys, in mode normal.
    pub fn apply_config(
        &mut self,
        keys: &std::collections::BTreeMap<String, String>,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        for (name, key) in keys {
            let n = name.trim().to_lowercase().replace('_', "-");
            let action = match n.as_str() {
                "tools" => "launcher".to_string(),
                "next-tab" => "toolbar.next".into(),
                "prev-tab" => "toolbar.prev".into(),
                "fetch" | "pull" | "push" => format!("git.{n}"),
                "scroll-down" => "detail.down".into(),
                "scroll-up" => "detail.up".into(),
                "switch-pane" => "pane.switch".into(),
                "quit" | "help" | "palette" | "search" | "notifications" | "refresh" => n.clone(),
                _ => match super::tools::find(&n) {
                    Some(t) => format!("tool.open:{}", t.id),
                    None if known_action(name.trim()) => name.trim().to_string(),
                    None => {
                        warnings.push(format!("[tui.keys] unknown action \"{name}\" (actions like quit, palette, tools, refresh, fetch, a tool id, or any action name – see :Keymaps)"));
                        continue;
                    }
                },
            };
            // Old notation ("ctrl+k"), else vim notation ("<C-k>", "<leader>x").
            let seq = match super::keys::parse(key) {
                _ if key.contains('<') => parse_seq(key, &self.leader),
                Some((code, mods)) => Ok(vec![Key::new(code, mods)]),
                None if key.contains('+') => Err(String::new()),
                None => parse_seq(key.trim(), &self.leader),
            };
            match seq {
                Ok(seq) if !seq.is_empty() => {
                    let desc = describe(&action);
                    self.maps.entry("normal".into()).or_default().insert(seq, Mapping { rhs: Rhs::Action(action), desc, source: Source::Config });
                }
                _ => warnings.push(format!("[tui.keys] {name}: cannot read key \"{key}\" (e.g. \"x\", \"X\", \"ctrl+k\", \"alt+1\", \"f5\", \"<C-k>\")")),
            }
        }
        warnings
    }

    /// Adds or replaces a mapping.
    pub fn set(&mut self, mode: &str, lhs: &[Key], m: Mapping) {
        self.maps
            .entry(mode.into())
            .or_default()
            .insert(lhs.to_vec(), m);
    }

    /// Removes a mapping; false if there was none.
    pub fn del(&mut self, mode: &str, lhs: &[Key]) -> bool {
        self.maps
            .get_mut(mode)
            .and_then(|m| m.remove(lhs))
            .is_some()
    }

    /// Names a prefix for the which-key popup.
    pub fn group(&mut self, mode: &str, lhs: &[Key], name: &str) {
        self.groups
            .entry(mode.into())
            .or_default()
            .insert(lhs.to_vec(), name.into());
    }

    /// The mappings in effect for a chain of modes, with the mode they come from.
    pub fn effective(&self, chain: &[&str]) -> HashMap<Vec<Key>, (Mapping, String)> {
        let mut out: HashMap<Vec<Key>, (Mapping, String, usize)> = HashMap::new();
        for (i, mode) in chain.iter().enumerate() {
            for (lhs, m) in self.maps.get(*mode).into_iter().flatten() {
                let rank = i + if m.source == Source::Builtin { 100 } else { 0 };
                if out.get(lhs).is_none_or(|e| rank < e.2) {
                    out.insert(lhs.clone(), (m.clone(), mode.to_string(), rank));
                }
            }
        }
        out.into_iter()
            .map(|(k, (m, mode, _))| (k, (m, mode)))
            .collect()
    }

    /// Feeds one key; `buf` holds the keys typed so far (empty when idle).
    pub fn feed(&self, buf: &mut Vec<Key>, key: Key, chain: &[&str]) -> Vec<Out> {
        let eff = self.effective(chain);
        buf.push(key);
        let mut out = Vec::new();
        resolve(&eff, buf, &mut out, false);
        out
    }

    /// `timeoutlen` passed: runs the mapping of the keys typed so far, if any.
    pub fn timeout(&self, buf: &mut Vec<Key>, chain: &[&str]) -> Vec<Out> {
        let eff = self.effective(chain);
        let mut out = Vec::new();
        if eff.contains_key(buf.as_slice()) {
            resolve(&eff, buf, &mut out, true);
        }
        out
    }

    /// Whether a complete mapping waits for `timeoutlen` (else: wait for more keys).
    pub fn ambiguous(&self, buf: &[Key], chain: &[&str]) -> bool {
        self.effective(chain).contains_key(buf)
    }

    /// The continuations of `buf` for the which-key popup.
    pub fn continuations(&self, buf: &[Key], chain: &[&str]) -> Vec<Next> {
        let eff = self.effective(chain);
        let mut out: Vec<Next> = Vec::new();
        for (lhs, (m, _)) in &eff {
            if lhs.len() <= buf.len() || !lhs.starts_with(buf) {
                continue;
            }
            let key = lhs[buf.len()];
            let mut prefix = buf.to_vec();
            prefix.push(key);
            let group = lhs.len() > prefix.len();
            let desc = if group {
                self.group_name(&prefix, chain)
                    .unwrap_or_else(|| "+more".into())
            } else {
                m.desc.clone()
            };
            match out.iter_mut().find(|n| n.key == key) {
                Some(n) if n.group && !group => {}
                Some(n) => {
                    if group {
                        *n = Next { key, desc, group };
                    }
                }
                None => out.push(Next { key, desc, group }),
            }
        }
        out.sort_by_key(|n| sort_key(n.key));
        out
    }

    pub fn group_name(&self, prefix: &[Key], chain: &[&str]) -> Option<String> {
        chain
            .iter()
            .find_map(|m| self.groups.get(*m).and_then(|g| g.get(prefix)).cloned())
    }

    /// The first key sequence running `action` in the chain (shortest first).
    pub fn lhs_of(&self, action: &str, chain: &[&str]) -> Option<Vec<Key>> {
        lhs_in(&self.effective(chain), action)
    }

    /// Every mapping: (mode, lhs in notation, mapping), sorted by mode and lhs.
    pub fn list(&self) -> Vec<(String, String, Mapping)> {
        let mut out: Vec<(String, String, Mapping)> = Vec::new();
        for (mode, maps) in &self.maps {
            for (lhs, m) in maps {
                out.push((mode.clone(), self.notation(lhs), m.clone()));
            }
        }
        let order = |m: &str| {
            if m == "normal" {
                0
            } else if OVERLAYS.contains(&m) {
                2
            } else {
                1
            }
        };
        out.sort_by(|a, b| (order(&a.0), &a.0, &a.1).cmp(&(order(&b.0), &b.0, &b.1)));
        out
    }

    /// `lhs` in vim notation, the leader written as `<leader>`.
    pub fn notation(&self, lhs: &[Key]) -> String {
        match lhs.strip_prefix(self.leader.as_slice()) {
            Some(rest) if !self.leader.is_empty() => format!("<leader>{}", fmt_seq(rest)),
            _ => fmt_seq(lhs),
        }
    }

    /// `lhs` for the footer and toolbar: the leader as `␣`, keys as glyphs.
    pub fn pretty(&self, lhs: &[Key]) -> String {
        lhs.iter().map(|k| pretty(*k)).collect()
    }

    /// Whether `key` is the internal key of a tool action in `mode` (its
    /// action was unmapped or moved, so the key itself does nothing).
    pub fn claimed(mode: &str, key: Key) -> bool {
        TOOL_DEFS
            .iter()
            .any(|d| d.mode == mode && parse_seq(d.key, &[]).is_ok_and(|s| s == [key]))
    }
}

fn resolve(
    eff: &HashMap<Vec<Key>, (Mapping, String)>,
    buf: &mut Vec<Key>,
    out: &mut Vec<Out>,
    flush: bool,
) {
    let mut flush = flush;
    while !buf.is_empty() {
        let longer = !flush
            && eff
                .keys()
                .any(|l| l.len() > buf.len() && l.starts_with(buf));
        if longer {
            out.push(Out::Wait);
            return;
        }
        flush = false;
        if let Some((m, _)) = eff.get(buf.as_slice()) {
            out.push(Out::Run(m.clone()));
            buf.clear();
            return;
        }
        if buf.len() == 1 {
            out.push(Out::Pass(buf[0]));
            buf.clear();
            return;
        }
        // Like vim: run the longest mapped prefix, then go on with the rest.
        match (1..buf.len()).rev().find(|n| eff.contains_key(&buf[..*n])) {
            Some(n) => {
                let (m, _) = &eff[&buf[..n]];
                out.push(Out::Run(m.clone()));
                buf.drain(..n);
            }
            None => {
                out.push(Out::Drop(std::mem::take(buf)));
                return;
            }
        }
    }
}

/// Order in the which-key popup: letters (lower before upper), then the rest.
fn sort_key(k: Key) -> (u8, String) {
    match k.code {
        KeyCode::Char(c) if c.is_ascii_alphabetic() => (
            0,
            format!("{}{}", c.to_ascii_lowercase(), u8::from(c.is_uppercase())),
        ),
        KeyCode::Char(c) => (1, c.to_string()),
        _ => (2, fmt_key(k)),
    }
}

/// The description of an action for mappings that have none.
pub fn describe(action: &str) -> String {
    if let Some(id) = action.strip_prefix("tool.open:") {
        return super::tools::find(id)
            .map(|t| t.title.to_string())
            .unwrap_or_else(|| id.to_string());
    }
    actions()
        .into_iter()
        .find(|a| a.1 == action)
        .map(|a| a.2.to_string())
        .unwrap_or_else(|| action.to_string())
}

/// Parses vim notation: `gg`, `<leader>gs`, `<C-w>l`, `<A-1>`, `<CR>`, `<S-Tab>`, `<F5>`, `<lt>`.
pub fn parse_seq(s: &str, leader: &[Key]) -> Result<Vec<Key>, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<'
            && let Some(len) = chars[i + 1..].iter().position(|c| *c == '>')
        {
            let name: String = chars[i + 1..i + 1 + len].iter().collect();
            if name.eq_ignore_ascii_case("leader") {
                out.extend_from_slice(leader);
                i += len + 2;
                continue;
            }
            match special(&name) {
                Some(k) => {
                    out.push(k);
                    i += len + 2;
                    continue;
                }
                None if !name.is_empty() && name.chars().count() > 1 => {
                    return Err(format!("unknown key <{name}> in \"{s}\""));
                }
                None => {}
            }
        }
        out.push(Key::new(KeyCode::Char(chars[i]), KeyModifiers::NONE));
        i += 1;
    }
    Ok(out)
}

/// One `<…>` key: modifiers `C-`, `A-`/`M-`, `S-`, then a name or a character.
fn special(name: &str) -> Option<Key> {
    let mut mods = KeyModifiers::NONE;
    let mut rest = name;
    loop {
        let mut it = rest.chars();
        match (it.next(), it.next()) {
            (Some(m), Some('-')) if rest.chars().count() > 2 => {
                mods |= match m.to_ascii_lowercase() {
                    'c' => KeyModifiers::CONTROL,
                    'a' | 'm' => KeyModifiers::ALT,
                    's' => KeyModifiers::SHIFT,
                    _ => return None,
                };
                rest = &rest[2..];
            }
            _ => break,
        }
    }
    let code = if rest.chars().count() == 1 {
        let c = rest.chars().next()?;
        KeyCode::Char(
            if mods.contains(KeyModifiers::SHIFT) && !mods.contains(KeyModifiers::CONTROL) {
                c.to_ascii_uppercase()
            } else {
                c
            },
        )
    } else {
        match rest.to_ascii_lowercase().as_str() {
            "cr" | "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "tab" if mods.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
            "tab" => KeyCode::Tab,
            "bs" | "backspace" => KeyCode::Backspace,
            "del" | "delete" => KeyCode::Delete,
            "ins" | "insert" => KeyCode::Insert,
            "space" => KeyCode::Char(' '),
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "lt" => KeyCode::Char('<'),
            "gt" => KeyCode::Char('>'),
            "bar" => KeyCode::Char('|'),
            "bslash" => KeyCode::Char('\\'),
            f if f.starts_with('f') => {
                KeyCode::F(f[1..].parse().ok().filter(|n| (1..=24).contains(n))?)
            }
            _ => return None,
        }
    };
    Some(Key::new(code, mods))
}

/// One key in vim notation.
pub fn fmt_key(k: Key) -> String {
    let mut pre = String::new();
    if k.mods.contains(KeyModifiers::CONTROL) {
        pre.push_str("C-");
    }
    if k.mods.contains(KeyModifiers::ALT) {
        pre.push_str("A-");
    }
    if k.mods.contains(KeyModifiers::SHIFT) {
        pre.push_str("S-");
    }
    let name = match k.code {
        KeyCode::Char(' ') => "Space".to_string(),
        KeyCode::Char('<') => "lt".into(),
        KeyCode::Char(c) if pre.is_empty() => return c.to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "CR".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => return format!("<{pre}S-Tab>"),
        KeyCode::Backspace => "BS".into(),
        KeyCode::Delete => "Del".into(),
        KeyCode::Insert => "Insert".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    format!("<{pre}{name}>")
}

pub fn fmt_seq(seq: &[Key]) -> String {
    seq.iter().map(|k| fmt_key(*k)).collect()
}

/// One key as a short glyph (`␣`, `⏎`, `^f`, `esc`).
pub fn pretty(k: Key) -> String {
    let ctrl = k.mods.contains(KeyModifiers::CONTROL);
    let alt = k.mods.contains(KeyModifiers::ALT);
    let base = match k.code {
        KeyCode::Char(' ') => "␣".to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "⏎".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "⇧tab".into(),
        KeyCode::Backspace => "⌫".into(),
        KeyCode::Up => "↑".into(),
        KeyCode::Down => "↓".into(),
        KeyCode::Left => "←".into(),
        KeyCode::Right => "→".into(),
        _ => return fmt_key(k),
    };
    format!(
        "{}{}{base}",
        if ctrl { "^" } else { "" },
        if alt { "M-" } else { "" }
    )
}

/// The shortest sequence running `action` among mappings from [`Keymaps::effective`]
/// (compute those once when asking for many actions).
pub fn lhs_in(eff: &HashMap<Vec<Key>, (Mapping, String)>, action: &str) -> Option<Vec<Key>> {
    let mut found: Vec<&Vec<Key>> = eff
        .iter()
        .filter(|(_, (m, _))| matches!(&m.rhs, Rhs::Action(a) if a == action))
        .map(|(k, _)| k)
        .collect();
    found.sort_by_key(|k| (k.len(), k.iter().map(|k| sort_key(*k)).collect::<Vec<_>>()));
    found.first().map(|k| (*k).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(c: char) -> Key {
        Key::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn notation_round_trips() {
        let sp = [k(' ')];
        assert_eq!(
            parse_seq("<leader>gs", &sp).unwrap(),
            vec![k(' '), k('g'), k('s')]
        );
        assert_eq!(
            parse_seq("<C-w>l", &sp).unwrap(),
            vec![Key::new(KeyCode::Char('w'), KeyModifiers::CONTROL), k('l')]
        );
        assert_eq!(
            parse_seq("<S-Tab>", &sp).unwrap(),
            vec![Key::new(KeyCode::BackTab, KeyModifiers::NONE)]
        );
        assert_eq!(parse_seq("<S-a>", &sp).unwrap(), vec![k('A')]);
        assert_eq!(parse_seq("<A-1><F5><lt>x", &sp).unwrap().len(), 4);
        assert_eq!(parse_seq("a<b", &sp).unwrap().len(), 3);
        assert!(parse_seq("<Bogus>", &sp).is_err());
        for s in [
            "gg", "<C-w>l", "<CR>", "<Esc>", "<S-Tab>", "<F5>", "<BS>", "<Up>", "<A-1>", "<Space>",
            "<lt>", "<C-S-Up>",
        ] {
            assert_eq!(fmt_seq(&parse_seq(s, &sp).unwrap()), s, "{s}");
        }
        // Events as terminals send them.
        assert_eq!(
            Key::of(super::super::keys::event(
                KeyCode::Char('G'),
                KeyModifiers::SHIFT
            )),
            k('G')
        );
    }

    #[test]
    fn defaults_parse_and_name_known_actions() {
        let km = Keymaps::builtin(" ");
        for (mode, lhs, m) in km.list() {
            let Rhs::Action(a) = &m.rhs else { panic!() };
            assert!(known_action(a), "{mode} {lhs}: unknown action {a}");
        }
        for t in super::super::tools::TOOLS {
            assert!(
                km.lhs_of(&format!("tool.open:{}", t.id), &["normal"])
                    .is_some(),
                "no leader key for {}",
                t.id
            );
        }
        // No tool-local mapping hides the leader.
        for (mode, lhs, _) in km.list() {
            assert!(
                OVERLAYS.contains(&mode.as_str())
                    || !lhs.starts_with("<Space>")
                    || lhs.starts_with("<leader>"),
                "{mode} {lhs}"
            );
        }
    }

    #[test]
    fn sequences_wait_time_out_and_fall_back() {
        let mut km = Keymaps::builtin(" ");
        let chain = ["status", "normal"];
        let mut buf = Vec::new();
        // <leader>gs: waits twice, then runs.
        assert!(matches!(km.feed(&mut buf, k(' '), &chain)[..], [Out::Wait]));
        let next = km.continuations(&buf, &chain);
        assert!(
            next.iter()
                .any(|n| n.key == k('g') && n.group && n.desc == "+git")
        );
        assert!(next.iter().any(|n| n.key == k('d') && n.desc == "Devices"));
        assert!(matches!(km.feed(&mut buf, k('g'), &chain)[..], [Out::Wait]));
        match &km.feed(&mut buf, k('s'), &chain)[..] {
            [Out::Run(m)] => assert_eq!(m.target(), "tool.open:status"),
            _ => panic!(),
        }
        assert!(buf.is_empty());
        // Tool-local beats normal; unknown single keys pass through.
        match &km.feed(&mut buf, k('f'), &["ports", "normal"])[..] {
            [Out::Run(m)] => assert_eq!(m.target(), "ports.forward"),
            _ => panic!(),
        }
        assert!(matches!(
            km.feed(&mut buf, k('Z'), &chain)[..],
            [Out::Pass(_)]
        ));
        // A dead end drops the whole sequence.
        km.feed(&mut buf, k(' '), &chain);
        assert!(matches!(
            km.feed(&mut buf, k('Z'), &chain)[..],
            [Out::Drop(_)]
        ));
        // Ambiguous: `d` (discard) and `dd` (user) – timeout runs `d`; another key runs `d` and goes on.
        let user = Mapping {
            rhs: Rhs::Action("quit".into()),
            desc: "x".into(),
            source: Source::User("t:1".into()),
        };
        km.set("normal", &[k('d'), k('d')], user);
        assert!(matches!(km.feed(&mut buf, k('d'), &chain)[..], [Out::Wait]));
        assert!(km.ambiguous(&buf, &chain));
        match &km.timeout(&mut buf, &chain)[..] {
            [Out::Run(m)] => assert_eq!(m.target(), "status.discard"),
            _ => panic!(),
        }
        km.feed(&mut buf, k('d'), &chain);
        match &km.feed(&mut buf, k('j'), &chain)[..] {
            [Out::Run(a), Out::Run(b)] => assert_eq!(
                (a.target().as_str(), b.target().as_str()),
                ("status.discard", "move.down")
            ),
            _ => panic!(),
        }
        km.feed(&mut buf, k('d'), &chain);
        match &km.feed(&mut buf, k('d'), &chain)[..] {
            [Out::Run(m)] => assert_eq!(m.target(), "quit"),
            _ => panic!(),
        }
        // User mappings in normal beat built-in tool-local ones; del removes.
        let user = Mapping {
            rhs: Rhs::Action("tool.open:docker".into()),
            desc: String::new(),
            source: Source::Config,
        };
        km.set("normal", &[k('D')], user);
        assert_eq!(
            km.effective(&chain)[&vec![k('D')]].0.target(),
            "tool.open:docker"
        );
        assert!(km.del("normal", &[k('D')]));
        assert_eq!(
            km.effective(&chain)[&vec![k('D')]].0.target(),
            "status.discard_all"
        );
        assert!(Keymaps::claimed("clean", k(' ')));
    }

    #[test]
    fn config_keys_translate() {
        let mut km = Keymaps::builtin(",");
        let mut keys = std::collections::BTreeMap::new();
        keys.insert("palette".to_string(), "ctrl+k".to_string());
        keys.insert("Docker".to_string(), "D".to_string());
        keys.insert("next-tab".to_string(), "<leader>n".to_string());
        keys.insert("status.stage".to_string(), "S".to_string());
        keys.insert("bogus".to_string(), "x".to_string());
        keys.insert("help".to_string(), "hyper+h".to_string());
        let w = km.apply_config(&keys);
        assert_eq!(w.len(), 2, "{w:?}");
        let eff = km.effective(&["status", "normal"]);
        assert_eq!(
            eff[&vec![Key::new(KeyCode::Char('k'), KeyModifiers::CONTROL)]]
                .0
                .target(),
            "palette"
        );
        assert_eq!(eff[&vec![k('D')]].0.target(), "tool.open:docker");
        assert_eq!(eff[&vec![k(','), k('n')]].0.target(), "toolbar.next");
        assert_eq!(eff[&vec![k('S')]].0.target(), "status.stage");
        assert_eq!(km.notation(&[k(','), k('g'), k('s')]), "<leader>gs");
    }
}
