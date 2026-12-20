//! Syntax colouring for diffs, `git show` output and short logs.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::theme::*;

const MAX_LINES: usize = 20_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffStats {
    pub added: usize,
    pub removed: usize,
}

pub fn diff(input: &str) -> Vec<Line<'static>> {
    diff_view(input, true).0
}

fn hunk_start(line: &str) -> Option<(usize, usize, String)> {
    // "@@ -12,5 +12,7 @@ fn context"
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, ctx) = rest.split_once(" @@").unwrap_or((rest, ""));
    let mut it = ranges.split_whitespace();
    let old = it
        .next()?
        .trim_start_matches('-')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    let new = it
        .next()?
        .trim_start_matches('+')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new, ctx.trim().to_string()))
}

/// Renders unified diffs (and the text around them) for the detail pane:
/// a line-number gutter, tinted added/removed lines (the background is
/// stored in the line style and filled across the pane by the renderer),
/// one banner per file instead of git's header lines.
pub fn diff_view(input: &str, banners: bool) -> (Vec<Line<'static>>, DiffStats) {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut stats = DiffStats::default();
    let mut in_header = false;
    let mut banner: Option<usize> = None;
    let mut hunks_in_file = 0;
    let (mut old_no, mut new_no) = (0usize, 0usize);
    let gutter = |o: Option<usize>, n: Option<usize>| {
        let f = |x: Option<usize>| {
            x.map(|v| format!("{v:>4}"))
                .unwrap_or_else(|| "    ".into())
        };
        Span::styled(format!("{} {} ", f(o), f(n)), Style::new().fg(OVERLAY))
    };
    for (count, raw) in input.lines().enumerate() {
        if count >= MAX_LINES {
            out.push(Line::styled(
                format!("… output truncated after {MAX_LINES} lines"),
                subtle(),
            ));
            break;
        }
        let line = raw.replace('\t', "    ");
        if let Some(rest) = line.strip_prefix("diff --git ") {
            in_header = true;
            hunks_in_file = 0;
            if banners {
                let path = rest
                    .rsplit_once(" b/")
                    .map(|(_, p)| p.to_string())
                    .unwrap_or_else(|| rest.to_string());
                if !out.is_empty() && out.last().is_some_and(|l| l.width() > 0) {
                    out.push(Line::raw(""));
                }
                let mut spans = vec![Span::styled(" ▍", Style::new().fg(ACCENT))];
                match path.rsplit_once('/') {
                    Some((dir, name)) => {
                        spans.push(Span::styled(format!("{dir}/"), subtle()));
                        spans.push(Span::styled(name.to_string(), bold(TEXT)));
                    }
                    None => spans.push(Span::styled(path, bold(TEXT))),
                }
                out.push(Line::from(spans).style(Style::new().bg(SELECTION)));
                banner = Some(out.len() - 1);
            }
            continue;
        }
        if in_header {
            let tag = if line.starts_with("new file") {
                Some(("new", GREEN))
            } else if line.starts_with("deleted file") {
                Some(("deleted", RED))
            } else if line.starts_with("rename from") {
                Some(("renamed", MAUVE))
            } else if line.starts_with("Binary files") {
                Some(("binary", PEACH))
            } else {
                None
            };
            if let (Some((t, c)), Some(i)) = (tag, banner) {
                out[i].spans.push(Span::styled(format!("  {t}"), bold(c)));
            }
            let is_header = [
                "index ",
                "--- ",
                "+++ ",
                "new file",
                "deleted file",
                "similarity",
                "rename ",
                "old mode",
                "new mode",
                "Binary files",
                "copy ",
            ]
            .iter()
            .any(|p| line.starts_with(p));
            if is_header {
                continue;
            }
        }
        if let Some((o, n, ctx)) = hunk_start(&line) {
            in_header = false;
            if hunks_in_file > 0 {
                out.push(Line::raw(""));
            }
            hunks_in_file += 1;
            old_no = o;
            new_no = n;
            let range = line.split(" @@").next().unwrap_or(&line).to_string() + " @@";
            let mut spans = vec![
                Span::styled("        ⋯ ", Style::new().fg(OVERLAY)),
                Span::styled(range, Style::new().fg(TEAL)),
            ];
            if !ctx.is_empty() {
                spans.push(Span::styled(
                    format!("  {ctx}"),
                    subtle().add_modifier(Modifier::ITALIC),
                ));
            }
            out.push(Line::from(spans));
            continue;
        }
        if hunks_in_file > 0 && !in_header {
            let styled = match line.chars().next() {
                Some('+') => {
                    stats.added += 1;
                    new_no += 1;
                    Line::from(vec![
                        gutter(None, Some(new_no - 1)),
                        Span::styled(format!("+ {}", &line[1..]), Style::new().fg(GREEN)),
                    ])
                    .style(Style::new().bg(ADD_BG))
                }
                Some('-') => {
                    stats.removed += 1;
                    old_no += 1;
                    Line::from(vec![
                        gutter(Some(old_no - 1), None),
                        Span::styled(format!("- {}", &line[1..]), Style::new().fg(RED)),
                    ])
                    .style(Style::new().bg(DEL_BG))
                }
                Some(' ') => {
                    old_no += 1;
                    new_no += 1;
                    Line::from(vec![
                        gutter(Some(old_no - 1), Some(new_no - 1)),
                        Span::styled(format!("  {}", &line[1..]), text()),
                    ])
                }
                Some('\\') => Line::from(vec![
                    gutter(None, None),
                    Span::styled(line.clone(), subtle().add_modifier(Modifier::ITALIC)),
                ]),
                _ => plain_line(line),
            };
            out.push(styled);
            continue;
        }
        out.push(plain_line(line));
    }
    if out.is_empty() {
        out.push(Line::styled("No changes", subtle()));
    }
    (out, stats)
}

/// Text outside of diff hunks: stats, short logs, status output.
fn plain_line(line: String) -> Line<'static> {
    if let Some(h) = line.strip_prefix("commit ") {
        Line::from(vec![
            Span::styled("commit ", subtle()),
            Span::styled(h.to_string(), bold(YELLOW)),
        ])
    } else if let Some((k, v)) = meta_line(&line) {
        Line::from(vec![Span::styled(k, subtle()), Span::styled(v, text())])
    } else if line.contains(" | ")
        && (line.ends_with('+') || line.ends_with('-') || line.contains("Bin "))
    {
        stat_line(line)
    } else if line.contains(" changed, ")
        && (line.contains("insertion") || line.contains("deletion"))
    {
        Line::styled(line, subtle())
    } else if looks_like_short_log(&line) {
        short_log(line)
    } else {
        Line::styled(line, text())
    }
}

/// Header card of a commit in the log view.
pub struct CommitMeta {
    pub hash: String,
    pub author: String,
    pub email: String,
    pub relative: String,
    pub date: String,
    pub refs: String,
    pub message: String,
}

pub fn commit_card(m: &CommitMeta) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut msg = m.message.trim_end().lines();
    out.push(Line::styled(
        msg.next().unwrap_or("").to_string(),
        bold(TEXT),
    ));
    let body: Vec<&str> = msg.collect();
    if body.iter().any(|l| !l.trim().is_empty()) {
        for l in body {
            out.push(Line::styled(l.to_string(), text()));
        }
    }
    out.push(Line::raw(""));
    let label = |s: &str| Span::styled(format!("{s:<8}"), subtle());
    out.push(Line::from(vec![
        label("author"),
        Span::styled(m.author.clone(), bold(MAUVE)),
        Span::styled(format!("  <{}>", m.email), subtle()),
    ]));
    out.push(Line::from(vec![
        label("date"),
        Span::styled(m.relative.clone(), text()),
        Span::styled(format!("  {}", m.date), subtle()),
    ]));
    out.push(Line::from(vec![
        label("commit"),
        Span::styled(m.hash.clone(), Style::new().fg(YELLOW)),
    ]));
    if !m.refs.trim().is_empty() {
        let mut spans = vec![label("refs")];
        for r in m.refs.split(", ") {
            spans.extend(ref_chip(r));
            spans.push(Span::raw(" "));
        }
        out.push(Line::from(spans));
    }
    out.push(Line::raw(""));
    out
}

/// A decorated ref (`HEAD -> main`, `tag: v1`, `origin/main`) as a coloured chip.
pub fn ref_chip(r: &str) -> Vec<Span<'static>> {
    let (txt, color) = if let Some(b) = r.strip_prefix("HEAD -> ") {
        (format!("◉ {b}"), GREEN)
    } else if let Some(t) = r.strip_prefix("tag: ") {
        (format!("⚑ {t}"), PEACH)
    } else if r == "HEAD" {
        ("HEAD".to_string(), GREEN)
    } else if r.contains('/') && !r.starts_with("feature/") && !r.starts_with("fix/") {
        (r.to_string(), MAUVE)
    } else {
        (r.to_string(), TEAL)
    };
    vec![Span::styled(
        format!(" {txt} "),
        Style::new()
            .fg(color)
            .bg(SELECTION)
            .add_modifier(Modifier::BOLD),
    )]
}

fn meta_line(line: &str) -> Option<(String, String)> {
    for k in [
        "Author:",
        "AuthorDate:",
        "Commit:",
        "CommitDate:",
        "Date:",
        "Merge:",
    ] {
        if let Some(v) = line.strip_prefix(k) {
            return Some((k.to_string(), v.to_string()));
        }
    }
    None
}

fn stat_line(line: String) -> Line<'static> {
    let (left, right) = line.split_once(" | ").unwrap();
    let mut spans = vec![
        Span::styled(left.to_string(), text()),
        Span::styled(" | ", subtle()),
    ];
    let plus = right.chars().filter(|c| *c == '+').count();
    let minus = right.chars().filter(|c| *c == '-').count();
    let num: String = right
        .chars()
        .take_while(|c| !matches!(c, '+' | '-'))
        .collect();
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
    let graph_len = line.len()
        - line
            .trim_start_matches(['*', '|', '/', '\\', ' ', '_'])
            .len();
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
                    state = if next_state.is_some() {
                        None
                    } else {
                        Some(kind)
                    };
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
        l.spans
            .iter()
            .map(|s| {
                (
                    s.content.to_string(),
                    s.style.fg == Some(RED),
                    s.style.fg == Some(GREEN),
                )
            })
            .collect()
    }

    #[test]
    fn word_diff_markers() {
        let lines = word_diff("@@ -1 +1 @@\nStatus: [-In Review-]{+Fertig+} ok");
        assert_eq!(lines.len(), 2);
        assert_eq!(
            plain(&lines[1]),
            vec![
                ("Status: ".into(), false, false),
                ("In Review".into(), true, false),
                ("Fertig".into(), false, true),
                (" ok".into(), false, false)
            ]
        );
    }

    #[test]
    fn multi_line_addition() {
        let lines = word_diff("a {+new\nline+} b");
        assert_eq!(plain(&lines[1])[0], ("line".into(), false, true));
        assert_eq!(plain(&lines[1])[1], (" b".into(), false, false));
    }
}
