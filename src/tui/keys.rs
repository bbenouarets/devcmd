//! Custom key bindings (`[tui.keys]`): extra keys for global actions and tools.
//!
//! ```toml
//! [tui.keys]
//! palette = "ctrl+k"
//! quit = "ctrl+q"
//! docker = "D"        # a tool, by its id or title
//! themes = "T"
//! ```
//!
//! A bound key is translated into the built-in key (or opens the tool) before
//! anything else sees it, so it takes precedence over the keys of the views.
//! The built-in keys keep working.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

use super::tools::{self, TOOLS, Tool};

/// Global actions that can be bound, with their built-in key.
pub const ACTIONS: [(&str, &str, &str); 15] = [
    ("quit", "q", "quit"),
    ("help", "?", "help"),
    ("palette", ":", "command palette"),
    ("tools", "/", "tool launcher"),
    ("search", "ctrl+f", "search in the Log / Security view"),
    ("notifications", "N", "notification center"),
    ("next-tab", "]", "next tab"),
    ("prev-tab", "[", "previous tab"),
    ("refresh", "R", "refresh"),
    ("fetch", "f", "git fetch"),
    ("pull", "p", "git pull"),
    ("push", "P", "git push"),
    ("scroll-down", "J", "scroll the detail pane down"),
    ("scroll-up", "K", "scroll the detail pane up"),
    ("switch-pane", "tab", "switch between list and detail"),
];

type Combo = (KeyCode, KeyModifiers);

/// What a bound key does.
#[derive(Clone, Copy)]
pub enum Bound {
    /// Acts as this built-in key.
    Key(KeyEvent),
    /// Opens the tool.
    Tool(&'static Tool),
}

#[derive(Clone, Copy)]
enum Target {
    Key(Combo),
    Tool(&'static Tool),
}

#[derive(Default)]
pub struct KeyMap {
    map: HashMap<Combo, Target>,
}

impl KeyMap {
    /// Builds the map; returns problems with single entries for a notice.
    pub fn new(keys: &BTreeMap<String, String>) -> (KeyMap, Vec<String>) {
        let mut map = HashMap::new();
        let mut warnings = Vec::new();
        for (name, key) in keys {
            let Some(target) = target(name) else {
                let tools: Vec<&str> = TOOLS.iter().map(|t| t.id).collect();
                warnings.push(format!(
                    "[tui.keys] unknown action \"{name}\" (actions: {}; tools: {})",
                    ACTIONS.map(|a| a.0).join(", "),
                    tools.join(", ")
                ));
                continue;
            };
            match parse(key) {
                Some(k) => {
                    map.insert(k, target);
                }
                None => warnings.push(format!("[tui.keys] {name}: cannot read key \"{key}\" (e.g. \"x\", \"X\", \"ctrl+k\", \"alt+1\", \"f5\")")),
            }
        }
        (KeyMap { map }, warnings)
    }

    /// What a key does: the built-in key or tool it is bound to, else the key itself.
    pub fn translate(&self, key: KeyEvent) -> Bound {
        match self.map.get(&normalize(key.code, key.modifiers)) {
            Some(Target::Key((code, mods))) => Bound::Key(KeyEvent {
                code: *code,
                modifiers: *mods,
                kind: key.kind,
                state: KeyEventState::NONE,
            }),
            Some(Target::Tool(t)) => Bound::Tool(t),
            None => Bound::Key(key),
        }
    }
}

/// The built-in key of an action, or a tool by id or title.
fn target(name: &str) -> Option<Target> {
    let n = name.trim().to_lowercase().replace('_', "-");
    if let Some((_, key, _)) = ACTIONS.iter().find(|a| a.0 == n) {
        return parse(key).map(Target::Key);
    }
    tools::find(&n).map(Target::Tool)
}

/// Characters carry their case themselves; shift on them is noise that
/// terminals report inconsistently.
fn normalize(code: KeyCode, mods: KeyModifiers) -> Combo {
    let mods = mods & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
    match code {
        KeyCode::Char(c) => {
            let c = if mods.contains(KeyModifiers::CONTROL) {
                c.to_ascii_lowercase()
            } else {
                c
            };
            (KeyCode::Char(c), mods - KeyModifiers::SHIFT)
        }
        KeyCode::BackTab => (KeyCode::BackTab, mods - KeyModifiers::SHIFT),
        _ => (code, mods),
    }
}

/// Parses "x", "X", "ctrl+k", "alt+shift+f5", "enter", "esc", "space", "tab".
pub fn parse(s: &str) -> Option<Combo> {
    let s = s.trim();
    if s.chars().count() == 1 {
        return Some(normalize(
            KeyCode::Char(s.chars().next()?),
            KeyModifiers::NONE,
        ));
    }
    let parts: Vec<&str> = s.split('+').collect();
    let (last, mods_part) = if s.ends_with("++") {
        ("+", &parts[..parts.len() - 2])
    } else {
        (*parts.last()?, &parts[..parts.len() - 1])
    };
    let mut mods = KeyModifiers::NONE;
    for m in mods_part {
        mods |= match m.trim().to_lowercase().as_str() {
            "ctrl" | "control" => KeyModifiers::CONTROL,
            "alt" | "meta" | "option" | "opt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return None,
        };
    }
    let code = if last.chars().count() == 1 {
        let c = last.chars().next()?;
        KeyCode::Char(if mods.contains(KeyModifiers::SHIFT) {
            c.to_ascii_uppercase()
        } else {
            c
        })
    } else {
        match last.trim().to_lowercase().as_str() {
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "space" => KeyCode::Char(' '),
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "backspace" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "insert" | "ins" => KeyCode::Insert,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "plus" => KeyCode::Char('+'),
            "minus" => KeyCode::Char('-'),
            f if f.starts_with('f') => {
                KeyCode::F(f[1..].parse().ok().filter(|n| (1..=24).contains(n))?)
            }
            _ => return None,
        }
    };
    Some(normalize(code, mods))
}

/// A key event as the terminal would send it (tests, palette).
pub fn event(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

impl super::app::App {
    /// Applies `[tui]` (scheme, colours, look, toolbar, keys); problems end up in a notice.
    pub fn apply_tui_config(&mut self) {
        let tui = self.cfg.tui.clone();
        let (look, mut warnings) = super::theme::Look::from_config(&tui);
        warnings.extend(super::theme::set(&tui.theme, &tui.colors, look));
        let (bar, w) = tools::toolbar(&tui.toolbar);
        warnings.extend(w);
        self.toolbar = bar;
        if self.transient.is_some_and(|t| self.toolbar.contains(&t)) {
            self.transient = None;
        }
        let (map, w) = KeyMap::new(&tui.keys);
        warnings.extend(w);
        self.keymap = map;
        if !warnings.is_empty() {
            self.toast(super::app::Level::Error, warnings.join(" · "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keys() {
        assert_eq!(parse("x"), Some((KeyCode::Char('x'), KeyModifiers::NONE)));
        assert_eq!(parse("X"), Some((KeyCode::Char('X'), KeyModifiers::NONE)));
        assert_eq!(
            parse("ctrl+k"),
            Some((KeyCode::Char('k'), KeyModifiers::CONTROL))
        );
        assert_eq!(
            parse("Ctrl+Shift+x"),
            Some((KeyCode::Char('x'), KeyModifiers::CONTROL))
        );
        assert_eq!(parse("alt+f5"), Some((KeyCode::F(5), KeyModifiers::ALT)));
        assert_eq!(
            parse("ctrl++"),
            Some((KeyCode::Char('+'), KeyModifiers::CONTROL))
        );
        assert_eq!(
            parse("space"),
            Some((KeyCode::Char(' '), KeyModifiers::NONE))
        );
        assert_eq!(parse("hyper+x"), None);
        assert_eq!(parse("f99"), None);
    }

    #[test]
    fn translate_bindings() {
        let mut keys = BTreeMap::new();
        keys.insert("quit".to_string(), "ctrl+q".to_string());
        keys.insert("palette".to_string(), "ctrl+k".to_string());
        keys.insert("Docker".to_string(), "D".to_string());
        keys.insert("bogus".to_string(), "x".to_string());
        keys.insert("help".to_string(), "hyper+h".to_string());
        keys.insert("themes".to_string(), "T".to_string());
        keys.insert("search".to_string(), "ctrl+g".to_string());
        let (map, warnings) = KeyMap::new(&keys);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let tool = |code, mods| match map.translate(event(code, mods)) {
            Bound::Tool(t) => Some(t.id),
            Bound::Key(_) => None,
        };
        let t = |code, mods| match map.translate(event(code, mods)) {
            Bound::Key(k) => (k.code, k.modifiers),
            Bound::Tool(_) => panic!("bound to a tool"),
        };
        assert_eq!(
            t(KeyCode::Char('q'), KeyModifiers::CONTROL),
            (KeyCode::Char('q'), KeyModifiers::NONE)
        );
        assert_eq!(
            t(KeyCode::Char('k'), KeyModifiers::CONTROL),
            (KeyCode::Char(':'), KeyModifiers::NONE)
        );
        assert_eq!(tool(KeyCode::Char('D'), KeyModifiers::SHIFT), Some("docker"));
        assert_eq!(tool(KeyCode::Char('T'), KeyModifiers::NONE), Some("themes"));
        assert_eq!(
            t(KeyCode::Char('g'), KeyModifiers::CONTROL),
            (KeyCode::Char('f'), KeyModifiers::CONTROL)
        );
        // Unbound keys pass through unchanged.
        assert_eq!(
            t(KeyCode::Char('x'), KeyModifiers::NONE),
            (KeyCode::Char('x'), KeyModifiers::NONE)
        );
    }
}
