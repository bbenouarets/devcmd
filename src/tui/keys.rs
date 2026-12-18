//! Custom key bindings (`[tui.keys]`): extra keys for global actions and tabs.
//!
//! ```toml
//! [tui.keys]
//! palette = "ctrl+k"
//! quit = "ctrl+q"
//! docker = "D"        # a tab, by its title
//! ```
//!
//! A bound key is translated into the built-in key before anything else sees
//! it, so it takes precedence over the keys of the tabs. The built-in keys keep
//! working.

use std::collections::{BTreeMap, HashMap};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

use super::app::{TAB_KEYS, TABS};

/// Global actions that can be bound, with their built-in key.
pub const ACTIONS: [(&str, &str, &str); 13] = [
    ("quit", "q", "quit"),
    ("help", "?", "help"),
    ("palette", ":", "command palette"),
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

#[derive(Debug, Default)]
pub struct KeyMap {
    map: HashMap<Combo, Combo>,
}

impl KeyMap {
    /// Builds the map; returns problems with single entries for a notice.
    pub fn new(keys: &BTreeMap<String, String>) -> (KeyMap, Vec<String>) {
        let mut map = HashMap::new();
        let mut warnings = Vec::new();
        for (name, key) in keys {
            let Some(target) = target(name) else {
                let tabs: Vec<String> = TABS.iter().map(|t| t.title().to_lowercase()).collect();
                warnings.push(format!(
                    "[tui.keys] unknown action \"{name}\" (actions: {}; tabs: {})",
                    ACTIONS.map(|a| a.0).join(", "),
                    tabs.join(", ")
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

    /// The built-in key for a key the user bound, else the key itself.
    pub fn translate(&self, key: KeyEvent) -> KeyEvent {
        match self.map.get(&normalize(key.code, key.modifiers)) {
            Some((code, mods)) => KeyEvent {
                code: *code,
                modifiers: *mods,
                kind: key.kind,
                state: KeyEventState::NONE,
            },
            None => key,
        }
    }
}

/// The built-in key of an action or tab name.
fn target(name: &str) -> Option<Combo> {
    let n = name.trim().to_lowercase().replace('_', "-");
    if let Some((_, key, _)) = ACTIONS.iter().find(|a| a.0 == n) {
        return parse(key);
    }
    let i = TABS
        .iter()
        .position(|t| t.title().to_lowercase() == n || format!("{:?}", t).to_lowercase() == n)?;
    Some((KeyCode::Char(TAB_KEYS[i]), KeyModifiers::NONE))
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
    /// Applies `[tui]` (theme, colours, keys); problems end up in a notice.
    pub fn apply_tui_config(&mut self) {
        let tui = self.cfg.tui.clone();
        let mut warnings = super::theme::set(&tui.theme, &tui.colors);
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
        let (map, warnings) = KeyMap::new(&keys);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let t = |code, mods| {
            let k = map.translate(event(code, mods));
            (k.code, k.modifiers)
        };
        assert_eq!(
            t(KeyCode::Char('q'), KeyModifiers::CONTROL),
            (KeyCode::Char('q'), KeyModifiers::NONE)
        );
        assert_eq!(
            t(KeyCode::Char('k'), KeyModifiers::CONTROL),
            (KeyCode::Char(':'), KeyModifiers::NONE)
        );
        let docker = TABS.iter().position(|t| t.title() == "Docker").unwrap();
        assert_eq!(
            t(KeyCode::Char('D'), KeyModifiers::SHIFT),
            (KeyCode::Char(TAB_KEYS[docker]), KeyModifiers::NONE)
        );
        // Unbound keys pass through unchanged.
        assert_eq!(
            t(KeyCode::Char('x'), KeyModifiers::NONE),
            (KeyCode::Char('x'), KeyModifiers::NONE)
        );
    }
}
