//! Syntax colouring for diffs, `git show` output and short logs.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::theme::*;

const MAX_LINES: usize = 20_000;

pub fn diff(input: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut in_header = true;
    for (n, raw) in input.lines().enumerate() {
        if n >= MAX_LINES {
            out.push(Line::styled(format!("… output truncated after {MAX_LINES} lines"), subtle()));
            break;
        }
        let line = raw.replace('\t', "    ");
        let styled = if line.starts_with("diff --git") {
            in_header = true;
            Line::styled(line, bold(ACCENT))
        } else if line.starts_with("@@") {
            in_header = false;
            hunk_header(line)
        } else if in_header && (line.starts_with("+++") || line.starts_with("---")) {
            Line::styled(line, bold(TEXT))
        } else if in_header && (line.starts_with("index ") || line.starts_with("new file") || line.starts_with("deleted file") || line.starts_with("similarity") || line.starts_with("rename ") || line.starts_with("old mode") || line.starts_with("new mode")) {
            Line::styled(line, subtle())
        } else if line.starts_with('+') {
            Line::styled(line, Style::new().fg(GREEN))
        } else if line.starts_with('-') {
            Line::styled(line, Style::new().fg(RED))
        } else if let Some(h) = line.strip_prefix("commit ") {
            Line::from(vec![Span::styled("commit ", subtle()), Span::styled(h.to_string(), bold(YELLOW))])
        } else if let Some((k, v)) = meta_line(&line) {
            Line::from(vec![Span::styled(k, subtle()), Span::styled(v, text())])
        } else if line.contains(" | ") && (line.ends_with('+') || line.ends_with('-') || line.contains("Bin ")) {
            stat_line(line)
        } else if looks_like_short_log(&line) {
            short_log(line)
        } else {
            Line::styled(line, text())
        };
        out.push(styled);
    }
    if out.is_empty() {
        out.push(Line::styled("No changes", subtle()));
    }
    out
}

fn hunk_header(line: String) -> Line<'static> {
    match line[2..].find("@@") {
        Some(i) => {
            let (a, b) = line.split_at(i + 4);
            Line::from(vec![Span::styled(a.to_string(), Style::new().fg(TEAL)), Span::styled(b.to_string(), subtle().add_modifier(Modifier::ITALIC))])
        }
        None => Line::styled(line, Style::new().fg(TEAL)),
    }
}

fn meta_line(line: &str) -> Option<(String, String)> {
    for k in ["Author:", "AuthorDate:", "Commit:", "CommitDate:", "Date:", "Merge:"] {
        if let Some(v) = line.strip_prefix(k) {
            return Some((k.to_string(), v.to_string()));
        }
    }
    None
}

fn stat_line(line: String) -> Line<'static> {
    let (left, right) = line.split_once(" | ").unwrap();
    let mut spans = vec![Span::styled(left.to_string(), text()), Span::styled(" | ", subtle())];
    let plus = right.chars().filter(|c| *c == '+').count();
    let minus = right.chars().filter(|c| *c == '-').count();
    let num: String = right.chars().take_while(|c| !matches!(c, '+' | '-')).collect();
    spans.push(Span::styled(num, text()));
    spans.push(Span::styled("+".repeat(plus), Style::new().fg(GREEN)));
    spans.push(Span::styled("-".repeat(minus), Style::new().fg(RED)));
    Line::from(spans)
}

/// `* a1b2c3d subject  (2 days ago, Name)` produced by the branch / worktree views.
fn looks_like_short_log(line: &str) -> bool {
    let body = line.trim_start_matches(['*', '|', '/', '\\', ' ', '_']);
    let hash: String = body.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    hash.len() >= 7 && body[hash.len()..].starts_with(' ')
}

fn short_log(line: String) -> Line<'static> {
    let graph_len = line.len() - line.trim_start_matches(['*', '|', '/', '\\', ' ', '_']).len();
    let (graph, body) = line.split_at(graph_len);
    let hash_len = body.chars().take_while(|c| c.is_ascii_hexdigit()).count();
    let (hash, rest) = body.split_at(hash_len);
    let (subject, meta) = match rest.rfind("  (") {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    Line::from(vec![
        Span::styled(graph.to_string(), Style::new().fg(MAUVE)),
        Span::styled(hash.to_string(), Style::new().fg(YELLOW)),
        Span::styled(subject.to_string(), text()),
        Span::styled(meta.to_string(), subtle()),
    ])
}

/// Colours for graph lanes, cycling like most git UIs do.
pub fn graph_spans(graph: &str) -> Vec<Span<'static>> {
    const LANES: [ratatui::style::Color; 6] = [ACCENT, MAUVE, GREEN, PEACH, TEAL, YELLOW];
    graph
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let color = LANES[(i / 2) % LANES.len()];
            let c = match c {
                '*' => '●',
                '|' => '│',
                '/' => '╱',
                '\\' => '╲',
                other => other,
            };
            Span::styled(c.to_string(), Style::new().fg(color))
        })
        .collect()
}

/// Colours `git diff --word-diff=plain` output: `[-removed-]` and `{+added+}`.
pub fn word_diff(input: &str) -> Vec<Line<'static>> {
    let removed = Style::new().fg(RED).add_modifier(Modifier::CROSSED_OUT);
    let added = Style::new().fg(GREEN).add_modifier(Modifier::BOLD);
    let mut out = Vec::new();
    // Markers may span several lines, so the state is carried over.
    let mut state: Option<bool> = None; // Some(false) = in removal, Some(true) = in addition
    for raw in input.lines() {
        let line = raw.replace('\t', "    ");
        if state.is_none() && line.starts_with("@@") {
            out.push(Line::styled(line, Style::new().fg(TEAL)));
            continue;
        }
        let mut spans = Vec::new();
        let mut buf = String::new();
        let mut rest = line.as_str();
        while !rest.is_empty() {
            let (marker, next_state) = match state {
                None => {
                    let r = rest.find("[-").map(|i| (i, false));
                    let a = rest.find("{+").map(|i| (i, true));
                    match (r, a) {
                        (Some(x), Some(y)) => (Some(if x.0 < y.0 { x } else { y }), None),
                        (x, y) => (x.or(y), None),
                    }
                }
                Some(false) => (rest.find("-]").map(|i| (i, false)), Some(())),
                Some(true) => (rest.find("+}").map(|i| (i, true)), Some(())),
            };
            let style = match state {
                None => text(),
                Some(false) => removed,
                Some(true) => added,
            };
            match marker {
                Some((i, kind)) => {
                    buf.push_str(&rest[..i]);
                    if !buf.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut buf), style));
                    }
                    rest = &rest[i + 2..];
                    state = if next_state.is_some() { None } else { Some(kind) };
                }
                None => {
                    spans.push(Span::styled(rest.to_string(), style));
                    rest = "";
                }
            }
        }
        out.push(Line::from(spans));
    }
    if out.is_empty() {
        out.push(Line::styled("No differences", subtle()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(l: &Line) -> Vec<(String, bool, bool)> {
        l.spans.iter().map(|s| (s.content.to_string(), s.style.fg == Some(RED), s.style.fg == Some(GREEN))).collect()
    }

    #[test]
    fn word_diff_markers() {
        let lines = word_diff("@@ -1 +1 @@\nStatus: [-In Review-]{+Fertig+} ok");
        assert_eq!(lines.len(), 2);
        assert_eq!(
            plain(&lines[1]),
            vec![("Status: ".into(), false, false), ("In Review".into(), true, false), ("Fertig".into(), false, true), (" ok".into(), false, false)]
        );
    }

    #[test]
    fn multi_line_addition() {
        let lines = word_diff("a {+new\nline+} b");
        assert_eq!(plain(&lines[1])[0], ("line".into(), false, true));
        assert_eq!(plain(&lines[1])[1], (" b".into(), false, false));
    }
}
