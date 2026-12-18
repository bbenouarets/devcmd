//! Terminal user interface: event loop and terminal handling.

mod app;
pub(crate) mod devtabs;
mod editor;
mod gitx;
mod highlight;
mod keys;
mod monitor;
mod notes;
mod palette;
mod repos;
mod security;
mod theme;
mod ui;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, MouseEventKind};
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode};
use ratatui::crossterm::{cursor, execute};

use app::{App, Effect, Level};

pub fn run(cwd: PathBuf) -> Result<()> {
    let mut terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture)?;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        prev_hook(info);
    }));

    let mut app = App::new(cwd);
    // Every installation serves; without background service the TUI does.
    app.ensure_server();
    let result = event_loop(&mut terminal, &mut app);

    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    drop(app); // stops an embedded server
    result
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            dirty = false;
        }
        if app.quit {
            return Ok(());
        }
        if let Some(effect) = app.pending.take() {
            run_effect(terminal, app, effect)?;
            dirty = true;
            continue;
        }
        // Idle: wake up rarely to save CPU. Busy (spinner, pending detail): tick fast.
        let timeout = if app.needs_fast_tick() { Duration::from_millis(80) } else { Duration::from_millis(500) };
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(k) => {
                    app.on_user_key(k);
                    dirty = true;
                }
                Event::Mouse(m) => {
                    if !matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) {
                        app.on_mouse(m);
                        dirty = true;
                    }
                }
                Event::Resize(..) | Event::FocusGained => dirty = true,
                _ => {}
            }
        }
        dirty |= app.tick();
    }
}

/// Temporarily hands the terminal to another program.
fn suspend<R>(terminal: &mut DefaultTerminal, f: impl FnOnce() -> R) -> Result<R> {
    execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen, cursor::Show)?;
    disable_raw_mode()?;
    let r = f();
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
    terminal.clear()?;
    Ok(r)
}

fn wait_enter() {
    print!("\n\x1b[2mPress Enter to return to devcmd…\x1b[0m");
    let _ = io::stdout().flush();
    let mut s = String::new();
    let _ = io::stdin().read_line(&mut s);
}

fn run_effect(terminal: &mut DefaultTerminal, app: &mut App, effect: Effect) -> Result<()> {
    match effect {
        Effect::Shell(dir) => {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| if cfg!(windows) { "cmd".into() } else { "sh".into() });
            let res = suspend(terminal, || {
                println!("\x1b[1;34mdevcmd\x1b[0m shell in \x1b[1m{}\x1b[0m — type \x1b[1mexit\x1b[0m to return\n", dir.display());
                Command::new(&shell).current_dir(&dir).env("DEVCMD_WORKTREE", &dir).status()
            })?;
            if let Err(e) = res {
                app.toast(Level::Error, format!("cannot start {shell}: {e}"));
            }
            app.after_change();
        }
        Effect::Command { dir, args, refresh } => {
            let Some((prog, rest)) = args.split_first() else { return Ok(()) };
            let ok = suspend(terminal, || {
                // `$EDITOR` may contain arguments, e.g. "code --wait".
                let mut parts = prog.split_whitespace();
                let bin = parts.next().unwrap_or(prog);
                let status = Command::new(bin).args(parts).args(rest).current_dir(&dir).status();
                match status {
                    Ok(s) if s.success() => true,
                    Ok(_) => {
                        wait_enter();
                        false
                    }
                    Err(e) => {
                        eprintln!("cannot run {bin}: {e}");
                        wait_enter();
                        false
                    }
                }
            })?;
            if !ok {
                app.toast(Level::Error, "Command failed");
            }
            if refresh {
                app.after_change();
            }
        }
        Effect::MergeConflict(vc) => {
            let (v, c) = *vc;
            let merged = suspend(terminal, || crate::sync::conflicts::edit_merge(&v, &c))?;
            match merged {
                Ok(Some(bytes)) => app.spawn_resolve(v, c, crate::sync::conflicts::Choice::Current, Some(bytes)),
                Ok(None) => app.toast(Level::Info, "Merge cancelled"),
                Err(e) => app.toast(Level::Error, e.to_string()),
            }
            app.refresh_sync(false);
        }
    }
    Ok(())
}

#[cfg(test)]
mod snapshot {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn dump(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut line = String::new();
            for x in 0..buf.area.width {
                line.push_str(buf[(x, y)].symbol());
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    fn css_color(c: ratatui::style::Color, default: &str) -> String {
        use ratatui::style::Color::*;
        match c {
            Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Black => "#45475a".into(),
            Red | LightRed => "#f38ba8".into(),
            Green | LightGreen => "#a6e3a1".into(),
            Yellow | LightYellow => "#f9e2af".into(),
            Blue | LightBlue => "#89b4fa".into(),
            Magenta | LightMagenta => "#cba6f7".into(),
            Cyan | LightCyan => "#94e2d5".into(),
            Gray | DarkGray => "#7f849c".into(),
            White => "#ffffff".into(),
            _ => default.into(),
        }
    }

    /// Renders the buffer as coloured HTML (for screenshots of the design).
    fn html(term: &Terminal<TestBackend>) -> String {
        use ratatui::style::Modifier;
        let buf = term.backend().buffer();
        let (fg0, bg0) = ("#cdd6f4", "#1e1e2e");
        let mut out = format!(
            "<!doctype html><meta charset=utf-8><style>body{{margin:0;background:{bg0}}}pre{{margin:0;padding:12px;font:15px/1.25 'JetBrainsMonoNL Nerd Font','SauceCodePro Nerd Font Mono','DejaVu Sans Mono',monospace;color:{fg0}}}span{{white-space:pre}}</style><pre>"
        );
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let c = &buf[(x, y)];
                let (mut fg, mut bg) = (css_color(c.fg, fg0), css_color(c.bg, "transparent"));
                if c.modifier.contains(Modifier::REVERSED) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let mut style = format!("color:{fg};background:{bg};");
                if c.modifier.contains(Modifier::BOLD) {
                    style.push_str("font-weight:bold;");
                }
                if c.modifier.contains(Modifier::ITALIC) {
                    style.push_str("font-style:italic;");
                }
                if c.modifier.contains(Modifier::CROSSED_OUT) {
                    style.push_str("text-decoration:line-through;");
                }
                if c.modifier.contains(Modifier::DIM) {
                    style.push_str("opacity:.6;");
                }
                let sym = c.symbol().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                out.push_str(&format!("<span style=\"{style}\">{sym}</span>"));
            }
            out.push('\n');
        }
        out.push_str("</pre>");
        out
    }

    fn emit(term: &Terminal<TestBackend>, label: &str, step: &mut usize) {
        println!("=== {label}\n{}", dump(term));
        if let Ok(prefix) = std::env::var("DEVCMD_SNAPSHOT_HTML") {
            let _ = std::fs::write(format!("{prefix}-{step:02}.html"), html(term));
        }
        *step += 1;
    }

    /// `DEVCMD_SNAPSHOT=<repo> DEVCMD_KEYS="2,3" cargo test snapshot -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_tabs() {
        let Ok(dir) = std::env::var("DEVCMD_SNAPSHOT") else { return };
        let keys = std::env::var("DEVCMD_KEYS").unwrap_or_default();
        let (w, h) = std::env::var("DEVCMD_SIZE")
            .ok()
            .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
            .unwrap_or((140, 34));
        let mut step = 0;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut app = App::new(PathBuf::from(dir));
        std::thread::sleep(Duration::from_millis(1700));
        app.tick();
        term.draw(|f| ui::draw(f, &mut app)).unwrap();
        emit(&term, "start", &mut step);
        for k in keys.split(',').filter(|k| !k.is_empty()) {
            let code = match k {
                "enter" => KeyCode::Enter,
                "esc" => KeyCode::Esc,
                "tab" => KeyCode::Tab,
                "down" => KeyCode::Down,
                "space" => KeyCode::Char(' '),
                "?" => KeyCode::Char('?'),
                s => KeyCode::Char(s.chars().next().unwrap()),
            };
            app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
            std::thread::sleep(Duration::from_millis(100));
            app.tick();
            term.draw(|f| ui::draw(f, &mut app)).unwrap();
            emit(&term, &format!("after key {k}"), &mut step);
        }
        // Let background jobs (push, resolve, …) finish before the final frame.
        let start = std::time::Instant::now();
        while !app.jobs.is_empty() && start.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(100));
            app.tick();
        }
        if !keys.is_empty() {
            app.tick();
            term.draw(|f| ui::draw(f, &mut app)).unwrap();
            emit(&term, "final", &mut step);
        }
    }
}

#[cfg(test)]
mod flows {
    use super::app::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::path::Path;
    use std::process::Command;

    fn press(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }
    fn ctrl(app: &mut App, c: char) {
        app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }
    fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            press(app, KeyCode::Char(c));
        }
    }
    fn git(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    #[test]
    fn stage_commit_branch_worktree() {
        let base = std::env::temp_dir().join(format!("devcmd-flow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "T"]);
        git(&repo, &["config", "user.email", "t@x"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b\n").unwrap();

        let mut app = App::new(repo.clone());
        assert_eq!(app.status.files.len(), 2);
        // Stage everything, commit with a two-line message.
        press(&mut app, KeyCode::Char('a'));
        assert!(app.status.files.iter().all(|f| f.section == crate::git::Section::Staged));
        press(&mut app, KeyCode::Char('c'));
        assert!(matches!(app.modal, Some(Modal::Commit { .. })));
        typ(&mut app, "First commit");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        typ(&mut app, "Body with ümlauts");
        ctrl(&mut app, 's');
        assert!(app.modal.is_none(), "commit dialog should close");
        assert_eq!(git(&repo, &["log", "-1", "--format=%B"]), "First commit\n\nBody with ümlauts");
        assert!(app.status.files.is_empty());

        // Single-file staging with space.
        std::fs::write(repo.join("a.txt"), "changed\n").unwrap();
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        press(&mut app, KeyCode::Char('R'));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "a.txt");

        // New branch from the branches tab.
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "feature/x");
        press(&mut app, KeyCode::Enter);
        assert_eq!(git(&repo, &["branch", "--show-current"]), "feature/x");

        // Worktree for a new branch at the default location.
        press(&mut app, KeyCode::Char('4'));
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "hotfix");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let wt = base.join("repo-hotfix");
        assert!(wt.join("a.txt").exists(), "worktree created at {}", wt.display());
        assert_eq!(app.worktrees.len(), 2);

        // Stash with message, then pop it.
        press(&mut app, KeyCode::Char('5'));
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "wip");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.stashes.len(), 1);
        press(&mut app, KeyCode::Char('o'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.stashes.len(), 0);
        assert!(repo.join("c.txt").exists());

        // Remove the worktree again (confirm dialog).
        press(&mut app, KeyCode::Char('4'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('y'));
        assert!(!wt.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mouse() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let base = std::env::temp_dir().join(format!("devcmd-mouse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        git(&base, &["init", "-q", "-b", "main"]);
        for f in ["x", "y", "z"] {
            std::fs::write(base.join(f), f).unwrap();
        }
        let mut app = App::new(base.clone());
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let click = |app: &mut App, x: u16, y: u16| {
            app.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE })
        };
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        // Row 6 is the first list row (header), row 7 the first file.
        click(&mut app, 5, 8);
        assert_eq!(app.status_pane.selected(), 2);
        // Clicking a section header must not select it.
        click(&mut app, 5, 6);
        assert_eq!(app.status_pane.selected(), 2);
        // Footer hint "a all" stages everything.
        let (rect, _) = *app.hits.iter().find(|(_, h)| matches!(h, Hit::Key(KeyCode::Char('a'), _))).unwrap();
        click(&mut app, rect.x, rect.y);
        assert!(app.status.files.iter().all(|f| f.section == crate::git::Section::Staged));
        // Tab bar.
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let (rect, _) = *app.hits.iter().find(|(_, h)| matches!(h, Hit::Tab(Tab::Server))).unwrap();
        click(&mut app, rect.x + 1, rect.y);
        assert_eq!(app.tab, Tab::Server);
        // Wheel over the list moves the selection.
        app.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        app.on_mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: 5, row: 8, modifiers: KeyModifiers::NONE });
        assert_eq!(app.status_pane.selected(), 3);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn palette_and_notifications() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::KeyModifiers;
        let base = std::env::temp_dir().join(format!("devcmd-palette-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        git(&base, &["init", "-q", "-b", "main"]);
        let mut app = App::new(base.clone());
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let key = |app: &mut App, c: char| app.on_user_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        let screen = |term: &Terminal<TestBackend>| term.backend().buffer().content.iter().map(|c| c.symbol()).collect::<String>();

        // ctrl+p opens the palette; typing filters, ⏎ runs the best match.
        app.on_user_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(app.palette.is_some());
        for c in "go dock".chars() {
            key(&mut app, c);
        }
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        assert!(screen(&term).contains("Command palette"));
        assert!(screen(&term).contains("Go to Docker"));
        app.on_user_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.palette.is_none());
        assert_eq!(app.tab, Tab::Docker);

        // Tab actions switch to their tab and press the key there.
        key(&mut app, ':');
        assert!(app.palette.as_ref().unwrap().items.iter().any(|a| a.label == "Status: commit"));
        app.on_user_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.palette.is_none());

        // Errors are unread until the notification center was opened.
        app.toast(Level::Error, "push failed");
        assert_eq!(app.notes.unread, 1);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        assert!(screen(&term).contains("● 1"));
        key(&mut app, 'N');
        assert_eq!(app.notes.unread, 0);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        assert!(screen(&term).contains("Notifications"));
        assert!(screen(&term).contains("push failed"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn storage_jobs_actions_render() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::KeyModifiers;
        let base = std::env::temp_dir().join(format!("devcmd-views-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let mut app = App::new(base.clone());
        let mut term = Terminal::new(TestBackend::new(140, 30)).unwrap();
        let screen = |term: &Terminal<TestBackend>| term.backend().buffer().content().iter().map(|c| c.symbol()).collect::<String>();

        // Storage view with a report (no real scan).
        app.tab = Tab::Clean;
        app.clean_scanned = true;
        app.storage.on = true;
        app.storage.report = Some(crate::space::Report {
            disk_total: 100_000_000_000,
            disk_free: 20_000_000_000,
            items: vec![
                crate::space::Item { key: "npm".into(), name: "npm cache".into(), group: "Developer tools".into(), size: 3_000_000_000, safe: true, ..Default::default() },
                crate::space::Item { key: "vm".into(), name: "Virtual machines".into(), group: "VMs".into(), size: 9_000_000_000, safe: false, ..Default::default() },
            ],
            ..Default::default()
        });
        app.storage.pane.set_len(app.storage.rows().len());
        app.reload_detail(true);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let text = screen(&term);
        assert!(text.contains("npm cache") && text.contains("Virtual machines") && text.contains("safe to delete"));
        // Marking works only for safe items; the first row is the safe one.
        app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(app.storage.marked.contains("npm"));
        app.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(!app.storage.marked.contains("vm"));
        // D asks first (and is cancelled here).
        app.on_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // Jobs view of the Sync tab.
        app.tab = Tab::Sync;
        app.scheduled.on = true;
        app.cfg.schedules = vec![crate::config::ScheduleConfig { name: "nightly".into(), args: vec!["test".into()], every: 86_400, paused: true, ..Default::default() }];
        app.scheduled.pane.set_len(1);
        app.reload_detail(true);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let text = screen(&term);
        assert!(text.contains("nightly") && text.contains("devcmd test") && text.contains("paused"));

        // Run tab: project actions menu and dev server picker.
        app.tab = Tab::Run;
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        assert!(screen(&term).contains("Hooks: install"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
