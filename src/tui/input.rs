//! Keys from the terminal through the keymap engine (keymap.rs): the active
//! modes, pending sequences with their timeout, and running actions by name.

use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::text::{Line, Span};

use super::*;
use crate::tui::keydefs::TOOL_DEFS;
use crate::tui::keymap::{self, Key, Next, Out, Rhs};
use crate::tui::theme as th;

/// A row of the help overlay: keys, description, source (empty: built-in).
pub type MapRow = (String, String, String);

impl App {
    /// The active keymap modes: `[tool or sub-mode, "normal"]` (Git: `[panel,
    /// "git", "normal"]`), or one overlay mode where unmapped keys are typed (true).
    pub fn key_chain(&self) -> (Vec<String>, bool) {
        let overlay = |m: &str| (vec![m.to_string()], true);
        if self.palette.is_some() {
            return overlay("palette");
        }
        if self.launcher.is_some() {
            return overlay("launcher");
        }
        if self.picker.is_some() {
            return overlay("picker");
        }
        if self.modal.is_some() {
            return overlay("prompt");
        }
        if self.help {
            return overlay("help");
        }
        if let Some(m) = crate::tui::gitx::mode(self) {
            return overlay(m);
        }
        if self.tab == Tab::Security && self.security.filtering {
            return overlay("filter");
        }
        if self.form.is_some() {
            return overlay("form");
        }
        if self.tab == Tab::Commands && self.commands.filtering {
            return overlay("filter");
        }
        if self.tab == Tab::T3Chat && self.t3chat.typing {
            return overlay("editor");
        }
        if self.tab == Tab::Dotfiles && self.dotfiles.edit.is_some() {
            return overlay("editor");
        }
        if self.tab == Tab::Docker && self.docker.filtering {
            return overlay("filter");
        }
        if self.tab == Tab::Docker && self.docker.edit.is_some() {
            return overlay("editor");
        }
        if let Some((panel, _)) = crate::tui::tools::panel(self.tab) {
            return (
                vec![panel.to_string(), "git".to_string(), "normal".to_string()],
                false,
            );
        }
        let mode = match self.tab {
            Tab::Clean if self.storage.on => "storage",
            Tab::Sync if self.scheduled.on => "jobs",
            Tab::Docker => self.docker.section.mode(),
            t => t.tool().id,
        };
        (vec![mode.to_string(), "normal".to_string()], false)
    }

    /// A key from the terminal.
    pub fn on_user_key(&mut self, key: KeyEvent) {
        self.feed_key(key, Instant::now());
    }

    /// A key at `now` (tests pass their own clock).
    pub fn feed_key(&mut self, ev: KeyEvent, now: Instant) {
        if ev.kind == KeyEventKind::Release {
            return;
        }
        let key = Key::of(ev);
        // The sidebar tree has the keyboard (<C-w>e): its keys first.
        if self.seq.is_empty()
            && self.sidebar.focused
            && !self.key_chain().1
            && sidebar::key(self, ev)
        {
            return;
        }
        // Start screen: its buttons win over other mappings.
        if self.seq.is_empty()
            && self.tab == Tab::Start
            && !self.key_chain().1
            && start::capture(self, ev)
        {
            return;
        }
        if !self.seq.is_empty() && key.code == KeyCode::Esc {
            self.seq.clear();
            self.whichkey_shown = false;
            return;
        }
        let (chain, overlay) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        let keys = self.keys.clone();
        let mut buf = std::mem::take(&mut self.seq);
        let was_idle = buf.is_empty();
        let outs = keys.feed(&mut buf, key, &refs);
        self.seq = buf;
        if was_idle || self.seq.is_empty() {
            self.whichkey_shown = false;
        }
        if !self.seq.is_empty() {
            self.seq_since = now;
        }
        self.run_outs(outs, &chain, overlay, ev);
    }

    /// Timeouts of a pending sequence; true if the screen changed.
    pub fn keys_tick(&mut self, now: Instant) -> bool {
        if self.seq.is_empty() {
            return false;
        }
        let (chain, overlay) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        let waited = now.saturating_duration_since(self.seq_since);
        let keys = self.keys.clone();
        if waited >= self.timeoutlen && keys.ambiguous(&self.seq, &refs) {
            let mut buf = std::mem::take(&mut self.seq);
            let outs = keys.timeout(&mut buf, &refs);
            self.seq = buf;
            self.whichkey_shown = false;
            let ev = keymap::Key::new(KeyCode::Null, KeyModifiers::NONE).event();
            self.run_outs(outs, &chain, overlay, ev);
            return true;
        }
        let show = waited >= self.whichkey_delay;
        if show != self.whichkey_shown {
            self.whichkey_shown = show;
            return true;
        }
        false
    }

    fn run_outs(&mut self, outs: Vec<Out>, chain: &[String], overlay: bool, ev: KeyEvent) {
        for out in outs {
            match out {
                Out::Wait => {}
                Out::Drop(seq) => self.toast(
                    Level::Info,
                    format!("{} is not mapped", self.keys.pretty(&seq)),
                ),
                Out::Pass(k) => {
                    let ev = if Key::of(ev) == k { ev } else { k.event() };
                    if overlay {
                        self.on_key(ev);
                    } else if !chain
                        .iter()
                        .any(|m| m != "normal" && keymap::Keymaps::claimed(m, k))
                    {
                        self.tool_raw(ev);
                    }
                }
                Out::Run(m) => match &m.rhs {
                    Rhs::Action(a) => self.run_action(a),
                    Rhs::Lua(f) => self.run_lua_mapping(f),
                },
            }
        }
    }

    /// Runs an action, user command or `tool.open:<id>` by name; problems become a notice.
    pub fn run_action(&mut self, name: &str) {
        if let Err(e) = self.try_action(name.trim()) {
            self.toast(Level::Error, e);
        }
    }

    fn try_action(&mut self, name: &str) -> Result<(), String> {
        if let Some(id) = name.strip_prefix("tool.open:") {
            // Former git tools: Git on that panel.
            if let Some(tab) = crate::tui::tools::panel_tab(id) {
                self.set_tab(tab);
                return Ok(());
            }
            let t = crate::tui::tools::find(id).ok_or_else(|| format!("no tool \"{id}\""))?;
            self.open_tool(t);
            return Ok(());
        }
        if self.run_user_command(name) {
            return Ok(());
        }
        match name {
            "palette" => self.open_palette(),
            "launcher" => self.open_launcher(),
            "search" => self.search_key(),
            "notifications" => self.open_notifications(),
            "keymaps" => self.open_keymaps(),
            "reload" => self.lua_reload(),
            "nop" => {}
            "git.fetch" | "git.pull" | "git.push" | "git.force_push" => self.git_remote(name),
            w if w.starts_with("win.") => {
                let w = crate::tui::layout::Win::from_action(w)
                    .ok_or_else(|| format!("unknown action \"{name}\" (see :Keymaps)"))?;
                self.window(w);
            }
            "pane.back" => {
                if self.focus == Focus::Detail {
                    self.focus = Focus::List;
                } else {
                    self.tool_raw(crate::tui::keys::event(KeyCode::Esc, KeyModifiers::NONE));
                }
            }
            _ => {
                let Some(def) = keymap::def(name) else {
                    // `:Plugins`, `:Status` …: a tool by its title or id.
                    let t = crate::tui::tools::find(name)
                        .ok_or_else(|| format!("unknown action \"{name}\" (see :Keymaps)"))?;
                    self.open_tool(t);
                    return Ok(());
                };
                let key = keymap::parse_seq(def.key, &[])
                    .ok()
                    .and_then(|s| s.first().copied())
                    .ok_or_else(|| format!("{name}: no key"))?;
                if def.mode == "normal" {
                    self.global_key(key.event());
                    return Ok(());
                }
                let (chain, overlay) = self.key_chain();
                if !chain.iter().any(|m| m == def.mode) {
                    // A tool's action: switch to the tool (or Git panel) first, like the palette does.
                    let tab = match def.mode {
                        "git" => Some(self.git.last),
                        m => crate::tui::tools::panel_tab(m)
                            .or_else(|| crate::tui::tools::find(m).and_then(|t| t.tab())),
                    };
                    match tab {
                        Some(tab) if !overlay => self.set_tab(tab),
                        _ => return Err(format!("{name} works only in {}", def.mode)),
                    }
                    if !self.key_chain().0.iter().any(|m| m == def.mode) {
                        return Err(format!("{name}: not available in this view"));
                    }
                }
                if keymap::OVERLAYS.contains(&def.mode) {
                    self.on_key(key.event());
                } else {
                    self.tool_raw(key.event());
                }
            }
        }
        Ok(())
    }

    /// fetch / pull / push of the current repository.
    fn git_remote(&mut self, name: &str) {
        if self.repo.is_none() {
            return self.toast(Level::Info, "Not inside a git repository");
        }
        match name {
            "git.fetch" => self.spawn_git("fetch", "Fetched", |r| {
                git::run_verbose(r, &["fetch", "--all", "--prune"])
            }),
            "git.pull" => self.spawn_git("pull", "Pulled", |r| {
                git::run_verbose(r, &["pull", "--ff-only"])
            }),
            "git.force_push" => self.force_push(),
            _ => self.spawn_git("push", "Pushed", git::push),
        }
    }

    /// A key for the current tool's own handler (past the global keys).
    pub(super) fn tool_raw(&mut self, key: KeyEvent) {
        if self.extra_key_first(key) || self.tool_capture(key) {
            return;
        }
        if self.repo.is_none() && self.tab.needs_repo() {
            if key.code == KeyCode::Char('i') {
                self.confirm(
                    "Initialise repository",
                    &format!("Run git init in {}?", self.cwd.display()),
                    ConfirmAction::GitInit,
                    false,
                );
            }
            return;
        }
        (crate::tui::tools::view(self.tab).key)(self, key)
    }

    /// The action behind a built-in key in the active modes (first mode first).
    fn action_for_key(
        &self,
        chain: &[String],
        code: KeyCode,
        mods: KeyModifiers,
    ) -> Option<&'static str> {
        let (k, defs) = (Key::new(code, mods), key_defs());
        chain
            .iter()
            .find_map(|m| defs.get(&(Some(m.as_str()), k)))
            .or_else(|| defs.get(&(None, k)))
            .copied()
    }

    /// A clicked hint: runs the tool action behind its key (also keys the
    /// global ones would catch, like `j`), else the key as the handlers know it.
    pub fn press_hint(&mut self, code: KeyCode, mods: KeyModifiers) {
        if self.sidebar.focused && sidebar::key(self, crate::tui::keys::event(code, mods)) {
            return;
        }
        let (chain, _) = self.key_chain();
        let tool_action = chain.iter().find_map(|m| {
            TOOL_DEFS
                .iter()
                .filter(|d| d.mode == m)
                .find(|d| keymap::parse_seq(d.key, &[]).is_ok_and(|s| s == [Key::new(code, mods)]))
        });
        match tool_action {
            Some(d) => self.run_action(d.action),
            None => self.on_key(crate::tui::keys::event(code, mods)),
        }
    }

    /// The key shown for a hint: what its action is mapped to now; None: unmapped.
    pub fn hint_key(&self, h: &Hint) -> Option<String> {
        let (chain, _) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        match self.action_for_key(&chain, h.code, h.mods) {
            Some(a) => self.keys.lhs_of(a, &refs).map(|s| self.keys.pretty(&s)),
            None => Some(h.key.to_string()),
        }
    }

    /// [`hint_key`](Self::hint_key) for many hints: the mode chain and its
    /// mappings are looked up once (key hints, the keys column).
    pub fn hint_keys(&self, hints: &[Hint]) -> Vec<Option<String>> {
        let (chain, _) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        let eff = self.keys.effective(&refs);
        hints
            .iter()
            .map(|h| match self.action_for_key(&chain, h.code, h.mods) {
                Some(a) => keymap::lhs_in(&eff, a).map(|s| self.keys.pretty(&s)),
                None => Some(h.key.to_string()),
            })
            .collect()
    }

    /// The keys running `action` in its mode (or `normal`), for messages.
    pub fn action_keys(&self, action: &str) -> Option<String> {
        let mode = action
            .split_once('.')
            .map(|(m, _)| m)
            .filter(|m| *m != "tool")
            .unwrap_or("normal");
        self.keys
            .lhs_of(action, &[mode, "normal"])
            .map(|s| self.keys.pretty(&s))
    }

    /// The key sequence opening a tool, without the leader (toolbar).
    pub fn tool_keys(&self, id: &str) -> Option<String> {
        let seq = self.keys.lhs_of(&format!("tool.open:{id}"), &["normal"])?;
        let rest = seq
            .strip_prefix(self.keys.leader.as_slice())
            .filter(|r| !r.is_empty())
            .unwrap_or(&seq);
        Some(self.keys.pretty(rest))
    }

    /// The which-key popup: the typed prefix and its continuations.
    pub fn whichkey(&self) -> Option<(String, Vec<Next>)> {
        if self.seq.is_empty() || !self.whichkey_shown {
            return None;
        }
        let (chain, _) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        let next = self.keys.continuations(&self.seq, &refs);
        let mut title = self.keys.pretty(&self.seq);
        if let Some(g) = self
            .keys
            .group_name(&self.seq, &refs)
            .filter(|g| g != "leader")
        {
            title = format!("{title}  {}", g.trim_start_matches('+'));
        }
        Some((title, next))
    }

    /// Mappings for the help overlay: (heading, rows of lhs, description, source).
    pub fn active_mappings(&self) -> Vec<(String, Vec<MapRow>)> {
        let (chain, _) = self.key_chain();
        let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
        let eff = self.keys.effective(&refs);
        let mut out = Vec::new();
        for mode in chain.iter().rev() {
            // One row per action: its keys joined (`j <Down>`).
            let mut rows: Vec<(String, String, String)> = Vec::new();
            let mut found: Vec<(&Vec<Key>, &keymap::Mapping)> = eff
                .iter()
                .filter(|(_, (_, m))| m == mode)
                .map(|(lhs, (m, _))| (lhs, m))
                .collect();
            found.sort_by_key(|(lhs, _)| (lhs.len(), self.keys.notation(lhs)));
            for (lhs, m) in found {
                let src = if m.source == keymap::Source::Builtin {
                    String::new()
                } else {
                    m.source.label()
                };
                let desc = if m.desc.is_empty() {
                    m.target()
                } else {
                    m.desc.clone()
                };
                let target = m.target();
                match rows
                    .iter_mut()
                    .find(|r| r.1 == desc && r.2 == src && !target.starts_with("<Lua"))
                {
                    Some(r) => r.0 = format!("{} {}", r.0, self.keys.notation(lhs)),
                    None => rows.push((self.keys.notation(lhs), desc, src)),
                }
            }
            rows.sort_by(|a, b| {
                (a.0.starts_with("<leader>"), a.0.to_lowercase(), &a.0).cmp(&(
                    b.0.starts_with("<leader>"),
                    b.0.to_lowercase(),
                    &b.0,
                ))
            });
            let title = match crate::tui::tools::panel_tab(mode).and_then(crate::tui::tools::panel)
            {
                _ if mode == "normal" => "Everywhere (normal)".to_string(),
                Some((_, p)) => format!("Git {p} ({mode})"),
                None => format!(
                    "{} ({mode})",
                    crate::tui::tools::find(mode)
                        .map(|t| t.title)
                        .unwrap_or(mode)
                ),
            };
            out.push((title, rows));
        }
        out
    }

    /// `:Keymaps` – every mapping of every mode with action, description and source.
    pub fn open_keymaps(&mut self) {
        let mut lines = vec![
            Line::styled(
                format!(
                    "leader = {}   ·   timeoutlen = {} ms   ·   esc closes",
                    keymap::fmt_seq(&self.keys.leader),
                    self.timeoutlen.as_millis()
                ),
                th::subtle(),
            ),
            Line::raw(""),
        ];
        let mut last = String::new();
        for (mode, lhs, m) in self.keys.list() {
            if mode != last {
                if !last.is_empty() {
                    lines.push(Line::raw(""));
                }
                lines.push(Line::styled(mode.clone(), th::bold(th::MAUVE)));
                last = mode.clone();
            }
            let src = if m.source == keymap::Source::Builtin {
                String::new()
            } else {
                format!("  [{}]", m.source.label())
            };
            lines.push(Line::from(vec![
                Span::styled(format!("  {lhs:<18}"), th::bold(th::ACCENT)),
                Span::styled(format!("{:<28}", m.target()), th::text()),
                Span::styled(m.desc.clone(), th::subtle()),
                Span::styled(src, ratatui::style::Style::new().fg(th::PEACH)),
            ]));
        }
        let cmds = self.user_commands();
        if !cmds.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "user commands (devcmd.api.create_user_command)",
                th::bold(th::MAUVE),
            ));
            for (name, desc) in cmds {
                lines.push(Line::from(vec![
                    Span::styled(format!("  {name:<18}"), th::bold(th::ACCENT)),
                    Span::styled(desc, th::subtle()),
                ]));
            }
        }
        crate::tui::gitx::open_text(self, "Keymaps".into(), lines);
    }
}

/// The built-in single-key defaults by mode (`None`: global) and internal
/// key, the first definition winning – parsed once instead of per lookup.
fn key_defs() -> &'static std::collections::HashMap<(Option<&'static str>, Key), &'static str> {
    static DEFS: std::sync::OnceLock<
        std::collections::HashMap<(Option<&'static str>, Key), &'static str>,
    > = std::sync::OnceLock::new();
    DEFS.get_or_init(|| {
        let mut m = std::collections::HashMap::new();
        let defs = TOOL_DEFS
            .iter()
            .map(|d| (Some(d.mode), d))
            .chain(keymap::GLOBAL_DEFS.iter().map(|d| (None, d)));
        for (mode, d) in defs {
            if let Ok(seq) = keymap::parse_seq(d.key, &[])
                && let [k] = seq[..]
            {
                m.entry((mode, k)).or_insert(d.action);
            }
        }
        m
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_defs_match_the_definitions() {
        let first = |mode: Option<&str>, k: Key| {
            let is = |d: &&keymap::Def| keymap::parse_seq(d.key, &[]).is_ok_and(|s| s == [k]);
            match mode {
                Some(m) => TOOL_DEFS.iter().filter(|d| d.mode == m).find(is),
                None => keymap::GLOBAL_DEFS.iter().find(is),
            }
            .map(|d| d.action)
        };
        let defs = key_defs();
        assert!(defs.len() > 100);
        for (&(mode, k), &action) in defs {
            assert_eq!(first(mode, k), Some(action), "{mode:?} {k:?}");
        }
        for d in TOOL_DEFS {
            if let Ok(s) = keymap::parse_seq(d.key, &[])
                && s.len() == 1
            {
                assert!(defs.contains_key(&(Some(d.mode), s[0])));
            }
        }
    }
}
