//! Dotfiles tool: the synced dotfiles (`devcmd dotfiles`) – every file with
//! its machine-specific versions, the one used here and its sync state;
//! conflicts with their word diff; paths that are refused and why. Files open
//! in the built-in editor: `e` edits the file in home (the next round sends
//! it), `E` a version in the store. Add, remove, variants, sync and resolving
//! run the CLI in the background, so its checks apply unchanged.

use std::path::PathBuf;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;

use super::*;
use crate::dotfiles::{self as dots, FileState, Overview};
use crate::tui::theme::{
    self as th, ACCENT, GREEN, MAUVE, OVERLAY, PEACH, RED, SUBTLE, TEAL, TEXT, YELLOW,
};
use crate::tui::ui;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// Host, last sync, sharing.
    Info,
    Head(String),
    Conflict(usize),
    /// A synced folder (`.config/nvim/`).
    Folder(String),
    File(usize),
    Skipped(usize),
}

/// Where an edit is saved.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// The file below home.
    Home,
    /// A version in the store (`None`: the plain one).
    Store(Option<String>),
    /// Any file (init.lua from the start screen); esc returns to that tool.
    File(PathBuf, Tab),
}

pub struct Edit {
    pub rel: String,
    pub target: Target,
    pub editor: Editor,
    /// The text as loaded (unsaved changes = it differs).
    pub saved: String,
    pub home: PathBuf,
    pub store: PathBuf,
}

impl Edit {
    pub fn dirty(&self) -> bool {
        self.editor.text() != self.saved
    }

    fn title(&self) -> String {
        match &self.target {
            Target::Home => format!("~/{}", self.rel),
            Target::Store(None) => format!("~/{} · synced version (store)", self.rel),
            Target::Store(Some(v)) => format!("~/{} · version {v} (store)", self.rel),
            Target::File(p, _) => p.display().to_string(),
        }
    }

    /// Writes it where it belongs.
    pub fn save(&mut self, cfg: &Config) -> anyhow::Result<()> {
        let text = self.editor.text();
        match &self.target {
            Target::Home => dots::write_home(&self.home, &self.rel, text.as_bytes())?,
            Target::File(p, _) => std::fs::write(p, text.as_bytes())?,
            Target::Store(v) => {
                let ctx = dots::Ctx {
                    home: self.home.clone(),
                    store: self.store.clone(),
                    device: cfg.device_name(),
                    dev: dots::Device::this(cfg),
                    vault: None,
                };
                dots::write_store(&ctx, &self.rel, v.as_deref(), text.as_bytes())?
            }
        }
        self.saved = text;
        Ok(())
    }
}

#[derive(Default)]
pub struct DotState {
    pub pane: Pane,
    pub ov: Option<Overview>,
    pub rows: Vec<Row>,
    pub error: Option<String>,
    pub loading: bool,
    pub edit: Option<Edit>,
}

/// The list: summary, conflicts, every entry with its files, refused paths.
pub fn rows(ov: &Overview) -> Vec<Row> {
    let mut out = vec![Row::Info];
    if !ov.conflicts.is_empty() {
        out.push(Row::Head(format!("Conflicts ({})", ov.conflicts.len())));
        out.extend((0..ov.conflicts.len()).map(Row::Conflict));
    }
    if !ov.entries.is_empty() {
        out.push(Row::Head("Synced".into()));
    }
    for e in &ov.entries {
        if e.ends_with('/') {
            out.push(Row::Folder(e.clone()));
        }
        out.extend(
            ov.files
                .iter()
                .enumerate()
                .filter(|(_, f)| &f.entry == e)
                .map(|(i, _)| Row::File(i)),
        );
    }
    if !ov.skipped.is_empty() {
        out.push(Row::Head(format!("Not synced ({})", ov.skipped.len())));
        out.extend((0..ov.skipped.len()).map(Row::Skipped));
    }
    out
}

fn state_color(s: FileState) -> ratatui::style::Color {
    match s {
        FileState::Synced => GREEN,
        FileState::Conflict => RED,
        FileState::ChangedHere | FileState::Incoming => YELLOW,
        FileState::Missing | FileState::NotInStore => SUBTLE,
    }
}

fn short_state(s: FileState) -> &'static str {
    match s {
        FileState::Synced => "✓ synced",
        FileState::Conflict => "▲ conflict",
        FileState::ChangedHere => "● changed here",
        FileState::Incoming => "↓ incoming",
        FileState::Missing => "missing",
        FileState::NotInStore => "not in store yet",
    }
}

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// Text of a file for the editor; refuses binary files.
fn read_text(p: &std::path::Path) -> Result<String, String> {
    match std::fs::read(p) {
        Ok(b) if b.contains(&0) => Err("binary file – not opened in the editor".into()),
        Ok(b) => {
            String::from_utf8(b).map_err(|_| "not UTF-8 text – not opened in the editor".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}

impl App {
    fn dot_reload(&mut self) {
        self.dotfiles.loading = true;
        let cfg = self.cfg.clone();
        self.spawn_quiet("dotfiles", move || {
            let r = dots::overview(&cfg).map_err(|e| format!("{e:#}"));
            JobResult::Tool(Box::new(move |app: &mut App| {
                app.dotfiles.loading = false;
                match r {
                    Ok(ov) => {
                        app.dotfiles.error = None;
                        app.dot_set(ov);
                    }
                    Err(e) => app.dotfiles.error = Some(e),
                }
                if app.tab == Tab::Dotfiles {
                    app.reload_detail(true);
                }
            }))
        });
    }

    /// Shows an overview, keeping the selection on the same row.
    pub(in crate::tui) fn dot_set(&mut self, ov: Overview) {
        let key = self.dot_row().map(|r| self.dot_row_key(&r));
        self.dotfiles.rows = rows(&ov);
        self.dotfiles.ov = Some(ov);
        self.dotfiles.pane.set_len(self.dotfiles.rows.len());
        if let Some(i) = key.and_then(|k| {
            self.dotfiles
                .rows
                .iter()
                .position(|r| self.dot_row_key(r) == k)
        }) {
            self.dotfiles.pane.select(i);
        }
    }

    fn dot_row(&self) -> Option<Row> {
        self.dotfiles
            .rows
            .get(self.dotfiles.pane.selected())
            .cloned()
    }

    /// Identity of a row across reloads.
    fn dot_row_key(&self, r: &Row) -> String {
        let ov = self.dotfiles.ov.as_ref();
        match r {
            Row::File(i) => format!(
                "f:{}",
                ov.and_then(|o| o.files.get(*i))
                    .map(|f| f.rel.clone())
                    .unwrap_or_default()
            ),
            Row::Conflict(i) => format!(
                "c:{}",
                ov.and_then(|o| o.conflicts.get(*i))
                    .map(|c| c.id.clone())
                    .unwrap_or_default()
            ),
            Row::Skipped(i) => format!(
                "s:{}",
                ov.and_then(|o| o.skipped.get(*i))
                    .map(|s| s.0.clone())
                    .unwrap_or_default()
            ),
            r => format!("{r:?}"),
        }
    }

    fn dot_file(&self) -> Option<dots::FileStatus> {
        match self.dot_row()? {
            Row::File(i) => self.dotfiles.ov.as_ref()?.files.get(i).cloned(),
            _ => None,
        }
    }

    fn dot_conflict(&self) -> Option<crate::sync::conflicts::Conflict> {
        match self.dot_row()? {
            Row::Conflict(i) => self.dotfiles.ov.as_ref()?.conflicts.get(i).cloned(),
            _ => None,
        }
    }

    /// The entry (`.zshrc`, `.config/nvim/`) of the selected row.
    fn dot_entry(&self) -> Option<String> {
        match self.dot_row()? {
            Row::Folder(e) => Some(e),
            Row::File(_) => self.dot_file().map(|f| f.entry),
            _ => None,
        }
    }

    /// `devcmd dotfiles …` in the background; the view reloads afterwards.
    fn dot_cli(&mut self, label: &str, args: Vec<String>) {
        let mut a = vec!["dotfiles".to_string()];
        a.extend(args);
        self.dotfiles.loading = true;
        self.devcmd_bg(label, a, |app, r| {
            match r {
                Ok(out) => {
                    let text = out.trim();
                    if text.lines().count() > 3 {
                        app.modal = Some(Modal::Output {
                            title: "devcmd dotfiles".into(),
                            lines: text.lines().map(super::panels::output_line).collect(),
                            scroll: 0,
                        });
                    } else {
                        app.toast(Level::Success, super::form::summary(text));
                    }
                }
                Err(e) => app.show_error(&e),
            }
            app.dot_reload();
        });
    }

    fn dot_add(&mut self) {
        self.ask_text(
            "Sync a file or folder",
            "below your home directory, e.g. ~/.gitconfig or ~/.config/nvim",
            "~/",
            |app, v| {
                if v.is_empty() || v == "~/" {
                    return;
                }
                let home = home();
                // The CLI's own checks, before anything runs.
                match dots::rel_arg(&home, &v) {
                    Ok(rel) if !home.join(&rel).exists() => {
                        app.toast(Level::Error, format!("~/{rel} does not exist"))
                    }
                    Ok(rel) => app.dot_cli(
                        "dotfiles add",
                        vec!["add".into(), home.join(rel).to_string_lossy().to_string()],
                    ),
                    Err(e) => app.toast(Level::Error, e.to_string()),
                }
            },
        );
    }

    fn dot_remove(&mut self) {
        let Some(entry) = self.dot_entry() else {
            return self.toast(Level::Info, "Select a synced file or folder");
        };
        let rel = entry.trim_end_matches('/').to_string();
        let msg = format!(
            "Stop syncing ~/{entry}? The files stay on every device; they leave the synced store."
        );
        self.ask_yes("Stop syncing", &msg, true, move |app| {
            app.dot_cli(
                "dotfiles remove",
                vec![
                    "remove".into(),
                    home().join(rel).to_string_lossy().to_string(),
                ],
            )
        });
    }

    /// A version of the selected file for this kind of device or this device only.
    fn dot_variant(&mut self) {
        let Some(f) = self.dot_file() else {
            return self.toast(Level::Info, "Select a file");
        };
        let (os, host) = self
            .dotfiles
            .ov
            .as_ref()
            .map(|o| (o.os.clone(), o.hostname.clone()))
            .unwrap_or_default();
        let items = vec![
            PickItem::new(
                format!("os.{os}"),
                format!("only for {os} devices – from the file here"),
                "--os",
            ),
            PickItem::new(
                format!("host.{host}"),
                "only for this device – from the file here",
                "--host",
            ),
        ];
        let rel = f.rel.clone();
        self.ask_pick(&format!("A version of ~/{rel} …"), items, move |app, flag| {
            let msg = format!("Keep the current ~/{rel} as its {} version in the store? Devices that match use it instead of the plain one.", if flag == "--os" { "operating-system" } else { "this-device" });
            app.ask_yes("New version", &msg, false, move |app| app.dot_cli("dotfiles add", vec!["add".into(), home().join(&rel).to_string_lossy().to_string(), flag]));
        });
    }

    fn dot_resolve(&mut self, flag: &'static str) {
        let Some(c) = self.dot_conflict() else {
            return self.toast(Level::Info, "Select a conflict");
        };
        let what = match flag {
            "--current" => "keep the synced version (your local file is replaced)",
            "--other" => "take the other version (for a first sync: your local file)",
            _ => "keep both (the other one is saved next to it in the store)",
        };
        let id = c.id.clone();
        self.ask_yes(
            "Resolve conflict",
            &format!(
                "~/{}: {what}?",
                dots::parse_store_rel(&c.path)
                    .map(|(r, _)| r)
                    .unwrap_or(c.path.clone())
            ),
            flag != "--both",
            move |app| app.dot_cli("dotfiles resolve", vec!["resolve".into(), id, flag.into()]),
        );
    }

    /// Opens the selected file in the editor: the home file, or a store version.
    fn dot_edit(&mut self, store: bool) {
        let Some(f) = self.dot_file() else {
            return self.toast(Level::Info, "Select a file");
        };
        let store_dir = dots::store_dir();
        if !store {
            let path = match dots::home_path(&home(), &f.rel) {
                Ok(p) => p,
                Err(e) => return self.toast(Level::Error, e.to_string()),
            };
            return self.dot_open(f.rel, Target::Home, read_text(&path), store_dir);
        }
        if f.variants.len() <= 1 {
            let v = f.variants.first().cloned().unwrap_or(None);
            let text = read_text(&store_dir.join(dots::store_rel(&f.rel, v.as_deref())));
            return self.dot_open(f.rel, Target::Store(v), text, store_dir);
        }
        let active = f.active();
        let items = f
            .variants
            .iter()
            .map(|v| {
                PickItem::new(
                    v.clone().unwrap_or_else(|| "plain".into()),
                    if *v == active { "used here" } else { "" },
                    v.clone().unwrap_or_default(),
                )
            })
            .collect();
        let rel = f.rel.clone();
        self.ask_pick(
            &format!("~/{rel} – which version?"),
            items,
            move |app, v| {
                let v = (!v.is_empty()).then_some(v);
                let text = read_text(&store_dir.join(dots::store_rel(&rel, v.as_deref())));
                app.dot_open(rel, Target::Store(v), text, store_dir);
            },
        );
    }

    fn dot_open(
        &mut self,
        rel: String,
        target: Target,
        text: Result<String, String>,
        store: PathBuf,
    ) {
        match text {
            Ok(t) => {
                self.dotfiles.edit = Some(Edit {
                    rel,
                    target,
                    editor: Editor::code(&t),
                    saved: t,
                    home: home(),
                    store,
                })
            }
            Err(e) => self.toast(Level::Error, e),
        }
    }

    /// Opens any text file in the built-in editor (^s saves, esc returns).
    pub(in crate::tui) fn edit_file(&mut self, path: PathBuf) {
        let back = self.tab;
        let text = read_text(&path);
        let rel = path.display().to_string();
        // Straight to the editor: the dotfiles overview is not needed for it.
        self.tab = Tab::Dotfiles;
        self.focus = Focus::List;
        self.dot_open(rel, Target::File(path, back), text, dots::store_dir());
    }

    fn dot_save(&mut self) {
        let cfg = self.cfg.clone();
        let Some(e) = self.dotfiles.edit.as_mut() else {
            return;
        };
        let r = e.save(&cfg);
        let target = e.target.clone();
        if let (Ok(()), Target::File(p, _)) = (&r, &target) {
            // init.lua applies at once.
            let init = self
                .lua_dir
                .as_ref()
                .is_some_and(|d| d.join("init.lua") == *p);
            self.toast(Level::Success, format!("Saved {}", p.display()));
            if init {
                self.lua_reload();
            }
            return;
        }
        let home = target == Target::Home;
        match r {
            Ok(()) => self.toast(
                Level::Success,
                if home {
                    "Saved – the dotfiles service sends it with its next round (s: sync now)"
                } else {
                    "Saved to the store – applied with the next round (s: sync now)"
                },
            ),
            Err(e) => self.toast(Level::Error, format!("Not saved: {e:#}")),
        }
    }
}

/// The editor takes every key while a file is open.
pub fn capture(app: &mut App, key: KeyEvent) -> bool {
    let Some(e) = app.dotfiles.edit.as_mut() else {
        return false;
    };
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('s') if ctrl => app.dot_save(),
        KeyCode::Esc | KeyCode::Char('q') if ctrl || key.code == KeyCode::Esc => {
            if let Target::File(_, back) = e.target.clone() {
                let close = move |app: &mut App| {
                    app.dotfiles.edit = None;
                    app.tab = back;
                };
                if e.dirty() {
                    app.ask_yes(
                        "Discard changes",
                        "Close the file without saving your changes?",
                        true,
                        close,
                    );
                } else {
                    close(app);
                }
            } else if e.dirty() {
                app.ask_yes(
                    "Discard changes",
                    "Close the file without saving your changes?",
                    true,
                    |app| {
                        app.dotfiles.edit = None;
                        app.dot_reload();
                    },
                );
            } else {
                app.dotfiles.edit = None;
                app.dot_reload();
            }
        }
        _ => {
            e.editor.handle_key(key);
        }
    }
    true
}

pub fn open(app: &mut App) {
    app.dot_reload();
}

pub fn refresh(app: &mut App) {
    app.dot_reload();
}

pub fn detail(app: &mut App, _force: bool) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let field = |k: &str, v: String, c| {
        Line::from(vec![
            Span::styled(format!("{k:<11}"), th::subtle()),
            Span::styled(v, Style::new().fg(c)),
        ])
    };
    let mut title = "Dotfiles".to_string();
    let mut wrap = true;
    if let Some(e) = &app.dotfiles.error {
        lines.push(Line::styled(e.clone(), th::bold(RED)));
    }
    let Some(ov) = app.dotfiles.ov.as_ref() else {
        lines.push(Line::styled(
            if app.dotfiles.loading {
                "Reading the dotfiles …"
            } else {
                ""
            },
            th::subtle(),
        ));
        app.detail = Detail {
            key: "dot:none".into(),
            title,
            lines,
            height: app.detail.height,
            wrap,
            ..Default::default()
        };
        return;
    };
    match app.dot_row() {
        None | Some(Row::Info) | Some(Row::Head(_)) => {
            if !ov.set_up {
                lines.push(Line::styled(
                    "No dotfiles are synced on this device.",
                    th::bold(TEXT),
                ));
                lines.push(Line::raw(""));
                lines.push(Line::styled("a  sync a file or folder (~/.gitconfig, ~/.config/nvim) – this device keeps them, or joins the paired device that does", th::text()));
                lines.push(Line::styled(
                    "s  take part: join the dotfiles of a paired device",
                    th::text(),
                ));
            } else {
                let last = ov.last_sync.map(ui::ago).unwrap_or_else(|| "never".into());
                lines.push(field("kept by", ov.host.clone(), MAUVE));
                lines.push(field("last sync", last, TEXT));
                if let Some(e) = &ov.last_error {
                    lines.push(field("error", e.clone(), RED));
                }
                lines.push(field(
                    "synced",
                    format!("{} path(s), {} file(s)", ov.entries.len(), ov.files.len()),
                    TEXT,
                ));
                lines.push(field(
                    "conflicts",
                    ov.conflicts.len().to_string(),
                    if ov.conflicts.is_empty() { GREEN } else { RED },
                ));
            }
            lines.push(field(
                "sharing",
                ov.sharing.clone(),
                if ov.shared { GREEN } else { YELLOW },
            ));
            lines.push(field(
                "this device",
                format!("os.{} · host.{}", ov.os, ov.hostname),
                TEAL,
            ));
            lines.push(Line::raw(""));
            lines.push(Line::styled("Machine-specific versions: <file>##os.<os> or ##host.<device> in the store win over the plain one on matching devices (v creates one from the file here).", th::subtle()));
            lines.push(Line::styled("Never synced: devcmd's keys, SSH/GPG keys, credentials, histories, private keys, links out of home.", th::subtle()));
        }
        Some(Row::Conflict(i)) => {
            let c = ov.conflicts[i].clone();
            title = format!(
                "Conflict · ~/{}",
                dots::parse_store_rel(&c.path)
                    .map(|(r, _)| r)
                    .unwrap_or(c.path.clone())
            );
            if let Some(v) = dots::vault(&app.cfg) {
                lines.extend(super::conflict_lines(&v, &c));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled("c keep the synced version · o take the other one (first sync: your local file) · b keep both", th::subtle()));
        }
        Some(Row::Folder(e)) => {
            title = format!("~/{e}");
            let n = ov.files.iter().filter(|f| f.entry == e).count();
            lines.push(field(
                "folder",
                format!("~/{e} – {n} file(s), also files added later"),
                TEXT,
            ));
            lines.push(Line::styled(
                "No .git folders, caches, node_modules, files over 1 MB; at most 1000 files.",
                th::subtle(),
            ));
            lines.push(Line::styled(
                "D stops syncing it (the files stay on every device).",
                th::subtle(),
            ));
        }
        Some(Row::Skipped(i)) => {
            let (p, why) = ov.skipped[i].clone();
            title = format!("~/{p}");
            lines.push(field("not synced", why, PEACH));
            lines.push(Line::styled(
                "Refused by the same rules as devcmd dotfiles add.",
                th::subtle(),
            ));
        }
        Some(Row::File(i)) => {
            let f = ov.files[i].clone();
            title = format!("~/{}", f.rel);
            wrap = false;
            lines.push(field(
                "state",
                f.state.label().to_string(),
                state_color(f.state),
            ));
            let used = f.active().unwrap_or_else(|| "plain".into());
            let all = f
                .variants
                .iter()
                .map(|v| v.clone().unwrap_or_else(|| "plain".into()))
                .map(|v| if v == used { format!("[{v}]") } else { v })
                .collect::<Vec<_>>()
                .join("  ");
            lines.push(field(
                "versions",
                if all.is_empty() {
                    "none in the store yet".into()
                } else {
                    format!("{all}   ([…] = used here)")
                },
                MAUVE,
            ));
            lines.push(Line::raw(""));
            let store = dots::store_dir().join(&f.srel);
            let local = dots::home_path(&home(), &f.rel).ok();
            let (a, b) = (
                std::fs::read(&store).ok(),
                local.as_ref().and_then(|l| std::fs::read(l).ok()),
            );
            if a.is_some() && b.is_some() && a != b {
                lines.push(Line::styled("synced → this device", th::subtle()));
                let out = std::process::Command::new("git")
                    .args(["diff", "--no-index", "--no-color", "--no-ext-diff", "--"])
                    .arg(&store)
                    .arg(local.as_ref().unwrap())
                    .output();
                if let Ok(o) = out {
                    let text = String::from_utf8_lossy(&o.stdout);
                    let body: Vec<&str> =
                        text.lines().skip_while(|l| !l.starts_with("@@")).collect();
                    lines.extend(highlight::diff(&body.join("\n")));
                }
            } else if let Some(t) = b.or(a) {
                match String::from_utf8(t) {
                    Ok(t) => lines.extend(
                        t.lines()
                            .take(400)
                            .map(|l| Line::styled(l.replace('\t', "    "), th::text())),
                    ),
                    Err(_) => lines.push(Line::styled("binary file", th::subtle())),
                }
            }
        }
    }
    let key = format!("dot:{}:{}", app.dotfiles.pane.selected(), title);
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
        wrap,
        ..Default::default()
    };
}

pub fn key(app: &mut App, key: KeyEvent) {
    let row = app.dot_row();
    let conflict = matches!(row, Some(Row::Conflict(_)));
    match key.code {
        KeyCode::Char('s') => app.dot_cli("dotfiles sync", vec!["sync".into()]),
        KeyCode::Char('a') => app.dot_add(),
        KeyCode::Char('D') => app.dot_remove(),
        KeyCode::Char('v') => app.dot_variant(),
        KeyCode::Char('e') | KeyCode::Enter if matches!(row, Some(Row::File(_))) => {
            app.dot_edit(false)
        }
        KeyCode::Char('E') => app.dot_edit(true),
        KeyCode::Char('c') if conflict => app.dot_resolve("--current"),
        KeyCode::Char('o') if conflict => app.dot_resolve("--other"),
        KeyCode::Char('b') if conflict => app.dot_resolve("--both"),
        KeyCode::Enter => app.focus = Focus::Detail,
        KeyCode::Char('r') => app.dot_reload(),
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    if app.dotfiles.edit.is_some() {
        return vec![
            ctrl_hint("^s", "save", 's'),
            hint("esc", "close", KeyCode::Esc),
        ];
    }
    let mut h = Vec::new();
    match app.dot_row() {
        Some(Row::Conflict(_)) => h.extend([
            hint("c", "keep synced", KeyCode::Char('c')),
            hint("o", "take other", KeyCode::Char('o')),
            hint("b", "keep both", KeyCode::Char('b')),
        ]),
        Some(Row::File(_)) => h.extend([
            hint("e", "edit", KeyCode::Char('e')),
            hint("E", "edit store version", KeyCode::Char('E')),
            hint("v", "new version", KeyCode::Char('v')),
            hint("D", "stop syncing", KeyCode::Char('D')),
        ]),
        Some(Row::Folder(_)) => h.push(hint("D", "stop syncing", KeyCode::Char('D'))),
        _ => {}
    }
    h.extend([
        hint("a", "add", KeyCode::Char('a')),
        hint("s", "sync now", KeyCode::Char('s')),
    ]);
    h
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    if let Some(e) = app.dotfiles.edit.as_mut() {
        let dirty = e.dirty();
        let (r, c) = e.editor.cursor();
        let color = if e.target == Target::Home {
            ACCENT
        } else {
            PEACH
        };
        let title = Line::from(vec![
            Span::styled(format!(" {} ", e.title()), th::bold(color)),
            Span::styled(if dirty { "● modified " } else { "" }, th::bold(YELLOW)),
        ]);
        let block = ui::pane_block(title, true).title_bottom(
            Line::styled(
                format!(" {}:{} · ^s save · esc close ", r + 1, c + 1),
                Style::new().fg(OVERLAY),
            )
            .right_aligned(),
        );
        let inner = block.inner(area);
        f.render_widget(block, area);
        e.editor.render(f, inner, app.modal.is_none());
        return;
    }
    let (list_area, detail_area) = ui::split(area, 45);
    let focused = app.focus == Focus::List;
    let mut items = Vec::new();
    if let Some(ov) = app.dotfiles.ov.as_ref() {
        for r in &app.dotfiles.rows {
            let item = match r {
                Row::Info if !ov.set_up => Line::from(vec![
                    Span::styled("○ ", th::bold(SUBTLE)),
                    Span::styled("not taking part – a adds a path, s joins", th::subtle()),
                ]),
                Row::Info => {
                    let mut spans = vec![
                        Span::styled(
                            "● ",
                            th::bold(if ov.last_error.is_some() { RED } else { GREEN }),
                        ),
                        Span::styled(format!("via {}", ov.host), th::bold(TEXT)),
                    ];
                    spans.push(Span::styled(
                        format!(
                            "  last sync {}",
                            ov.last_sync.map(ui::ago).unwrap_or_else(|| "never".into())
                        ),
                        th::subtle(),
                    ));
                    if !ov.shared {
                        spans.push(Span::styled("  not shared", th::bold(YELLOW)));
                    }
                    Line::from(spans)
                }
                Row::Head(h) => Line::styled(h.clone(), th::bold(MAUVE)),
                Row::Conflict(i) => {
                    let c = &ov.conflicts[*i];
                    let (rel, v) = dots::parse_store_rel(&c.path).unwrap_or((c.path.clone(), None));
                    Line::from(vec![
                        Span::styled("  ▲ ", th::bold(RED)),
                        Span::styled(format!("~/{rel}"), th::bold(TEXT)),
                        Span::styled(
                            v.map(|v| format!(" [{v}]")).unwrap_or_default(),
                            Style::new().fg(TEAL),
                        ),
                        Span::styled(
                            format!("  {} ↔ {}", c.current_device, c.other_device),
                            th::subtle(),
                        ),
                    ])
                }
                Row::Folder(e) => Line::from(vec![
                    Span::styled("  ▸ ", Style::new().fg(OVERLAY)),
                    Span::styled(format!("~/{e}"), th::bold(TEXT)),
                ]),
                Row::File(i) => {
                    let fs = &ov.files[*i];
                    let indent = if fs.entry.ends_with('/') {
                        "      "
                    } else {
                        "  "
                    };
                    let name = if fs.entry.ends_with('/') {
                        fs.rel
                            .strip_prefix(fs.entry.as_str())
                            .unwrap_or(&fs.rel)
                            .to_string()
                    } else {
                        format!("~/{}", fs.rel)
                    };
                    let mut spans = vec![Span::raw(indent), Span::styled(name, th::text())];
                    if let Some(v) = fs.active() {
                        spans.push(Span::styled(format!(" [{v}]"), th::bold(TEAL)));
                    }
                    let others = fs.variants.len().saturating_sub(1);
                    if others > 0 {
                        spans.push(Span::styled(
                            format!(" +{others}"),
                            Style::new().fg(OVERLAY),
                        ));
                    }
                    spans.push(Span::styled(
                        format!("  {}", short_state(fs.state)),
                        Style::new().fg(state_color(fs.state)),
                    ));
                    Line::from(spans)
                }
                Row::Skipped(i) => {
                    let (p, why) = &ov.skipped[*i];
                    Line::from(vec![
                        Span::styled("  – ", th::subtle()),
                        Span::styled(format!("~/{p}"), th::subtle()),
                        Span::styled(format!("  {why}"), Style::new().fg(PEACH)),
                    ])
                }
            };
            items.push(ListItem::new(item));
        }
    }
    let extra = if app.dotfiles.loading {
        Some("…".to_string())
    } else {
        app.dotfiles
            .ov
            .as_ref()
            .map(|o| format!("{} files", o.files.len()))
    };
    let block = ui::pane_block(ui::title_line("Dotfiles", extra, focused), focused);
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::Dotfiles),
        list_area,
        block,
        items,
        focused,
        "Reading the dotfiles …",
    );
    ui::draw_detail(f, app, detail_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotfiles::FileStatus;

    pub fn sample() -> Overview {
        let file =
            |entry: &str, rel: &str, srel: &str, variants: Vec<Option<String>>, state| FileStatus {
                entry: entry.into(),
                rel: rel.into(),
                srel: srel.into(),
                variants,
                state,
            };
        Overview {
            set_up: true,
            host: "this device".into(),
            shared: true,
            sharing: "shared with all paired devices".into(),
            entries: vec![".config/nvim/".into(), ".zshenv".into()],
            files: vec![
                file(
                    ".config/nvim/",
                    ".config/nvim/init.lua",
                    "home/.config/nvim/init.lua",
                    vec![None],
                    FileState::Synced,
                ),
                file(
                    ".zshenv",
                    ".zshenv",
                    "home/.zshenv##os.linux",
                    vec![None, Some("os.linux".into()), Some("os.macos".into())],
                    FileState::ChangedHere,
                ),
            ],
            skipped: vec![(
                ".config/nvim/key.pem".into(),
                "private keys are never synced".into(),
            )],
            os: "linux".into(),
            hostname: "box".into(),
            ..Default::default()
        }
    }

    #[test]
    fn list_rows() {
        let r = rows(&sample());
        assert_eq!(
            r,
            vec![
                Row::Info,
                Row::Head("Synced".into()),
                Row::Folder(".config/nvim/".into()),
                Row::File(0),
                Row::File(1),
                Row::Head("Not synced (1)".into()),
                Row::Skipped(0)
            ]
        );
        assert_eq!(sample().files[1].active().as_deref(), Some("os.linux"));
    }

    #[test]
    fn edit_and_save() {
        let base = std::env::temp_dir().join(format!("devcmd-dotedit-{}", std::process::id()));
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".gitconfig"), "[user]\n\tname = me\n").unwrap();
        let text = read_text(&home.join(".gitconfig")).unwrap();
        let mut e = Edit {
            rel: ".gitconfig".into(),
            target: Target::Home,
            editor: Editor::code(&text),
            saved: text,
            home: home.clone(),
            store: base.join("store"),
        };
        assert!(!e.dirty());
        e.editor
            .handle_key(KeyEvent::new(KeyCode::Char('#'), KeyModifiers::NONE));
        assert!(e.dirty());
        e.save(&Config::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.join(".gitconfig")).unwrap(),
            "#[user]\n\tname = me\n"
        );
        // The never-synced rules apply to the editor too.
        let mut bad = Edit {
            rel: ".ssh/id_rsa".into(),
            target: Target::Home,
            editor: Editor::code("x"),
            saved: String::new(),
            home: home.clone(),
            store: base.join("store"),
        };
        assert!(bad.save(&Config::default()).is_err());
        let mut key = Edit {
            rel: ".zshrc".into(),
            target: Target::Home,
            editor: Editor::code("-----BEGIN OPENSSH PRIVATE KEY-----\n"),
            saved: String::new(),
            home: home.clone(),
            store: base.join("store"),
        };
        assert!(key.save(&Config::default()).is_err());
        std::fs::write(home.join("bin"), [0u8, 1]).unwrap();
        assert!(read_text(&home.join("bin")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
