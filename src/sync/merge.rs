//! Automatic conflict resolution for notes.
//!
//! git already merges edits in different places of a file. What reaches this
//! module are files where both devices touched the *same* region. Rules, in
//! order:
//! 1. identical content, or content that only differs in whitespace → done
//! 2. Obsidian settings (`.obsidian/…`) → merged JSON if valid, else newest wins
//! 3. per conflicting region (3-way, via `git merge-file`):
//!    * both sides made the same change → take it
//!    * both sides only *added* lines (lists, daily notes, logs) → keep both
//!    * one side extends the other → take the longer one
//! 4. anything else (real competing edits, binary files) → ask the user

use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Current,
    Other,
}

pub struct Input<'a> {
    pub path: &'a str,
    pub base: Option<&'a [u8]>,
    pub current: &'a [u8],
    pub other: &'a [u8],
    /// Which side was changed more recently.
    pub newer: Side,
}

#[derive(Debug)]
pub enum Auto {
    Merged(Vec<u8>, &'static str),
    Failed(&'static str),
}

pub fn resolve(scratch: &Path, inp: &Input) -> Auto {
    if inp.current == inp.other {
        return Auto::Merged(inp.current.to_vec(), "identical changes");
    }
    let is_settings = inp.path.starts_with(".obsidian/");
    let pick_newer = || match inp.newer {
        Side::Current => inp.current.to_vec(),
        Side::Other => inp.other.to_vec(),
    };
    let texts = (
        as_text(inp.current),
        as_text(inp.other),
        inp.base.map(as_text),
    );
    let (Some(cur), Some(oth)) = (texts.0, texts.1) else {
        return if is_settings {
            Auto::Merged(pick_newer(), "settings: newest version wins")
        } else {
            Auto::Failed("binary file changed on both devices")
        };
    };
    if normalize(cur) == normalize(oth) {
        return Auto::Merged(inp.current.to_vec(), "only whitespace differed");
    }
    let base = match texts.2 {
        Some(Some(b)) => Some(b),
        Some(None) => None, // base is binary: treat as no base
        None => None,
    };
    let merged = three_way(scratch, base, cur, oth);
    let is_json = inp.path.ends_with(".json") || inp.path.ends_with(".canvas");
    match merged {
        Some(m) if !is_json || serde_json::from_str::<serde_json::Value>(&m).is_ok() => {
            Auto::Merged(m.into_bytes(), "merged automatically")
        }
        _ if is_settings => Auto::Merged(pick_newer(), "settings: newest version wins"),
        _ => Auto::Failed("both devices changed the same lines"),
    }
}

fn as_text(b: &[u8]) -> Option<&str> {
    if b.contains(&0) {
        return None;
    }
    std::str::from_utf8(b).ok()
}

fn normalize(s: &str) -> Vec<&str> {
    s.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect()
}

const MARKER: usize = 31;

/// Runs `git merge-file` and resolves the remaining conflict regions.
pub fn three_way(scratch: &Path, base: Option<&str>, cur: &str, oth: &str) -> Option<String> {
    let _ = fs::create_dir_all(scratch);
    let (fc, fb, fo) = (
        scratch.join("current"),
        scratch.join("base"),
        scratch.join("other"),
    );
    fs::write(&fc, cur).ok()?;
    fs::write(&fb, base.unwrap_or("")).ok()?;
    fs::write(&fo, oth).ok()?;
    let out = Command::new("git")
        .args([
            "merge-file",
            "-p",
            "--diff3",
            &format!("--marker-size={MARKER}"),
            "-L",
            "current",
            "-L",
            "base",
            "-L",
            "other",
        ])
        .args([&fc, &fb, &fo])
        .output()
        .ok()?;
    for f in [&fc, &fb, &fo] {
        let _ = fs::remove_file(f);
    }
    let text = String::from_utf8(out.stdout).ok()?;
    match out.status.code() {
        Some(0) => Some(text),
        Some(n) if n > 0 && n < 128 => resolve_markers(&text, base.is_some()),
        _ => None,
    }
}

#[derive(PartialEq)]
enum State {
    Normal,
    Current,
    Base,
    Other,
}

/// Parses diff3-style output and applies the region rules.
pub fn resolve_markers(text: &str, has_base: bool) -> Option<String> {
    let start = format!("{} current", "<".repeat(MARKER));
    let mid_base = format!("{} base", "|".repeat(MARKER));
    let sep = "=".repeat(MARKER);
    let end = format!("{} other", ">".repeat(MARKER));

    let mut out: Vec<String> = Vec::new();
    let (mut c, mut b, mut o) = (Vec::new(), Vec::new(), Vec::new());
    let mut state = State::Normal;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        match state {
            State::Normal if bare == start => state = State::Current,
            State::Normal => out.push(line.to_string()),
            State::Current if bare == mid_base => state = State::Base,
            State::Current if bare == sep => state = State::Other,
            State::Current => c.push(line),
            State::Base if bare == sep => state = State::Other,
            State::Base => b.push(line),
            State::Other if bare == end => {
                out.extend(resolve_region(&b, &c, &o, has_base)?);
                c.clear();
                b.clear();
                o.clear();
                state = State::Normal;
            }
            State::Other => o.push(line),
        }
    }
    if state != State::Normal {
        return None;
    }
    Some(join(&out))
}

fn key(l: &str) -> &str {
    l.trim_end()
}

fn same(a: &[&str], b: &[&str]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| key(x) == key(y))
}

fn is_prefix(short: &[&str], long: &[&str]) -> bool {
    short.len() <= long.len() && same(short, &long[..short.len()])
}

fn is_subsequence(sub: &[&str], of: &[&str]) -> bool {
    let mut it = of.iter();
    sub.iter().all(|s| it.any(|x| key(x) == key(s)))
}

fn resolve_region(
    base: &[&str],
    cur: &[&str],
    oth: &[&str],
    has_base: bool,
) -> Option<Vec<String>> {
    let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if same(cur, oth) {
        return Some(owned(cur));
    }
    // One device simply continued writing where the other stopped.
    let (cs, os) = (cur.concat(), oth.concat());
    if is_prefix(cur, oth) || (!cs.trim_end().is_empty() && os.starts_with(cs.trim_end())) {
        return Some(owned(oth));
    }
    if is_prefix(oth, cur) || (!os.trim_end().is_empty() && cs.starts_with(os.trim_end())) {
        return Some(owned(cur));
    }
    if !has_base {
        // Two different new files with the same name: let the user decide.
        return None;
    }
    // Both sides only added lines around the common base: keep all additions.
    if is_subsequence(base, cur) && is_subsequence(base, oth) {
        let mut result = owned(cur);
        for l in oth {
            let k = key(l);
            if !base.iter().any(|b| key(b) == k) && !cur.iter().any(|c| key(c) == k) {
                result.push(l.to_string());
            }
        }
        return Some(result);
    }
    None
}

/// Concatenates lines, making sure every line but the last ends with a newline.
fn join(lines: &[String]) -> String {
    let mut s = String::new();
    for (i, l) in lines.iter().enumerate() {
        s.push_str(l);
        if i + 1 < lines.len() && !l.ends_with('\n') {
            s.push('\n');
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "devcmd-merge-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn run(path: &str, base: Option<&str>, cur: &str, oth: &str) -> Auto {
        resolve(
            &scratch(),
            &Input {
                path,
                base: base.map(str::as_bytes),
                current: cur.as_bytes(),
                other: oth.as_bytes(),
                newer: Side::Other,
            },
        )
    }

    fn merged(a: Auto) -> String {
        match a {
            Auto::Merged(b, _) => String::from_utf8(b).unwrap(),
            Auto::Failed(r) => panic!("not merged: {r}"),
        }
    }

    #[test]
    fn both_appended_to_daily_note() {
        let base = "# Today\n- [ ] milk\n";
        let r = merged(run(
            "daily.md",
            Some(base),
            "# Today\n- [ ] milk\n- [ ] bread\n",
            "# Today\n- [ ] milk\n- [ ] call mum\n",
        ));
        assert_eq!(r, "# Today\n- [ ] milk\n- [ ] bread\n- [ ] call mum\n");
    }

    #[test]
    fn appended_without_trailing_newline() {
        let r = merged(run("n.md", Some("a"), "a\nb", "a\nc"));
        assert_eq!(r.trim_end(), "a\nb\nc");
    }

    #[test]
    fn competing_edits_need_the_user() {
        assert!(matches!(
            run(
                "n.md",
                Some("title: draft\n"),
                "title: final\n",
                "title: v2\n"
            ),
            Auto::Failed(_)
        ));
    }

    #[test]
    fn whitespace_only() {
        assert!(matches!(
            run("n.md", Some("x\n"), "a  \nb\n", "a\n\nb\n"),
            Auto::Merged(..)
        ));
    }

    #[test]
    fn one_side_extends_the_other() {
        let r = merged(run("n.md", Some("one\n"), "one two\n", "one two three\n"));
        assert_eq!(r, "one two three\n");
    }

    #[test]
    fn settings_newest_wins() {
        let r = merged(run(
            ".obsidian/app.json",
            Some("{\"a\":1}"),
            "{\"a\":2}",
            "{\"a\":3}",
        ));
        assert_eq!(r, "{\"a\":3}");
    }

    #[test]
    fn different_new_files_need_the_user() {
        assert!(matches!(
            run("n.md", None, "mine\n", "theirs\n"),
            Auto::Failed(_)
        ));
    }

    #[test]
    fn binary() {
        let r = resolve(
            &scratch(),
            &Input {
                path: "img.png",
                base: None,
                current: b"\x89PNG\0a",
                other: b"\x89PNG\0b",
                newer: Side::Current,
            },
        );
        assert!(matches!(r, Auto::Failed(_)));
    }
}
