//! Command form: the arguments and flags of any devcmd subcommand, read from
//! clap's command tree (`crate::Cli::command()`) so it never goes stale.
//! Flags are toggles, options inputs (device fields open a device picker),
//! choices cycle. Submitting asks for confirmation and runs the command as a
//! Run entry with live output – or in the terminal for interactive commands.
//!
//! Also the small helpers the registered tools share: prompts, pickers and
//! devcmd runs in the background.

use clap::CommandFactory;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use super::*;
use crate::tui::theme::{
    self as th, ACCENT, BORDER, GREEN, MAUVE, OVERLAY, PEACH, RED, SUBTLE, TEAL, TEXT, YELLOW,
};

/// Commands that need the real terminal (they read from it).
const INTERACTIVE: &[&str] = &[
    "shell",
    "session",
    "devcontainer shell",
    "dotfiles resolve",
    "vault resolve",
    "dashboard",
    "top",
    "pair",
];

/// Option ids that name a paired device.
const DEVICE_OPTS: &[&str] = &["on", "to", "from", "with", "for"];

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Flag,
    Text,
    /// Possible values; "" (first) leaves the option out.
    Choice(Vec<String>),
    /// A paired device (⏎ picks one).
    Device,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub id: String,
    /// `--to`, `<device>`, `-- command`.
    pub label: String,
    pub help: String,
    pub kind: Kind,
    /// `--long` / `-s` for options and flags; `None`: positional.
    pub flag: Option<String>,
    /// After `--`.
    pub last: bool,
    /// Several values (space separated, quotes as in a shell).
    pub multi: bool,
    pub required: bool,
    /// An option that may stand without a value (`--project`).
    pub bare: bool,
    /// Flags, and bare options without a value.
    pub on: bool,
    pub value: String,
    pub default: String,
}

pub struct Form {
    /// `["t3", "move"]`.
    pub path: Vec<String>,
    pub about: String,
    pub fields: Vec<Field>,
    pub sel: usize,
    /// Run in the terminal instead of the Run tab.
    pub terminal: bool,
    /// The confirmation is shown in red.
    pub danger: bool,
}

/// The clap command at `path` (`["db", "copy"]`).
pub fn command(path: &[&str]) -> Option<clap::Command> {
    let mut c = crate::Cli::command();
    for p in path {
        c = c.find_subcommand(p)?.clone();
    }
    Some(c)
}

fn styled(s: Option<&clap::builder::StyledStr>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

impl Field {
    fn from_arg(a: &clap::Arg) -> Option<Field> {
        use clap::ArgAction;
        let id = a.get_id().as_str().to_string();
        if a.is_hide_set()
            || matches!(
                a.get_action(),
                ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
            )
        {
            return None;
        }
        let flag = a
            .get_long()
            .map(|l| format!("--{l}"))
            .or_else(|| a.get_short().map(|s| format!("-{s}")));
        let positional = flag.is_none();
        let is_flag = matches!(
            a.get_action(),
            ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count
        );
        let multi = matches!(a.get_action(), ArgAction::Append)
            || a.get_num_args().is_some_and(|n| n.max_values() > 1);
        let value_name = a
            .get_value_names()
            .and_then(|v| v.first())
            .map(|s| s.to_string())
            .unwrap_or_else(|| id.to_uppercase());
        let possible: Vec<String> = a
            .get_possible_values()
            .iter()
            .filter(|p| !p.is_hide_set())
            .map(|p| p.get_name().to_string())
            .collect();
        let required = a.is_required_set();
        let kind = if is_flag {
            Kind::Flag
        } else if !possible.is_empty() {
            let mut v = possible;
            if !required {
                v.insert(0, String::new());
            }
            Kind::Choice(v)
        } else if (!positional && DEVICE_OPTS.contains(&id.as_str()))
            || (positional && id == "device")
            || value_name == "DEVICE"
        {
            Kind::Device
        } else {
            Kind::Text
        };
        let last = a.is_last_set();
        let label = match &flag {
            Some(f) if !is_flag => format!("{f} <{}>", value_name.to_lowercase()),
            Some(f) => f.clone(),
            None if last => format!("-- {}", id.replace('_', " ")),
            None => format!("<{}>", id.replace('_', "-")),
        };
        let default = a
            .get_default_values()
            .iter()
            .map(|v| v.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" ");
        let bare = !is_flag && a.get_num_args().is_some_and(|n| n.min_values() == 0);
        let mut f = Field {
            id,
            label,
            help: styled(a.get_help())
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
            kind,
            flag,
            last,
            multi,
            required,
            bare,
            on: false,
            value: String::new(),
            default,
        };
        // A choice with a default starts on it.
        if let Kind::Choice(v) = &f.kind
            && let Some(i) = v.iter().position(|x| *x == f.default)
        {
            f.value = v[i].clone();
        }
        Some(f)
    }

    /// Whether the field adds something to the command line.
    fn set(&self) -> bool {
        match self.kind {
            Kind::Flag => self.on,
            _ => !self.value.trim().is_empty() || (self.bare && self.on),
        }
    }
}

impl Form {
    /// The form of `devcmd <path…>`; `None` for an unknown command.
    pub fn new(path: &[&str]) -> Option<Form> {
        let cmd = command(path)?;
        let about = styled(cmd.get_long_about().or(cmd.get_about()));
        // Options first, then the positional arguments in their order, `--` last.
        let mut fields: Vec<Field> = cmd.get_arguments().filter_map(Field::from_arg).collect();
        fields.sort_by_key(|f| (f.flag.is_none(), f.last));
        let joined = path.join(" ");
        Some(Form {
            path: path.iter().map(|s| s.to_string()).collect(),
            about,
            fields,
            sel: 0,
            terminal: INTERACTIVE.contains(&joined.as_str()),
            danger: false,
        })
    }

    /// Pre-fills a field (text, device, choice) or turns a flag on ("1").
    pub fn set(mut self, id: &str, value: &str) -> Self {
        if let Some(f) = self.fields.iter_mut().find(|f| f.id == id) {
            match f.kind {
                Kind::Flag => f.on = !value.is_empty(),
                _ => {
                    f.value = value.to_string();
                    f.on = true;
                }
            }
        }
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// The field the cursor starts on.
    pub fn focus(mut self, id: &str) -> Self {
        if let Some(i) = self.fields.iter().position(|f| f.id == id) {
            self.sel = i;
        }
        self
    }

    /// The devcmd arguments (without `devcmd`).
    pub fn args(&self) -> Vec<String> {
        let split = |f: &Field| {
            if f.multi || f.last {
                shell_words(&f.value)
            } else {
                vec![f.value.trim().to_string()]
            }
        };
        let mut out = self.path.clone();
        for f in self.fields.iter().filter(|f| f.flag.is_some() && f.set()) {
            let flag = f.flag.clone().unwrap_or_default();
            match f.kind {
                Kind::Flag => out.push(flag),
                _ if f.value.trim().is_empty() => out.push(flag),
                _ => {
                    for v in split(f) {
                        out.extend([flag.clone(), v]);
                    }
                }
            }
        }
        for f in self
            .fields
            .iter()
            .filter(|f| f.flag.is_none() && !f.last && f.set())
        {
            out.extend(split(f));
        }
        if let Some(f) = self.fields.iter().find(|f| f.last && f.set()) {
            out.push("--".into());
            out.extend(split(f));
        }
        out
    }

    /// clap's verdict on the arguments (the first lines of its error).
    pub fn validate(&self) -> Result<(), String> {
        let argv = std::iter::once("devcmd".to_string()).chain(self.args());
        crate::Cli::command()
            .try_get_matches_from(argv)
            .map(drop)
            .map_err(|e| {
                let text = crate::util::strip_ansi(&e.render().to_string());
                let lines: Vec<&str> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| {
                        !l.is_empty() && !l.starts_with("Usage:") && !l.starts_with("For more")
                    })
                    .collect();
                lines.join(" ").trim_start_matches("error: ").to_string()
            })
    }

    fn cycle(&mut self, delta: isize) {
        let Some(f) = self.fields.get_mut(self.sel) else {
            return;
        };
        match &f.kind {
            Kind::Flag => f.on = !f.on,
            Kind::Choice(v) if !v.is_empty() => {
                let i = v.iter().position(|x| *x == f.value).unwrap_or(0) as isize;
                f.value = v[((i + delta).rem_euclid(v.len() as isize)) as usize].clone();
            }
            _ => {}
        }
    }
}

/// `a b 'c d'` – for showing a command line.
pub fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty()
                || a.chars()
                    .any(|c| c.is_whitespace() || "'\"\\$`|&;<>()*?".contains(c))
            {
                format!("'{}'", a.replace('\'', "'\\''"))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first non-empty lines of a command's output, for a toast.
pub fn summary(out: &str) -> String {
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines
        .iter()
        .rev()
        .take(2)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ")
}

impl App {
    /// Keys for the form and the active tool's typing modes, before the global keys.
    pub(super) fn tool_capture(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if self.form.is_some() {
            form_key(self, key);
            return true;
        }
        match super::super::tools::view(self.tab).capture {
            Some(c) => c(self, key),
            None => false,
        }
    }

    /// Opens a command form over the current tool.
    pub(super) fn open_form(&mut self, form: Option<Form>) {
        match form {
            Some(f) => self.form = Some(Box::new(f)),
            None => self.toast(Level::Error, "This devcmd has no such command"),
        }
    }

    /// Runs `devcmd args`: as a Run entry with live output, or in the terminal.
    pub(super) fn run_devcmd(&mut self, title: String, args: Vec<String>, terminal: bool) {
        if terminal {
            let mut argv = vec![crate::util::self_exe().to_string_lossy().to_string()];
            argv.extend(args);
            self.pending = Some(Effect::Command {
                dir: self.run_dir(),
                args: argv,
                refresh: true,
            });
        } else {
            self.add_proc(ProcKind::Task, title, &args);
        }
    }

    /// Runs `devcmd args` in the background; `then` gets its output (or the error).
    pub(super) fn devcmd_bg(
        &mut self,
        label: &str,
        args: Vec<String>,
        then: fn(&mut App, Result<String, String>),
    ) {
        let dir = self.run_dir();
        self.spawn(label, move || {
            let out = std::process::Command::new(crate::util::self_exe())
                .args(&args)
                .current_dir(dir)
                .env("NO_COLOR", "1")
                .stdin(std::process::Stdio::null())
                .output();
            let r = match out {
                Ok(o) => {
                    let text = crate::util::strip_ansi(&format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    ));
                    if o.status.success() {
                        Ok(text)
                    } else {
                        Err(text.trim().trim_start_matches("error:").trim().to_string())
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            JobResult::Tool(Box::new(move |app: &mut App| then(app, r)))
        });
    }

    /// A yes/no question; `f` runs on yes.
    pub(super) fn ask_yes(
        &mut self,
        title: &str,
        message: &str,
        danger: bool,
        f: impl FnOnce(&mut App) + 'static,
    ) {
        self.confirm(title, message, ConfirmAction::Tool(Box::new(f)), danger);
    }

    /// A one-line prompt; `f` gets the (trimmed) text unless it was cancelled.
    pub(super) fn ask_text(
        &mut self,
        title: &str,
        hint: &str,
        value: &str,
        f: impl FnOnce(&mut App, String) + 'static,
    ) {
        self.input(title, hint, value, InputAction::Tool(Box::new(f)));
    }

    /// A list to choose from; `f` gets the chosen item's value.
    pub(super) fn ask_pick(
        &mut self,
        title: &str,
        items: Vec<PickItem>,
        f: impl FnOnce(&mut App, String) + 'static,
    ) {
        if items.is_empty() {
            return self.toast(Level::Info, "Nothing to choose from");
        }
        self.modal = Some(Modal::Pick {
            title: title.into(),
            items,
            selected: 0,
            action: PickAction::Tool(Box::new(f)),
        });
    }

    /// Paired devices to pick from (value: slug), after `first` (label, detail, value).
    pub(super) fn device_items(&self, first: &[(&str, &str, &str)]) -> Vec<PickItem> {
        let mut items: Vec<PickItem> = first
            .iter()
            .map(|(l, d, v)| PickItem::new(*l, *d, *v))
            .collect();
        for p in &self.cfg.peers {
            items.push(PickItem::new(
                p.name.clone(),
                if p.addr.is_empty() { "offline?" } else { "" },
                p.slug.clone(),
            ));
        }
        items
    }

    /// The name of a device by slug ("" = this device).
    pub(super) fn device_name(&self, slug: &str) -> String {
        if slug.is_empty() {
            return self.cfg.device_name();
        }
        self.cfg
            .peer(slug)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| slug.to_string())
    }
}

fn submit(app: &mut App) {
    let Some(form) = app.form.as_deref() else {
        return;
    };
    let mut args = form.args();
    if let Err(e) = form.validate() {
        return app.toast(Level::Error, e);
    }
    let (terminal, danger) = (form.terminal, form.danger);
    let mut message = format!("devcmd {}", shell_join(&args));
    // This confirmation stands in for the command's own question.
    if !terminal
        && form
            .fields
            .iter()
            .any(|f| f.id == "yes" && f.kind == Kind::Flag && !f.on)
    {
        args.push("--yes".into());
        message.push_str("\n\n(--yes: this answers the command's own question)");
    }
    message.push_str(if terminal {
        "\n\nRuns in the terminal (the TUI waits)."
    } else {
        "\n\nRuns as an entry of the Run tab with its output."
    });
    let title = args
        .iter()
        .take_while(|a| !a.starts_with('-'))
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    app.ask_yes("Run this command?", &message, danger, move |app| {
        app.form = None;
        app.run_devcmd(title, args, terminal);
    });
}

fn pick_device(app: &mut App) {
    let Some(form) = app.form.as_deref() else {
        return;
    };
    let Some(field) = form.fields.get(form.sel) else {
        return;
    };
    let mut first: Vec<(&str, &str, &str)> = Vec::new();
    if !field.required {
        first.push(("(none)", "leave it out", ""));
    }
    let help = field.help.to_lowercase();
    if help.contains("`all`") || help.contains("all:") || help.contains("all,") {
        first.push(("all", "every device", "all"));
    }
    if help.contains("auto") {
        first.push(("auto", "the least busy device", "auto"));
    }
    let items = app.device_items(&first);
    let sel = form.sel;
    let title = format!("{} – device", field.label);
    app.ask_pick(&title, items, move |app, v| {
        if let Some(f) = app.form.as_deref_mut().and_then(|f| f.fields.get_mut(sel)) {
            f.value = v;
        }
    });
}

fn form_key(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let Some(form) = app.form.as_deref_mut() else {
        return;
    };
    let n = form.fields.len();
    let kind = form.fields.get(form.sel).map(|f| f.kind.clone());
    match key.code {
        KeyCode::Esc => app.form = None,
        KeyCode::Char('c') if ctrl => app.form = None,
        KeyCode::Char('s' | 'r') if ctrl => submit(app),
        KeyCode::F(5) => submit(app),
        KeyCode::Char('t') if ctrl => form.terminal = !form.terminal,
        KeyCode::Up | KeyCode::BackTab => form.sel = form.sel.saturating_sub(1),
        KeyCode::Char('p') if ctrl => form.sel = form.sel.saturating_sub(1),
        KeyCode::Down | KeyCode::Tab => form.sel = (form.sel + 1).min(n.saturating_sub(1)),
        KeyCode::Char('n') if ctrl => form.sel = (form.sel + 1).min(n.saturating_sub(1)),
        KeyCode::Enter if kind == Some(Kind::Device) => pick_device(app),
        KeyCode::Enter => submit(app),
        KeyCode::Left => form.cycle(-1),
        KeyCode::Right => form.cycle(1),
        KeyCode::Char(' ') if matches!(kind, Some(Kind::Flag | Kind::Choice(_))) => form.cycle(1),
        _ => {
            let Some(f) = form.fields.get_mut(form.sel) else {
                return;
            };
            match (&f.kind, key.code) {
                (Kind::Text | Kind::Device, KeyCode::Char(' ')) if f.bare && f.value.is_empty() => {
                    f.on = !f.on
                }
                (Kind::Text | Kind::Device, KeyCode::Char('u')) if ctrl => f.value.clear(),
                (Kind::Text | Kind::Device, KeyCode::Char(c)) if !ctrl => f.value.push(c),
                (Kind::Text | Kind::Device, KeyCode::Backspace) => {
                    f.value.pop();
                }
                _ => {}
            }
        }
    }
}

/// The form over the body (drawn before modals, so pickers open over it).
pub fn draw(f: &mut Frame, app: &mut App) {
    let Some(form) = app.form.as_deref() else {
        return;
    };
    let screen = f.area();
    let w = screen.width.saturating_sub(6).min(110);
    let h = (form.fields.len() as u16 + 9)
        .min(screen.height.saturating_sub(2))
        .max(8);
    let area = Rect::new(
        screen.x + (screen.width.saturating_sub(w)) / 2,
        screen.y + (screen.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    f.buffer_mut().set_style(screen, Style::new().fg(OVERLAY));
    f.render_widget(Clear, area);
    let color = if form.danger { RED } else { ACCENT };
    let title = format!(" devcmd {} ", form.path.join(" "));
    let block = th::float_frame()
        .border_style(Style::new().fg(color))
        .title(Line::styled(title, th::bold(color)))
        .title_bottom(Line::styled(" ↑↓ field · ␣ toggle · ←→ choice · ⏎ device/run · ^t terminal · ^s run · esc close ", th::subtle()).right_aligned());
    let inner = block.inner(area).inner(ratatui::layout::Margin {
        horizontal: 1,
        vertical: 0,
    });
    f.render_widget(block, area);
    let about = form.about.lines().next().unwrap_or("").to_string();
    f.render_widget(
        Paragraph::new(Line::styled(about, th::subtle())).wrap(Wrap { trim: true }),
        Rect { height: 1, ..inner },
    );
    let label_w = form
        .fields
        .iter()
        .map(|f| f.label.chars().count())
        .max()
        .unwrap_or(8)
        .min(28);
    let list_h = inner.height.saturating_sub(5) as usize;
    let skip = form.sel.saturating_sub(list_h.saturating_sub(1));
    let mut cursor = None;
    for (row, (i, fld)) in form
        .fields
        .iter()
        .enumerate()
        .skip(skip)
        .take(list_h)
        .enumerate()
    {
        let y = inner.y + 2 + row as u16;
        let sel = i == form.sel;
        let mark = Span::styled(if sel { "▌ " } else { "  " }, Style::new().fg(ACCENT));
        let label = Span::styled(
            format!(
                "{:<label_w$} ",
                super::super::ui::truncate(&fld.label, label_w)
            ),
            th::bold(if fld.required { PEACH } else { TEXT }),
        );
        let mut spans = vec![mark, label];
        let value_x = inner.x + 2 + label_w as u16 + 1;
        match &fld.kind {
            Kind::Flag => spans.push(Span::styled(
                if fld.on { "[x]" } else { "[ ]" },
                th::bold(if fld.on { GREEN } else { SUBTLE }),
            )),
            Kind::Choice(v) => {
                let shown = if fld.value.is_empty() {
                    "(default)".to_string()
                } else {
                    fld.value.clone()
                };
                spans.push(Span::styled(
                    format!("‹ {shown} ›"),
                    th::bold(if fld.value.is_empty() { SUBTLE } else { MAUVE }),
                ));
                spans.push(Span::styled(
                    format!(
                        "  {}",
                        v.iter()
                            .filter(|x| !x.is_empty())
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("|")
                    ),
                    Style::new().fg(OVERLAY),
                ));
            }
            Kind::Text | Kind::Device => {
                let shown = if fld.value.is_empty() && fld.bare && fld.on {
                    "(on, no value)".to_string()
                } else {
                    fld.value.clone()
                };
                let style = if fld.value.is_empty() {
                    th::subtle()
                } else {
                    th::bold(if fld.kind == Kind::Device { TEAL } else { TEXT })
                };
                let placeholder = match (&fld.kind, fld.default.is_empty()) {
                    _ if !shown.is_empty() => shown.clone(),
                    (Kind::Device, true) => "⏎ pick a device".into(),
                    (_, false) => format!("default: {}", fld.default),
                    _ => String::new(),
                };
                spans.push(Span::styled(format!("[{placeholder}]"), style));
                if sel {
                    cursor = Some(Position::new(
                        (value_x + 1 + fld.value.chars().count() as u16)
                            .min(inner.right().saturating_sub(1)),
                        y,
                    ));
                }
            }
        }
        if !fld.help.is_empty() {
            spans.push(Span::styled(
                format!("  {}", fld.help),
                Style::new().fg(OVERLAY),
            ));
        }
        let line = Line::from(spans);
        let line = if sel {
            line.style(th::selected())
        } else {
            line
        };
        f.render_widget(Paragraph::new(line), Rect::new(inner.x, y, inner.width, 1));
    }
    if form.fields.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled("No arguments – ⏎ runs it.", th::subtle())),
            Rect::new(inner.x, inner.y + 2, inner.width, 1),
        );
    }
    let y = inner.bottom().saturating_sub(2);
    let line = format!("$ devcmd {}", shell_join(&form.args()));
    f.render_widget(
        Paragraph::new(Line::styled(line, th::bold(YELLOW))),
        Rect::new(inner.x, y, inner.width, 1),
    );
    let mode = if form.terminal {
        "runs in the terminal (^t: in the Run tab)"
    } else {
        "runs in the Run tab with live output (^t: in the terminal)"
    };
    f.render_widget(
        Paragraph::new(Line::styled(mode, Style::new().fg(BORDER))),
        Rect::new(inner.x, y + 1, inner.width, 1),
    );
    if let Some(c) = cursor
        && app.modal.is_none()
    {
        f.set_cursor_position(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_from_clap() {
        let f = Form::new(&["t3", "move"])
            .unwrap()
            .set("thread", "abc")
            .set("to", "mac")
            .set("keep", "1");
        assert!(
            f.fields
                .iter()
                .any(|x| x.id == "full" && x.kind == Kind::Flag)
        );
        assert!(
            f.fields
                .iter()
                .any(|x| x.id == "to" && x.kind == Kind::Device && x.required)
        );
        assert!(f.fields.iter().any(|x| x.id == "project" && x.bare));
        assert_eq!(f.args(), vec!["t3", "move", "--to", "mac", "--keep", "abc"]);
        assert!(f.validate().is_ok(), "{:?}", f.validate());
        // A bare option, a missing required one.
        let mut f = Form::new(&["t3", "move"]).unwrap().set("to", "mac");
        f.fields.iter_mut().find(|x| x.id == "project").unwrap().on = true;
        assert_eq!(f.args(), vec!["t3", "move", "--to", "mac", "--project"]);
        assert!(Form::new(&["t3", "move"]).unwrap().validate().is_err());
        // bench --time needs the command to time.
        let e = Form::new(&["bench"])
            .unwrap()
            .set("time", "1")
            .validate()
            .unwrap_err();
        assert!(e.contains("ARGS"), "{e}");
        assert!(
            Form::new(&["bench"])
                .unwrap()
                .set("time", "1")
                .set("args", "sleep 1")
                .validate()
                .is_ok()
        );
        assert!(Form::new(&["bench"]).unwrap().validate().is_ok());
        // Choices, repeated options, trailing arguments.
        let f = Form::new(&["t3", "link"]).unwrap().set("device", "mac");
        let access = f.fields.iter().find(|x| x.id == "access").unwrap();
        assert!(matches!(&access.kind, Kind::Choice(v) if v.len() > 1));
        assert_eq!(access.value, "approval-required");
        let f = Form::new(&["schedule", "add"])
            .unwrap()
            .set("name", "nightly")
            .set("every", "1d")
            .set("args", "test --on 'my mac'");
        assert_eq!(
            f.args(),
            vec![
                "schedule", "add", "--every", "1d", "nightly", "--", "test", "--on", "my mac"
            ]
        );
        assert!(f.validate().is_ok());
        let f = Form::new(&["image", "push"])
            .unwrap()
            .set("images", "a:1 b:2")
            .set("to", "pc");
        assert_eq!(f.args(), vec!["image", "push", "--to", "pc", "a:1", "b:2"]);
        assert!(Form::new(&["shell"]).unwrap().terminal);
        assert!(Form::new(&["nope"]).is_none());
        assert_eq!(shell_join(&["a".into(), "b c".into()]), "a 'b c'");
    }
}
