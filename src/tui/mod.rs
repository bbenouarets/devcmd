//! Terminal user interface: event loop and terminal handling.

mod app;
pub(crate) mod devtabs;
mod editor;
mod gitx;
mod highlight;
mod keydefs;
mod keymap;
mod keys;
mod launcher;
mod layout;
mod monitor;
mod notes;
mod palette;
mod picker;
pub(crate) mod repos;
mod security;
mod theme;
mod tools;
mod ui;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, MouseEventKind,
};
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::crossterm::{cursor, execute};

use app::{App, Effect, Level};

/// The directory of config.toml and init.lua (`~/.config/devcmd`).
pub fn config_dir() -> PathBuf {
    crate::config::Config::path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `devcmd tui --init`: writes a commented starter init.lua (never overwrites).
pub fn write_starter() -> Result<PathBuf> {
    let path = config_dir().join("init.lua");
    if path.exists() {
        anyhow::bail!("{} exists already – not overwritten", path.display());
    }
    std::fs::create_dir_all(config_dir())?;
    std::fs::write(&path, app::lua::starter())?;
    Ok(path)
}

/// The plugin spec of init.lua, read without loading plugins (`devcmd plugins`).
pub fn plugin_specs() -> (Vec<crate::plugins::Spec>, Vec<String>) {
    app::plugins::read_specs(&config_dir())
}

/// Starts the TUI; `clean`: without init.lua.
pub fn run(cwd: PathBuf, clean: bool) -> Result<()> {
    run_with(cwd, clean, |_| {})
}

/// `devcmd t3 chat`: the TUI in the T3 chat tool, on `thread` if given.
pub fn run_t3chat(cwd: PathBuf, thread: Option<String>, on: String) -> Result<()> {
    run_with(cwd, false, move |app| app::t3chat::start(app, thread, on))
}

/// The TUI; `setup` runs once the app is ready.
fn run_with(cwd: PathBuf, clean: bool, setup: impl FnOnce(&mut App)) -> Result<()> {
    let started = std::time::Instant::now();
    let mut terminal = ratatui::init();
    execute!(io::stdout(), EnableMouseCapture)?;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        prev_hook(info);
    }));

    let mut app = App::new_lazy(cwd);
    app.layout.load_prefs(layout::state_file());
    if !clean {
        app.load_init(&config_dir());
    }
    // Recent repositories and the start screen (`[tui] startscreen`).
    app.start_init(app::start::recent_file(), started.elapsed());
    app.fire("UIEnter", "", Vec::new());
    app.plugins_startup();
    // Every installation serves; without background service the TUI does.
    app.ensure_server();
    setup(&mut app);
    // `DEVCMD_TUI_EXIT=first-frame`: draw once, report the time to the first
    // frame on stderr and quit (startup measurements, docs/development.md).
    let result = if std::env::var("DEVCMD_TUI_EXIT").is_ok_and(|v| v == "first-frame") {
        terminal
            .draw(|f| ui::draw(f, &mut app))
            .map(|_| ())
            .map_err(Into::into)
    } else {
        event_loop(&mut terminal, &mut app)
    };
    let first_frame = started.elapsed();

    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    drop(app); // stops an embedded server
    if std::env::var("DEVCMD_TUI_EXIT").is_ok_and(|v| v == "first-frame") {
        eprintln!(
            "first frame after {:.1} ms",
            first_frame.as_secs_f64() * 1000.0
        );
    }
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
        let timeout = if app.needs_fast_tick() {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(500)
        };
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(k) => {
                    app.on_user_key(k);
                    dirty = true;
                }
                Event::Mouse(m) => {
                    if !matches!(m.kind, MouseEventKind::Moved)
                        && (app.drag.is_some() || !matches!(m.kind, MouseEventKind::Drag(_)))
                    {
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
    execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    )?;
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
            let shell = std::env::var("SHELL").unwrap_or_else(|_| {
                if cfg!(windows) {
                    "cmd".into()
                } else {
                    "sh".into()
                }
            });
            let res = suspend(terminal, || {
                println!(
                    "\x1b[1;34mdevcmd\x1b[0m shell in \x1b[1m{}\x1b[0m — type \x1b[1mexit\x1b[0m to return\n",
                    dir.display()
                );
                Command::new(&shell)
                    .current_dir(&dir)
                    .env("DEVCMD_WORKTREE", &dir)
                    .status()
            })?;
            if let Err(e) = res {
                app.toast(Level::Error, format!("cannot start {shell}: {e}"));
            }
            app.after_change();
        }
        Effect::Command { dir, args, refresh } => {
            let Some((prog, rest)) = args.split_first() else {
                return Ok(());
            };
            let ok = suspend(terminal, || {
                // `$EDITOR` may contain arguments, e.g. "code --wait".
                let mut parts = prog.split_whitespace();
                let bin = parts.next().unwrap_or(prog);
                let status = Command::new(bin)
                    .args(parts)
                    .args(rest)
                    .current_dir(&dir)
                    .status();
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
                Ok(Some(bytes)) => {
                    app.spawn_resolve(v, c, crate::sync::conflicts::Choice::Current, Some(bytes))
                }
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
                let sym = c
                    .symbol()
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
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
        let Ok(dir) = std::env::var("DEVCMD_SNAPSHOT") else {
            return;
        };
        let keys = std::env::var("DEVCMD_KEYS").unwrap_or_default();
        let (w, h) = std::env::var("DEVCMD_SIZE")
            .ok()
            .and_then(|s| {
                s.split_once('x')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            })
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

    /// The interactive TUI reads only the status before its first frame; the
    /// other lists come from a worker, and an older result never replaces a
    /// newer one.
    #[test]
    fn lazy_git_lists() {
        let base = std::env::temp_dir().join(format!("devcmd-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&base)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            )
        };
        git(&["init", "-q", "-b", "main"]);
        for i in 0..3 {
            std::fs::write(base.join("a.txt"), format!("{i}")).unwrap();
            git(&["add", "a.txt"]);
            git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                &format!("c{i}"),
            ]);
        }
        std::fs::write(base.join("b.txt"), "new").unwrap();
        let mut app = App::new_lazy(base.clone());
        assert_eq!(app.status.files.len(), 1, "status before the first frame");
        assert!(app.log.is_empty(), "log comes later");
        assert!(app.needs_fast_tick(), "ticks fast while the worker runs");
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while app.log.is_empty() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
            app.tick();
        }
        assert_eq!(app.log.iter().filter(|l| l.commit.is_some()).count(), 3);
        assert_eq!(app.branches.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Text frames of every tool at 80×24, 120×40 and 200×50 (design review):
    /// `DEVCMD_FRAMES=<dir> DEVCMD_SNAPSHOT=<repo> cargo test frames -- --ignored`
    #[test]
    #[ignore]
    fn frames() {
        let (Ok(out), Ok(repo)) = (
            std::env::var("DEVCMD_FRAMES"),
            std::env::var("DEVCMD_SNAPSHOT"),
        ) else {
            return;
        };
        std::fs::create_dir_all(&out).unwrap();
        let mut app = App::new(PathBuf::from(repo));
        app.cfg.tui = Default::default();
        app.apply_tui_config();
        let ids: Vec<&str> = std::env::var("DEVCMD_TOOLS")
            .map(|t| t.split(',').map(|s| &*s.to_string().leak()).collect())
            .unwrap_or_else(|_| {
                vec![
                    "start", "git", "log", "devices", "run", "ports", "sync", "monitor",
                    "security", "repos", "clean", "dotfiles", "t3", "t3chat", "backups", "cache",
                    "updates", "commands", "plugins", "docker",
                ]
            });
        for id in ids {
            app.run_action(&format!("tool.open:{id}"));
            std::thread::sleep(Duration::from_millis(300));
            app.tick();
            for (w, h) in [(80u16, 24u16), (120, 40), (200, 50)] {
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                term.draw(|f| ui::draw(f, &mut app)).unwrap();
                std::fs::write(format!("{out}/{id}-{w}x{h}.txt"), dump(&term)).unwrap();
            }
        }
    }

    /// Frame and tick costs per tool for a repository (docs/development.md):
    /// `DEVCMD_BENCH=<repo> cargo test --release draw_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn draw_bench() {
        let Ok(dir) = std::env::var("DEVCMD_BENCH") else {
            return;
        };
        let t = std::time::Instant::now();
        let mut app = App::new(PathBuf::from(dir));
        println!("App::new {:>8.2} ms", t.elapsed().as_secs_f64() * 1e3);
        let t = std::time::Instant::now();
        app.after_change();
        println!(
            "after_change (blocking) {:>8.2} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let mut lazy = App::new_lazy(PathBuf::from(std::env::var("DEVCMD_BENCH").unwrap()));
        println!("App::new_lazy {:>8.2} ms", t.elapsed().as_secs_f64() * 1e3);
        let t = std::time::Instant::now();
        lazy.after_change();
        println!(
            "after_change (lazy, UI thread) {:>8.2} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        drop(lazy);
        let t = std::time::Instant::now();
        for _ in 0..20 {
            app.refresh_sync(false);
        }
        println!(
            "refresh_sync {:>8.3} ms",
            t.elapsed().as_secs_f64() * 1e3 / 20.0
        );
        let mut term = Terminal::new(TestBackend::new(200, 50)).unwrap();
        for id in [
            "git", "log", "devices", "run", "ports", "clean", "monitor", "security", "repos",
            "start",
        ] {
            app.run_action(&format!("tool.open:{id}"));
            app.tick();
            term.draw(|f| ui::draw(f, &mut app)).unwrap();
            let n = 50;
            let t = std::time::Instant::now();
            for _ in 0..n {
                term.draw(|f| ui::draw(f, &mut app)).unwrap();
            }
            let draw = t.elapsed().as_secs_f64() * 1e3 / n as f64;
            let t = std::time::Instant::now();
            for _ in 0..n {
                app.tick();
            }
            let tick = t.elapsed().as_secs_f64() * 1e3 / n as f64;
            println!("{id:<9} draw {draw:>7.3} ms   tick {tick:>7.3} ms");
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
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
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
        assert!(
            app.status
                .files
                .iter()
                .all(|f| f.section == crate::git::Section::Staged)
        );
        press(&mut app, KeyCode::Char('c'));
        assert!(matches!(app.modal, Some(Modal::Commit { .. })));
        typ(&mut app, "First commit");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        typ(&mut app, "Body with ümlauts");
        ctrl(&mut app, 's');
        assert!(app.modal.is_none(), "commit dialog should close");
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%B"]),
            "First commit\n\nBody with ümlauts"
        );
        assert!(app.status.files.is_empty());

        // Single-file staging with space.
        std::fs::write(repo.join("a.txt"), "changed\n").unwrap();
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        press(&mut app, KeyCode::Char('R'));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "a.txt");

        // New branch from the branches tab.
        app.run_action("tool.open:branches");
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "feature/x");
        press(&mut app, KeyCode::Enter);
        assert_eq!(git(&repo, &["branch", "--show-current"]), "feature/x");

        // Worktree for a new branch at the default location.
        app.run_action("tool.open:worktrees");
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "hotfix");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let wt = base.join("repo-hotfix");
        assert!(
            wt.join("a.txt").exists(),
            "worktree created at {}",
            wt.display()
        );
        assert_eq!(app.worktrees.len(), 2);

        // Stash with message, then pop it.
        app.run_action("tool.open:stash");
        press(&mut app, KeyCode::Char('n'));
        typ(&mut app, "wip");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.stashes.len(), 1);
        press(&mut app, KeyCode::Char('o'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.stashes.len(), 0);
        assert!(repo.join("c.txt").exists());

        // Remove the worktree again (confirm dialog).
        app.run_action("tool.open:worktrees");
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
        app.layout.sidebar = Some(crate::tui::layout::Sidebar::Hidden);
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let click = |app: &mut App, x: u16, y: u16| {
            app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        // Row 4 is the first list row (header), row 5 the first file.
        click(&mut app, 5, 6);
        assert_eq!(app.status_pane.selected(), 2);
        // Clicking a section header must not select it.
        click(&mut app, 5, 4);
        assert_eq!(app.status_pane.selected(), 2);
        // Footer hint "a all" stages everything.
        let (rect, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Key(KeyCode::Char('a'), _)))
            .unwrap();
        click(&mut app, rect.x, rect.y);
        assert!(
            app.status
                .files
                .iter()
                .all(|f| f.section == crate::git::Section::Staged)
        );
        // Tab bar.
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let (rect, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Tool("devices")))
            .unwrap();
        click(&mut app, rect.x + 1, rect.y);
        assert_eq!(app.tab, Tab::Server);
        // Wheel over the list moves the selection.
        app.run_action("tool.open:status");
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 5,
            row: 6,
            modifiers: KeyModifiers::NONE,
        });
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
        let key = |app: &mut App, c: char| {
            app.on_user_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
        };
        let screen = |term: &Terminal<TestBackend>| {
            term.backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };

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
        assert!(
            app.palette
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|a| a.label == "Git Files: commit")
        );
        app.on_user_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.palette.is_none());

        // Errors are unread until the notification center was opened.
        app.toast(Level::Error, "push failed");
        assert_eq!(app.notes.unread, 1);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let bell = format!("{} 1", super::theme::icon("\u{f0f3}", "●", "!"));
        assert!(screen(&term).contains(&bell));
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
        let screen = |term: &Terminal<TestBackend>| {
            term.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };

        // Storage view with a report (no real scan).
        app.tab = Tab::Clean;
        app.clean_scanned = true;
        app.storage.on = true;
        app.storage.report = Some(crate::space::Report {
            disk_total: 100_000_000_000,
            disk_free: 20_000_000_000,
            items: vec![
                crate::space::Item {
                    key: "npm".into(),
                    name: "npm cache".into(),
                    group: "Developer tools".into(),
                    size: 3_000_000_000,
                    safe: true,
                    ..Default::default()
                },
                crate::space::Item {
                    key: "vm".into(),
                    name: "Virtual machines".into(),
                    group: "VMs".into(),
                    size: 9_000_000_000,
                    safe: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        app.storage.pane.set_len(app.storage.rows().len());
        app.reload_detail(true);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let text = screen(&term);
        assert!(
            text.contains("npm cache")
                && text.contains("Virtual machines")
                && text.contains("safe to delete")
        );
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
        app.cfg.schedules = vec![crate::config::ScheduleConfig {
            name: "nightly".into(),
            args: vec!["test".into()],
            every: 86_400,
            paused: true,
            ..Default::default()
        }];
        app.scheduled.pane.set_len(1);
        app.reload_detail(true);
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        let text = screen(&term);
        assert!(
            text.contains("nightly") && text.contains("devcmd test") && text.contains("paused")
        );

        // Run tab: project actions menu and dev server picker.
        app.tab = Tab::Run;
        app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        term.draw(|f| super::ui::draw(f, &mut app)).unwrap();
        assert!(screen(&term).contains("Hooks: install"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Rows of the screen as text.
    fn rows(term: &ratatui::Terminal<ratatui::backend::TestBackend>) -> Vec<String> {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// A repository and an app with the default `[tui]` (not the user's).
    fn tui_app(name: &str) -> (std::path::PathBuf, App) {
        let base = std::env::temp_dir().join(format!("devcmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        git(&base, &["init", "-q", "-b", "main"]);
        std::fs::write(base.join("a.txt"), "a").unwrap();
        let mut app = App::new(base.clone());
        app.cfg.tui = Default::default();
        app.tui_config_path = Some(base.join("config.toml"));
        app.apply_tui_config();
        (base, app)
    }

    /// The Docker tool with fake data (tests never call docker): sections,
    /// detail views, per-section keymap modes, confirmations, the filter.
    #[test]
    fn docker_tool() {
        use super::app::docker::{self, Section};
        use super::devtabs::Container;
        use crate::dockerm as dm;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (base, mut app) = tui_app("dockertool");
        app.layout.sidebar = Some(crate::tui::layout::Sidebar::Hidden);
        let mut term = Terminal::new(TestBackend::new(160, 34)).unwrap();
        let draw = |term: &mut Terminal<TestBackend>, app: &mut App| {
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            rows(term).join("\n")
        };
        app.run_action("tool.open:docker");
        assert_eq!(app.tab, Tab::Docker);
        let eng = dm::Eng {
            name: "box (this device)".into(),
            ..Default::default()
        };
        let c = |name: &str, project: &str, service: &str, state: &str| Container {
            device: eng.name.clone(),
            id: format!("{name:0>12}").chars().take(12).collect(),
            name: name.into(),
            image: "nginx:1".into(),
            state: state.into(),
            status: if state == "running" {
                "Up 2 hours".into()
            } else {
                "Exited (1) 1 hour ago".into()
            },
            ports: "0.0.0.0:8080->80/tcp".into(),
            project: project.into(),
            service: service.into(),
            ..Default::default()
        };
        let d = &mut app.docker;
        d.containers = vec![
            c("shop-web-1", "shop", "web", "running"),
            c("shop-db-1", "shop", "db", "exited"),
            c("loose", "", "", "running"),
        ];
        d.projects = docker::projects(&d.containers);
        d.rows = docker::compose_rows(&d.projects);
        d.images = vec![dm::Image {
            eng: eng.clone(),
            id: "84962f84a57f".into(),
            repo: "nginx".into(),
            tag: "1".into(),
            size: "190MB".into(),
            created: "3 days ago".into(),
            containers: 2,
        }];
        d.volumes = vec![dm::Volume {
            eng: eng.clone(),
            name: "pgdata".into(),
            driver: "local".into(),
            size: "1.1GB".into(),
            links: 1,
            ..Default::default()
        }];
        d.networks = vec![dm::Network {
            eng: eng.clone(),
            id: "d6fd36b50f2e".into(),
            name: "shop_default".into(),
            driver: "bridge".into(),
            subnet: "172.18.0.0/16".into(),
            containers: vec![("shop-web-1".into(), "172.18.0.2/16".into())],
            ..Default::default()
        }];
        d.systems = vec![dm::System {
            eng: eng.clone(),
            df: dm::parse_df(
                r#"{"Active":"2","Reclaimable":"10GB (67%)","Size":"15GB","TotalCount":"47","Type":"Images"}"#,
            ),
            info: vec![("CPUs".into(), "20".into())],
        }];
        for (i, n) in [3, 1, 1, 1, 3, 1].into_iter().enumerate() {
            d.panes[i].set_len(n);
        }
        app.reload_detail(true);
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("1 Containers")
                && screen.contains("6 System")
                && screen.contains("logs·stats·info·top·json"),
            "{screen}"
        );
        assert!(
            screen.contains("shop-web-1")
                && screen.contains(":8080")
                && screen.contains("2/3 running"),
            "{screen}"
        );
        assert!(
            screen.contains("follow logs") && screen.contains("open port"),
            "{screen}"
        );
        assert_eq!(app.key_chain().0[0], "docker");

        // v: stats view; waits for the first sample.
        press(&mut app, KeyCode::Char('v'));
        assert!(draw(&mut term, &mut app).contains("waiting for the first sample"));
        // D asks first; n cancels without running anything.
        press(&mut app, KeyCode::Char('D'));
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { message, danger: true, .. }) if message.contains("Stop and remove shop-web-1"))
        );
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modal.is_none() && !app.jobs.iter().any(|j| j.starts_with("docker")));
        // e picks a shell.
        press(&mut app, KeyCode::Char('e'));
        assert!(
            matches!(&app.modal, Some(Modal::Pick { title, items, .. }) if title.contains("Shell in shop-web-1") && items.len() == 7)
        );
        press(&mut app, KeyCode::Esc);

        // Sections: own modes, lists and details computed from what is loaded.
        for (key, sec, mode, want) in [
            ('2', Section::Images, "docker_images", "used by 2"),
            ('3', Section::Volumes, "docker_volumes", "1.1GB"),
            ('4', Section::Networks, "docker_networks", "1 connected"),
            ('5', Section::Compose, "docker_compose", "files elsewhere"),
            ('6', Section::System, "docker_system", "images 15GB"),
        ] {
            press(&mut app, KeyCode::Char(key));
            assert_eq!(app.docker.section, sec);
            assert_eq!(app.key_chain().0[0], mode);
            let screen = draw(&mut term, &mut app);
            assert!(screen.contains(want), "{sec:?}: {screen}");
        }
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("Images") && screen.contains("10GB (67%)"),
            "{screen}"
        );
        // X in System: choose what, then confirm.
        press(&mut app, KeyCode::Char('X'));
        assert!(matches!(&app.modal, Some(Modal::Pick { items, .. }) if items.len() == 8));
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { message, .. }) if message.contains("all stopped containers on box"))
        );
        press(&mut app, KeyCode::Char('n'));

        // Networks: info from the listing; ctrl+f filters the detail.
        press(&mut app, KeyCode::Char('4'));
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("172.18.0.0/16") && screen.contains("shop-web-1"),
            "{screen}"
        );
        ctrl(&mut app, 'f');
        assert_eq!(app.key_chain().0[0], "filter");
        typ(&mut app, "subnet");
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("/subnet") && !screen.contains("172.18.0.2/16"),
            "{screen}"
        );
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        assert!(app.docker.filter.is_empty());

        // Compose: a service row and its status; files elsewhere → no up.
        press(&mut app, KeyCode::Char('5'));
        press(&mut app, KeyCode::Char('j'));
        app.reload_detail(false);
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("Status · shop/db") && screen.contains("shop-db-1"),
            "{screen}"
        );
        press(&mut app, KeyCode::Char('u'));
        assert!(app.procs.is_empty() && app.modal.is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The tools with their own views: launcher, rendering, the command form
    /// (key-driven; nothing is run), the dotfiles list and its editor.
    #[test]
    fn registered_tools() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (base, mut app) = tui_app("regtools");
        let mut term = Terminal::new(TestBackend::new(140, 34)).unwrap();
        let draw = |term: &mut Terminal<TestBackend>, app: &mut App| {
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            rows(term).join("\n")
        };
        // `/` finds them by name and by words of their description.
        press(&mut app, KeyCode::Char('/'));
        typ(&mut app, "dotf");
        assert_eq!(
            app.launcher.as_ref().unwrap().chosen().unwrap().id,
            "dotfiles"
        );
        press(&mut app, KeyCode::Esc);
        for (q, id) in [
            ("t3", "t3"),
            ("backup", "backups"),
            ("sccache", "cache"),
            ("updat", "updates"),
            ("db", "db"),
        ] {
            press(&mut app, KeyCode::Char('/'));
            typ(&mut app, q);
            assert_eq!(
                app.launcher.as_ref().unwrap().chosen().unwrap().id,
                id,
                "{q}"
            );
            press(&mut app, KeyCode::Esc);
        }
        // The default toolbar is unchanged.
        assert_eq!(app.toolbar, super::tools::DEFAULT_TOOLBAR.to_vec());

        // Commands: the clap tree, a filter, a form with flags and a device field.
        app.open_tool(super::tools::find("commands").unwrap());
        assert_eq!(app.tab, Tab::Commands);
        press(&mut app, KeyCode::Char('f'));
        typ(&mut app, "t3 move");
        press(&mut app, KeyCode::Enter);
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("devcmd commands")
                && screen.contains("t3 move")
                && screen.contains("usage  devcmd t3 move"),
            "{screen}"
        );
        press(&mut app, KeyCode::Enter);
        let form = app.form.as_ref().expect("form opens");
        assert_eq!(form.path, ["t3", "move"]);
        // Down to --keep and toggle it, type a thread id into the positional field.
        let keep = form.fields.iter().position(|f| f.id == "keep").unwrap();
        let thread = form.fields.iter().position(|f| f.id == "thread").unwrap();
        for _ in 0..keep {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Char(' '));
        for _ in keep..thread {
            press(&mut app, KeyCode::Down);
        }
        typ(&mut app, "abc q");
        assert_eq!(
            app.form.as_ref().unwrap().args(),
            vec!["t3", "move", "--keep", "abc q"]
        );
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("$ devcmd t3 move --keep 'abc q'") && screen.contains("[x]"),
            "{screen}"
        );
        // --to is required: clap refuses, the form stays.
        ctrl(&mut app, 's');
        assert!(app.modal.is_none() && app.form.is_some());
        let to = app
            .form
            .as_ref()
            .unwrap()
            .fields
            .iter()
            .position(|f| f.id == "to")
            .unwrap();
        app.form.as_mut().unwrap().sel = to;
        typ(&mut app, "mac");
        ctrl(&mut app, 's');
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { message, .. }) if message.contains("devcmd t3 move --to mac --keep 'abc q'"))
        );
        // No: back in the form; esc closes it.
        press(&mut app, KeyCode::Char('n'));
        assert!(
            app.form.is_some() && app.procs.is_empty(),
            "{:?}",
            app.procs
                .iter()
                .map(|p| p.title.clone())
                .collect::<Vec<_>>()
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.form.is_none());

        // Dotfiles: rows, states, versions; e opens the editor, keys go to it.
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".zshenv"), "export A=1\n").unwrap();
        app.set_tab(Tab::Dotfiles);
        app.dotfiles.loading = false;
        let ov = crate::dotfiles::Overview {
            set_up: true,
            host: "this device".into(),
            shared: false,
            sharing: "not shared".into(),
            entries: vec![".zshenv".into()],
            files: vec![crate::dotfiles::FileStatus {
                entry: ".zshenv".into(),
                rel: ".zshenv".into(),
                srel: "home/.zshenv##os.linux".into(),
                variants: vec![None, Some("os.linux".into())],
                state: crate::dotfiles::FileState::ChangedHere,
            }],
            skipped: vec![(
                ".config/x/id_rsa".into(),
                "private keys are never synced".into(),
            )],
            os: "linux".into(),
            hostname: "box".into(),
            ..Default::default()
        };
        app.dot_set(ov);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        app.reload_detail(true);
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("~/.zshenv [os.linux] +1  ● changed here")
                && screen.contains("not shared"),
            "{screen}"
        );
        assert!(
            screen.contains("~/.config/x/id_rsa  private keys are never synced"),
            "{screen}"
        );
        assert!(
            screen.contains("[os.linux]   ([…] = used here)"),
            "{screen}"
        );
        assert!(
            screen.contains("edit store version") && screen.contains("new version"),
            "{screen}"
        );
        // The editor (on a file of a test home), typing, ^s saves, esc closes.
        let text = std::fs::read_to_string(home.join(".zshenv")).unwrap();
        app.dotfiles.edit = Some(dotfiles::Edit {
            rel: ".zshenv".into(),
            target: dotfiles::Target::Home,
            editor: super::editor::Editor::code(&text),
            saved: text,
            home: home.clone(),
            store: base.join("store"),
        });
        typ(&mut app, "# q1/");
        let screen = draw(&mut term, &mut app);
        assert!(
            screen.contains("~/.zshenv ")
                && screen.contains("● modified")
                && screen.contains("1  # q1/export A=1"),
            "{screen}"
        );
        assert_eq!(
            app.tab,
            Tab::Dotfiles,
            "typing in the editor must not switch tools"
        );
        ctrl(&mut app, 's');
        assert_eq!(
            std::fs::read_to_string(home.join(".zshenv")).unwrap(),
            "# q1/export A=1\n"
        );
        press(&mut app, KeyCode::Esc);
        assert!(app.dotfiles.edit.is_none());

        // The other views render.
        for tab in [Tab::T3, Tab::Backups, Tab::Cache, Tab::Updates] {
            app.tab = tab;
            let screen = draw(&mut term, &mut app);
            let want = match tab {
                Tab::T3 => "Threads ·",
                Tab::Backups => "Nothing mirrored",
                Tab::Cache => "Use a device's cache",
                _ => "Update all devices",
            };
            assert!(screen.contains(want), "{tab:?}: {screen}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn toolbar_and_launcher() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let (base, mut app) = tui_app("toolbar");
        let mut term = Terminal::new(TestBackend::new(140, 30)).unwrap();
        let draw = |term: &mut Terminal<TestBackend>, app: &mut App| {
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            rows(term)
        };
        // Pinned tools only, with icons and keys; `/ more` at the right.
        let screen = draw(&mut term, &mut app);
        assert!(
            screen[0].starts_with(
                " ◆ devcmd    g ± Git 1    d ⌂ Devices    r ▶ Run    p ⇌ Ports    k ◫ Docker   "
            ) && screen[0].ends_with("/ more"),
            "{}",
            screen[0]
        );
        assert!(screen[1].contains("━━━━━━━━━━"), "{}", screen[1]);
        // A tool that is not pinned opens in the temporary slot, which the next one replaces.
        app.run_action("tool.open:sync");
        assert_eq!(app.tab, Tab::Sync);
        let screen = draw(&mut term, &mut app);
        assert!(
            screen[0].contains("k ◫ Docker  │  v ⇅ Sync"),
            "{}",
            screen[0]
        );
        app.run_action("tool.open:security");
        let screen = draw(&mut term, &mut app);
        assert!(
            screen[0].contains("│  s ⚷ Security") && !screen[0].contains("Sync"),
            "{}",
            screen[0]
        );
        // [ / ] cycle through the toolbar.
        press(&mut app, KeyCode::Char(']'));
        assert_eq!(app.tab, Tab::Status);
        press(&mut app, KeyCode::Char('['));
        assert_eq!(app.tab, Tab::Security);

        // `/` opens the launcher: recently used first, then the registry.
        press(&mut app, KeyCode::Char('/'));
        let l = app.launcher.as_ref().unwrap();
        assert_eq!(
            l.matches.iter().take(3).map(|t| t.id).collect::<Vec<_>>(),
            ["security", "git", "sync"]
        );
        let screen = draw(&mut term, &mut app);
        let all = screen.join("\n");
        assert!(
            all.contains(" Tools ")
                && all.contains(" Preview ")
                && all.contains("What paired devices may use here"),
            "{all}"
        );
        assert!(
            all.contains("◐ Themes") && all.contains("temporary slot"),
            "{all}"
        );
        typ(&mut app, "git");
        assert_eq!(app.launcher.as_ref().unwrap().chosen().unwrap().id, "git");
        press(&mut app, KeyCode::Enter);
        assert!(app.launcher.is_none());
        assert_eq!(app.tab, Tab::Status);
        press(&mut app, KeyCode::Char('/'));
        press(&mut app, KeyCode::Esc);
        assert!(app.launcher.is_none());

        // Mouse: `/ more`, a launcher row, a toolbar entry.
        let click = |app: &mut App, r: ratatui::layout::Rect| {
            app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: r.x + 1,
                row: r.y,
                modifiers: KeyModifiers::NONE,
            })
        };
        draw(&mut term, &mut app);
        let (more, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Key(KeyCode::Char('/'), _)))
            .unwrap();
        click(&mut app, more);
        assert!(app.launcher.is_some());
        draw(&mut term, &mut app);
        let (row, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Launcher(1)))
            .unwrap();
        let second = app.launcher.as_ref().unwrap().matches[1].id;
        click(&mut app, row);
        assert!(app.launcher.is_none());
        assert_eq!(app.tab.tool().id, second);
        draw(&mut term, &mut app);
        let (git, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Tool("git")))
            .unwrap();
        click(&mut app, git);
        assert_eq!(app.tab.tool().id, "git");

        // The palette lists tools; pinning saves only `[tui] toolbar`.
        std::fs::write(base.join("config.toml"), "[server]\nport = 19555\n").unwrap();
        app.run_action("tool.open:sync");
        app.run_palette(super::palette::Run::Pin("sync", true));
        assert!(app.toolbar.contains(&"sync") && app.transient.is_none());
        let saved = std::fs::read_to_string(base.join("config.toml")).unwrap();
        assert!(
            saved.contains("port = 19555") && saved.contains("\"sync\""),
            "{saved}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn theme_picker_previews_saves_and_reverts() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        let (base, mut app) = tui_app("picker");
        let cfg = base.join("config.toml");
        std::fs::write(&cfg, "[server]\nport = 19556\n\n[tui]\ntheme = \"default\"\n\n[tui.keys]\npalette = \"ctrl+k\"\n").unwrap();
        let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
        let logo_bg = |term: &mut Terminal<TestBackend>, app: &mut App| {
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            term.backend().buffer()[(2, 0)].bg
        };
        assert_eq!(logo_bg(&mut term, &mut app), Color::Rgb(137, 180, 250));
        // Opened from the launcher; moving previews at once.
        press(&mut app, KeyCode::Char('/'));
        typ(&mut app, "themes");
        press(&mut app, KeyCode::Enter);
        assert!(app.picker.is_some());
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(super::theme::current(), "catppuccin-macchiato");
        assert_eq!(logo_bg(&mut term, &mut app), Color::Rgb(0x8a, 0xad, 0xf4));
        let screen = rows(&term).join("\n");
        assert!(
            screen.contains(" Themes ")
                && screen.contains("catppuccin-latte")
                && screen.contains("light"),
            "{screen}"
        );
        // esc reverts.
        press(&mut app, KeyCode::Esc);
        assert!(app.picker.is_none());
        assert_eq!(super::theme::current(), "catppuccin-mocha");
        assert_eq!(logo_bg(&mut term, &mut app), Color::Rgb(137, 180, 250));

        // Nord, double borders, opaque background; ⏎ saves only [tui].
        app.open_tool(super::tools::find("themes").unwrap());
        let nord = app
            .picker
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .position(|r| *r == super::picker::Row::Theme("nord"))
            .unwrap();
        app.picker_click(nord);
        press(&mut app, KeyCode::Tab);
        assert_eq!(super::theme::current(), "nord");
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::Char('l'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char(' '));
        let look = super::theme::look();
        assert_eq!(
            (look.border, look.transparent),
            (super::theme::BorderStyle::Double, false)
        );
        press(&mut app, KeyCode::Enter);
        assert!(app.picker.is_none());
        let saved = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            saved.contains("theme = \"nord\"")
                && saved.contains("border = \"double\"")
                && saved.contains("transparent = false"),
            "{saved}"
        );
        assert!(
            saved.contains("port = 19556") && saved.contains("palette = \"ctrl+k\""),
            "{saved}"
        );
        assert_eq!(app.cfg.tui.theme, "nord");
        // The saved look is active: nord colours, double borders, nord background everywhere.
        assert_eq!(logo_bg(&mut term, &mut app), Color::Rgb(0x88, 0xc0, 0xd0));
        let screen = rows(&term).join("\n");
        assert!(screen.contains('╔') && screen.contains('╝'), "{screen}");
        assert_eq!(
            term.backend().buffer()[(60, 20)].bg,
            Color::Rgb(0x2e, 0x34, 0x40)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn styles_render() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        let (base, mut app) = tui_app("styles");
        app.layout.sidebar = Some(crate::tui::layout::Sidebar::Hidden);
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut render = |app: &mut App, tui: crate::config::TuiConfig| {
            app.cfg.tui = tui;
            app.apply_tui_config();
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            (rows(&term), term.backend().buffer().clone())
        };
        // Compact, ascii, plain status line: the toolbar next to the name, no icons, no pills, no gaps.
        let (screen, _) = render(
            &mut app,
            crate::config::TuiConfig {
                density: "compact".into(),
                icons: "ascii".into(),
                statusline: "plain".into(),
                ..Default::default()
            },
        );
        assert!(
            screen[0].starts_with(" =  devcmd   g Git 1  d Devices  r Run"),
            "{}",
            screen[0]
        );
        assert!(screen[2].starts_with("╭"), "{}", screen[2]);
        assert!(
            screen[28].contains(" NORMAL ")
                && screen[28].contains("devcmd-styles")
                && screen[28].contains(" @main"),
            "{}",
            screen[28]
        );
        // Powerline with Nerd Font glyphs; no borders.
        let (screen, buf) = render(
            &mut app,
            crate::config::TuiConfig {
                statusline: "powerline".into(),
                icons: "nerd".into(),
                border: "none".into(),
                ..Default::default()
            },
        );
        assert!(
            screen[0].contains('\u{e0b0}')
                && screen[28].contains('\u{e0b0}')
                && screen[28].contains('\u{e0a0}'),
            "{}",
            screen[28]
        );
        assert!(
            !screen.join("").contains('╭') && screen[3].contains("Files"),
            "{}",
            screen[3]
        );
        // The arrow after the logo takes the next segment's colour as background.
        let arrow = (0..120)
            .find(|x| buf[(*x, 0)].symbol() == "\u{e0b0}")
            .unwrap();
        assert_eq!(buf[(arrow, 0)].fg, super::theme::ACCENT);
        // Light scheme with an opaque background; overrides on top.
        let mut colors = std::collections::BTreeMap::new();
        colors.insert("accent".to_string(), "#ff8800".to_string());
        let (_, buf) = render(
            &mut app,
            crate::config::TuiConfig {
                theme: "gruvbox-light".into(),
                transparent: Some(false),
                colors,
                ..Default::default()
            },
        );
        assert_eq!(buf[(5, 0)].bg, Color::Rgb(255, 136, 0));
        assert_eq!(buf[(60, 20)].bg, Color::Rgb(0xfb, 0xf1, 0xc7));
        assert_eq!(buf[(0, 28)].bg, Color::Rgb(255, 136, 0), "the mode segment");
        assert_eq!(
            buf[(70, 28)].bg,
            Color::Rgb(0xf2, 0xe5, 0xbc),
            "the status bar"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn screen_text(
        term: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
        app: &mut App,
    ) -> String {
        term.draw(|f| super::ui::draw(f, app)).unwrap();
        rows(term).join("\n")
    }

    fn user(app: &mut App, code: KeyCode) {
        app.on_user_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The sidebar: shapes by width, <C-b> / <C-w>b, the keyboard in the
    /// tree, folding groups and Git panels, mouse.
    #[test]
    fn sidebar() {
        use crate::tui::layout::Sidebar;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let (base, mut app) = tui_app("sidebar");
        let draw = |app: &mut App, w: u16, h: u16| {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            rows(&term).join("\n")
        };
        let ctrl = |app: &mut App, c: char| {
            app.on_user_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
        };
        let ctrl_w = |app: &mut App, c: char| {
            app.on_user_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
            app.on_user_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        };
        let has_hit = |app: &App, id: &str| {
            app.hits
                .iter()
                .any(|(_, h)| matches!(h, Hit::Tool(t) if *t == id))
        };
        app.run_action("tool.open:run");
        // auto: the tree from 150 columns with a breadcrumb instead of the toolbar, icons from 100, nothing below.
        let s = draw(&mut app, 200, 50);
        assert!(
            s.contains("WORKSPACE")
                && s.contains("Workspace › ")
                && s.contains("« collapse")
                && !s.contains("/ more"),
            "{s}"
        );
        assert!(has_hit(&app, "monitor"));
        let s = draw(&mut app, 120, 40);
        assert!(
            !s.contains("WORKSPACE") && s.contains("/ more") && has_hit(&app, "monitor"),
            "{s}"
        );
        draw(&mut app, 80, 24);
        assert!(!has_hit(&app, "monitor"));
        // <C-b>: expanded ↔ icons; <C-w>b: … → hidden.
        draw(&mut app, 120, 40);
        ctrl(&mut app, 'b');
        assert_eq!(app.layout.sidebar, Some(Sidebar::Expanded));
        assert!(draw(&mut app, 120, 40).contains("WORKSPACE"));
        ctrl(&mut app, 'b');
        assert_eq!(app.layout.sidebar, Some(Sidebar::Rail));
        ctrl_w(&mut app, 'b');
        assert_eq!(app.layout.sidebar, Some(Sidebar::Hidden));
        draw(&mut app, 120, 40);
        assert!(!has_hit(&app, "monitor"));
        // <C-w>e: the tree peeks open with the keyboard in it; j moves, ⏎ opens.
        ctrl_w(&mut app, 'e');
        assert!(app.sidebar.focused);
        let s = draw(&mut app, 120, 40);
        assert!(
            s.contains("WORKSPACE") && s.contains("TOOLS") && s.contains("fold group"),
            "{s}"
        );
        user(&mut app, KeyCode::Char('j'));
        user(&mut app, KeyCode::Enter);
        assert_eq!(app.tab, Tab::Ports);
        assert!(!app.sidebar.focused);
        // h goes to the group, space folds it (kept), esc leaves.
        ctrl_w(&mut app, 'e');
        user(&mut app, KeyCode::Char('h'));
        user(&mut app, KeyCode::Char(' '));
        assert_eq!(app.layout.groups, vec!["Workspace".to_string()]);
        let s = draw(&mut app, 120, 40);
        assert!(s.contains("▸ WORKSPACE") && !s.contains("Commands"), "{s}");
        user(&mut app, KeyCode::Esc);
        assert!(!app.sidebar.focused && app.tab == Tab::Ports);
        // The mouse: a group row unfolds, a tool row opens the tool.
        app.layout.sidebar = Some(Sidebar::Expanded);
        draw(&mut app, 160, 40);
        let click = |app: &mut App, r: ratatui::layout::Rect| {
            app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: r.x + 1,
                row: r.y,
                modifiers: KeyModifiers::NONE,
            })
        };
        let (g, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Group(0)))
            .unwrap();
        click(&mut app, g);
        assert!(app.layout.groups.is_empty());
        draw(&mut app, 160, 40);
        let (m, _) = *app
            .hits
            .iter()
            .rev()
            .find(|(_, h)| matches!(h, Hit::Tool("monitor")))
            .unwrap();
        click(&mut app, m);
        assert_eq!(app.tab, Tab::Monitor);
        // Git: the panels sit below Git in the tree; <C-w>c folds the focused panel and moves on.
        app.run_action("tool.open:git");
        let s = draw(&mut app, 160, 40);
        assert!(
            s.contains("├ Files")
                && s.contains("└ Worktrees")
                && s.contains("Workspace › ")
                && s.contains("› Files"),
            "{s}"
        );
        ctrl_w(&mut app, 'c');
        assert_eq!(app.layout.prefs("git").folded, vec!["status".to_string()]);
        assert_eq!(app.tab, Tab::Branches);
        let s = draw(&mut app, 160, 40);
        assert!(
            s.contains("▸  1  Files") && s.contains("▾  2  Branches"),
            "{s}"
        );
        // Its chevron unfolds it again.
        let (r, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Fold(Tab::Status)))
            .unwrap();
        click(
            &mut app,
            ratatui::layout::Rect {
                x: r.x.saturating_sub(1),
                ..r
            },
        );
        assert!(app.layout.prefs("git").folded.is_empty());
        // Elsewhere <C-w>c only explains.
        app.run_action("tool.open:run");
        ctrl_w(&mut app, 'c');
        assert!(app.layout.prefs("run").folded.is_empty());
        // The mouse drags the line between list and detail, and the sidebar's edge.
        let mouse = |app: &mut App, kind: MouseEventKind, x: u16, y: u16| {
            app.on_mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        draw(&mut app, 160, 40);
        let (line, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Divider))
            .unwrap();
        let d = app.divider.unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            line.x,
            line.y + 3,
        );
        assert!(app.drag.is_some());
        let x = d.area.x + d.area.width * 7 / 10;
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            x,
            line.y + 3,
        );
        let s = draw(&mut app, 160, 40);
        assert!(s.contains('┃'), "{s}");
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            x,
            line.y + 3,
        );
        assert!(app.drag.is_none());
        let r = app.layout.prefs("run").ratio.unwrap();
        assert!((60..=72).contains(&r), "{r}");
        let (edge, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Edge))
            .unwrap();
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            edge.x,
            edge.y + 2,
        );
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            35,
            edge.y + 2,
        );
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            35,
            edge.y + 2,
        );
        assert_eq!(
            (app.layout.tree_width(), app.layout.sidebar),
            (36, Some(Sidebar::Expanded))
        );
        draw(&mut app, 160, 40);
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            35,
            edge.y + 2,
        );
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            4,
            edge.y + 2,
        );
        assert_eq!(app.layout.sidebar, Some(Sidebar::Rail));
        // <C-w>a: the Keys column on narrower terminals too, × hides it.
        app.layout.sidebar = Some(Sidebar::Hidden);
        assert!(!draw(&mut app, 140, 40).contains("maximise pane"));
        ctrl_w(&mut app, 'a');
        let s = draw(&mut app, 140, 40);
        assert!(s.contains("maximise pane") && s.contains("☰"), "{s}");
        let (x, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Action("win.aside")))
            .unwrap();
        click(
            &mut app,
            ratatui::layout::Rect {
                x: x.x.saturating_sub(1),
                ..x
            },
        );
        assert!(!draw(&mut app, 140, 40).contains("maximise pane"));
        // ☰ (sidebar hidden) puts the keyboard into it.
        let (m, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Action("win.explorer")))
            .unwrap();
        click(
            &mut app,
            ratatui::layout::Rect {
                x: m.x.saturating_sub(1),
                ..m
            },
        );
        assert!(app.sidebar.focused);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The shared layout: breakpoints (side by side, tabs, keys column),
    /// window keys (size, maximise, zen, focus) and every tool at three sizes.
    #[test]
    fn layout_adapts() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (base, mut app) = tui_app("layout-flow");
        let ctrl_w = |app: &mut App, c: char| {
            app.on_user_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
            app.on_user_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        };
        let draw = |app: &mut App, w: u16, h: u16| {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| super::ui::draw(f, app)).unwrap();
            rows(&term).join("\n")
        };
        app.run_action("tool.open:run");
        // Wide: list and detail side by side; very wide: the keys column too.
        let s = draw(&mut app, 120, 40);
        assert!(
            s.contains("Runs") && !s.contains(" list   detail ") && !s.contains("Keys"),
            "{s}"
        );
        let s = draw(&mut app, 200, 50);
        assert!(
            s.contains("Keys") && s.contains("build") && s.contains("maximise pane"),
            "{s}"
        );
        // Narrow and low: one pane and the strip; tab shows the other.
        let s = draw(&mut app, 80, 24);
        assert!(
            s.contains(" list   detail ") && s.contains("No runs yet"),
            "{s}"
        );
        user(&mut app, KeyCode::Tab);
        let s = draw(&mut app, 80, 24);
        assert!(!s.contains("No runs yet"), "{s}");
        user(&mut app, KeyCode::Tab);
        // <C-w>> grows the focused list; <C-w>= resets.
        draw(&mut app, 120, 40);
        ctrl_w(&mut app, '>');
        assert_eq!(app.layout.prefs("run").ratio, Some(41));
        ctrl_w(&mut app, '=');
        assert_eq!(app.layout.prefs("run").ratio, None);
        // <C-w>o: only the focused pane, the statusline says so.
        ctrl_w(&mut app, 'o');
        let s = draw(&mut app, 120, 40);
        assert!(
            app.layout.prefs("run").maximized && s.contains("RUN ⤢"),
            "{s}"
        );
        ctrl_w(&mut app, 'o');
        // <C-w>l / <C-w>h move the focus; <C-w>z hides the bars.
        ctrl_w(&mut app, 'l');
        assert_eq!(app.focus, Focus::Detail);
        ctrl_w(&mut app, 'h');
        assert_eq!(app.focus, Focus::List);
        ctrl_w(&mut app, 'z');
        let s = draw(&mut app, 120, 40);
        assert!(!s.contains("NORMAL") && !s.contains("/ more"), "{s}");
        ctrl_w(&mut app, 'z');
        assert!(draw(&mut app, 120, 40).contains("NORMAL"));
        // Git: <C-w>j cycles the panels.
        app.run_action("tool.open:status");
        draw(&mut app, 140, 40);
        ctrl_w(&mut app, 'j');
        assert_eq!(app.tab, Tab::Branches);
        // Options: no keys column, a fixed list share for Run.
        let mut layout = std::collections::BTreeMap::new();
        layout.insert("aside".to_string(), toml::Value::Boolean(false));
        layout.insert(
            "tools".to_string(),
            toml::Value::Table(toml::toml! { [run] ratio = 30 }),
        );
        app.cfg.tui.layout = layout;
        app.apply_tui_config();
        app.run_action("tool.open:run");
        assert!(!draw(&mut app, 200, 50).contains("Keys"));
        // Every tool, every size, every arrangement: no panics, the bars stay.
        let tools: Vec<&str> = super::tools::TOOLS
            .iter()
            .filter(|t| t.tab().is_some())
            .map(|t| t.id)
            .collect();
        for maximized in [false, true] {
            for id in &tools {
                app.run_action(&format!("tool.open:{id}"));
                if maximized {
                    ctrl_w(&mut app, 'o');
                }
                for (w, h) in [(80, 24), (120, 40), (200, 50), (40, 12)] {
                    let s = draw(&mut app, w, h);
                    assert!(
                        w < 60 || s.contains("NORMAL") || app.tab == Tab::Start,
                        "{id} {w}x{h}: {s}"
                    );
                }
                if maximized {
                    ctrl_w(&mut app, '=');
                }
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The Git tool: panels, switching (keys, leader, mouse) and the everyday
    /// actions it adds, on a throwaway repository with a bare remote.
    #[test]
    fn git_tool_panels_and_actions() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let (repo, mut app) = tui_app("gittool");
        for c in [
            ["config", "user.name", "T"],
            ["config", "user.email", "t@x"],
            ["config", "commit.gpgsign", "false"],
        ] {
            git(&repo, &c);
        }
        for (f, msg) in [("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")] {
            std::fs::write(repo.join(f), format!("{msg}\n")).unwrap();
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-qm", msg]);
        }
        let remote =
            std::env::temp_dir().join(format!("devcmd-gittool-remote-{}.git", std::process::id()));
        let _ = std::fs::remove_dir_all(&remote);
        Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&remote)
            .output()
            .unwrap();
        git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        app.after_change();
        let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();

        // Five panels and the main pane.
        let screen = screen_text(&mut term, &mut app);
        for t in [
            "1  Files ",
            " main · 0 files · 0 staged ",
            "2  Branches ",
            " 1 local · 1 remote ",
            "3  Commits ",
            "4  Stash",
            "5  Worktrees",
        ] {
            assert!(screen.contains(t), "{t}: {screen}");
        }
        // Switching through the keymap: <Tab>, numbers, 0 = main pane, esc back.
        user(&mut app, KeyCode::Tab);
        assert_eq!(app.tab, Tab::Branches);
        user(&mut app, KeyCode::BackTab);
        assert_eq!(app.tab, Tab::Status);
        user(&mut app, KeyCode::Char('3'));
        assert_eq!(app.tab, Tab::Log);
        assert!(
            screen_text(&mut term, &mut app).contains("Commit "),
            "the main pane shows the commit"
        );
        user(&mut app, KeyCode::Char('0'));
        assert_eq!(app.focus, Focus::Detail);
        user(&mut app, KeyCode::Esc);
        assert_eq!(app.focus, Focus::List);
        // <leader>gz: the Stash panel; Git reopens on the panel used last.
        for c in [' ', 'g', 'z'] {
            user(&mut app, KeyCode::Char(c));
        }
        assert_eq!(app.tab, Tab::Stash);
        app.run_action("tool.open:devices");
        app.run_action("tool.open:git");
        assert_eq!(app.tab, Tab::Stash);
        // Old tool ids and panel action names keep working.
        app.run_action("tool.open:log");
        assert_eq!(app.tab, Tab::Log);
        app.run_action("branches.new");
        assert!(matches!(app.modal, Some(Modal::Input { .. })) && app.tab == Tab::Branches);
        app.modal = None;
        // A click on a panel's title focuses it.
        screen_text(&mut term, &mut app);
        let (r, _) = *app
            .hits
            .iter()
            .find(|(_, h)| matches!(h, Hit::Key(KeyCode::Char('1'), _)))
            .unwrap();
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: r.x + 3,
            row: r.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.tab, Tab::Status);

        let pick = |app: &mut App, subject: &str| {
            let i = app
                .log
                .iter()
                .position(|l| l.commit.as_ref().is_some_and(|c| c.subject == subject))
                .unwrap_or_else(|| panic!("{subject} not in the log"));
            app.log_pane.select(i);
        };
        // Cherry-pick a range: v marks one end, C applies two..three on a branch at one.
        git(&repo, &["switch", "-q", "-c", "base", "HEAD~2"]);
        app.after_change();
        app.set_tab(Tab::Log);
        press(&mut app, KeyCode::Char('a'));
        pick(&mut app, "three");
        press(&mut app, KeyCode::Char('v'));
        pick(&mut app, "two");
        press(&mut app, KeyCode::Char('C'));
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { message, .. }) if message.contains("Apply 2 commits"))
        );
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            git(&repo, &["log", "--format=%s", "base"]),
            "three\ntwo\none"
        );
        // Fixup commit for "two", then autosquash it away.
        press(&mut app, KeyCode::Char('a'));
        std::fs::write(repo.join("b.txt"), "two fixed\n").unwrap();
        git(&repo, &["add", "b.txt"]);
        app.after_change();
        pick(&mut app, "two");
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "fixup! two");
        app.after_change();
        pick(&mut app, "two");
        press(&mut app, KeyCode::Char('X'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            git(&repo, &["log", "--format=%s", "base"]),
            "three\ntwo\none"
        );
        assert_eq!(git(&repo, &["show", "HEAD~1:b.txt"]), "two fixed");
        // Bisect: start (HEAD bad, one good), then reset.
        app.after_change();
        pick(&mut app, "one");
        press(&mut app, KeyCode::Char('B'));
        press(&mut app, KeyCode::Enter);
        let gitdir = repo.join(".git");
        assert!(gitdir.join("BISECT_LOG").exists());
        press(&mut app, KeyCode::Char('B'));
        assert!(matches!(&app.modal, Some(Modal::Pick { items, .. }) if items.len() == 4));
        for _ in 0..3 {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Enter);
        assert!(!gitdir.join("BISECT_LOG").exists());
        assert_eq!(git(&repo, &["branch", "--show-current"]), "base");

        // Branches: rename, set upstream, delete a remote branch; force push asks.
        app.set_tab(Tab::Branches);
        let sel = |app: &mut App, name: &str| {
            let i = app
                .branches
                .iter()
                .position(|b| b.name == name)
                .unwrap_or_else(|| panic!("no branch {name}"));
            app.branch_pane.select(i);
        };
        sel(&mut app, "base");
        press(&mut app, KeyCode::Char('e'));
        typ(&mut app, "2");
        press(&mut app, KeyCode::Enter);
        assert_eq!(git(&repo, &["branch", "--show-current"]), "base2");
        sel(&mut app, "base2");
        press(&mut app, KeyCode::Char('u'));
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "base2@{upstream}"]),
            "origin/main"
        );
        git(&repo, &["push", "-q", "origin", "base2:feature"]);
        app.after_change();
        sel(&mut app, "origin/feature");
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('y'));
        assert!(!git(&remote, &["branch"]).contains("feature"));
        press(&mut app, KeyCode::Char('F'));
        assert!(matches!(&app.modal, Some(Modal::Confirm { title, .. }) if title == "Force push"));
        press(&mut app, KeyCode::Char('n'));
        // Tags open from the branches panel too.
        press(&mut app, KeyCode::Char('t'));
        assert!(app.gx.view.is_some());
        press(&mut app, KeyCode::Esc);

        // Discard one hunk in the line view.
        app.set_tab(Tab::Status);
        std::fs::write(repo.join("c.txt"), "three\nmore\n").unwrap();
        app.after_change();
        assert_eq!(app.status.files.len(), 1);
        press(&mut app, KeyCode::Char('v'));
        press(&mut app, KeyCode::Char('d'));
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { title, .. }) if title == "Discard hunk")
        );
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            std::fs::read_to_string(repo.join("c.txt")).unwrap(),
            "three\n"
        );
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&remote);
    }

    /// The start screen: logo, buttons, recent repositories (kept in a test
    /// file), keys through the keymap, init.lua editing and customisation.
    #[test]
    fn start_screen() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let (repo, mut app) = tui_app("start");
        let other = repo.with_file_name(format!("devcmd-start-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(&other).unwrap();
        git(&other, &["init", "-q", "-b", "main"]);
        let state = repo.join("state/recent-repos");
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&state, format!("{}\n/nonexistent/gone\n", other.display())).unwrap();
        let cfg = repo.join("cfg");
        app.lua_dir = Some(cfg.clone());
        app.start_init(Some(state.clone()), std::time::Duration::from_millis(42));
        assert_eq!(app.tab, Tab::Start);
        // The current repository comes first; missing ones are dropped; the file follows.
        let (repo_r, other_r) = (
            std::fs::canonicalize(&repo).unwrap(),
            std::fs::canonicalize(&other).unwrap(),
        );
        assert_eq!(app.start.recent, vec![repo_r.clone(), other_r.clone()]);
        assert_eq!(
            std::fs::read_to_string(&state).unwrap(),
            format!("{}\n{}\n", repo_r.display(), other_r.display())
        );
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        let screen = screen_text(&mut term, &mut app);
        for want in [
            "╔╦╗╔═╗╦  ╦╔═╗╔╦╗╔╦╗",
            "Find a repository",
            "Recent repositories",
            "Configuration (init.lua)",
            "started in 42 ms",
            "paired",
        ] {
            assert!(screen.contains(want), "{want}: {screen}");
        }
        // The plugin explorer is registered: its button shows.
        assert!(screen.contains("Plugins"), "{screen}");
        // Inside a repository ⏎ opens Git; `g` (a button) beats move.top.
        user(&mut app, KeyCode::Enter);
        assert_eq!(app.tab.tool().id, "git");
        for c in [' ', 'h'] {
            user(&mut app, KeyCode::Char(c));
        }
        assert_eq!(app.tab, Tab::Start);
        user(&mut app, KeyCode::Char('g'));
        assert_eq!(app.tab.tool().id, "git");
        app.run_action("tool.open:start");
        // 2: the second recent repository.
        user(&mut app, KeyCode::Char('2'));
        assert_eq!(app.repo.as_deref(), Some(other_r.as_path()));
        assert_eq!(app.start.recent[0], other_r);
        // c: init.lua does not exist – created from the starter, opened in the editor; esc returns.
        app.run_action("tool.open:start");
        user(&mut app, KeyCode::Char('c'));
        assert!(
            matches!(&app.modal, Some(Modal::Confirm { title, .. }) if title == "Create init.lua")
        );
        user(&mut app, KeyCode::Char('y'));
        assert!(
            std::fs::read_to_string(cfg.join("init.lua"))
                .unwrap()
                .contains("devcmd.startscreen.set")
        );
        assert!(app.tab == Tab::Dotfiles && app.dotfiles.edit.is_some());
        assert!(screen_text(&mut term, &mut app).contains("init.lua"));
        user(&mut app, KeyCode::Esc);
        assert!(app.tab == Tab::Start && app.dotfiles.edit.is_none());

        // init.lua: own header, buttons and footer.
        std::fs::write(
            cfg.join("init.lua"),
            r#"devcmd.startscreen.set({
  header = { "HELLO THERE" },
  buttons = {
    { key = "x", icon = "*", desc = "Say hi", action = function() devcmd.notify("hi") end },
    { key = "l", desc = "Commits", action = "tool.open:log" },
  },
  footer = function() return { "custom footer" } end,
})"#,
        )
        .unwrap();
        app.load_init(&cfg);
        app.run_action("tool.open:devices");
        app.run_action("tool.open:start");
        let screen = screen_text(&mut term, &mut app);
        assert!(
            screen.contains("HELLO THERE")
                && screen.contains("Say hi")
                && screen.contains("custom footer"),
            "{screen}"
        );
        assert!(!screen.contains("Find a repository"), "{screen}");
        user(&mut app, KeyCode::Char('x'));
        assert_eq!(app.toast.as_ref().map(|t| t.text.as_str()), Some("hi"));
        user(&mut app, KeyCode::Char('l'));
        assert_eq!(app.tab, Tab::Log);

        // startscreen = false: no start screen.
        let (repo2, mut off) = tui_app("start-off");
        off.lua_opts
            .insert("startscreen".into(), super::app::lua::OptVal::Bool(false));
        off.start_init(None, std::time::Duration::ZERO);
        assert_eq!(off.tab, Tab::Status);
        for d in [repo, other, repo2] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
