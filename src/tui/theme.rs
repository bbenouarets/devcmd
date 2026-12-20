//! Colour palette, colour schemes and shared styles.
//!
//! Views draw with the constants below (Catppuccin Mocha, the default scheme);
//! [`apply`] recolours each frame into the active scheme. Borders, the status
//! line, icons, density and the cursor line come from [`look`], so views use
//! the helpers here (`pane_block`, `icon`, `bar_segments` …) instead of literals.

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
/// The selected row of a list (without `cursorline`: bold only).
pub fn selected() -> Style {
    if look().cursorline {
        Style::new().bg(SELECTION).add_modifier(Modifier::BOLD)
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    }
}
pub fn border(focused: bool) -> Style {
    if focused {
        Style::new().fg(ACCENT)
    } else {
        Style::new().fg(BORDER)
    }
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

// ---------------------------------------------------------------- schemes
//
// The constants above are the default palette and are used everywhere. Other
// schemes (`[tui] theme`, `[tui.colors]`) replace them after drawing: every
// cell whose colour is one of the defaults gets the scheme's colour instead.

use std::cell::{Cell, RefCell};

use ratatui::buffer::Buffer;
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType, Borders, Padding};

/// Palette slots by name, in the order of the scheme tables below.
pub const SLOTS: [&str; 17] = [
    "accent",
    "green",
    "red",
    "yellow",
    "mauve",
    "teal",
    "peach",
    "text",
    "subtle",
    "border",
    "selection",
    "dark",
    "mantle",
    "overlay",
    "add_bg",
    "del_bg",
    "base",
];
/// Editor background of the default scheme; painted only with `transparent = false`.
const BASE: Color = Color::Rgb(30, 30, 46);
const DEFAULT: [Color; 17] = [
    ACCENT, GREEN, RED, YELLOW, MAUVE, TEAL, PEACH, TEXT, SUBTLE, BORDER, SELECTION, DARK, MANTLE,
    OVERLAY, ADD_BG, DEL_BG, BASE,
];

/// Built-in colour schemes, in the order the picker lists them. `default` is
/// an alias of `catppuccin-mocha`.
pub const THEMES: [&str; 22] = [
    "catppuccin-mocha",
    "catppuccin-macchiato",
    "catppuccin-frappe",
    "catppuccin-latte",
    "tokyonight-night",
    "tokyonight-storm",
    "tokyonight-day",
    "gruvbox-dark",
    "gruvbox-light",
    "nord",
    "rose-pine",
    "rose-pine-moon",
    "rose-pine-dawn",
    "kanagawa",
    "onedark",
    "everforest",
    "dracula",
    "solarized-dark",
    "solarized-light",
    "light",
    "high-contrast",
    "terminal",
];

/// The canonical name of a scheme or alias; `None`: unknown.
pub fn canonical(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase().replace(['_', ' '], "-");
    Some(match n.as_str() {
        "" | "default" | "dark" | "catppuccin" | "mocha" => "catppuccin-mocha",
        "tokyonight" | "tokyo-night" => "tokyonight-night",
        "gruvbox" => "gruvbox-dark",
        "solarized" => "solarized-dark",
        "rosepine" | "rose-pine-main" => "rose-pine",
        "contrast" => "high-contrast",
        "ansi" => "terminal",
        other => THEMES.iter().copied().find(|t| *t == other)?,
    })
}

/// Light schemes (dark text on a light background).
pub fn is_light(name: &str) -> bool {
    matches!(
        canonical(name),
        Some(
            "catppuccin-latte"
                | "tokyonight-day"
                | "gruvbox-light"
                | "rose-pine-dawn"
                | "solarized-light"
                | "light"
        )
    )
}

const fn hex(x: u32) -> Color {
    Color::Rgb((x >> 16) as u8, (x >> 8) as u8, x as u8)
}

/// `a` mixed into `b` by `t` (0..1): tinted diff backgrounds.
fn blend(a: Color, b: Color, t: f32) -> Color {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let m = |x: u8, y: u8| (x as f32 * t + y as f32 * (1.0 - t)).round() as u8;
            Color::Rgb(m(r1, r2), m(g1, g2), m(b1, b2))
        }
        _ => b,
    }
}

/// A scheme from its published colours, in slot order without the diff
/// tints (derived from green / red over the background).
#[allow(clippy::too_many_arguments)]
fn scheme(
    accent: u32,
    green: u32,
    red: u32,
    yellow: u32,
    mauve: u32,
    teal: u32,
    peach: u32,
    text: u32,
    subtle: u32,
    border: u32,
    selection: u32,
    dark: u32,
    mantle: u32,
    overlay: u32,
    base: u32,
) -> [Color; 17] {
    let base = hex(base);
    let tint = if luminance(base) > 0.5 { 0.22 } else { 0.16 };
    [
        hex(accent),
        hex(green),
        hex(red),
        hex(yellow),
        hex(mauve),
        hex(teal),
        hex(peach),
        hex(text),
        hex(subtle),
        hex(border),
        hex(selection),
        hex(dark),
        hex(mantle),
        hex(overlay),
        blend(hex(green), base, tint),
        blend(hex(red), base, tint),
        base,
    ]
}

fn luminance(c: Color) -> f32 {
    match c {
        Color::Rgb(r, g, b) => (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0,
        _ => 0.0,
    }
}

/// The colours of a scheme (by name or alias).
///
/// Slots: accent = blue, mauve = purple, teal = cyan, peach = orange, subtle =
/// comments, border = window separators, selection = visual / cursor line,
/// dark = text on coloured pills (the darkest background; light schemes: the
/// background), mantle = status and title bars, overlay = gutter, base = editor
/// background.
pub fn builtin(name: &str) -> Option<[Color; 17]> {
    #[rustfmt::skip]
    let p = match canonical(name)? {
        "catppuccin-mocha" => DEFAULT,
        "catppuccin-macchiato" => scheme(0x8aadf4, 0xa6da95, 0xed8796, 0xeed49f, 0xc6a0f6, 0x8bd5ca, 0xf5a97f, 0xcad3f5, 0x8087a2, 0x494d64, 0x363a4f, 0x181926, 0x1e2030, 0x5b6078, 0x24273a),
        "catppuccin-frappe" => scheme(0x8caaee, 0xa6d189, 0xe78284, 0xe5c890, 0xca9ee6, 0x81c8be, 0xef9f76, 0xc6d0f5, 0x838ba7, 0x51576d, 0x414559, 0x232634, 0x292c3c, 0x626880, 0x303446),
        "catppuccin-latte" => scheme(0x1e66f5, 0x40a02b, 0xd20f39, 0xdf8e1d, 0x8839ef, 0x179299, 0xfe640b, 0x4c4f69, 0x6c6f85, 0xbcc0cc, 0xccd0da, 0xeff1f5, 0xe6e9ef, 0x8c8fa1, 0xeff1f5),
        "tokyonight-night" => scheme(0x7aa2f7, 0x9ece6a, 0xf7768e, 0xe0af68, 0xbb9af7, 0x7dcfff, 0xff9e64, 0xc0caf5, 0x737aa2, 0x3b4261, 0x283457, 0x15161e, 0x16161e, 0x565f89, 0x1a1b26),
        "tokyonight-storm" => scheme(0x7aa2f7, 0x9ece6a, 0xf7768e, 0xe0af68, 0xbb9af7, 0x7dcfff, 0xff9e64, 0xc0caf5, 0x737aa2, 0x3b4261, 0x2e3c64, 0x1d202f, 0x1f2335, 0x565f89, 0x24283b),
        "tokyonight-day" => scheme(0x2e7de9, 0x587539, 0xf52a65, 0x8c6c3e, 0x9854f1, 0x007197, 0xb15c00, 0x3760bf, 0x68709a, 0xa8aecb, 0xb7c1e3, 0xe1e2e7, 0xd0d5e3, 0x848cb5, 0xe1e2e7),
        "gruvbox-dark" => scheme(0x83a598, 0xb8bb26, 0xfb4934, 0xfabd2f, 0xd3869b, 0x8ec07c, 0xfe8019, 0xebdbb2, 0x928374, 0x504945, 0x3c3836, 0x1d2021, 0x1d2021, 0x665c54, 0x282828),
        "gruvbox-light" => scheme(0x076678, 0x79740e, 0x9d0006, 0xb57614, 0x8f3f71, 0x427b58, 0xaf3a03, 0x3c3836, 0x7c6f64, 0xd5c4a1, 0xebdbb2, 0xfbf1c7, 0xf2e5bc, 0xa89984, 0xfbf1c7),
        "nord" => scheme(0x88c0d0, 0xa3be8c, 0xbf616a, 0xebcb8b, 0xb48ead, 0x8fbcbb, 0xd08770, 0xd8dee9, 0x616e88, 0x4c566a, 0x434c5e, 0x2e3440, 0x3b4252, 0x4c566a, 0x2e3440),
        "rose-pine" => scheme(0x9ccfd8, 0x31748f, 0xeb6f92, 0xf6c177, 0xc4a7e7, 0x9ccfd8, 0xebbcba, 0xe0def4, 0x908caa, 0x524f67, 0x403d52, 0x191724, 0x1f1d2e, 0x6e6a86, 0x191724),
        "rose-pine-moon" => scheme(0x9ccfd8, 0x3e8fb0, 0xeb6f92, 0xf6c177, 0xc4a7e7, 0x9ccfd8, 0xea9a97, 0xe0def4, 0x908caa, 0x56526e, 0x44415a, 0x232136, 0x2a273f, 0x6e6a86, 0x232136),
        "rose-pine-dawn" => scheme(0x56949f, 0x286983, 0xb4637a, 0xea9d34, 0x907aa9, 0x56949f, 0xd7827e, 0x575279, 0x797593, 0xcecacd, 0xdfdad9, 0xfaf4ed, 0xfffaf3, 0x9893a5, 0xfaf4ed),
        "kanagawa" => scheme(0x7e9cd8, 0x98bb6c, 0xe46876, 0xe6c384, 0x957fb8, 0x7aa89f, 0xffa066, 0xdcd7ba, 0x727169, 0x54546d, 0x223249, 0x16161d, 0x16161d, 0x54546d, 0x1f1f28),
        "onedark" => scheme(0x61afef, 0x98c379, 0xe06c75, 0xe5c07b, 0xc678dd, 0x56b6c2, 0xd19a66, 0xabb2bf, 0x848b98, 0x4b5263, 0x3e4451, 0x21252b, 0x21252b, 0x5c6370, 0x282c34),
        "everforest" => scheme(0x7fbbb3, 0xa7c080, 0xe67e80, 0xdbbc7f, 0xd699b6, 0x83c092, 0xe69875, 0xd3c6aa, 0x859289, 0x4f585e, 0x3d484d, 0x232a2e, 0x232a2e, 0x7a8478, 0x2d353b),
        "dracula" => scheme(0xbd93f9, 0x50fa7b, 0xff5555, 0xf1fa8c, 0xff79c6, 0x8be9fd, 0xffb86c, 0xf8f8f2, 0x6272a4, 0x44475a, 0x44475a, 0x21222c, 0x21222c, 0x6272a4, 0x282a36),
        "solarized-dark" => scheme(0x268bd2, 0x859900, 0xdc322f, 0xb58900, 0x6c71c4, 0x2aa198, 0xcb4b16, 0x839496, 0x586e75, 0x586e75, 0x073642, 0x002b36, 0x073642, 0x586e75, 0x002b36),
        "solarized-light" => scheme(0x268bd2, 0x859900, 0xdc322f, 0xb58900, 0x6c71c4, 0x2aa198, 0xcb4b16, 0x657b83, 0x93a1a1, 0x93a1a1, 0xeee8d5, 0xfdf6e3, 0xeee8d5, 0x93a1a1, 0xfdf6e3),
        // The previous light theme (Catppuccin Latte with a darker yellow and tints).
        "light" => {
            let mut p = scheme(0x1e66f5, 0x40a02b, 0xd20f39, 0xc4780a, 0x8839ef, 0x179299, 0xfe640b, 0x4c4f69, 0x6c6f85, 0xbcc0cc, 0xccd0da, 0xeff1f5, 0xe6e9ef, 0x8c8fa1, 0xeff1f5);
            p[14] = hex(0xd6f0d6);
            p[15] = hex(0xf8dae2);
            p
        }
        "high-contrast" => {
            let mut p = scheme(0x00c8ff, 0x00ff00, 0xff4646, 0xffff00, 0xff50ff, 0x00ffff, 0xffaa00, 0xffffff, 0xd7d7d7, 0xd7d7d7, 0x0000aa, 0x000000, 0x000000, 0xb4b4b4, 0x000000);
            p[14] = hex(0x005000);
            p[15] = hex(0x640000);
            p
        }
        // The terminal's own colour scheme decides.
        "terminal" => [
            Color::Blue, Color::Green, Color::Red, Color::Yellow, Color::Magenta, Color::Cyan, Color::LightRed, Color::Reset, Color::DarkGray,
            Color::DarkGray, Color::DarkGray, Color::Black, Color::Reset, Color::DarkGray, Color::Reset, Color::Reset, Color::Reset,
        ],
        _ => return None,
    };
    Some(p)
}

/// Default colour → scheme colour.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ColorMap {
    map: Vec<(Color, Color)>,
    /// Background for cells without one (`transparent = false`).
    base: Option<Color>,
}

// The UI draws on one thread; per thread also keeps parallel tests apart.
thread_local! {
    static MAP: RefCell<ColorMap> = const { RefCell::new(ColorMap { map: Vec::new(), base: None }) };
    static NAME: RefCell<String> = const { RefCell::new(String::new()) };
    static LOOK: Cell<Look> = const { Cell::new(Look::DEFAULT) };
}

/// Builds the colour map for a scheme plus overrides. Returns problems
/// (unknown scheme, slot or colour) for a notice; the rest still applies.
pub fn build(
    theme: &str,
    colors: &std::collections::BTreeMap<String, String>,
    transparent: bool,
) -> (ColorMap, Vec<String>) {
    let mut warnings = Vec::new();
    let mut palette = builtin(theme).unwrap_or_else(|| {
        warnings.push(format!(
            "unknown theme \"{theme}\" (themes: default, {})",
            THEMES.join(", ")
        ));
        DEFAULT
    });
    for (slot, value) in colors {
        let slot_key = slot.trim().to_lowercase().replace('-', "_");
        let Some(i) = SLOTS.iter().position(|s| *s == slot_key) else {
            warnings.push(format!(
                "unknown colour \"{slot}\" (colours: {})",
                SLOTS.join(", ")
            ));
            continue;
        };
        match value.trim().parse::<Color>() {
            Ok(c) => palette[i] = c,
            Err(_) => warnings.push(format!(
                "[tui.colors] {slot}: \"{value}\" is not a colour (use #rrggbb or a name like blue)"
            )),
        }
    }
    let map = DEFAULT[..16]
        .iter()
        .zip(palette[..16].iter())
        .filter(|(d, t)| d != t)
        .map(|(d, t)| (*d, *t))
        .collect();
    let base = (!transparent && palette[16] != Color::Reset).then_some(palette[16]);
    (ColorMap { map, base }, warnings)
}

/// Activates a scheme and look for all following frames.
pub fn set(
    theme: &str,
    colors: &std::collections::BTreeMap<String, String>,
    look: Look,
) -> Vec<String> {
    let (map, warnings) = build(theme, colors, look.transparent);
    MAP.with(|m| *m.borrow_mut() = map);
    NAME.with(|n| *n.borrow_mut() = canonical(theme).unwrap_or("catppuccin-mocha").to_string());
    LOOK.with(|l| l.set(look));
    warnings
}

/// Canonical name of the active scheme.
pub fn current() -> String {
    NAME.with(|n| {
        if n.borrow().is_empty() {
            "catppuccin-mocha".to_string()
        } else {
            n.borrow().clone()
        }
    })
}

fn remap(map: &[(Color, Color)], c: Color) -> Color {
    map.iter()
        .find(|(d, _)| *d == c)
        .map(|(_, t)| *t)
        .unwrap_or(c)
}

/// Recolours a drawn frame with the active scheme.
pub fn apply(buf: &mut Buffer) {
    MAP.with(|m| {
        let m = m.borrow();
        if m.map.is_empty() && m.base.is_none() {
            return;
        }
        for cell in buf.content.iter_mut() {
            cell.fg = remap(&m.map, cell.fg);
            cell.bg = match (cell.bg, m.base) {
                (Color::Reset, Some(base)) => base,
                (bg, _) => remap(&m.map, bg),
            };
        }
    })
}

// ---------------------------------------------------------------- look

/// A `[tui]` style option: its values by name, the first is the default.
pub trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [(&'static str, Self)];
    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, v)| *v == self)
            .map(|(n, _)| *n)
            .unwrap_or("")
    }
    /// Parses a config value; empty is the default.
    fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_lowercase();
        if s.is_empty() {
            return Some(Self::ALL[0].1);
        }
        Self::ALL.iter().find(|(n, _)| *n == s).map(|(_, v)| *v)
    }
    /// The next (or previous) value, for pickers.
    fn cycle(self, delta: isize) -> Self {
        let i = Self::ALL.iter().position(|(_, v)| *v == self).unwrap_or(0) as isize;
        let n = Self::ALL.len() as isize;
        Self::ALL[((i + delta) % n + n) as usize % n as usize].1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    Rounded,
    Plain,
    Double,
    Thick,
    None,
}
impl Choice for BorderStyle {
    const ALL: &'static [(&'static str, Self)] = &[
        ("rounded", Self::Rounded),
        ("plain", Self::Plain),
        ("double", Self::Double),
        ("thick", Self::Thick),
        ("none", Self::None),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Statusline {
    /// Coloured pills with gaps.
    Blocks,
    /// Segments joined by powerline arrows (needs a Nerd Font).
    Powerline,
    /// Coloured text only.
    Plain,
}
impl Choice for Statusline {
    const ALL: &'static [(&'static str, Self)] = &[
        ("blocks", Self::Blocks),
        ("powerline", Self::Powerline),
        ("plain", Self::Plain),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icons {
    Unicode,
    Nerd,
    Ascii,
}
impl Choice for Icons {
    const ALL: &'static [(&'static str, Self)] = &[
        ("unicode", Self::Unicode),
        ("nerd", Self::Nerd),
        ("ascii", Self::Ascii),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Comfortable,
    Compact,
}
impl Choice for Density {
    const ALL: &'static [(&'static str, Self)] = &[
        ("comfortable", Self::Comfortable),
        ("compact", Self::Compact),
    ];
}

/// Styling options of `[tui]` besides the colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub border: BorderStyle,
    pub statusline: Statusline,
    pub icons: Icons,
    /// Keep the terminal's background (false: paint the scheme's).
    pub transparent: bool,
    pub density: Density,
    /// Highlight the whole selected row.
    pub cursorline: bool,
}

impl Look {
    pub const DEFAULT: Look = Look {
        border: BorderStyle::Rounded,
        statusline: Statusline::Blocks,
        icons: Icons::Unicode,
        transparent: true,
        density: Density::Comfortable,
        cursorline: true,
    };

    /// Reads the options of `[tui]`; unknown values are reported and use the default.
    pub fn from_config(tui: &crate::config::TuiConfig) -> (Look, Vec<String>) {
        let mut warnings = Vec::new();
        fn get<T: Choice>(key: &str, value: &str, warnings: &mut Vec<String>) -> T {
            T::parse(value).unwrap_or_else(|| {
                let names: Vec<&str> = T::ALL.iter().map(|(n, _)| *n).collect();
                warnings.push(format!(
                    "[tui] {key} = \"{value}\" is unknown ({})",
                    names.join(", ")
                ));
                T::ALL[0].1
            })
        }
        let look = Look {
            border: get("border", &tui.border, &mut warnings),
            statusline: get("statusline", &tui.statusline, &mut warnings),
            icons: get("icons", &tui.icons, &mut warnings),
            transparent: tui.transparent.unwrap_or(true),
            density: get("density", &tui.density, &mut warnings),
            cursorline: tui.cursorline.unwrap_or(true),
        };
        (look, warnings)
    }

    /// Writes the options into `[tui]`, leaving defaults out of the file.
    pub fn store(self, tui: &mut crate::config::TuiConfig) {
        fn val<T: Choice>(v: T) -> String {
            if v == T::ALL[0].1 {
                String::new()
            } else {
                v.name().to_string()
            }
        }
        tui.border = val(self.border);
        tui.statusline = val(self.statusline);
        tui.icons = val(self.icons);
        tui.density = val(self.density);
        tui.transparent = (!self.transparent).then_some(false);
        tui.cursorline = (!self.cursorline).then_some(false);
    }

    pub fn compact(self) -> bool {
        self.density == Density::Compact
    }
}

/// The active styling options.
pub fn look() -> Look {
    LOOK.with(|l| l.get())
}

/// Picks the variant of a glyph for `[tui] icons`.
pub fn icon(nerd: &'static str, unicode: &'static str, ascii: &'static str) -> &'static str {
    match look().icons {
        Icons::Nerd => nerd,
        Icons::Unicode => unicode,
        Icons::Ascii => ascii,
    }
}

/// Frame of panes (`[tui] border`).
pub fn pane_frame() -> Block<'static> {
    let b = look().border;
    match b {
        BorderStyle::None => Block::new().borders(Borders::NONE),
        _ => Block::bordered().border_type(border_type(b)),
    }
}

/// The scrollbar on a pane's right border: a thin track in the border's
/// line style and a heavier thumb (`#` with ASCII icons).
pub fn scrollbar(focused: bool) -> ratatui::widgets::Scrollbar<'static> {
    let (thumb, track) = match (look().icons, look().border) {
        (Icons::Ascii, _) => ("#", "|"),
        (_, BorderStyle::Double) => ("█", "║"),
        (_, BorderStyle::Thick) => ("█", "┃"),
        (_, BorderStyle::None) => ("┃", " "),
        _ => ("┃", "│"),
    };
    ratatui::widgets::Scrollbar::new(ratatui::widgets::ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .thumb_symbol(thumb)
        .track_symbol(Some(track))
        .thumb_style(Style::new().fg(if focused { ACCENT } else { SUBTLE }))
        .track_style(Style::new().fg(BORDER))
}

/// Frame of floating windows (dialogs, palette, launcher): without borders
/// they would melt into the view below, so `none` draws plain lines.
pub fn float_frame() -> Block<'static> {
    Block::bordered().border_type(border_type(look().border))
}

fn border_type(b: BorderStyle) -> BorderType {
    match b {
        BorderStyle::Rounded => BorderType::Rounded,
        BorderStyle::Plain | BorderStyle::None => BorderType::Plain,
        BorderStyle::Double => BorderType::Double,
        BorderStyle::Thick => BorderType::Thick,
    }
}

/// Horizontal padding inside panes (`[tui] density`).
pub fn pane_padding() -> Padding {
    if look().compact() {
        Padding::ZERO
    } else {
        Padding::horizontal(1)
    }
}

/// Segments of a status bar (title bar, footer) in the `[tui] statusline`
/// style: `(text, colour)` pairs; `right`: the bar's right end (arrows point left).
pub fn bar_segments(parts: &[(String, Color)], right: bool) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    match look().statusline {
        Statusline::Blocks => {
            for (i, (text, color)) in parts.iter().enumerate() {
                if i > 0 {
                    out.push(Span::raw(" "));
                }
                out.push(Span::styled(format!(" {text} "), pill(*color)));
            }
        }
        Statusline::Powerline => {
            for (i, (text, color)) in parts.iter().enumerate() {
                if right {
                    out.push(Span::styled(
                        "\u{e0b2}",
                        Style::new()
                            .fg(*color)
                            .bg(if i == 0 { MANTLE } else { parts[i - 1].1 }),
                    ));
                }
                out.push(Span::styled(format!(" {text} "), pill(*color)));
                if !right {
                    let next = parts.get(i + 1).map(|p| p.1).unwrap_or(MANTLE);
                    out.push(Span::styled("\u{e0b0}", Style::new().fg(*color).bg(next)));
                }
            }
        }
        Statusline::Plain => {
            for (i, (text, color)) in parts.iter().enumerate() {
                if i > 0 {
                    out.push(Span::styled(" │ ", Style::new().fg(OVERLAY)));
                }
                out.push(Span::styled(format!(" {text} "), bold(*color)));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- states

/// The states every tool shows with the same glyph and colour: containers,
/// runs, devices, vaults, checks, jobs … (`[tui] icons` picks the glyph).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Up and doing its job (a running container, an online device).
    Running,
    /// Finished well, in sync, passed.
    Ok,
    /// Stopped on purpose (exited 0, killed by the user).
    Stopped,
    /// Off, not seen, never ran.
    Off,
    /// Needs attention (conflict, unhealthy, low disk).
    Warn,
    /// Failed.
    Err,
    /// Busy: started, working, paused, restarting.
    Busy,
    /// Neutral information, unread.
    Info,
    /// Marked for a bulk action.
    Marked,
}

impl State {
    /// Glyph (by `[tui] icons`) and colour.
    pub fn look(self) -> (&'static str, Color) {
        match self {
            State::Running => (icon("\u{f111}", "●", "*"), GREEN),
            State::Ok => (icon("\u{f00c}", "✓", "+"), GREEN),
            State::Stopped => (icon("\u{f04d}", "■", "-"), SUBTLE),
            State::Off => (icon("\u{f10c}", "○", "o"), SUBTLE),
            State::Warn => (icon("\u{f071}", "▲", "!"), PEACH),
            State::Err => (icon("\u{f00d}", "✗", "x"), RED),
            State::Busy => (icon("\u{f110}", "◐", "~"), YELLOW),
            State::Info => (icon("\u{f05a}", "●", "i"), ACCENT),
            State::Marked => (icon("\u{f058}", "◉", "#"), PEACH),
        }
    }
    pub fn glyph(self) -> &'static str {
        self.look().0
    }
    pub fn color(self) -> Color {
        self.look().1
    }
    /// The glyph and a space, bold in the state's colour: the first column of a row.
    pub fn span(self) -> Span<'static> {
        let (g, c) = self.look();
        Span::styled(format!("{g} "), bold(c))
    }
    /// Glyph and label (`✓ synced`) as one span, for detail lines and titles.
    pub fn label(self, text: &str) -> Span<'static> {
        let (g, c) = self.look();
        Span::styled(format!("{g} {text}"), bold(c))
    }
}

/// A small coloured label in a row (`running`, `3 conflicts`): a pill with
/// `blocks`/`powerline`, coloured text with `plain`.
pub fn badge(text: &str, color: Color) -> Span<'static> {
    match look().statusline {
        Statusline::Plain => Span::styled(format!("[{text}]"), bold(color)),
        _ => Span::styled(format!(" {text} "), pill(color)),
    }
}

/// Display width of a string (wide glyphs count twice).
pub fn width(s: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(s)
}

/// `s` in exactly `w` columns: cut with `…` when longer, padded when shorter
/// (aligned columns in lists).
pub fn fit(s: &str, w: usize) -> String {
    let have = width(s);
    if have <= w {
        return format!("{s}{}", " ".repeat(w - have));
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + cw > w - 1 {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    used += 1;
    out + &" ".repeat(w.saturating_sub(used))
}

/// Like [`fit`], right-aligned: numbers, sizes, times.
pub fn fit_right(s: &str, w: usize) -> String {
    let have = width(s);
    if have >= w {
        fit(s, w)
    } else {
        format!("{}{s}", " ".repeat(w - have))
    }
}

/// Spans cut to `w` columns (a `…` marks the cut): bars that must not wrap.
pub fn fit_spans(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(|s| s.width()).sum();
    if total <= w {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let sw = s.width();
        if used + sw < w {
            used += sw;
            out.push(s);
            continue;
        }
        let room = w.saturating_sub(used);
        if room > 0 {
            out.push(Span::styled(fit(&s.content, room), s.style));
        }
        break;
    }
    out
}

/// A section header inside a pane: `STAGED  3`.
pub fn section(title: &str, count: Option<usize>, color: Color) -> ratatui::text::Line<'static> {
    let mut spans = vec![Span::styled(title.to_uppercase(), bold(color))];
    if let Some(n) = count {
        spans.push(Span::styled(format!("  {n}"), Style::new().fg(OVERLAY)));
    }
    ratatui::text::Line::from(spans)
}

/// Style of a key in the footer hints.
pub fn key_style() -> Style {
    match look().statusline {
        Statusline::Plain => bold(ACCENT),
        _ => Style::new()
            .bg(SELECTION)
            .fg(ACCENT)
            .add_modifier(Modifier::BOLD),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn themes_and_overrides() {
        let none = std::collections::BTreeMap::new();
        assert!(build("default", &none, true).0.map.is_empty());
        assert!(build("", &none, true).1.is_empty());
        for t in THEMES {
            assert!(build(t, &none, true).1.is_empty(), "{t}");
            assert_eq!(canonical(t), Some(t));
        }
        let (map, _) = build("light", &none, true);
        assert_eq!(remap(&map.map, TEXT), rgb(76, 79, 105));
        let (map, _) = build("nord", &none, true);
        assert_eq!(remap(&map.map, ACCENT), hex(0x88c0d0));
        assert_eq!(map.base, None);
        let (map, _) = build("gruvbox", &none, false);
        assert_eq!(map.base, Some(hex(0x282828)));
        assert_eq!(build("terminal", &none, false).0.base, None);
        assert_eq!(canonical("Tokyo Night"), Some("tokyonight-night"));
        assert!(is_light("rose-pine-dawn") && !is_light("default"));
        let mut colors = std::collections::BTreeMap::new();
        colors.insert("accent".to_string(), "#ff8800".to_string());
        colors.insert("Add-BG".to_string(), "green".to_string());
        colors.insert("nope".to_string(), "red".to_string());
        colors.insert("red".to_string(), "not a colour".to_string());
        let (map, warnings) = build("nonsense", &colors, true);
        assert_eq!(remap(&map.map, ACCENT), rgb(255, 136, 0));
        assert_eq!(remap(&map.map, ADD_BG), Color::Green);
        assert_eq!(remap(&map.map, RED), RED);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
    }

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb(r, g, b)
    }

    #[test]
    fn columns_fit() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("日本語テキスト", 6), "日本… ");
        assert_eq!(width(&fit("日本語テキスト", 6)), 6);
        assert_eq!(fit_right("42", 5), "   42");
        assert_eq!(fit("x", 0), "");
    }

    #[test]
    fn states_follow_icons() {
        set(
            "default",
            &Default::default(),
            Look {
                icons: Icons::Ascii,
                ..Look::DEFAULT
            },
        );
        assert_eq!(State::Err.glyph(), "x");
        set("default", &Default::default(), Look::DEFAULT);
        assert_eq!(State::Ok.look(), ("✓", GREEN));
        assert_eq!(State::Warn.span().content, "▲ ");
    }

    #[test]
    fn look_options() {
        let mut tui = crate::config::TuiConfig {
            border: "double".into(),
            icons: "nerd".into(),
            transparent: Some(false),
            statusline: "fancy".into(),
            ..Default::default()
        };
        let (look, warnings) = Look::from_config(&tui);
        assert_eq!(
            (look.border, look.icons, look.transparent, look.statusline),
            (BorderStyle::Double, Icons::Nerd, false, Statusline::Blocks)
        );
        assert_eq!(warnings.len(), 1);
        assert_eq!(BorderStyle::None.cycle(1), BorderStyle::Rounded);
        assert_eq!(BorderStyle::Rounded.cycle(-1), BorderStyle::None);
        look.store(&mut tui);
        assert_eq!(
            (tui.border.as_str(), tui.statusline.as_str(), tui.cursorline),
            ("double", "", None)
        );
    }
}
