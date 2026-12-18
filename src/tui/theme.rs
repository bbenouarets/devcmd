//! Colour palette and shared styles. Soft pastel colours on the terminal's own
//! background, so devcmd blends into light and dark terminal themes alike.

use ratatui::style::{Color, Modifier, Style};

pub const ACCENT: Color = Color::Rgb(137, 180, 250);
pub const GREEN: Color = Color::Rgb(166, 227, 161);
pub const RED: Color = Color::Rgb(243, 139, 168);
pub const YELLOW: Color = Color::Rgb(249, 226, 175);
pub const MAUVE: Color = Color::Rgb(203, 166, 247);
pub const TEAL: Color = Color::Rgb(148, 226, 213);
pub const PEACH: Color = Color::Rgb(250, 179, 135);
pub const TEXT: Color = Color::Rgb(205, 214, 244);
pub const SUBTLE: Color = Color::Rgb(127, 132, 156);
pub const BORDER: Color = Color::Rgb(69, 71, 90);
pub const SELECTION: Color = Color::Rgb(49, 50, 68);
pub const DARK: Color = Color::Rgb(17, 17, 27);
/// Background of the title, tab and footer bars.
pub const MANTLE: Color = Color::Rgb(24, 24, 37);
/// Line-number gutter and other quiet details.
pub const OVERLAY: Color = Color::Rgb(88, 91, 112);
/// Tinted backgrounds of added / removed diff lines.
pub const ADD_BG: Color = Color::Rgb(33, 50, 43);
pub const DEL_BG: Color = Color::Rgb(58, 36, 48);

pub fn text() -> Style {
    Style::new().fg(TEXT)
}
pub fn subtle() -> Style {
    Style::new().fg(SUBTLE)
}
pub fn bold(c: Color) -> Style {
    Style::new().fg(c).add_modifier(Modifier::BOLD)
}
pub fn selected() -> Style {
    Style::new().bg(SELECTION).add_modifier(Modifier::BOLD)
}
pub fn border(focused: bool) -> Style {
    if focused { Style::new().fg(ACCENT) } else { Style::new().fg(BORDER) }
}
pub fn title(focused: bool) -> Style {
    if focused { bold(ACCENT) } else { bold(SUBTLE) }
}
pub fn pill(bg: Color) -> Style {
    Style::new().bg(bg).fg(DARK).add_modifier(Modifier::BOLD)
}

/// Colour for a git status letter.
pub fn status_color(code: char) -> Color {
    match code {
        'M' | 'T' => YELLOW,
        'A' => GREEN,
        'D' => RED,
        'R' | 'C' => MAUVE,
        'U' => PEACH,
        '?' => TEAL,
        _ => TEXT,
    }
}

// ---------------------------------------------------------------- themes
//
// The constants above are the default palette and are used everywhere. Other
// themes (`[tui] theme`, `[tui.colors]`) replace them after drawing: every
// cell whose colour is one of the defaults gets the theme's colour instead.

use std::sync::RwLock;

use ratatui::buffer::Buffer;

/// Palette slots by name, in the order of the theme tables below.
pub const SLOTS: [&str; 16] = [
    "accent", "green", "red", "yellow", "mauve", "teal", "peach", "text", "subtle", "border", "selection", "dark", "mantle", "overlay", "add_bg", "del_bg",
];
const DEFAULT: [Color; 16] = [ACCENT, GREEN, RED, YELLOW, MAUVE, TEAL, PEACH, TEXT, SUBTLE, BORDER, SELECTION, DARK, MANTLE, OVERLAY, ADD_BG, DEL_BG];

/// Built-in themes besides `default`.
pub const THEMES: [&str; 4] = ["default", "light", "high-contrast", "terminal"];

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

fn builtin(name: &str) -> Option<[Color; 16]> {
    Some(match name {
        "" | "default" | "dark" => DEFAULT,
        // Catppuccin Latte-like: dark text for light terminal backgrounds.
        "light" => [
            rgb(30, 102, 245),
            rgb(64, 160, 43),
            rgb(210, 15, 57),
            rgb(196, 120, 10),
            rgb(136, 57, 239),
            rgb(23, 146, 153),
            rgb(254, 100, 11),
            rgb(76, 79, 105),
            rgb(108, 111, 133),
            rgb(188, 192, 204),
            rgb(204, 208, 218),
            rgb(239, 241, 245),
            rgb(230, 233, 239),
            rgb(140, 143, 161),
            rgb(214, 240, 214),
            rgb(248, 218, 226),
        ],
        "high-contrast" | "contrast" => [
            rgb(0, 200, 255),
            rgb(0, 255, 0),
            rgb(255, 70, 70),
            rgb(255, 255, 0),
            rgb(255, 80, 255),
            rgb(0, 255, 255),
            rgb(255, 170, 0),
            rgb(255, 255, 255),
            rgb(215, 215, 215),
            rgb(215, 215, 215),
            rgb(0, 0, 170),
            rgb(0, 0, 0),
            rgb(0, 0, 0),
            rgb(180, 180, 180),
            rgb(0, 80, 0),
            rgb(100, 0, 0),
        ],
        // The terminal's own colour scheme decides.
        "terminal" | "ansi" => [
            Color::Blue,
            Color::Green,
            Color::Red,
            Color::Yellow,
            Color::Magenta,
            Color::Cyan,
            Color::LightRed,
            Color::Reset,
            Color::DarkGray,
            Color::DarkGray,
            Color::DarkGray,
            Color::Black,
            Color::Reset,
            Color::DarkGray,
            Color::Reset,
            Color::Reset,
        ],
        _ => return None,
    })
}

/// Default colour → themed colour; empty: default theme, nothing to do.
static MAP: RwLock<Vec<(Color, Color)>> = RwLock::new(Vec::new());
static NAME: RwLock<String> = RwLock::new(String::new());

/// Builds the colour map for a theme plus overrides. Returns problems
/// (unknown theme, slot or colour) for a notice; the rest still applies.
pub fn build(theme: &str, colors: &std::collections::BTreeMap<String, String>) -> (Vec<(Color, Color)>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut palette = builtin(theme.trim()).unwrap_or_else(|| {
        warnings.push(format!("unknown theme \"{theme}\" (themes: {})", THEMES.join(", ")));
        DEFAULT
    });
    for (slot, value) in colors {
        let slot_key = slot.trim().to_lowercase().replace('-', "_");
        let Some(i) = SLOTS.iter().position(|s| *s == slot_key) else {
            warnings.push(format!("unknown colour \"{slot}\" (colours: {})", SLOTS.join(", ")));
            continue;
        };
        match value.trim().parse::<Color>() {
            Ok(c) => palette[i] = c,
            Err(_) => warnings.push(format!("[tui.colors] {slot}: \"{value}\" is not a colour (use #rrggbb or a name like blue)")),
        }
    }
    let map = DEFAULT.iter().zip(palette.iter()).filter(|(d, t)| d != t).map(|(d, t)| (*d, *t)).collect();
    (map, warnings)
}

/// Activates a theme for all following frames.
pub fn set(theme: &str, colors: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    let (map, warnings) = build(theme, colors);
    if let Ok(mut m) = MAP.write() {
        *m = map;
    }
    if let Ok(mut n) = NAME.write() {
        *n = if theme.is_empty() { "default".into() } else { theme.to_string() };
    }
    warnings
}

/// Name of the active theme.
pub fn current() -> String {
    NAME.read().map(|n| if n.is_empty() { "default".to_string() } else { n.clone() }).unwrap_or_default()
}

fn remap(map: &[(Color, Color)], c: Color) -> Color {
    map.iter().find(|(d, _)| *d == c).map(|(_, t)| *t).unwrap_or(c)
}

/// Recolours a drawn frame with the active theme.
pub fn apply(buf: &mut Buffer) {
    let Ok(map) = MAP.read() else { return };
    if map.is_empty() {
        return;
    }
    for cell in buf.content.iter_mut() {
        cell.fg = remap(&map, cell.fg);
        cell.bg = remap(&map, cell.bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_and_overrides() {
        let none = std::collections::BTreeMap::new();
        assert!(build("default", &none).0.is_empty());
        assert!(build("", &none).1.is_empty());
        for t in THEMES {
            assert!(build(t, &none).1.is_empty(), "{t}");
        }
        let (map, _) = build("light", &none);
        assert_eq!(remap(&map, TEXT), rgb(76, 79, 105));
        let mut colors = std::collections::BTreeMap::new();
        colors.insert("accent".to_string(), "#ff8800".to_string());
        colors.insert("Add-BG".to_string(), "green".to_string());
        colors.insert("nope".to_string(), "red".to_string());
        colors.insert("red".to_string(), "not a colour".to_string());
        let (map, warnings) = build("nonsense", &colors);
        assert_eq!(remap(&map, ACCENT), rgb(255, 136, 0));
        assert_eq!(remap(&map, ADD_BG), Color::Green);
        assert_eq!(remap(&map, RED), RED);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
    }
}
