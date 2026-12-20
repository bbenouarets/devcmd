//! Shared layout of the tools: how a tool's panes share the body.
//!
//! Tools declare their structure while drawing – [`split`] (a list and a
//! detail), [`columns`] (a column of panels next to a main pane, like Git),
//! or nothing (one full view) – and the layout
//! adapts it to the terminal and to the user:
//!
//! - **breakpoints:** below `narrow` columns the panes stack; when they would
//!   get too low the focused pane takes the body and a strip shows the other
//!   (tabs); from `aside_min` columns an extra column lists the tool's keys;
//! - **sidebar:** the tools as a tree, a rail of icons or nothing (sidebar.rs,
//!   [`Sidebar`]); `auto` follows the width, `<C-b>` / `<C-w>b` change it;
//! - **folds:** Git panels fold to their title (`<C-w>c`, [`folded`]);
//! - **focus:** the focused pane grows by `focus_grow` percent points;
//! - **window keys:** `<C-w><` / `<C-w>>` resize (kept per tool in the state
//!   directory), `<C-w>=` resets, `<C-w>o` maximises the focused pane,
//!   `<C-w>z` hides the bars (zen), `<C-w>h/j/k/l/w` move the focus.
//!
//! The options come from `[tui.layout]` and `devcmd.o.layout` ([`Opts`]); the
//! per-frame context (tool, focus, preferences) is set by [`begin`] like the
//! theme's look, so draw functions only pass their default list share.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use ratatui::layout::{Constraint, Layout, Rect};
use serde::{Deserialize, Serialize};

/// Narrow terminals: stacked panes, or one pane at a time with a strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stack {
    /// Tabs when the stacked panes would be lower than `tabs_below` rows.
    Auto,
    /// Always stacked.
    Split,
    /// Always one pane at a time.
    Tabs,
}

/// The sidebar with the tools (sidebar.rs): a tree, a column of icons
/// (rail) or nothing; `auto` picks by the terminal width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sidebar {
    Auto,
    Expanded,
    Rail,
    Hidden,
}

impl Sidebar {
    pub fn parse(s: &str) -> Option<Sidebar> {
        Some(match s.trim() {
            "auto" => Sidebar::Auto,
            "expanded" | "open" | "tree" => Sidebar::Expanded,
            "rail" | "icons" | "collapsed" => Sidebar::Rail,
            "hidden" | "off" | "none" => Sidebar::Hidden,
            _ => return None,
        })
    }
}

/// Options of one tool (`[tui.layout.tools.<id>]`, `devcmd.o.layout.tools.<id>`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOpts {
    /// Share of the list (or the panel column) in percent.
    pub ratio: Option<u16>,
    /// Show the keys column on very wide terminals.
    pub aside: Option<bool>,
}

/// `[tui.layout]` / `devcmd.o.layout`.
#[derive(Debug, Clone, PartialEq)]
pub struct Opts {
    /// Percent points the focused pane grows by (0: fixed).
    pub focus_grow: u16,
    /// Below this many columns panes stack.
    pub narrow: u16,
    pub stack: Stack,
    /// `stack = "auto"`: tabs when the body has fewer rows than this.
    pub tabs_below: u16,
    /// The keys column from `aside_min` columns.
    pub aside: bool,
    pub aside_min: u16,
    /// The sidebar: `auto` (expanded from `sidebar_min` columns, a rail from
    /// `rail_min`), `expanded`, `rail` or `hidden`.
    pub sidebar: Sidebar,
    pub sidebar_width: u16,
    pub sidebar_min: u16,
    pub rail_min: u16,
    pub tools: BTreeMap<String, ToolOpts>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            focus_grow: 10,
            narrow: 100,
            stack: Stack::Auto,
            tabs_below: 24,
            aside: true,
            aside_min: 170,
            sidebar: Sidebar::Auto,
            sidebar_width: 26,
            sidebar_min: 150,
            rail_min: 100,
            tools: BTreeMap::new(),
        }
    }
}

impl Opts {
    /// Reads flattened options (`ratio`, `tools.git.ratio` …); unknown keys
    /// and bad values are reported and left at their default.
    pub fn parse(map: &BTreeMap<String, String>) -> (Opts, Vec<String>) {
        let mut o = Opts::default();
        let mut warnings = Vec::new();
        let num = |k: &str, v: &str, lo: u16, hi: u16, w: &mut Vec<String>| -> Option<u16> {
            match v.trim().parse::<u16>() {
                Ok(n) if (lo..=hi).contains(&n) => Some(n),
                _ => {
                    w.push(format!("layout.{k} = \"{v}\" (a number {lo}–{hi})"));
                    None
                }
            }
        };
        let flag = |k: &str, v: &str, w: &mut Vec<String>| -> Option<bool> {
            match v.trim() {
                "true" => Some(true),
                "false" => Some(false),
                _ => {
                    w.push(format!("layout.{k} = \"{v}\" (true or false)"));
                    None
                }
            }
        };
        for (k, v) in map {
            match k.as_str() {
                "focus_grow" => {
                    o.focus_grow = num(k, v, 0, 40, &mut warnings).unwrap_or(o.focus_grow)
                }
                "narrow" => o.narrow = num(k, v, 0, 1000, &mut warnings).unwrap_or(o.narrow),
                "tabs_below" => {
                    o.tabs_below = num(k, v, 0, 1000, &mut warnings).unwrap_or(o.tabs_below)
                }
                "aside" => o.aside = flag(k, v, &mut warnings).unwrap_or(o.aside),
                "aside_min" => {
                    o.aside_min = num(k, v, 0, 2000, &mut warnings).unwrap_or(o.aside_min)
                }
                "sidebar" => match Sidebar::parse(v) {
                    Some(m) => o.sidebar = m,
                    None => warnings.push(format!(
                        "layout.sidebar = \"{v}\" (auto, expanded, rail, hidden)"
                    )),
                },
                "sidebar_width" => {
                    o.sidebar_width = num(k, v, 16, 60, &mut warnings).unwrap_or(o.sidebar_width)
                }
                "sidebar_min" => {
                    o.sidebar_min = num(k, v, 0, 2000, &mut warnings).unwrap_or(o.sidebar_min)
                }
                "rail_min" => o.rail_min = num(k, v, 0, 2000, &mut warnings).unwrap_or(o.rail_min),
                "stack" => match v.trim() {
                    "auto" => o.stack = Stack::Auto,
                    "split" => o.stack = Stack::Split,
                    "tabs" => o.stack = Stack::Tabs,
                    _ => warnings.push(format!("layout.stack = \"{v}\" (auto, split, tabs)")),
                },
                _ => {
                    let Some((tool, opt)) =
                        k.strip_prefix("tools.").and_then(|r| r.split_once('.'))
                    else {
                        warnings.push(format!("unknown layout option \"{k}\" (focus_grow, narrow, stack, tabs_below, aside, aside_min, sidebar, sidebar_width, sidebar_min, rail_min, tools.<id>.ratio, tools.<id>.aside)"));
                        continue;
                    };
                    let t = o.tools.entry(tool.to_string()).or_default();
                    match opt {
                        "ratio" => t.ratio = num(k, v, 10, 90, &mut warnings).or(t.ratio),
                        "aside" => t.aside = flag(k, v, &mut warnings).or(t.aside),
                        _ => warnings.push(format!(
                            "unknown layout option \"{k}\" (tools.<id>.ratio, tools.<id>.aside)"
                        )),
                    }
                }
            }
        }
        (o, warnings)
    }
}

/// Flattens nested tables into dotted keys (`tools.git.ratio = "40"`).
pub fn flatten_toml(table: &BTreeMap<String, toml::Value>) -> BTreeMap<String, String> {
    fn walk(prefix: &str, v: &toml::Value, out: &mut BTreeMap<String, String>) {
        match v {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    walk(&format!("{prefix}{k}."), v, out);
                }
            }
            toml::Value::String(s) => {
                out.insert(prefix.trim_end_matches('.').to_string(), s.clone());
            }
            other => {
                out.insert(prefix.trim_end_matches('.').to_string(), other.to_string());
            }
        }
    }
    let mut out = BTreeMap::new();
    for (k, v) in table {
        walk(&format!("{k}."), v, &mut out);
    }
    out
}

/// What the user changed for one tool with the window keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratio: Option<u16>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
    /// Folded panels (Git: `stash`, `worktrees` …): only their title shows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<String>,
}

/// Window state of the TUI: options, per-tool preferences, zen.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub tools: BTreeMap<String, Prefs>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub zen: bool,
    /// The sidebar as the user set it (`<C-b>`, `<C-w>b`); None: the option.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar: Option<Sidebar>,
    /// Sidebar groups folded or unfolded against their default.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Width of the tree as dragged with the mouse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_w: Option<u16>,
    /// The Keys column switched on or off (`<C-w>a`); None: the option.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aside: Option<bool>,
    #[serde(skip)]
    pub opts: Opts,
    /// Where the preferences are kept (None: nowhere, tests).
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

impl State {
    /// The preferences kept in `file` (missing or broken: none).
    pub fn load(file: Option<PathBuf>) -> State {
        let mut s: State = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        s.file = file;
        s
    }

    /// Takes the window preferences kept in `file` (and keeps them there).
    pub fn load_prefs(&mut self, file: Option<PathBuf>) {
        let kept = State::load(file);
        self.tools = kept.tools;
        self.zen = kept.zen;
        self.sidebar = kept.sidebar;
        self.groups = kept.groups;
        self.sidebar_w = kept.sidebar_w;
        self.aside = kept.aside;
        self.file = kept.file;
    }

    /// The sidebar in a terminal `width` columns wide (never `Auto`);
    /// `peek`: shown expanded for the keyboard focus.
    pub fn sidebar_at(&self, width: u16, peek: bool) -> Sidebar {
        if self.zen && !peek {
            return Sidebar::Hidden;
        }
        let o = &self.opts;
        let want = if peek {
            Sidebar::Expanded
        } else {
            self.sidebar.unwrap_or(o.sidebar)
        };
        let m = match want {
            Sidebar::Auto if width >= o.sidebar_min => Sidebar::Expanded,
            Sidebar::Auto if width >= o.rail_min => Sidebar::Rail,
            Sidebar::Auto => Sidebar::Hidden,
            m => m,
        };
        // Leave the tool room: a rail below the tree's width plus 50 columns, nothing below 40.
        match m {
            Sidebar::Expanded if width < self.tree_width() + 50 => {
                if width >= 40 {
                    Sidebar::Rail
                } else {
                    Sidebar::Hidden
                }
            }
            Sidebar::Rail if width < 40 => Sidebar::Hidden,
            m => m,
        }
    }

    /// Width of the sidebar (with its border) in this mode.
    pub fn sidebar_width(&self, m: Sidebar) -> u16 {
        match m {
            Sidebar::Expanded => self.tree_width(),
            Sidebar::Rail => RAIL_W,
            _ => 0,
        }
    }

    /// Width of the expanded tree: dragged, or the option.
    pub fn tree_width(&self) -> u16 {
        self.sidebar_w
            .unwrap_or(self.opts.sidebar_width)
            .clamp(16, 60)
    }

    /// The tree dragged to `w` columns (narrower than 12: icons); kept with `save`.
    pub fn drag_sidebar(&mut self, w: u16, save: bool) {
        if w < 12 {
            self.sidebar = Some(Sidebar::Rail);
        } else {
            self.sidebar = Some(Sidebar::Expanded);
            self.sidebar_w = Some(w.clamp(16, 60));
        }
        if save {
            self.save();
        }
    }

    /// The list share of `tool` dragged with the mouse to `pct` of the split
    /// as drawn (the focus share taken out); kept with `save`.
    pub fn drag_ratio(&mut self, tool: &str, pct: u16, detail_focused: bool, save: bool) {
        let g = self.opts.focus_grow;
        let r = if detail_focused {
            pct + g
        } else {
            pct.saturating_sub(g / 2)
        }
        .clamp(15, 85);
        let p = self.tools.entry(tool.to_string()).or_default();
        p.ratio = Some(r);
        if save {
            self.save();
        }
    }

    /// Switches the Keys column; returns a line for a notice.
    pub fn toggle_aside(&mut self, width: u16) -> String {
        let on = !self
            .aside
            .unwrap_or(self.opts.aside && width >= self.opts.aside_min);
        self.aside = Some(on);
        self.save();
        match on {
            true if width < ASIDE_W * 3 => {
                format!("Keys column on – it shows from {} columns", ASIDE_W * 3)
            }
            true => "Keys column on – <C-w>a hides it".into(),
            false => "Keys column hidden – <C-w>a shows it".into(),
        }
    }

    /// Sets the sidebar and keeps it; returns a line for a notice.
    pub fn set_sidebar(&mut self, m: Sidebar) -> String {
        self.sidebar = Some(m);
        if self.zen && m != Sidebar::Hidden {
            self.zen = false;
        }
        self.save();
        match m {
            Sidebar::Expanded => "sidebar expanded – <C-b> collapses it".into(),
            Sidebar::Rail => "sidebar collapsed to icons – <C-b> expands it".into(),
            Sidebar::Hidden => "sidebar hidden – <C-b> shows it".into(),
            Sidebar::Auto => "sidebar follows the terminal width".into(),
        }
    }

    /// Whether a sidebar group is folded (`default`: folded unless toggled).
    pub fn group_folded(&self, name: &str, default: bool) -> bool {
        default != self.groups.iter().any(|g| g == name)
    }

    pub fn toggle_group(&mut self, name: &str) {
        if let Some(i) = self.groups.iter().position(|g| g == name) {
            self.groups.remove(i);
        } else {
            self.groups.push(name.to_string());
        }
        self.save();
    }

    /// Folds or unfolds a panel of `tool`; returns whether it is folded now.
    pub fn toggle_fold(&mut self, tool: &str, panel: &str) -> bool {
        let mut on = false;
        self.update(tool, |p| {
            if let Some(i) = p.folded.iter().position(|f| f == panel) {
                p.folded.remove(i);
            } else {
                p.folded.push(panel.to_string());
                on = true;
            }
        });
        on
    }

    fn save(&self) {
        if let Some(f) = &self.file
            && let Ok(text) = serde_json::to_string_pretty(self)
        {
            let _ = std::fs::create_dir_all(f.parent().unwrap_or(std::path::Path::new(".")))
                .and_then(|_| std::fs::write(f, text));
        }
    }

    pub fn prefs(&self, tool: &str) -> Prefs {
        self.tools.get(tool).cloned().unwrap_or_default()
    }

    fn update(&mut self, tool: &str, f: impl FnOnce(&mut Prefs)) {
        let p = self.tools.entry(tool.to_string()).or_default();
        f(p);
        if *p == Prefs::default() {
            self.tools.remove(tool);
        }
        self.save();
    }
}

/// `~/.local/state/devcmd/layout.json` (macOS: Application Support).
pub fn state_file() -> Option<PathBuf> {
    Some(
        dirs::state_dir()
            .or_else(dirs::data_dir)?
            .join("devcmd")
            .join("layout.json"),
    )
}

// ---------------------------------------------------------------- frame

/// How the panes of the current tool are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Side by side.
    Side,
    /// Above each other.
    Stacked,
    /// One pane, a strip names the other (narrow and low terminals).
    Tabs,
    /// The focused pane alone (`<C-w>o`).
    Maximized,
}

/// The line between two panes: the split's area and whether they are stacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divider {
    pub area: Rect,
    pub line: Rect,
    pub stacked: bool,
}

impl Divider {
    /// The list share in percent for a mouse at `x`, `y`.
    pub fn pct(&self, x: u16, y: u16) -> u16 {
        let (pos, start, len) = if self.stacked {
            (y, self.area.y, self.area.height)
        } else {
            (x, self.area.x, self.area.width)
        };
        ((pos.saturating_sub(start) as u32 * 100 / len.max(1) as u32) as u16).clamp(10, 90)
    }
}

/// The divider of the split drawn last in this frame.
pub fn take_divider() -> Option<Divider> {
    CTX.with(|c| c.borrow_mut().divider.take())
}

/// What a frame needs to know, set by [`begin`].
#[derive(Debug, Clone, Default)]
struct Ctx {
    tool: &'static str,
    detail: bool,
    prefs: Prefs,
    opts: Opts,
    /// Strip for tabs mode, drawn by the frame after the body.
    strip: Option<Rect>,
    /// The split drawn last (side by side or stacked) and the line between
    /// its panes, for dragging with the mouse.
    divider: Option<Divider>,
    /// The Keys column as the user switched it.
    aside_user: Option<bool>,
    /// The default list share of the last split (what `<C-w>=` returns to)
    /// and how it was arranged.
    used: Option<u16>,
    arranged: Option<Mode>,
}

thread_local! {
    static CTX: RefCell<Ctx> = RefCell::new(Ctx::default());
}

/// Sets the context of the next frame: the tool, which pane has the focus,
/// the user's preferences and the options.
pub fn begin(tool: &'static str, detail_focused: bool, state: &State) {
    CTX.with(|c| {
        *c.borrow_mut() = Ctx {
            tool,
            detail: detail_focused,
            prefs: state.prefs(tool),
            opts: state.opts.clone(),
            strip: None,
            divider: None,
            aside_user: state.aside,
            used: None,
            arranged: None,
        };
    });
}

/// The default list share of the split drawn last, if the tool has panes.
pub fn last_split() -> Option<u16> {
    CTX.with(|c| c.borrow().used)
}

/// How the last split of the tool was arranged.
pub fn last_mode() -> Option<Mode> {
    CTX.with(|c| c.borrow().arranged)
}

/// The strip a tabs-mode split asked for in this frame (drawn once).
pub fn take_strip() -> Option<Rect> {
    CTX.with(|c| c.borrow_mut().strip.take())
}

/// The list share in percent: the user's (`<C-w><`/`>`), the option's, or
/// the tool's default.
pub fn ratio(default: u16) -> u16 {
    CTX.with(|c| {
        let c = c.borrow();
        c.prefs
            .ratio
            .or(c.opts.tools.get(c.tool).and_then(|t| t.ratio))
            .unwrap_or(default)
            .clamp(10, 90)
    })
}

/// Arrangement of a split of `area`.
pub fn mode(area: Rect) -> Mode {
    CTX.with(|c| {
        let c = c.borrow();
        if c.prefs.maximized {
            return Mode::Maximized;
        }
        if area.width >= c.opts.narrow {
            return Mode::Side;
        }
        match c.opts.stack {
            Stack::Split => Mode::Stacked,
            Stack::Tabs => Mode::Tabs,
            Stack::Auto if area.height < c.opts.tabs_below => Mode::Tabs,
            Stack::Auto => Mode::Stacked,
        }
    })
}

fn focus_detail() -> bool {
    CTX.with(|c| c.borrow().detail)
}

fn grow() -> u16 {
    CTX.with(|c| c.borrow().opts.focus_grow)
}

/// An empty area at the corner of `area`: a pane that is not shown.
fn hidden(area: Rect) -> Rect {
    Rect::new(area.x, area.y, 0, 0)
}

/// A list and its detail: side by side on wide terminals (the list gets
/// `default_pct`, adjusted by the user and the focus), stacked or as tabs on
/// narrow ones, or only the focused pane when maximised.
pub fn split(area: Rect, default_pct: u16) -> (Rect, Rect) {
    let detail = focus_detail();
    let m = mode(area);
    CTX.with(|c| {
        let mut c = c.borrow_mut();
        c.used = Some(default_pct);
        c.arranged = Some(m);
    });
    match m {
        Mode::Maximized => {
            if detail {
                (hidden(area), area)
            } else {
                (area, hidden(area))
            }
        }
        Mode::Tabs => {
            let [strip, rest] =
                Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
            CTX.with(|c| c.borrow_mut().strip = Some(strip));
            if detail {
                (hidden(rest), rest)
            } else {
                (rest, hidden(rest))
            }
        }
        Mode::Stacked => {
            // The list keeps its share of the height, the focus moves it.
            let base = ratio(default_pct).clamp(25, 60);
            let pct = shift(base, detail);
            let [a, b] = Layout::vertical([
                Constraint::Percentage(pct),
                Constraint::Percentage(100 - pct),
            ])
            .spacing(1)
            .areas(area);
            set_divider(Divider {
                area,
                line: Rect::new(area.x, a.bottom(), area.width, 1),
                stacked: true,
            });
            (a, b)
        }
        Mode::Side => {
            let pct = shift(ratio(default_pct), detail);
            let [a, b] = Layout::horizontal([
                Constraint::Percentage(pct),
                Constraint::Percentage(100 - pct),
            ])
            .spacing(1)
            .areas(area);
            set_divider(Divider {
                area,
                line: Rect::new(a.right(), area.y, 1, area.height),
                stacked: false,
            });
            (a, b)
        }
    }
}

fn set_divider(d: Divider) {
    CTX.with(|c| c.borrow_mut().divider = Some(d));
}

/// The list share with the focus taken into account.
fn shift(pct: u16, detail_focused: bool) -> u16 {
    let g = grow();
    if detail_focused {
        pct.saturating_sub(g).max(10)
    } else {
        (pct + g / 2).min(90)
    }
}

/// A column of panels and a main pane (Git): like [`split`] side by side;
/// `None` on narrow terminals, where the tool shows one panel instead.
pub fn columns(area: Rect, default_pct: u16) -> Option<(Rect, Rect)> {
    match mode(area) {
        Mode::Side | Mode::Maximized => Some(split(area, default_pct)),
        Mode::Stacked | Mode::Tabs => None,
    }
}

/// Width of the sidebar as a column of icons (with its border).
pub const RAIL_W: u16 = 5;

/// Whether a panel of the current tool is folded (Git: `stash` …).
pub fn folded(panel: &str) -> bool {
    CTX.with(|c| c.borrow().prefs.folded.iter().any(|f| f == panel))
}

/// Width of the keys column on very wide terminals.
pub const ASIDE_W: u16 = 34;

/// The body without the keys column, and the column if it shows.
pub fn aside(body: Rect) -> (Rect, Option<Rect>) {
    let show = CTX.with(|c| {
        let c = c.borrow();
        let opt = c
            .opts
            .tools
            .get(c.tool)
            .and_then(|t| t.aside)
            .unwrap_or(c.opts.aside);
        let on = c.aside_user.unwrap_or(opt);
        // Switched on by hand: as soon as it fits.
        let min = if c.aside_user == Some(true) {
            ASIDE_W * 3
        } else {
            c.opts.aside_min.max(ASIDE_W * 3)
        };
        on && !c.prefs.maximized && c.tool != "start" && body.width >= min
    });
    if !show {
        return (body, None);
    }
    let [main, side] = Layout::horizontal([Constraint::Min(1), Constraint::Length(ASIDE_W)])
        .spacing(1)
        .areas(body);
    (main, Some(side))
}

// ---------------------------------------------------------------- window keys

/// What a window key does; see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win {
    Left,
    Down,
    Up,
    Right,
    Next,
    Grow,
    Shrink,
    Equal,
    Only,
    Zen,
    /// The sidebar: expanded ↔ icons (`<C-b>`).
    Sidebar,
    /// The sidebar: expanded → icons → hidden (`<C-w>b`).
    SidebarCycle,
    /// The keyboard into the sidebar (`<C-w>e`).
    Explorer,
    /// Fold / unfold the focused panel (`<C-w>c`).
    Fold,
    /// The Keys column on / off (`<C-w>a`).
    Aside,
}

impl Win {
    /// From an action name (`win.left` …).
    pub fn from_action(name: &str) -> Option<Win> {
        Some(match name.strip_prefix("win.")? {
            "left" => Win::Left,
            "down" => Win::Down,
            "up" => Win::Up,
            "right" => Win::Right,
            "next" => Win::Next,
            "grow" => Win::Grow,
            "shrink" => Win::Shrink,
            "equal" => Win::Equal,
            "only" => Win::Only,
            "zen" => Win::Zen,
            "sidebar" => Win::Sidebar,
            "sidebar_cycle" => Win::SidebarCycle,
            "explorer" => Win::Explorer,
            "fold" => Win::Fold,
            "aside" => Win::Aside,
            _ => return None,
        })
    }
}

/// Step of `<C-w><` / `<C-w>>` in percent points.
pub const STEP: u16 = 5;

/// Applies a size key for `tool` whose list has `default` percent; returns a
/// line for a notice.
pub fn resize(state: &mut State, tool: &str, default: u16, detail_focused: bool, w: Win) -> String {
    let opt = state.opts.tools.get(tool).and_then(|t| t.ratio);
    match w {
        Win::Grow | Win::Shrink => {
            let cur = state.prefs(tool).ratio.or(opt).unwrap_or(default);
            // The focused pane grows: the list share rises with the list focused.
            let up = (w == Win::Grow) != detail_focused;
            let new = if up {
                cur + STEP
            } else {
                cur.saturating_sub(STEP)
            }
            .clamp(15, 85);
            state.update(tool, |p| p.ratio = Some(new));
            format!("list {new}% · detail {}%", 100 - new)
        }
        Win::Equal => {
            state.update(tool, |p| *p = Prefs::default());
            state.sidebar = None;
            state.save();
            "layout reset".into()
        }
        Win::Only => {
            let mut on = false;
            state.update(tool, |p| {
                p.maximized = !p.maximized;
                on = p.maximized;
            });
            if on {
                "pane maximised – <C-w>o restores".into()
            } else {
                "panes restored".into()
            }
        }
        Win::Zen => {
            state.zen = !state.zen;
            state.save();
            if state.zen {
                "zen – <C-w>z shows the bars".into()
            } else {
                "bars shown".into()
            }
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(detail: bool, prefs: Prefs, opts: Opts) {
        let mut st = State {
            opts,
            ..Default::default()
        };
        if prefs != Prefs::default() {
            st.tools.insert("t".into(), prefs);
        }
        begin("t", detail, &st);
    }

    #[test]
    fn breakpoints_and_focus() {
        ctx(false, Prefs::default(), Opts::default());
        let wide = Rect::new(0, 0, 200, 40);
        let (l, d) = split(wide, 40);
        assert_eq!(mode(wide), Mode::Side);
        assert!(
            l.width < d.width && l.height == 40 && d.x > l.x,
            "{l:?} {d:?}"
        );
        // The focused detail grows.
        let lw = l.width;
        ctx(true, Prefs::default(), Opts::default());
        let (l2, _) = split(wide, 40);
        assert!(l2.width < lw, "{} < {lw}", l2.width);
        // Narrow and tall: stacked; narrow and low: tabs with a strip.
        let tall = Rect::new(0, 0, 80, 40);
        assert_eq!(mode(tall), Mode::Stacked);
        let (l, d) = split(tall, 40);
        assert!(l.y < d.y && l.width == 80);
        let low = Rect::new(0, 0, 80, 18);
        assert_eq!(mode(low), Mode::Tabs);
        let (l, d) = split(low, 40);
        assert_eq!((l.height, d.height), (0, 17));
        assert_eq!(take_strip(), Some(Rect::new(0, 0, 80, 1)));
        assert_eq!(take_strip(), None);
        // Maximised: the focused pane alone.
        ctx(
            false,
            Prefs {
                maximized: true,
                ..Default::default()
            },
            Opts::default(),
        );
        let (l, d) = split(wide, 40);
        assert_eq!((l, d.area()), (wide, 0));
        ctx(false, Prefs::default(), Opts::default());
        assert!(columns(Rect::new(0, 0, 80, 40), 40).is_none());
    }

    #[test]
    fn ratio_sources() {
        let mut opts = Opts::default();
        opts.tools.insert(
            "t".into(),
            ToolOpts {
                ratio: Some(30),
                aside: None,
            },
        );
        ctx(false, Prefs::default(), opts.clone());
        assert_eq!(ratio(50), 30);
        ctx(
            false,
            Prefs {
                ratio: Some(70),
                ..Default::default()
            },
            opts,
        );
        assert_eq!(ratio(50), 70);
        ctx(false, Prefs::default(), Opts::default());
        assert_eq!(ratio(50), 50);
    }

    #[test]
    fn sidebar_shapes() {
        let mut st = State::default();
        assert_eq!(
            [200, 120, 80].map(|w| st.sidebar_at(w, false)),
            [Sidebar::Expanded, Sidebar::Rail, Sidebar::Hidden]
        );
        // Peeking (keyboard in the tree) shows it expanded where it fits, icons otherwise.
        assert_eq!(st.sidebar_at(80, true), Sidebar::Expanded);
        assert_eq!(st.sidebar_at(60, true), Sidebar::Rail);
        st.set_sidebar(Sidebar::Expanded);
        assert_eq!(st.sidebar_at(100, false), Sidebar::Expanded);
        st.zen = true;
        assert_eq!(st.sidebar_at(200, false), Sidebar::Hidden);
        assert_eq!(st.sidebar_width(Sidebar::Rail), RAIL_W);
        // Groups toggle against their default; <C-w>= returns to auto.
        assert!(st.group_folded("More", true) && !st.group_folded("System", false));
        st.toggle_group("More");
        assert!(!st.group_folded("More", true));
        resize(&mut st, "git", 40, false, Win::Equal);
        assert_eq!(st.sidebar, None);
    }

    #[test]
    fn window_keys() {
        let mut st = State::default();
        assert_eq!(
            resize(&mut st, "git", 40, false, Win::Grow),
            "list 45% · detail 55%"
        );
        // With the detail focused, growing it shrinks the list.
        resize(&mut st, "git", 40, true, Win::Grow);
        resize(&mut st, "git", 40, true, Win::Grow);
        assert_eq!(st.prefs("git").ratio, Some(35));
        for _ in 0..20 {
            resize(&mut st, "git", 40, false, Win::Shrink);
        }
        assert_eq!(st.prefs("git").ratio, Some(15));
        resize(&mut st, "git", 40, false, Win::Only);
        assert!(st.prefs("git").maximized);
        resize(&mut st, "git", 40, false, Win::Equal);
        assert_eq!(st.prefs("git"), Prefs::default());
        assert!(st.tools.is_empty());
        resize(&mut st, "git", 40, false, Win::Zen);
        assert!(st.zen);
        assert_eq!(Win::from_action("win.only"), Some(Win::Only));
        assert_eq!(Win::from_action("move.down"), None);
    }

    #[test]
    fn preferences_are_kept() {
        let dir = std::env::temp_dir().join(format!("devcmd-layout-prefs-{}", std::process::id()));
        let file = dir.join("layout.json");
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = State::load(Some(file.clone()));
        resize(&mut st, "docker", 55, false, Win::Grow);
        resize(&mut st, "run", 36, false, Win::Only);
        let back = State::load(Some(file));
        assert_eq!(back.prefs("docker").ratio, Some(60));
        assert!(back.prefs("run").maximized && !back.zen);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn options() {
        let mut m = BTreeMap::new();
        for (k, v) in [
            ("focus_grow", "0"),
            ("stack", "tabs"),
            ("aside", "false"),
            ("tools.git.ratio", "45"),
            ("tools.run.aside", "true"),
            ("narrow", "x"),
            ("bogus", "1"),
            ("tools.git.size", "1"),
            ("sidebar", "rail"),
            ("sidebar_width", "30"),
            ("rail_min", "3"),
        ] {
            m.insert(k.to_string(), v.to_string());
        }
        let (o, w) = Opts::parse(&m);
        assert_eq!(
            (o.focus_grow, o.stack, o.aside, o.narrow),
            (0, Stack::Tabs, false, 100)
        );
        assert_eq!(o.tools["git"].ratio, Some(45));
        assert_eq!(
            (o.sidebar, o.sidebar_width, o.rail_min),
            (Sidebar::Rail, 30, 3)
        );
        assert_eq!(o.tools["run"].aside, Some(true));
        assert_eq!(w.len(), 3, "{w:?}");
        let t: BTreeMap<String, toml::Value> =
            toml::from_str("ratio = 3\n[tools.git]\nratio = 40\naside = false\n").unwrap();
        let flat = flatten_toml(&t);
        assert_eq!(flat["tools.git.ratio"], "40");
        assert_eq!(flat["tools.git.aside"], "false");
        assert_eq!(flat["ratio"], "3");
    }
}
