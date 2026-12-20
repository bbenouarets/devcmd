//! Desktop notifications through the platform's own tools (no extra crates).

use std::process::{Command, Stdio};

/// Shows a desktop notification. Failures are ignored (e.g. headless servers).
pub fn send(title: &str, body: &str) {
    record(title, body);
    if std::env::var("DEVCMD_NO_NOTIFY").is_ok_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let result = if cfg!(target_os = "macos") {
        let script = format!(
            "display notification {} with title {} sound name \"Glass\"",
            applescript_str(body),
            applescript_str(title)
        );
        Command::new("osascript")
            .args(["-e", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else if cfg!(windows) {
        let ps = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null;\
             $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
             $x = $t.GetElementsByTagName('text'); $x.Item(0).AppendChild($t.CreateTextNode({})) > $null; $x.Item(1).AppendChild($t.CreateTextNode({})) > $null;\
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('devcmd').Show([Windows.UI.Notifications.ToastNotification]::new($t))",
            ps_str(title),
            ps_str(body)
        );
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    } else {
        Command::new("notify-send")
            .args([
                "--app-name=devcmd",
                "--urgency=critical",
                "--icon=dialog-warning",
                title,
                body,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    };
    if result.is_err() {
        eprintln!("notification: {title} – {body}");
    }
}

fn applescript_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn ps_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// One desktop notification, kept for the TUI's notification center.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Logged {
    /// Unix time.
    pub t: u64,
    pub title: String,
    pub body: String,
}

/// `<data dir>/devcmd/notifications.jsonl`, the newest ~500 notifications.
pub fn log_path() -> std::path::PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("devcmd")
        .join("notifications.jsonl")
}

fn record(title: &str, body: &str) {
    if cfg!(test) {
        return;
    }
    let _ = append(
        &log_path(),
        &Logged {
            t: crate::config::unix_now(),
            title: title.into(),
            body: body.into(),
        },
    );
}

fn append(path: &std::path::Path, e: &Logged) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(e).unwrap_or_default())?;
    drop(f);
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 256 * 1024 {
        let text = std::fs::read_to_string(path)?;
        let lines: Vec<&str> = text.lines().collect();
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(
            &tmp,
            lines[lines.len().saturating_sub(500)..].join("\n") + "\n",
        )?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// Notifications logged since `since` (unix time), oldest first.
pub fn logged(since: u64) -> Vec<Logged> {
    read(&log_path(), since)
}

fn read(path: &std::path::Path, since: u64) -> Vec<Logged> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Logged>(l).ok())
        .filter(|e| e.t >= since)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_roundtrip_and_rotation() {
        let dir = std::env::temp_dir().join(format!("devcmd-notify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("notifications.jsonl");
        for i in 0..3000u64 {
            append(
                &p,
                &Logged {
                    t: i,
                    title: "disk".into(),
                    body: format!("low #{i} {}", "x".repeat(80)),
                },
            )
            .unwrap();
        }
        let all = read(&p, 0);
        assert!(all.len() <= 3000 && all.len() >= 500, "{}", all.len());
        assert_eq!(all.last().unwrap().t, 2999);
        assert_eq!(read(&p, 2998).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
