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
