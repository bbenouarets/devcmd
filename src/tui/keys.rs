//! Key helpers: the old `[tui.keys]` key format (`ctrl+k`, `alt+1`, `f5`),
//! normalisation of key events, and applying `[tui]`.
//!
//! `[tui.keys]` itself is translated into mappings by keymap.rs.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

use super::tools;

type Combo = (KeyCode, KeyModifiers);

/// Characters carry their case themselves; shift on them is noise that
/// terminals report inconsistently.
pub fn normalize(code: KeyCode, mods: KeyModifiers) -> Combo {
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
        KeyCode::Tab if mods.contains(KeyModifiers::SHIFT) => {
            (KeyCode::BackTab, mods - KeyModifiers::SHIFT)
        }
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
    /// Applies `[tui]` with the options of init.lua on top (scheme, colours,
    /// look, toolbar, timeouts, keymaps); problems end up in a notice.
    pub fn apply_tui_config(&mut self) {
        let tui = self.effective_tui();
        let (look, mut warnings) = super::theme::Look::from_config(&tui);
        warnings.extend(super::theme::set(&tui.theme, &tui.colors, look));
        let (bar, w) = tools::toolbar(&tui.toolbar);
        warnings.extend(w);
        self.toolbar = bar;
        if self.transient.is_some_and(|t| self.toolbar.contains(&t)) {
            self.transient = None;
        }
        self.timeoutlen = std::time::Duration::from_millis(tui.timeoutlen.unwrap_or(1000));
        self.whichkey_delay = std::time::Duration::from_millis(tui.whichkey_delay.unwrap_or(300));
        let (opts, w) = super::layout::Opts::parse(&super::layout::flatten_toml(&tui.layout));
        warnings.extend(w);
        self.layout.opts = opts;
        warnings.extend(self.rebuild_keymaps());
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
}
