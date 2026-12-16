//! Desktop notifications through the platform's own tools (no extra crates).

use std::process::{Command, Stdio};

/// Shows a desktop notification. Failures are ignored (e.g. headless servers).
pub fn send(title: &str, body: &str) {
    if std::env::var("DEVCMD_NO_NOTIFY").is_ok_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let result = if cfg!(target_os = "macos") {
        let script = format!("display notification {} with title {} sound name \"Glass\"", applescript_str(body), applescript_str(title));
        Command::new("osascript").args(["-e", &script]).stdout(Stdio::null()).stderr(Stdio::null()).status()
    } else if cfg!(windows) {
        let ps = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null;\
             $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02);\
             $x = $t.GetElementsByTagName('text'); $x.Item(0).AppendChild($t.CreateTextNode({})) > $null; $x.Item(1).AppendChild($t.CreateTextNode({})) > $null;\
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('devcmd').Show([Windows.UI.Notifications.ToastNotification]::new($t))",
            ps_str(title),
            ps_str(body)
        );
        Command::new("powershell").args(["-NoProfile", "-Command", &ps]).stdout(Stdio::null()).stderr(Stdio::null()).status()
    } else {
        Command::new("notify-send")
            .args(["--app-name=devcmd", "--urgency=critical", "--icon=dialog-warning", title, body])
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
