//! Ready-made folder syncs for settings (`devcmd vault add --preset …`): VS Code
//! and Zed settings and a shared shell snippet. Every device uses its own path
//! for the same vault name, and only the settings files are synced – a
//! `.gitignore` that lists what may go (caches, history and workspace state
//! stay on the device).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Preset {
    /// VS Code: settings.json, keybindings.json, snippets
    Vscode,
    /// Zed: settings.json, keymap.json, themes, snippets
    Zed,
    /// ~/.config/devcmd/shell/rc.sh, sourced by your shell
    Shell,
}

impl Preset {
    /// Vault name – the same on every device, so they join one vault.
    pub fn name(self) -> &'static str {
        match self {
            Preset::Vscode => "vscode-settings",
            Preset::Zed => "zed-settings",
            Preset::Shell => "shell",
        }
    }

    /// Folder on this kind of device.
    pub fn path(self, home: &Path, macos: bool) -> PathBuf {
        match self {
            Preset::Vscode if macos => home.join("Library/Application Support/Code/User"),
            Preset::Vscode => home.join(".config/Code/User"),
            Preset::Zed => home.join(".config/zed"),
            Preset::Shell => home.join(".config/devcmd/shell"),
        }
    }

    /// The only files that are synced.
    fn allowed(self) -> &'static [&'static str] {
        match self {
            Preset::Vscode => &["settings.json", "keybindings.json", "snippets/"],
            Preset::Zed => &["settings.json", "keymap.json", "themes/", "snippets/"],
            Preset::Shell => &["*.sh", "*.zsh", "*.bash"],
        }
    }
}

/// `.gitignore` of a preset folder: everything but the allowed files.
pub fn gitignore(p: Preset) -> String {
    let mut s = format!(
        "# devcmd preset {}: only these are synced\n/*\n!/.gitignore\n!/{}/\n",
        p.name(),
        crate::sync::STORE
    );
    for a in p.allowed() {
        s.push_str(&format!("!/{a}\n"));
    }
    s
}

/// The line that makes a shell read the shared snippet.
pub fn rc_line(dir: &Path) -> String {
    let f = dir.join("rc.sh");
    let f = match dirs::home_dir().and_then(|h| f.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rel) => format!("$HOME/{}", rel.display()),
        None => f.display().to_string(),
    };
    format!("[ -f \"{f}\" ] && . \"{f}\"  # devcmd shell preset")
}

/// Creates the folder and its `.gitignore` (and the shell snippet).
pub fn prepare(p: Preset, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let gi = dir.join(".gitignore");
    let existing = fs::read_to_string(&gi).unwrap_or_default();
    if !existing.contains(&format!("# devcmd preset {}", p.name())) {
        if !existing.trim().is_empty() {
            bail!(
                "{} already has a .gitignore – remove it or sync the folder without --preset",
                dir.display()
            );
        }
        fs::write(&gi, gitignore(p))?;
    }
    if p == Preset::Shell {
        let rc = dir.join("rc.sh");
        if !rc.exists() {
            fs::write(
                &rc,
                "# Shared by devcmd on all your devices (devcmd vault add --preset shell).\n# Aliases, functions and exports for zsh and bash:\n\n",
            )?;
        }
    }
    Ok(())
}

/// Appends the source line to the shell startup files that exist (or the one
/// of the login shell). Returns the files changed.
pub fn install_rc(home: &Path, dir: &Path) -> Result<Vec<PathBuf>> {
    let line = rc_line(dir);
    let mut files: Vec<PathBuf> = [".zshrc", ".bashrc"]
        .iter()
        .map(|f| home.join(f))
        .filter(|f| f.exists())
        .collect();
    if files.is_empty() {
        let shell = std::env::var("SHELL").unwrap_or_default();
        files.push(home.join(if shell.ends_with("bash") {
            ".bashrc"
        } else {
            ".zshrc"
        }));
    }
    let mut changed = Vec::new();
    for f in files {
        let text = fs::read_to_string(&f).unwrap_or_default();
        if text.contains("# devcmd shell preset") {
            continue;
        }
        let mut t = text;
        if !t.is_empty() && !t.ends_with('\n') {
            t.push('\n');
        }
        t.push_str(&line);
        t.push('\n');
        fs::write(&f, t)?;
        changed.push(f);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_per_platform() {
        let h = Path::new("/home/me");
        assert_eq!(
            Preset::Vscode.path(h, true),
            Path::new("/home/me/Library/Application Support/Code/User")
        );
        assert_eq!(
            Preset::Vscode.path(h, false),
            Path::new("/home/me/.config/Code/User")
        );
        assert_eq!(Preset::Zed.path(h, true), Preset::Zed.path(h, false));
        assert_eq!(
            Preset::Shell.path(h, false),
            Path::new("/home/me/.config/devcmd/shell")
        );
    }

    #[test]
    fn only_settings_are_synced() {
        let dir = std::env::temp_dir().join(format!("devcmd-preset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        prepare(Preset::Vscode, &dir).unwrap();
        for f in [
            "settings.json",
            "keybindings.json",
            "snippets/rust.json",
            "workspaceStorage/x/state.vscdb",
            "globalStorage/state.vscdb",
            "History/a/1.json",
        ] {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "{}").unwrap();
        }
        crate::git::run(&dir, &["init", "-q"]).unwrap();
        let mut listed: Vec<String> =
            crate::git::run(&dir, &["ls-files", "--others", "--exclude-standard"])
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                ".gitignore",
                "keybindings.json",
                "settings.json",
                "snippets/rust.json"
            ]
        );
        // The sync's own folder must stay addable.
        fs::create_dir_all(dir.join(crate::sync::STORE)).unwrap();
        fs::write(dir.join(crate::sync::STORE).join("x"), "1").unwrap();
        assert!(crate::git::run(&dir, &["add", "--", crate::sync::STORE]).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shell_rc_installs_once() {
        let home = std::env::temp_dir().join(format!("devcmd-preset-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(".bashrc"), "alias x=y").unwrap();
        let dir = Preset::Shell.path(&home, false);
        prepare(Preset::Shell, &dir).unwrap();
        assert!(dir.join("rc.sh").exists());
        assert_eq!(install_rc(&home, &dir).unwrap(), vec![home.join(".bashrc")]);
        assert!(install_rc(&home, &dir).unwrap().is_empty(), "only once");
        let text = fs::read_to_string(home.join(".bashrc")).unwrap();
        assert!(text.starts_with("alias x=y\n[ -f ") && text.contains("rc.sh"));
        fs::remove_dir_all(&home).unwrap();
    }
}
