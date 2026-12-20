//! Action panels: tools that are a list of devcmd actions next to the output
//! of a status command – Build cache (`devcmd cache`) and Updates
//! (`devcmd update`). Each action is a table row: what it runs, whether it
//! needs a device, a confirmation, and where its output goes.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::tui::theme::{self as th, ACCENT, GREEN, OVERLAY, RED, TEXT, YELLOW};
use crate::tui::ui;

/// Where an action's output goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// In the background; a toast, then the status is read again.
    Bg,
    /// Its output replaces the status in the detail pane.
    Show,
    /// A Run entry with live output.
    Run,
}

#[derive(Clone, Copy)]
pub enum Dev {
    None,
    /// The device is the last argument (`off`: the first choice).
    Arg(Option<(&'static str, &'static str)>),
}

pub struct Act {
    pub key: char,
    pub hint: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
    pub args: &'static [&'static str],
    pub dev: Dev,
    /// Asks first (red when it deletes something).
    pub confirm: Option<(&'static str, bool)>,
    pub mode: Mode,
}

pub struct Panel {
    pub title: &'static str,
    /// Its output is the detail pane.
    pub status: &'static [&'static str],
    pub acts: &'static [Act],
}

const fn act(
    key: char,
    hint: &'static str,
    label: &'static str,
    detail: &'static str,
    args: &'static [&'static str],
    mode: Mode,
) -> Act {
    Act {
        key,
        hint,
        label,
        detail,
        args,
        dev: Dev::None,
        confirm: None,
        mode,
    }
}

pub static CACHE: Panel = Panel {
    title: "Build cache",
    status: &["cache", "status"],
    acts: &[
        act(
            's',
            "status",
            "Status",
            "where the cache is: sccache, Go, Gradle, Bazel – size and hits",
            &["cache", "status"],
            Mode::Show,
        ),
        Act {
            confirm: Some((
                "Keep the shared build cache on this device for all paired devices?",
                false,
            )),
            ..act(
                'h',
                "host",
                "Host it here",
                "keep the shared cache on this device for all paired devices",
                &["cache", "host", "on"],
                Mode::Bg,
            )
        },
        Act {
            confirm: Some((
                "Stop hosting the build cache here? Devices that use it build without it.",
                false,
            )),
            ..act(
                'H',
                "stop hosting",
                "Stop hosting",
                "devices that use it build without it",
                &["cache", "host", "off"],
                Mode::Bg,
            )
        },
        Act {
            dev: Dev::Arg(Some(("off", "builds here use no shared cache"))),
            ..act(
                'u',
                "use device",
                "Use a device's cache",
                "builds here use the cache of a paired device (or off)",
                &["cache", "use"],
                Mode::Bg,
            )
        },
        Act {
            confirm: Some((
                "Empty the build cache on this device? Builds fill it again.",
                true,
            )),
            ..act(
                'c',
                "clear",
                "Clear",
                "empty the cache on this device",
                &["cache", "clear"],
                Mode::Bg,
            )
        },
        act(
            'e',
            "env",
            "Shell lines",
            "lines to use the cache in your own shell (sccache, Go, Bazel)",
            &["cache", "env"],
            Mode::Show,
        ),
    ],
};

pub static UPDATES: Panel = Panel {
    title: "Updates",
    status: &["update", "--check"],
    acts: &[
        act(
            'c',
            "check",
            "Check versions",
            "this and every paired device against the latest release",
            &["update", "--check"],
            Mode::Show,
        ),
        Act {
            confirm: Some(("Update devcmd on this device to the latest release?", false)),
            ..act(
                'u',
                "update here",
                "Update this device",
                "install the latest release here (the service restarts)",
                &["update"],
                Mode::Run,
            )
        },
        Act {
            confirm: Some((
                "Update devcmd here and on every paired device that is online? They restart their service; the result table shows the version of each.",
                false,
            )),
            ..act(
                'U',
                "update all",
                "Update all devices",
                "here and every paired device, with the result table",
                &["update", "--all"],
                Mode::Run,
            )
        },
    ],
};

/// The output shown per panel.
#[derive(Default)]
pub struct PanelState {
    pub pane: Pane,
    pub lines: Vec<String>,
    /// What the detail shows (`devcmd cache status`).
    pub shown: String,
    pub loading: bool,
}

#[derive(Default)]
pub struct PanelsState {
    pub cache: PanelState,
    pub updates: PanelState,
}

fn panel(tab: Tab) -> &'static Panel {
    if tab == Tab::Updates {
        &UPDATES
    } else {
        &CACHE
    }
}

fn state(app: &mut App, tab: Tab) -> &mut PanelState {
    if tab == Tab::Updates {
        &mut app.panels.updates
    } else {
        &mut app.panels.cache
    }
}

/// Colours ✓ / ! / ✗ lines of devcmd's output.
pub fn output_line(l: &str) -> Line<'static> {
    let t = l.trim_start();
    let color = if t.starts_with('✓') || t.starts_with('●') && t.contains("up to date") {
        GREEN
    } else if t.starts_with('✗') || t.starts_with("error") {
        RED
    } else if t.starts_with('!') || t.starts_with('●') || t.starts_with('○') {
        YELLOW
    } else {
        TEXT
    };
    Line::styled(l.to_string(), Style::new().fg(color))
}

impl App {
    fn panel_run(&mut self, tab: Tab, args: Vec<String>, shown: String) {
        let st = state(self, tab);
        st.loading = true;
        st.shown = shown;
        let then: fn(&mut App, Result<String, String>) = if tab == Tab::Updates {
            |a, r| a.panel_loaded(Tab::Updates, r)
        } else {
            |a, r| a.panel_loaded(Tab::Cache, r)
        };
        self.devcmd_bg(&format!("devcmd {}", args.join(" ")), args, then);
        panel_detail(self, tab);
    }

    fn panel_loaded(&mut self, tab: Tab, r: Result<String, String>) {
        let st = state(self, tab);
        st.loading = false;
        st.lines = match r {
            Ok(t) => t.lines().map(str::to_string).collect(),
            Err(e) => e.lines().map(|l| format!("✗ {l}")).collect(),
        };
        if self.tab == tab {
            panel_detail(self, tab);
        }
    }

    fn panel_status(&mut self, tab: Tab) {
        let p = panel(tab);
        self.panel_run(
            tab,
            p.status.iter().map(|s| s.to_string()).collect(),
            format!("devcmd {}", p.status.join(" ")),
        );
    }

    fn panel_act(&mut self, tab: Tab, i: usize) {
        let Some(a) = panel(tab).acts.get(i) else {
            return;
        };
        match a.dev {
            Dev::Arg(first) => {
                let firsts: Vec<(&str, &str, &str)> =
                    first.map(|(v, d)| vec![(v, d, v)]).unwrap_or_default();
                let items = self.device_items(&firsts);
                if items.is_empty() {
                    return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
                }
                self.ask_pick(&format!("{} – device", a.label), items, move |app, v| {
                    app.panel_go(tab, i, Some(v))
                });
            }
            Dev::None => self.panel_go(tab, i, None),
        }
    }

    fn panel_go(&mut self, tab: Tab, i: usize, device: Option<String>) {
        let Some(a) = panel(tab).acts.get(i) else {
            return;
        };
        let mut args: Vec<String> = a.args.iter().map(|s| s.to_string()).collect();
        args.extend(device);
        let run = move |app: &mut App| match a.mode {
            Mode::Show => app.panel_run(tab, args.clone(), format!("devcmd {}", args.join(" "))),
            Mode::Run => app.run_devcmd(a.label.to_string(), args, false),
            Mode::Bg => app.devcmd_bg(
                a.label,
                args,
                if tab == Tab::Updates {
                    |a, r| a.panel_done(Tab::Updates, r)
                } else {
                    |a, r| a.panel_done(Tab::Cache, r)
                },
            ),
        };
        match a.confirm {
            Some((msg, danger)) => self.ask_yes(a.label, msg, danger, run),
            None => run(self),
        }
    }

    fn panel_done(&mut self, tab: Tab, r: Result<String, String>) {
        match r {
            Ok(out) => self.toast(Level::Success, super::form::summary(&out)),
            Err(e) => self.show_error(&e),
        }
        self.panel_status(tab);
    }
}

fn panel_detail(app: &mut App, tab: Tab) {
    let st = state(app, tab);
    let mut lines: Vec<Line> = st.lines.iter().map(|l| output_line(l)).collect();
    if lines.is_empty() {
        lines.push(Line::styled(
            if st.loading {
                "Asking …"
            } else {
                "R reads it again"
            },
            th::subtle(),
        ));
    }
    let title = format!("{}{}", st.shown, if st.loading { " · …" } else { "" });
    let key = format!("panel:{title}");
    let scroll = if app.detail.key == key {
        app.detail.scroll
    } else {
        0
    };
    app.detail = Detail {
        key,
        title,
        lines,
        scroll,
        height: app.detail.height,
        ..Default::default()
    };
}

fn open(app: &mut App, tab: Tab) {
    let n = panel(tab).acts.len();
    state(app, tab).pane.set_len(n);
    if state(app, tab).lines.is_empty() && !state(app, tab).loading {
        app.panel_status(tab);
    } else {
        panel_detail(app, tab);
    }
}

fn key(app: &mut App, tab: Tab, key: KeyEvent) {
    let p = panel(tab);
    match key.code {
        KeyCode::Enter => {
            let i = state(app, tab).pane.selected();
            app.panel_act(tab, i);
        }
        KeyCode::Char(c) => {
            if let Some(i) = p.acts.iter().position(|a| a.key == c) {
                state(app, tab).pane.select(i);
                app.panel_act(tab, i);
            }
        }
        _ => {}
    }
}

fn hints(tab: Tab) -> Vec<Hint> {
    let mut h = vec![hint("⏎", "run", KeyCode::Enter)];
    for a in panel(tab).acts {
        h.push(Hint {
            key: a.hint_key(),
            label: a.hint,
            code: KeyCode::Char(a.key),
            mods: ratatui::crossterm::event::KeyModifiers::NONE,
        });
    }
    h
}

impl Act {
    /// The key as text for the footer.
    fn hint_key(&self) -> &'static str {
        const KEYS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        KEYS.find(self.key).map(|i| &KEYS[i..i + 1]).unwrap_or("?")
    }
}

fn draw(f: &mut Frame, app: &mut App, area: Rect, tab: Tab) {
    let p = panel(tab);
    let (list_area, detail_area) = ui::split(area, 38);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = p
        .acts
        .iter()
        .map(|a| {
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{} ", a.key), th::bold(ACCENT)),
                    Span::styled(
                        a.label,
                        th::bold(if a.confirm.is_some_and(|c| c.1) {
                            RED
                        } else {
                            TEXT
                        }),
                    ),
                ]),
                Line::styled(format!("  {}", a.detail), Style::new().fg(OVERLAY)),
            ])
        })
        .collect();
    let block = ui::pane_block(ui::title_line(p.title, None, focused), focused);
    ui::render_list(
        f,
        app,
        ListId::Tool(tab),
        list_area,
        block,
        items,
        focused,
        "",
    );
    ui::draw_detail(f, app, detail_area);
}

// The `tools::View` functions of both panels.
pub fn cache_draw(f: &mut Frame, app: &mut App, area: Rect) {
    draw(f, app, area, Tab::Cache)
}
pub fn cache_key(app: &mut App, k: KeyEvent) {
    key(app, Tab::Cache, k)
}
pub fn cache_hints(_: &App) -> Vec<Hint> {
    hints(Tab::Cache)
}
pub fn cache_open(app: &mut App) {
    open(app, Tab::Cache)
}
pub fn cache_detail(app: &mut App, _: bool) {
    panel_detail(app, Tab::Cache)
}
pub fn cache_refresh(app: &mut App) {
    app.panel_status(Tab::Cache)
}
pub fn updates_draw(f: &mut Frame, app: &mut App, area: Rect) {
    draw(f, app, area, Tab::Updates)
}
pub fn updates_key(app: &mut App, k: KeyEvent) {
    key(app, Tab::Updates, k)
}
pub fn updates_hints(_: &App) -> Vec<Hint> {
    hints(Tab::Updates)
}
pub fn updates_open(app: &mut App) {
    open(app, Tab::Updates)
}
pub fn updates_detail(app: &mut App, _: bool) {
    panel_detail(app, Tab::Updates)
}
pub fn updates_refresh(app: &mut App) {
    app.panel_status(Tab::Updates)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_are_valid_commands() {
        for p in [&CACHE, &UPDATES] {
            let mut keys = std::collections::HashSet::new();
            for a in p.acts {
                assert!(keys.insert(a.key), "{}: key {} twice", p.title, a.key);
                assert_eq!(a.hint_key().chars().next(), Some(a.key));
                let mut args: Vec<&str> = a.args.to_vec();
                if matches!(a.dev, Dev::Arg(_)) {
                    args.push("mac");
                }
                let argv = std::iter::once("devcmd").chain(args.iter().copied());
                use clap::CommandFactory;
                assert!(
                    crate::Cli::command().try_get_matches_from(argv).is_ok(),
                    "{args:?}"
                );
            }
        }
        assert_eq!(output_line("✓ fine").style.fg, Some(GREEN));
        assert_eq!(output_line("  ! warn").style.fg, Some(YELLOW));
    }
}
