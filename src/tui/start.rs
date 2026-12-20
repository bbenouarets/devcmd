//! Start screen (like Neovim's alpha / dashboard): the devcmd logo, quick
//! actions with their keys, the recently opened repositories, the devices at
//! a glance and the version with the startup time.
//!
//! Shown when the TUI starts (`[tui] startscreen`, `devcmd.o.startscreen`);
//! init.lua changes header, buttons and footer with `devcmd.startscreen.set`.
//! Button keys win over other mappings while it is shown (`App::feed_key`),
//! `1`–`9` open a recent repository. Recent repositories are kept in
//! `<state dir>/devcmd/recent-repos` (the last ten opened in the TUI).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use mlua::RegistryKey;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::*;
use crate::tui::keymap::{self, Key};
use crate::tui::theme::{self as th, ACCENT, GREEN, MAUVE, OVERLAY, TEAL};

/// How many repositories are remembered.
const RECENT: usize = 10;

/// What a button does.
#[derive(Clone)]
pub enum Act {
    /// An action, `tool.open:<id>`, a user command, or `start.recent` / `start.config`.
    Action(String),
    /// A Lua function (init.lua).
    Lua(Rc<RegistryKey>),
}

#[derive(Clone)]
pub struct Button {
    pub key: Key,
    pub icon: String,
    pub desc: String,
    pub act: Act,
}

/// The footer of `devcmd.startscreen.set`.
#[derive(Clone)]
pub enum Footer {
    Lines(Vec<String>),
    Lua(Rc<RegistryKey>),
}

/// What init.lua set (`None`: the default).
#[derive(Clone, Default)]
pub struct Custom {
    pub header: Option<Vec<String>>,
    pub buttons: Option<Vec<Button>>,
    pub footer: Option<Footer>,
}

#[derive(Default)]
pub struct StartState {
    pub pane: Pane,
    /// Recently opened repositories, newest first.
    pub recent: Vec<PathBuf>,
    /// Where `recent` is kept; `None`: not kept (tests).
    pub recent_file: Option<PathBuf>,
    pub custom: Custom,
    /// The footer function's last lines.
    pub footer: Vec<String>,
    /// From starting the TUI to its first frame.
    pub startup: Option<Duration>,
}

/// `<state dir>/devcmd/recent-repos` (`$XDG_STATE_HOME`, else the data dir).
pub fn recent_file() -> Option<PathBuf> {
    Some(
        dirs::state_dir()
            .or_else(dirs::data_dir)?
            .join("devcmd")
            .join("recent-repos"),
    )
}

/// Reads the list (one path per line; missing ones are left out).
pub fn load_recent(file: &Path) -> Vec<PathBuf> {
    let mut list = Vec::new();
    for p in std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .filter(|p| p.join(".git").exists())
    {
        let p = resolved(&p);
        if !list.contains(&p) && list.len() < RECENT {
            list.push(p);
        }
    }
    list
}

/// One spelling per repository (macOS: `/var` is `/private/var`).
fn resolved(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `path` first, without duplicates, at most `RECENT`.
pub fn push_recent(list: &mut Vec<PathBuf>, path: &Path) {
    let path = resolved(path);
    list.retain(|p| *p != path);
    list.insert(0, path);
    list.truncate(RECENT);
}

/// The built-in buttons: key, Nerd Font icon, Unicode icon, text, action.
const DEFAULTS: [(&str, &str, &str, &str, &str); 8] = [
    ("f", "\u{f002}", "⌕", "Find a repository", "tool.open:repos"),
    ("r", "\u{f1da}", "↺", "Recent repositories", "start.recent"),
    ("g", "\u{f1d3}", "±", "Git", "tool.open:git"),
    ("d", "\u{f108}", "⌂", "Devices", "tool.open:devices"),
    ("t", "\u{f0e7}", "✦", "T3 Code", "tool.open:t3"),
    ("p", "\u{f1e6}", "⧉", "Plugins", "tool.open:plugins"),
    (
        "c",
        "\u{f013}",
        "⚙",
        "Configuration (init.lua)",
        "start.config",
    ),
    ("q", "\u{f011}", "×", "Quit", "quit"),
];

fn char_key(k: &str) -> Key {
    Key::new(
        KeyCode::Char(k.chars().next().unwrap_or(' ')),
        KeyModifiers::NONE,
    )
}

/// The buttons shown: init.lua's or the defaults; tools that are not
/// registered (e.g. without the plugin explorer) are left out.
pub fn buttons(app: &App) -> Vec<Button> {
    let list = app.start.custom.buttons.clone().unwrap_or_else(|| {
        DEFAULTS
            .iter()
            .map(|(k, nerd, uni, desc, action)| Button {
                key: char_key(k),
                icon: th::icon(nerd, uni, "").to_string(),
                desc: desc.to_string(),
                act: Act::Action(action.to_string()),
            })
            .collect()
    });
    list.into_iter().filter(|b| !matches!(&b.act, Act::Action(a) if a.strip_prefix("tool.open:").is_some_and(|id| crate::tui::tools::find(id).is_none()))).collect()
}

/// Selectable rows: buttons, then recent repositories.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Row {
    Button(usize),
    Repo(usize),
}

fn rows(app: &App) -> Vec<Row> {
    let n = buttons(app).len();
    (0..n)
        .map(Row::Button)
        .chain((0..app.start.recent.len().min(9)).map(Row::Repo))
        .collect()
}

impl App {
    /// After init.lua, before the first frame: recent repositories, the
    /// current one remembered, and the start screen if enabled.
    pub fn start_init(&mut self, file: Option<PathBuf>, startup: Duration) {
        if let Some(f) = &file {
            self.start.recent = load_recent(f);
        }
        self.start.recent_file = file;
        self.start.startup = Some(startup);
        if let Some(r) = self.repo.clone() {
            self.remember_repo(&r);
        }
        if self.effective_tui().startscreen.unwrap_or(true) {
            self.set_tab(Tab::Start);
            // Inside a repository ⏎ opens Git.
            if self.repo.is_some()
                && let Some(i) = buttons(self)
                    .iter()
                    .position(|b| matches!(&b.act, Act::Action(a) if a == "tool.open:git"))
            {
                self.start.pane.select(i);
            }
        }
    }

    /// Adds a repository to the recent list (and its file).
    pub fn remember_repo(&mut self, path: &Path) {
        push_recent(&mut self.start.recent, path);
        if let Some(f) = &self.start.recent_file {
            let text: String = self
                .start
                .recent
                .iter()
                .map(|p| format!("{}\n", p.display()))
                .collect();
            let _ = std::fs::create_dir_all(f.parent().unwrap_or(Path::new(".")))
                .and_then(|_| std::fs::write(f, text));
        }
    }

    fn start_button(&mut self, b: Button) {
        match b.act {
            Act::Lua(f) => self.run_lua_mapping(&f),
            Act::Action(a) => match a.as_str() {
                "start.recent" => self.start_recent(),
                "start.config" => self.start_config(),
                _ => self.run_action(&a),
            },
        }
    }

    fn start_row(&mut self, row: Row) {
        match row {
            Row::Button(i) => {
                if let Some(b) = buttons(self).get(i).cloned() {
                    self.start_button(b);
                }
            }
            Row::Repo(i) => self.start_open_repo(i),
        }
    }

    fn start_open_repo(&mut self, i: usize) {
        let Some(p) = self.start.recent.get(i).cloned() else {
            return;
        };
        if !p.join(".git").exists() {
            return self.toast(Level::Error, format!("{} is gone", p.display()));
        }
        self.switch_repo(p);
    }

    /// `r`: pick one of the recent repositories.
    fn start_recent(&mut self) {
        let items: Vec<PickItem> = self
            .start
            .recent
            .iter()
            .enumerate()
            .map(|(i, p)| {
                PickItem::new(
                    short_path(p),
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    i.to_string(),
                )
            })
            .collect();
        if items.is_empty() {
            return self.toast(Level::Info, "No recent repositories yet – f finds one");
        }
        self.ask_pick("Recent repositories", items, |app, v| {
            app.start_open_repo(v.parse().unwrap_or(0))
        });
    }

    /// `c`: init.lua in the built-in editor (created from the starter first).
    fn start_config(&mut self) {
        let dir = self.lua_dir.clone().unwrap_or_else(crate::tui::config_dir);
        let path = dir.join("init.lua");
        if path.exists() {
            return self.edit_file(path);
        }
        self.ask_yes(
            "Create init.lua",
            &format!(
                "{} does not exist yet. Create it from the commented starter?",
                path.display()
            ),
            false,
            move |app| match std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(&path, lua::starter()))
            {
                Ok(()) => app.edit_file(path),
                Err(e) => app.toast(Level::Error, format!("{}: {e}", path.display())),
            },
        );
    }

    /// The footer function of init.lua, called when the screen opens.
    fn start_footer(&mut self) {
        let Some(Footer::Lua(f)) = self.start.custom.footer.clone() else {
            return;
        };
        let Some(rt) = &self.lua else { return };
        rt.sh.borrow_mut().ctx = self.lua_snapshot();
        let res = rt.call(&f, ());
        self.start.footer = match res {
            Ok(mlua::Value::String(s)) => s.to_string_lossy().lines().map(str::to_string).collect(),
            Ok(mlua::Value::Table(t)) => t
                .sequence_values::<String>()
                .filter_map(Result::ok)
                .collect(),
            Ok(_) => Vec::new(),
            Err(e) => vec![format!("footer: {e}")],
        };
        self.lua_drain();
    }
}

/// `~/x/y` for paths below home.
fn short_path(p: &Path) -> String {
    let s = p.display().to_string();
    match dirs::home_dir().map(|h| h.display().to_string()) {
        Some(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

/// Button keys and `1`–`9` (recent repositories); true if used.
pub fn capture(app: &mut App, key: KeyEvent) -> bool {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    let k = Key::of(key);
    if let Some(b) = buttons(app).into_iter().find(|b| b.key == k) {
        app.start_button(b);
        return true;
    }
    if let KeyCode::Char(c @ '1'..='9') = key.code {
        app.start_open_repo(c as usize - '1' as usize);
        return true;
    }
    false
}

/// ⏎ and the built-in actions when no button has their key.
pub fn key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            if let Some(r) = rows(app).get(app.start.pane.selected()).copied() {
                app.start_row(r);
            }
        }
        KeyCode::Char('r') => app.start_recent(),
        KeyCode::Char('c') => app.start_config(),
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let mut h = vec![hint("⏎", "open", KeyCode::Enter)];
    for b in buttons(app).iter().take(6) {
        // Hints need static text: the default buttons only.
        if let Some(d) = DEFAULTS
            .iter()
            .find(|d| char_key(d.0) == b.key && d.3 == b.desc)
        {
            h.push(hint(d.0, d.3, b.key.code));
        }
    }
    h
}

pub fn open(app: &mut App) {
    app.start.pane.set_len(rows(app).len());
    app.start_footer();
}

pub fn detail(_app: &mut App, _force: bool) {}

/// Click on a row: select it; a second click runs it.
pub fn click(app: &mut App, i: usize, double: bool) {
    let again = app.start.pane.selected() == i;
    app.start.pane.select(i);
    if (double || again)
        && let Some(r) = rows(app).get(i).copied()
    {
        app.start_row(r);
    }
}

/// The logo: Unicode box letters, or ASCII.
fn logo() -> Vec<&'static str> {
    if th::look().icons == th::Icons::Ascii {
        vec![
            r"     _                       _ ",
            r"  __| |_____ __ __ _ __  __| |",
            r" / _` / -_) V / _| '  \/ _` |",
            r" \__,_\___|\_/\__|_|_|_\__,_|",
        ]
    } else {
        vec![
            "╔╦╗╔═╗╦  ╦╔═╗╔╦╗╔╦╗",
            " ║║║╣ ╚╗╔╝║  ║║║ ║║",
            "═╩╝╚═╝ ╚╝ ╚═╝╩ ╩═╩╝",
        ]
    }
}

/// A header line with a left-to-right accent → mauve → teal gradient.
fn gradient(line: &str, width: usize) -> Line<'static> {
    let colors: [Color; 3] = [ACCENT, MAUVE, TEAL];
    let n = width.max(1);
    let spans: Vec<Span> = line
        .chars()
        .enumerate()
        .map(|(i, c)| {
            Span::styled(
                c.to_string(),
                Style::new()
                    .fg(colors[(i * colors.len() / n).min(colors.len() - 1)])
                    .add_modifier(Modifier::BOLD),
            )
        })
        .collect();
    Line::from(spans)
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let btns = buttons(app);
    let rows = rows(app);
    app.start.pane.set_len(rows.len());
    let sel = app.start.pane.selected();
    let width = 56u16.min(area.width.saturating_sub(2)).max(20);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let mut lines: Vec<(Line<'static>, Option<usize>)> = Vec::new();

    // Header, centred as a block.
    let header: Vec<String> = app
        .start
        .custom
        .header
        .clone()
        .unwrap_or_else(|| logo().into_iter().map(String::from).collect());
    let hw = header.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    for l in &header {
        let padded = format!("{l:<hw$}");
        lines.push((gradient(&padded, hw).alignment(Alignment::Center), None));
    }
    lines.push((Line::raw(""), None));
    let context = match &app.repo {
        Some(r) => Line::from(vec![
            Span::styled("in ", th::subtle()),
            Span::styled(short_path(r), th::bold(th::TEXT)),
            Span::styled(format!("  {}", app.status.branch), Style::new().fg(GREEN)),
        ]),
        None => Line::styled(
            format!("{} – not a git repository", short_path(&app.cwd)),
            th::subtle(),
        ),
    };
    lines.push((context.alignment(Alignment::Center), None));
    lines.push((Line::raw(""), None));

    // Buttons: icon, text, key at the right (dashboard-nvim style).
    let inner = width.saturating_sub(4) as usize;
    let row_line = |icon: &str, text: &str, key: &str, selected: bool| {
        let left = if icon.is_empty() {
            format!("  {text}")
        } else {
            format!("  {icon}  {text}")
        };
        let pad = inner.saturating_sub(Span::raw(left.as_str()).width() + key.chars().count());
        let base = if selected {
            th::selected()
        } else {
            Style::new()
        };
        Line::from(vec![
            Span::styled(left, base.fg(th::TEXT)),
            Span::styled(" ".repeat(pad), base),
            Span::styled(
                format!("{key}  "),
                base.fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
        ])
    };
    for (i, b) in btns.iter().enumerate() {
        let k = keymap::pretty(b.key);
        lines.push((row_line(&b.icon, &b.desc, &k, sel == i), Some(i)));
    }

    // Recent repositories.
    if !app.start.recent.is_empty() {
        lines.push((Line::raw(""), None));
        lines.push((Line::styled("  Recent repositories", th::bold(MAUVE)), None));
        for (i, p) in app.start.recent.iter().take(9).enumerate() {
            let row = btns.len() + i;
            let current = app.repo.as_deref() == Some(p.as_path());
            let mut l = row_line("", &short_path(p), &(i + 1).to_string(), sel == row);
            if current {
                l.spans[0].style = l.spans[0].style.fg(GREEN);
            }
            lines.push((l, Some(row)));
        }
    }

    // Devices at a glance, then the footer.
    lines.push((Line::raw(""), None));
    let paired: Vec<&ServerEntry> = app.servers.iter().filter(|s| s.paired()).collect();
    let online = paired.iter().filter(|s| s.online).count();
    let serving = if app.server_running() {
        "serving"
    } else {
        "not serving"
    };
    let devices = if paired.is_empty() {
        format!(
            "{} no paired devices yet · d → p pairs one · {serving}",
            th::icon("\u{f108}", "⌂", "")
        )
    } else {
        format!(
            "{} {} paired · {online} online · {serving}",
            th::icon("\u{f108}", "⌂", ""),
            paired.len()
        )
    };
    lines.push((
        Line::styled(devices.trim().to_string(), Style::new().fg(OVERLAY))
            .alignment(Alignment::Center),
        None,
    ));
    let mut foot = format!("devcmd v{}", env!("CARGO_PKG_VERSION"));
    if let Some(d) = app.start.startup {
        foot.push_str(&format!(" · started in {} ms", d.as_millis()));
    }
    lines.push((
        Line::styled(foot, th::subtle()).alignment(Alignment::Center),
        None,
    ));
    let custom = match &app.start.custom.footer {
        Some(Footer::Lines(l)) => l.clone(),
        Some(Footer::Lua(_)) => app.start.footer.clone(),
        None => Vec::new(),
    };
    for l in custom {
        lines.push((
            Line::styled(l, Style::new().fg(MAUVE).add_modifier(Modifier::ITALIC))
                .alignment(Alignment::Center),
            None,
        ));
    }

    let top = area.y + area.height.saturating_sub(lines.len() as u16) / 2;
    for (i, (line, row)) in lines.into_iter().enumerate() {
        let y = top + i as u16;
        if y >= area.bottom() {
            break;
        }
        let r = Rect::new(x, y, width, 1);
        f.render_widget(Paragraph::new(line), r);
        if let Some(row) = row {
            app.hits.push((r, Hit::Start(row)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_list() {
        let mut l = Vec::new();
        for i in 0..12 {
            push_recent(&mut l, Path::new(&format!("/r/{i}")));
        }
        push_recent(&mut l, Path::new("/r/5"));
        assert_eq!(l.len(), RECENT);
        assert_eq!(l[0], PathBuf::from("/r/5"));
        assert_eq!(l.iter().filter(|p| *p == Path::new("/r/5")).count(), 1);
    }
}
