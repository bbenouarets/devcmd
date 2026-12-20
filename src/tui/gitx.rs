//! Git power features of the TUI, shown as overlays over the body: hunk and
//! line staging, interactive rebase, merge conflicts (3-way), reflog undo,
//! blame and file history, cherry-pick, tags, log search and GitHub pull
//! requests (through `gh`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Result, anyhow};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Padding, Paragraph};

use super::app::{
    App, ConfirmAction, Effect, Hint, Hit, InputAction, JobResult, Level, Modal, Tab, ctrl_hint,
};
use super::editor::Editor;
use super::highlight;
use super::theme::{self, *};
use crate::git::{self, LogLine, Section};

/// Overlay state, kept in `App::gx`.
#[derive(Default)]
pub struct State {
    pub view: Option<View>,
    /// Log search (`/`): only commits matching this are listed.
    pub log_filter: String,
    /// After a rebase/cherry-pick in the terminal: open the conflict view if
    /// it stopped on conflicts.
    check_conflicts: bool,
}

pub enum View {
    Hunks(Hunks),
    Rebase(Rebase),
    Conflicts(Conflicts),
    Refs(Refs),
    Prs(Prs),
    Text(Text),
}

/// Text inputs started from here (see `InputAction::GitX`).
pub enum Ask {
    LogFilter,
    FileHistory,
    TagName { at: String },
    TagMessage { at: String, name: String },
}

/// Confirmed actions (see `ConfirmAction::GitX`).
pub enum Act {
    CherryPick(String),
    Reset {
        to: String,
        hard: bool,
    },
    Checkout(String),
    DeleteTag {
        name: String,
        remote: bool,
    },
    Abort(Op),
    Resolve(String),
    /// Throw away a hunk of the working tree (the patch to reverse).
    DiscardHunk(String),
}

/// Background results (see `JobResult::GitX`).
pub enum Loaded {
    Prs(Result<Vec<Pr>, String>),
    PrText {
        number: u64,
        diff: bool,
        text: Result<String, String>,
    },
}

enum Next {
    Keep,
    Close,
    Open(View),
    /// Show a text view; Esc there returns to the current view.
    Push(Text),
}

// ================================================================ patches

#[derive(Debug, Clone, Default)]
pub struct Hunk {
    pub old_start: usize,
    pub new_start: usize,
    pub context: String,
    /// Body lines, each starting with ' ', '+', '-' or '\'.
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FilePatch {
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
}

fn range_start(s: &str) -> usize {
    s.split(',')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Parses the diff of a single file.
pub fn parse_patch(diff: &str) -> FilePatch {
    let mut p = FilePatch::default();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("@@ ") {
            let (ranges, ctx) = rest.split_once(" @@").unwrap_or((rest, ""));
            let mut it = ranges.split_whitespace();
            let old_start = it
                .next()
                .and_then(|s| s.strip_prefix('-'))
                .map(range_start)
                .unwrap_or(0);
            let new_start = it
                .next()
                .and_then(|s| s.strip_prefix('+'))
                .map(range_start)
                .unwrap_or(0);
            p.hunks.push(Hunk {
                old_start,
                new_start,
                context: ctx.to_string(),
                lines: Vec::new(),
            });
        } else if let Some(h) = p.hunks.last_mut() {
            h.lines.push(line.to_string());
        } else {
            p.header.push(line.to_string());
        }
    }
    p
}

/// A patch that changes only the selected lines of hunk `hi`. Unselected
/// additions are left out and unselected removals become context; with
/// `reverse` (unstaging, applied with `--reverse`) the other way round.
pub fn build_patch(
    p: &FilePatch,
    hi: usize,
    sel: &dyn Fn(usize) -> bool,
    reverse: bool,
) -> Option<String> {
    let h = p.hunks.get(hi)?;
    let mut old_path = None;
    let mut new_path = None;
    for l in &p.header {
        if let Some(x) = l.strip_prefix("--- ") {
            old_path = Some(x.to_string());
        } else if let Some(x) = l.strip_prefix("+++ ") {
            new_path = Some(x.to_string());
        }
    }
    let (mut old_path, mut new_path) = (old_path?, new_path?);
    // New files (intent-to-add) and deletions are patched as content changes
    // of an existing (possibly empty) file.
    if old_path == "/dev/null" {
        old_path = format!("a/{}", new_path.strip_prefix("b/").unwrap_or(&new_path));
    }
    if new_path == "/dev/null" {
        new_path = format!("b/{}", old_path.strip_prefix("a/").unwrap_or(&old_path));
    }
    let drop_tag = if reverse { '-' } else { '+' };
    let mut body = Vec::new();
    let (mut old, mut new, mut changed, mut kept_prev) = (0, 0, false, true);
    for (i, l) in h.lines.iter().enumerate() {
        let tag = l.chars().next().unwrap_or(' ');
        match tag {
            '+' | '-' => {
                if sel(i) {
                    body.push(l.clone());
                    changed = true;
                    if tag == '+' {
                        new += 1
                    } else {
                        old += 1
                    }
                    kept_prev = true;
                } else if tag == drop_tag {
                    kept_prev = false;
                } else {
                    body.push(format!(" {}", &l[1..]));
                    old += 1;
                    new += 1;
                    kept_prev = true;
                }
            }
            '\\' => {
                if kept_prev {
                    body.push(l.clone());
                }
            }
            _ => {
                body.push(if l.is_empty() { " ".into() } else { l.clone() });
                old += 1;
                new += 1;
                kept_prev = true;
            }
        }
    }
    if !changed {
        return None;
    }
    let mut out = format!(
        "--- {old_path}\n+++ {new_path}\n@@ -{},{old} +{},{new} @@{}\n",
        h.old_start, h.new_start, h.context
    );
    for l in body {
        out.push_str(&l);
        out.push('\n');
    }
    Some(out)
}

// ================================================================ hunk staging

pub struct Hunks {
    pub path: String,
    pub staged: bool,
    pub patch: FilePatch,
    /// Row index (see `rows`).
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub scroll: usize,
}

impl Hunks {
    fn open(repo: &Path, path: &str, staged: bool) -> Result<Self> {
        let mut h = Hunks {
            path: path.to_string(),
            staged,
            patch: FilePatch::default(),
            cursor: 0,
            anchor: None,
            scroll: 0,
        };
        h.reload(repo)?;
        Ok(h)
    }

    fn reload(&mut self, repo: &Path) -> Result<()> {
        let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
        if self.staged {
            args.push("--cached");
        }
        args.extend(["--", &self.path]);
        self.patch = parse_patch(&git::run(repo, &args)?);
        self.anchor = None;
        self.snap(1);
        Ok(())
    }

    /// (hunk, line) per row; `None` = the hunk's header row.
    fn rows(&self) -> Vec<(usize, Option<usize>)> {
        let mut rows = Vec::new();
        for (hi, h) in self.patch.hunks.iter().enumerate() {
            rows.push((hi, None));
            rows.extend((0..h.lines.len()).map(|li| (hi, Some(li))));
        }
        rows
    }

    fn is_change(&self, row: (usize, Option<usize>)) -> bool {
        match row {
            (hi, Some(li)) => self.patch.hunks[hi].lines[li].starts_with(['+', '-']),
            _ => false,
        }
    }

    /// Moves the cursor onto a changed line, searching in `dir` first.
    fn snap(&mut self, dir: isize) {
        let rows = self.rows();
        if rows.is_empty() {
            self.cursor = 0;
            return;
        }
        self.cursor = self.cursor.min(rows.len() - 1);
        for d in [dir, -dir] {
            let mut i = self.cursor as isize;
            while (0..rows.len() as isize).contains(&i) {
                if self.is_change(rows[i as usize]) {
                    self.cursor = i as usize;
                    return;
                }
                i += d;
            }
        }
    }

    fn step(&mut self, dir: isize) {
        let rows = self.rows();
        let mut i = self.cursor as isize + dir;
        while (0..rows.len() as isize).contains(&i) {
            if self.is_change(rows[i as usize]) {
                self.cursor = i as usize;
                return;
            }
            i += dir;
        }
    }

    fn jump_hunk(&mut self, dir: isize) {
        let rows = self.rows();
        let Some(&(cur, _)) = rows.get(self.cursor) else {
            return;
        };
        let target = cur as isize + dir;
        if let Some(i) = rows
            .iter()
            .position(|r| r.0 as isize == target && self.is_change(*r))
        {
            self.cursor = i;
        }
    }

    /// Stages (or unstages) the whole hunk under the cursor or the selected lines.
    fn apply(&mut self, repo: &Path, whole: bool) -> Result<()> {
        let rows = self.rows();
        let Some(&(hi, Some(li))) = rows.get(self.cursor) else {
            return Ok(());
        };
        let sel: HashSet<usize> = if whole {
            (0..self.patch.hunks[hi].lines.len()).collect()
        } else if let Some(a) = self.anchor {
            let (lo, hi_row) = (a.min(self.cursor), a.max(self.cursor));
            rows[lo..=hi_row]
                .iter()
                .filter(|r| r.0 == hi)
                .filter_map(|r| r.1)
                .collect()
        } else {
            HashSet::from([li])
        };
        let patch = build_patch(&self.patch, hi, &|i| sel.contains(&i), self.staged)
            .ok_or_else(|| anyhow!("no changed lines selected"))?;
        git::apply_cached(repo, &patch, self.staged)?;
        self.reload(repo)
    }
}

// ================================================================ interactive rebase

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Pick,
    Reword,
    Edit,
    Squash,
    Fixup,
    Drop,
}

impl Action {
    pub fn word(self) -> &'static str {
        match self {
            Action::Pick => "pick",
            Action::Reword => "reword",
            Action::Edit => "edit",
            Action::Squash => "squash",
            Action::Fixup => "fixup",
            Action::Drop => "drop",
        }
    }
    fn color(self) -> Color {
        match self {
            Action::Pick => TEXT,
            Action::Reword => ACCENT,
            Action::Edit => YELLOW,
            Action::Squash | Action::Fixup => MAUVE,
            Action::Drop => RED,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Todo {
    pub action: Action,
    pub hash: String,
    pub short: String,
    pub subject: String,
}

pub struct Rebase {
    /// Parent of the oldest commit; `None` rebases from the root.
    pub base: Option<String>,
    /// Oldest first, like git's todo list.
    pub items: Vec<Todo>,
    pub sel: usize,
    original: Vec<String>,
}

impl Rebase {
    fn open(repo: &Path, from: &str) -> Result<Self> {
        if git::run(repo, &["merge-base", "--is-ancestor", from, "HEAD"]).is_err() {
            return Err(anyhow!("{from} is not part of the current branch"));
        }
        let base = git::run(
            repo,
            &["rev-parse", "--verify", "--quiet", &format!("{from}^")],
        )
        .ok()
        .map(|s| s.trim().to_string());
        let range = match &base {
            Some(b) => format!("{b}..HEAD"),
            None => "HEAD".into(),
        };
        if !git::run(repo, &["rev-list", "--merges", &range])?
            .trim()
            .is_empty()
        {
            return Err(anyhow!(
                "the range contains merge commits – use git rebase -i --rebase-merges in a shell"
            ));
        }
        let out = git::run(
            repo,
            &["log", "--reverse", "--format=%H\x1f%h\x1f%s", &range],
        )?;
        let items: Vec<Todo> = out
            .lines()
            .filter_map(|l| {
                let mut it = l.split('\x1f');
                Some(Todo {
                    action: Action::Pick,
                    hash: it.next()?.to_string(),
                    short: it.next()?.to_string(),
                    subject: it.next().unwrap_or("").to_string(),
                })
            })
            .collect();
        let original = items.iter().map(|t| t.hash.clone()).collect();
        Ok(Rebase {
            base,
            items,
            sel: 0,
            original,
        })
    }

    fn unchanged(&self) -> bool {
        self.items.iter().all(|t| t.action == Action::Pick)
            && self.items.iter().map(|t| &t.hash).eq(self.original.iter())
    }
}

/// The todo file for `git rebase -i`. Fails if a squash/fixup has nothing to
/// fold into.
pub fn todo_text(items: &[Todo]) -> Result<String> {
    if let Some(first) = items.iter().find(|t| t.action != Action::Drop)
        && matches!(first.action, Action::Squash | Action::Fixup)
    {
        return Err(anyhow!(
            "the oldest commit cannot be squashed or fixed up – there is nothing before it"
        ));
    }
    if items.iter().all(|t| t.action == Action::Drop) {
        return Err(anyhow!("dropping every commit – use git reset instead"));
    }
    let mut out = String::new();
    for t in items {
        out.push_str(&format!("{} {} {}\n", t.action.word(), t.hash, t.subject));
    }
    Ok(out)
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// ================================================================ conflicts

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Merge => "merge",
            Op::Rebase => "rebase",
            Op::CherryPick => "cherry-pick",
            Op::Revert => "revert",
        }
    }
}

/// The merge, rebase, cherry-pick or revert in progress.
pub fn operation(repo: &Path) -> Option<Op> {
    let gd = PathBuf::from(
        git::run(repo, &["rev-parse", "--absolute-git-dir"])
            .ok()?
            .trim(),
    );
    if gd.join("rebase-merge").exists() || gd.join("rebase-apply").exists() {
        Some(Op::Rebase)
    } else if gd.join("MERGE_HEAD").exists() {
        Some(Op::Merge)
    } else if gd.join("CHERRY_PICK_HEAD").exists() {
        Some(Op::CherryPick)
    } else if gd.join("REVERT_HEAD").exists() {
        Some(Op::Revert)
    } else {
        None
    }
}

pub fn conflicted_files(repo: &Path) -> Vec<String> {
    git::run(repo, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seg {
    Same(Vec<String>),
    Conflict {
        ours: Vec<String>,
        base: Vec<String>,
        theirs: Vec<String>,
    },
}

/// Splits text with conflict markers (diff3 style or plain) into segments.
pub fn parse_conflicts(text: &str) -> Vec<Seg> {
    #[derive(PartialEq)]
    enum St {
        Out,
        Ours,
        Base,
        Theirs,
    }
    let mut segs = Vec::new();
    let mut same = Vec::new();
    let (mut ours, mut base, mut theirs) = (Vec::new(), Vec::new(), Vec::new());
    let mut st = St::Out;
    for l in text.lines() {
        match st {
            St::Out if l.starts_with("<<<<<<<") => {
                if !same.is_empty() {
                    segs.push(Seg::Same(std::mem::take(&mut same)));
                }
                st = St::Ours;
            }
            St::Out => same.push(l.to_string()),
            St::Ours | St::Base if l.starts_with("|||||||") => st = St::Base,
            St::Ours | St::Base if l == "=======" => st = St::Theirs,
            St::Ours => ours.push(l.to_string()),
            St::Base => base.push(l.to_string()),
            St::Theirs if l.starts_with(">>>>>>>") => {
                segs.push(Seg::Conflict {
                    ours: std::mem::take(&mut ours),
                    base: std::mem::take(&mut base),
                    theirs: std::mem::take(&mut theirs),
                });
                st = St::Out;
            }
            St::Theirs => theirs.push(l.to_string()),
        }
    }
    if !same.is_empty() {
        segs.push(Seg::Same(same));
    }
    segs
}

/// Ours/base/theirs of a conflicted file, recomputed from the index stages so
/// the base is there whatever `merge.conflictStyle` says.
fn three_way(repo: &Path, path: &str) -> Vec<Seg> {
    let dir = std::env::temp_dir().join(format!("devcmd-3way-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut files = Vec::new();
    let mut any = false;
    for (stage, name) in [(2, "ours"), (1, "base"), (3, "theirs")] {
        let content = git::cmd(repo)
            .args(["show", &format!(":{stage}:{path}")])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout);
        any |= content.is_some();
        let f = dir.join(name);
        let _ = std::fs::write(&f, content.unwrap_or_default());
        files.push(f);
    }
    let merged = if any {
        git::cmd(repo)
            .args([
                "merge-file",
                "-p",
                "--diff3",
                "-L",
                "ours",
                "-L",
                "base",
                "-L",
                "theirs",
            ])
            .args(&files)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        None
    };
    let _ = std::fs::remove_dir_all(&dir);
    let text =
        merged.unwrap_or_else(|| std::fs::read_to_string(repo.join(path)).unwrap_or_default());
    parse_conflicts(&text)
}

fn has_markers(repo: &Path, path: &str) -> bool {
    std::fs::read_to_string(repo.join(path))
        .map(|t| {
            t.lines()
                .any(|l| l.starts_with("<<<<<<<") || l.starts_with(">>>>>>>"))
        })
        .unwrap_or(false)
}

pub struct Conflicts {
    pub files: Vec<String>,
    pub sel: usize,
    pub op: Option<Op>,
    pub segs: Vec<Seg>,
    segs_for: String,
    pub scroll: usize,
}

impl Conflicts {
    fn open(repo: &Path) -> Self {
        let mut c = Conflicts {
            files: Vec::new(),
            sel: 0,
            op: None,
            segs: Vec::new(),
            segs_for: String::new(),
            scroll: 0,
        };
        c.reload(repo);
        c
    }

    fn reload(&mut self, repo: &Path) {
        self.files = conflicted_files(repo);
        self.op = operation(repo);
        self.sel = self.sel.min(self.files.len().saturating_sub(1));
        self.segs_for.clear();
        self.load_segs(repo);
    }

    fn load_segs(&mut self, repo: &Path) {
        let Some(path) = self.files.get(self.sel).cloned() else {
            self.segs.clear();
            return;
        };
        if path != self.segs_for {
            self.segs = three_way(repo, &path);
            self.segs_for = path;
            self.scroll = 0;
        }
    }

    fn take(&mut self, repo: &Path, ours: bool) -> Result<String> {
        let Some(path) = self.files.get(self.sel).cloned() else {
            return Ok(String::new());
        };
        let stage = if ours { "2" } else { "3" };
        let stages = git::run(repo, &["ls-files", "-u", "--", &path])?;
        let present = stages
            .lines()
            .any(|l| l.split_whitespace().nth(2) == Some(stage));
        if present {
            git::run(
                repo,
                &[
                    "checkout",
                    if ours { "--ours" } else { "--theirs" },
                    "--",
                    &path,
                ],
            )?;
            git::run(repo, &["add", "--", &path])?;
        } else {
            git::run(repo, &["rm", "--quiet", "--", &path])?;
        }
        Ok(path)
    }
}

// ================================================================ reflog and tags

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Reflog,
    Tags,
}

#[derive(Debug, Clone)]
pub struct RefItem {
    /// Full hash (reflog) or tag name.
    pub target: String,
    pub short: String,
    pub name: String,
    pub subject: String,
    pub when: String,
}

pub struct Refs {
    pub kind: RefKind,
    pub items: Vec<RefItem>,
    pub sel: usize,
    /// Commit new tags point at.
    pub at: String,
    pub detail: Vec<Line<'static>>,
    detail_for: String,
    pub scroll: usize,
}

pub fn reflog(repo: &Path) -> Result<Vec<RefItem>> {
    let out = git::run(
        repo,
        &[
            "reflog",
            "--no-color",
            "-n",
            "300",
            "--format=%H\x1f%h\x1f%gd\x1f%gs\x1f%cr",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut it = l.split('\x1f');
            Some(RefItem {
                target: it.next()?.into(),
                short: it.next()?.into(),
                name: it.next()?.into(),
                subject: it.next()?.into(),
                when: it.next().unwrap_or("").into(),
            })
        })
        .collect())
}

pub fn tags(repo: &Path) -> Result<Vec<RefItem>> {
    let out = git::run(
        repo,
        &[
            "for-each-ref",
            "refs/tags",
            "--sort=-creatordate",
            "--format=%(refname:short)%1f%(objectname:short)%1f%(creatordate:relative)%1f%(subject)",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let mut it = l.split('\x1f');
            let name: String = it.next()?.into();
            Some(RefItem {
                target: name.clone(),
                short: it.next()?.into(),
                when: it.next().unwrap_or("").into(),
                subject: it.next().unwrap_or("").into(),
                name,
            })
        })
        .collect())
}

impl Refs {
    fn open(repo: &Path, kind: RefKind, at: String) -> Result<Self> {
        let mut r = Refs {
            kind,
            items: Vec::new(),
            sel: 0,
            at,
            detail: Vec::new(),
            detail_for: String::new(),
            scroll: 0,
        };
        r.reload(repo)?;
        Ok(r)
    }

    fn reload(&mut self, repo: &Path) -> Result<()> {
        self.items = match self.kind {
            RefKind::Reflog => reflog(repo)?,
            RefKind::Tags => tags(repo)?,
        };
        self.sel = self.sel.min(self.items.len().saturating_sub(1));
        self.detail_for.clear();
        self.load_detail(repo);
        Ok(())
    }

    fn load_detail(&mut self, repo: &Path) {
        let Some(item) = self.items.get(self.sel) else {
            self.detail.clear();
            return;
        };
        if item.target == self.detail_for {
            return;
        }
        self.detail_for = item.target.clone();
        self.scroll = 0;
        self.detail = match git::run(
            repo,
            &[
                "show",
                "--no-color",
                "--stat",
                "--format=fuller",
                &item.target,
                "--",
            ],
        ) {
            Ok(t) => highlight::diff(&t),
            Err(e) => vec![Line::styled(e.to_string(), bold(RED))],
        };
    }

    fn selected(&self) -> Option<&RefItem> {
        self.items.get(self.sel)
    }
}

fn default_remote(repo: &Path) -> Option<String> {
    let remotes = git::remotes(repo);
    remotes
        .iter()
        .find(|(n, _)| n == "origin")
        .or(remotes.first())
        .map(|(n, _)| n.clone())
}

// ================================================================ blame, history, commits

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Blame,
    History,
    Commit,
    /// Any read-only text (the keymaps list).
    Plain,
}

pub struct Text {
    pub kind: TextKind,
    pub title: String,
    pub lines: Vec<Line<'static>>,
    /// Commit per line (Enter shows it); empty = plain scrolling text.
    pub links: Vec<Option<String>>,
    pub cursor: usize,
    pub scroll: usize,
    pub path: Option<String>,
    back: Option<Box<View>>,
}

impl Text {
    fn new(
        kind: TextKind,
        title: String,
        lines: Vec<Line<'static>>,
        links: Vec<Option<String>>,
        path: Option<String>,
    ) -> Self {
        Text {
            kind,
            title,
            lines,
            links,
            cursor: 0,
            scroll: 0,
            path,
            back: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    pub hash: String,
    pub author: String,
    pub time: i64,
    pub summary: String,
    pub line: usize,
    pub text: String,
}

/// Parses `git blame --line-porcelain`.
pub fn parse_blame(out: &str) -> Vec<BlameLine> {
    let mut res = Vec::new();
    let mut cur = BlameLine {
        hash: String::new(),
        author: String::new(),
        time: 0,
        summary: String::new(),
        line: 0,
        text: String::new(),
    };
    for l in out.lines() {
        if let Some(text) = l.strip_prefix('\t') {
            cur.text = text.to_string();
            res.push(cur.clone());
        } else if let Some(a) = l.strip_prefix("author ") {
            cur.author = a.to_string();
        } else if let Some(t) = l.strip_prefix("author-time ") {
            cur.time = t.trim().parse().unwrap_or(0);
        } else if let Some(s) = l.strip_prefix("summary ") {
            cur.summary = s.to_string();
        } else {
            let mut it = l.split(' ');
            if let (Some(h), Some(_), Some(n)) = (it.next(), it.next(), it.next())
                && h.len() >= 40
                && h.chars().all(|c| c.is_ascii_hexdigit())
            {
                cur.hash = h.to_string();
                cur.line = n.parse().unwrap_or(0);
            }
        }
    }
    res
}

/// YYYY-MM-DD of a unix time (UTC).
pub fn ymd(secs: i64) -> String {
    let z = secs.div_euclid(86400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn clip(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        format!("{s:<n$}")
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn blame_view(repo: &Path, path: &str) -> Result<Text> {
    let out = git::run(repo, &["blame", "--line-porcelain", "--", path])?;
    let rows = parse_blame(&out);
    let mut lines = Vec::new();
    let mut links = Vec::new();
    let mut prev = String::new();
    for b in &rows {
        let uncommitted = b.hash.chars().all(|c| c == '0');
        let meta = if b.hash == prev {
            Span::styled(format!("{:<33}", ""), subtle())
        } else if uncommitted {
            Span::styled(
                format!("{:<33}", "not committed yet"),
                Style::new().fg(PEACH),
            )
        } else {
            Span::styled(
                format!("{} {} {}", &b.hash[..8], clip(&b.author, 13), ymd(b.time)),
                Style::new().fg(TEAL),
            )
        };
        prev = b.hash.clone();
        lines.push(Line::from(vec![
            meta,
            Span::styled(format!(" {:>5} │ ", b.line), Style::new().fg(OVERLAY)),
            Span::styled(b.text.replace('\t', "    "), theme::text()),
        ]));
        links.push(if uncommitted {
            None
        } else {
            Some(b.hash.clone())
        });
    }
    Ok(Text::new(
        TextKind::Blame,
        format!("Blame · {path}"),
        lines,
        links,
        Some(path.to_string()),
    ))
}

fn history_view(repo: &Path, path: &str) -> Result<Text> {
    let out = git::run(
        repo,
        &[
            "log",
            "--follow",
            "--no-color",
            "--format=%H\x1f%h\x1f%an\x1f%ar\x1f%s",
            "--",
            path,
        ],
    )?;
    let mut lines = Vec::new();
    let mut links = Vec::new();
    for l in out.lines() {
        let f: Vec<&str> = l.split('\x1f').collect();
        if f.len() < 5 {
            continue;
        }
        lines.push(Line::from(vec![
            Span::styled(format!("{} ", f[1]), Style::new().fg(YELLOW)),
            Span::styled(f[4].to_string(), theme::text()),
            Span::styled(format!("  {} · {}", f[2], f[3]), subtle()),
        ]));
        links.push(Some(f[0].to_string()));
    }
    if lines.is_empty() {
        return Err(anyhow!("{path} has no history yet"));
    }
    Ok(Text::new(
        TextKind::History,
        format!("History · {path}"),
        lines,
        links,
        Some(path.to_string()),
    ))
}

fn commit_text(repo: &Path, hash: &str, path: Option<&str>) -> Result<Text> {
    let mut text = String::new();
    if let Some(p) = path {
        text = git::run(
            repo,
            &[
                "show",
                "--no-color",
                "--stat",
                "-p",
                "--format=fuller",
                hash,
                "--",
                p,
            ],
        )?;
    }
    if !text.contains("\n@@") {
        text = git::run(
            repo,
            &[
                "show",
                "--no-color",
                "--stat",
                "-p",
                "--format=fuller",
                hash,
            ],
        )?;
    }
    let lines = highlight::diff_view(&text, true).0;
    Ok(Text::new(
        TextKind::Commit,
        format!("Commit {}", &hash[..hash.len().min(10)]),
        lines,
        Vec::new(),
        None,
    ))
}

// ================================================================ pull requests

#[derive(Debug, Clone)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub author: String,
    pub draft: bool,
    pub state: String,
    pub updated: String,
}

pub struct Prs {
    pub items: Vec<Pr>,
    pub sel: usize,
    pub all: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub detail_title: String,
    pub detail: Vec<Line<'static>>,
    pub scroll: usize,
}

pub fn has_gh() -> bool {
    std::process::Command::new("gh")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn gh(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("gh")
        .args(args)
        .current_dir(repo)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("GH_PAGER", "cat")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run gh: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn parse_prs(json: &str) -> Result<Vec<Pr>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let s = |p: &serde_json::Value, k: &str| p[k].as_str().unwrap_or("").to_string();
    Ok(v.as_array()
        .map(|a| {
            a.iter()
                .map(|p| Pr {
                    number: p["number"].as_u64().unwrap_or(0),
                    title: s(p, "title"),
                    branch: s(p, "headRefName"),
                    author: p["author"]["login"].as_str().unwrap_or("").to_string(),
                    draft: p["isDraft"].as_bool().unwrap_or(false),
                    state: s(p, "state"),
                    updated: s(p, "updatedAt").chars().take(10).collect(),
                })
                .collect()
        })
        .unwrap_or_default())
}

fn load_prs(app: &mut App, all: bool) {
    let Some(repo) = app.repo.clone() else { return };
    app.spawn("pull requests", move || {
        let state = if all { "all" } else { "open" };
        let res = gh(
            &repo,
            &[
                "pr",
                "list",
                "--state",
                state,
                "--limit",
                "100",
                "--json",
                "number,title,headRefName,author,isDraft,state,updatedAt",
            ],
        )
        .and_then(|j| parse_prs(&j));
        JobResult::GitX(Loaded::Prs(res))
    });
}

fn load_pr_text(app: &mut App, number: u64, diff: bool) {
    let Some(repo) = app.repo.clone() else { return };
    app.spawn("pull request", move || {
        let n = number.to_string();
        let text = if diff {
            gh(&repo, &["pr", "diff", &n, "--color", "never"])
        } else {
            gh(&repo, &["pr", "view", &n, "--comments"])
        };
        JobResult::GitX(Loaded::PrText { number, diff, text })
    });
}

// ================================================================ log search

/// Case-insensitive match on subject, author and refs, or a hash prefix.
pub fn log_matches(c: &git::CommitSummary, q: &str) -> bool {
    let q = q.to_lowercase();
    (q.chars().all(|ch| ch.is_ascii_hexdigit()) && c.hash.to_lowercase().starts_with(&q))
        || c.subject.to_lowercase().contains(&q)
        || c.author.to_lowercase().contains(&q)
        || c.refs.to_lowercase().contains(&q)
}

pub fn filter_log(lines: Vec<LogLine>, q: &str) -> Vec<LogLine> {
    lines
        .into_iter()
        .filter(|l| l.commit.as_ref().is_some_and(|c| log_matches(c, q)))
        .map(|mut l| {
            l.graph = String::new();
            l
        })
        .collect()
}

/// The Log tab's commits, filtered by the search if one is set.
pub fn load_log(repo: &Path, all: bool, filter: &str) -> Result<Vec<LogLine>> {
    if filter.is_empty() {
        return git::log(repo, all, 1000);
    }
    Ok(filter_log(git::log(repo, all, 20000)?, filter))
}

// ================================================================ app glue

fn hint(key: &'static str, label: &'static str, code: KeyCode) -> Hint {
    Hint {
        key,
        label,
        code,
        mods: KeyModifiers::NONE,
    }
}

fn error(app: &mut App, text: &str) {
    if text.lines().count() > 2 {
        app.modal = Some(Modal::Output {
            title: "git output".into(),
            lines: text.lines().map(|l| Line::raw(l.to_string())).collect(),
            scroll: 0,
        });
    } else {
        app.toast(Level::Error, text.replace('\n', " "));
    }
}

fn ask(app: &mut App, title: &str, hint: &str, value: &str, a: Ask) {
    app.modal = Some(Modal::Input {
        title: title.into(),
        editor: Editor::new(value, false),
        action: InputAction::GitX(a),
        hint: hint.into(),
    });
}

fn confirm(app: &mut App, title: &str, message: &str, a: Act, danger: bool) {
    app.modal = Some(Modal::Confirm {
        title: title.into(),
        message: message.into(),
        action: ConfirmAction::GitX(a),
        danger,
    });
}

fn selected_commit(app: &App) -> Option<String> {
    app.log
        .get(app.log_pane.selected())?
        .commit
        .as_ref()
        .map(|c| c.hash.clone())
}

fn open_conflicts(app: &mut App) {
    let Some(repo) = app.repo.clone() else { return };
    let c = Conflicts::open(&repo);
    if c.files.is_empty() && c.op.is_none() {
        return app.toast(Level::Info, "No merge conflicts");
    }
    app.gx.view = Some(View::Conflicts(c));
}

fn open_history(app: &mut App, path: &str) {
    let Some(repo) = app.repo.clone() else { return };
    match history_view(&repo, path) {
        Ok(t) => app.gx.view = Some(View::Text(t)),
        Err(e) => error(app, &e.to_string()),
    }
}

/// `ctrl+f` in the Log: search the history.
pub fn open_search(app: &mut App) {
    let current = app.gx.log_filter.clone();
    ask(
        app,
        "Search history",
        "Message, author, branch or hash · empty shows everything",
        &current,
        Ask::LogFilter,
    );
}

/// The keymap mode of the open overlay (see keydefs.rs).
pub fn mode(app: &App) -> Option<&'static str> {
    Some(match app.gx.view.as_ref()? {
        View::Hunks(_) => "hunks",
        View::Rebase(_) => "rebase",
        View::Conflicts(_) => "conflicts",
        View::Refs(r) if r.kind == RefKind::Reflog => "reflog",
        View::Refs(_) => "tags",
        View::Prs(_) => "prs",
        View::Text(_) => "text",
    })
}

/// Opens read-only text over the body (`esc` closes).
pub fn open_text(app: &mut App, title: String, lines: Vec<Line<'static>>) {
    app.gx.view = Some(View::Text(Text::new(
        TextKind::Plain,
        title,
        lines,
        Vec::new(),
        None,
    )));
}

/// Keys of the Status and Log tabs that open the overlays. Returns true if used.
pub fn tab_key(app: &mut App, key: KeyEvent) -> bool {
    let Some(repo) = app.repo.clone() else {
        return false;
    };
    match (app.tab, key.code) {
        (Tab::Status, KeyCode::Char('v')) => {
            let Some(f) = app.selected_file().cloned() else {
                return true;
            };
            match f.section {
                Section::Conflicted => open_conflicts(app),
                section => {
                    if section == Section::Untracked {
                        // Intent to add: the file then shows up as an unstaged diff.
                        if let Err(e) = git::run(&repo, &["add", "--intent-to-add", "--", &f.path])
                        {
                            error(app, &e.to_string());
                            return true;
                        }
                        app.after_change();
                    }
                    match Hunks::open(&repo, &f.path, section == Section::Staged) {
                        Ok(h) if h.patch.hunks.is_empty() => {
                            app.toast(Level::Info, "No text changes to stage line by line")
                        }
                        Ok(h) => app.gx.view = Some(View::Hunks(h)),
                        Err(e) => error(app, &e.to_string()),
                    }
                }
            }
        }
        (Tab::Status, KeyCode::Char('b')) => {
            let Some(f) = app.selected_file().cloned() else {
                return true;
            };
            if f.section == Section::Untracked {
                app.toast(Level::Info, "Not committed yet – nothing to blame");
                return true;
            }
            match blame_view(&repo, &f.path) {
                Ok(t) => app.gx.view = Some(View::Text(t)),
                Err(e) => error(app, &e.to_string()),
            }
        }
        (Tab::Status, KeyCode::Char('H')) => {
            if let Some(f) = app.selected_file().cloned() {
                open_history(app, &f.path);
            }
        }
        (Tab::Status, KeyCode::Char('m')) => open_conflicts(app),
        (Tab::Log, KeyCode::Esc) if !app.gx.log_filter.is_empty() => {
            apply_filter(app, String::new())
        }
        (Tab::Log, KeyCode::Char('i')) => {
            let Some(h) = selected_commit(app) else {
                return true;
            };
            match Rebase::open(&repo, &h) {
                Ok(r) => app.gx.view = Some(View::Rebase(r)),
                Err(e) => error(app, &e.to_string()),
            }
        }
        (Tab::Log, KeyCode::Char('C')) => {
            if let Some(h) = selected_commit(app) {
                let branch = app.status.branch.clone();
                confirm(
                    app,
                    "Cherry-pick",
                    &format!("Apply {h} on top of {branch}?"),
                    Act::CherryPick(h),
                    false,
                );
            }
        }
        (Tab::Log, KeyCode::Char('t')) => {
            let at = selected_commit(app).unwrap_or_else(|| "HEAD".into());
            open_tags(app, at);
        }
        (Tab::Log, KeyCode::Char('z')) => match Refs::open(&repo, RefKind::Reflog, String::new()) {
            Ok(r) => app.gx.view = Some(View::Refs(r)),
            Err(e) => error(app, &e.to_string()),
        },
        (Tab::Log, KeyCode::Char('F')) => ask(
            app,
            "File history",
            "Path of the file (relative to the repository)",
            "",
            Ask::FileHistory,
        ),
        (Tab::Log, KeyCode::Char('o')) => {
            if !has_gh() {
                app.toast(
                    Level::Error,
                    "Pull requests need the GitHub CLI (gh) – https://cli.github.com",
                );
                return true;
            }
            app.gx.view = Some(View::Prs(Prs {
                items: Vec::new(),
                sel: 0,
                all: false,
                loading: true,
                error: None,
                detail_title: String::new(),
                detail: Vec::new(),
                scroll: 0,
            }));
            load_prs(app, false);
        }
        _ => return false,
    }
    true
}

/// The tags overlay; `n` there tags `at`.
pub fn open_tags(app: &mut App, at: String) {
    let Some(repo) = app.repo.clone() else { return };
    match Refs::open(&repo, RefKind::Tags, at) {
        Ok(r) => app.gx.view = Some(View::Refs(r)),
        Err(e) => error(app, &e.to_string()),
    }
}

/// Opens the conflict view if an operation stopped on conflicts.
pub fn show_conflicts(app: &mut App) {
    let Some(repo) = app.repo.clone() else { return };
    if app.gx.view.is_none() && !conflicted_files(&repo).is_empty() {
        app.gx.view = Some(View::Conflicts(Conflicts::open(&repo)));
    }
}

fn apply_filter(app: &mut App, q: String) {
    app.gx.log_filter = q;
    let Some(repo) = app.repo.clone() else { return };
    match load_log(&repo, app.log_all, &app.gx.log_filter) {
        Ok(l) => {
            app.log = l;
            app.log_pane.set_len(app.log.len());
            app.log_pane.select(0);
            app.reload_detail(true);
        }
        Err(e) => error(app, &e.to_string()),
    }
    if !app.gx.log_filter.is_empty() {
        let n = app.log.len();
        app.toast(
            Level::Info,
            format!(
                "{n} matching commit{} – esc clears the search",
                if n == 1 { "" } else { "s" }
            ),
        );
    }
}

/// Footer hints added to the Status and Log tabs.
pub fn tab_hints(app: &App) -> Vec<Hint> {
    match app.tab {
        Tab::Status => {
            let mut h = Vec::new();
            if app
                .status
                .files
                .iter()
                .any(|f| f.section == Section::Conflicted)
            {
                h.push(hint("m", "conflicts", KeyCode::Char('m')));
            }
            h.extend([
                hint("v", "stage lines", KeyCode::Char('v')),
                hint("b", "blame", KeyCode::Char('b')),
                hint("H", "file history", KeyCode::Char('H')),
            ]);
            h
        }
        Tab::Log => vec![
            ctrl_hint(
                "^f",
                if app.gx.log_filter.is_empty() {
                    "search"
                } else {
                    "search (esc clears)"
                },
                'f',
            ),
            hint("i", "rebase -i", KeyCode::Char('i')),
            hint("C", "cherry-pick", KeyCode::Char('C')),
            hint("t", "tags", KeyCode::Char('t')),
            hint("z", "reflog/undo", KeyCode::Char('z')),
            hint("o", "pull requests", KeyCode::Char('o')),
            hint("F", "file history", KeyCode::Char('F')),
        ],
        _ => Vec::new(),
    }
}

/// Footer hints while an overlay is open.
pub fn hints(app: &App) -> Option<Vec<Hint>> {
    let v = app.gx.view.as_ref()?;
    let esc = hint("esc", "close", KeyCode::Esc);
    Some(match v {
        View::Hunks(h) => vec![
            hint(
                "␣",
                if h.staged {
                    "unstage hunk"
                } else {
                    "stage hunk"
                },
                KeyCode::Char(' '),
            ),
            hint(
                "s",
                if h.staged {
                    "unstage line(s)"
                } else {
                    "stage line(s)"
                },
                KeyCode::Char('s'),
            ),
            hint(
                "v",
                if h.anchor.is_some() {
                    "end range"
                } else {
                    "select range"
                },
                KeyCode::Char('v'),
            ),
            hint("n/N", "next/prev hunk", KeyCode::Char('n')),
            hint(
                "tab",
                if h.staged {
                    "show unstaged"
                } else {
                    "show staged"
                },
                KeyCode::Tab,
            ),
            hint("d", "discard hunk", KeyCode::Char('d')),
            esc,
        ],
        View::Rebase(_) => vec![
            hint("p", "pick", KeyCode::Char('p')),
            hint("r", "reword", KeyCode::Char('r')),
            hint("e", "edit", KeyCode::Char('e')),
            hint("s", "squash", KeyCode::Char('s')),
            hint("f", "fixup", KeyCode::Char('f')),
            hint("d", "drop", KeyCode::Char('d')),
            hint("J/K", "move", KeyCode::Char('J')),
            hint("⏎", "start rebase", KeyCode::Enter),
            hint("esc", "cancel", KeyCode::Esc),
        ],
        View::Conflicts(c) => {
            let mut h = vec![
                hint("o", "take ours", KeyCode::Char('o')),
                hint("t", "take theirs", KeyCode::Char('t')),
                hint("a", "mark resolved", KeyCode::Char('a')),
                hint("e", "edit", KeyCode::Char('e')),
            ];
            if c.op.is_some() {
                h.extend([
                    hint("C", "continue", KeyCode::Char('C')),
                    hint("X", "abort", KeyCode::Char('X')),
                ]);
            }
            h.push(esc);
            h
        }
        View::Refs(r) if r.kind == RefKind::Reflog => vec![
            hint("⏎", "undo to here", KeyCode::Enter),
            hint("U", "hard reset", KeyCode::Char('U')),
            hint("c", "checkout", KeyCode::Char('c')),
            hint("J/K", "scroll", KeyCode::Char('J')),
            esc,
        ],
        View::Refs(_) => vec![
            hint("n", "new tag", KeyCode::Char('n')),
            hint("p", "push", KeyCode::Char('p')),
            hint("P", "push all", KeyCode::Char('P')),
            hint("d", "delete", KeyCode::Char('d')),
            hint("D", "delete + remote", KeyCode::Char('D')),
            hint("c", "checkout", KeyCode::Char('c')),
            esc,
        ],
        View::Prs(p) => vec![
            hint("⏎", "view", KeyCode::Enter),
            hint("d", "diff", KeyCode::Char('d')),
            hint("c", "checkout", KeyCode::Char('c')),
            hint("w", "open in browser", KeyCode::Char('w')),
            hint(
                "a",
                if p.all { "open only" } else { "all states" },
                KeyCode::Char('a'),
            ),
            hint("r", "reload", KeyCode::Char('r')),
            esc,
        ],
        View::Text(t) => {
            let mut h = Vec::new();
            if !t.links.is_empty() {
                h.push(hint("⏎", "show commit", KeyCode::Enter));
            }
            if t.kind == TextKind::History {
                h.push(hint("b", "blame", KeyCode::Char('b')));
            }
            h.push(hint("J/K", "page", KeyCode::Char('J')));
            h.push(hint(
                "esc",
                if t.back.is_some() { "back" } else { "close" },
                KeyCode::Esc,
            ));
            h
        }
    })
}

/// Reloads the open overlay after git state changed (`App::after_change`).
pub fn refresh(app: &mut App) {
    let Some(repo) = app.repo.clone() else { return };
    if std::mem::take(&mut app.gx.check_conflicts)
        && app.gx.view.is_none()
        && !conflicted_files(&repo).is_empty()
    {
        app.gx.view = Some(View::Conflicts(Conflicts::open(&repo)));
        return;
    }
    match &mut app.gx.view {
        Some(View::Hunks(h)) => {
            let _ = h.reload(&repo);
        }
        Some(View::Conflicts(c)) => {
            c.reload(&repo);
            if c.files.is_empty() && c.op.is_none() {
                app.gx.view = None;
                app.toast(Level::Success, "No conflicts left");
            }
        }
        Some(View::Refs(r)) => {
            let _ = r.reload(&repo);
        }
        _ => {}
    }
}

pub fn on_input(app: &mut App, a: Ask, value: String) {
    let Some(repo) = app.repo.clone() else { return };
    match a {
        Ask::LogFilter => apply_filter(app, value),
        Ask::FileHistory if value.is_empty() => {}
        Ask::FileHistory => open_history(app, &value),
        Ask::TagName { .. } if value.is_empty() => {}
        Ask::TagName { at } => ask(
            app,
            "Tag message",
            "Optional – a message makes an annotated tag",
            "",
            Ask::TagMessage { at, name: value },
        ),
        Ask::TagMessage { at, name } => {
            let res = if value.is_empty() {
                git::run(&repo, &["tag", &name, &at])
            } else {
                git::run(&repo, &["tag", "-a", &name, "-m", &value, &at])
            };
            match res {
                Ok(_) => {
                    app.toast(Level::Success, format!("Tagged {at} as {name}"));
                    app.after_change();
                }
                Err(e) => error(app, &e.to_string()),
            }
        }
    }
}

pub fn on_confirm(app: &mut App, a: Act) {
    let Some(repo) = app.repo.clone() else { return };
    let (res, ok) = match a {
        Act::CherryPick(h) => {
            let res = git::run_verbose(&repo, &["cherry-pick", &h]);
            if res.is_err() && !conflicted_files(&repo).is_empty() {
                app.after_change();
                app.gx.view = Some(View::Conflicts(Conflicts::open(&repo)));
                return app.toast(
                    Level::Error,
                    "Cherry-pick stopped on conflicts – resolve them here",
                );
            }
            (res, format!("Cherry-picked {h}"))
        }
        Act::Reset { to, hard } => (
            git::run_verbose(
                &repo,
                &["reset", if hard { "--hard" } else { "--keep" }, &to],
            ),
            format!("Reset to {}", &to[..to.len().min(10)]),
        ),
        Act::Checkout(r) => (
            git::run_verbose(&repo, &["switch", "--detach", &r]),
            format!("Checked out {r}"),
        ),
        Act::DeleteTag { name, remote } => {
            let mut res = git::run(&repo, &["tag", "-d", &name]);
            if res.is_ok() && remote {
                res = match default_remote(&repo) {
                    Some(r) => {
                        git::run_verbose(&repo, &["push", &r, &format!(":refs/tags/{name}")])
                    }
                    None => Err(anyhow!("no remote")),
                };
            }
            (res, format!("Deleted tag {name}"))
        }
        Act::Abort(op) => (
            git::run_verbose(&repo, &[op.name(), "--abort"]),
            format!("Aborted the {}", op.name()),
        ),
        Act::Resolve(path) => (
            git::run(&repo, &["add", "--", &path]),
            format!("Marked {path} as resolved"),
        ),
        Act::DiscardHunk(patch) => (
            git::apply_worktree(&repo, &patch, true),
            "Hunk discarded".to_string(),
        ),
    };
    match res {
        Ok(_) => app.toast(Level::Success, ok),
        Err(e) => error(app, &e.to_string()),
    }
    app.after_change();
}

pub fn on_loaded(app: &mut App, l: Loaded) {
    let Some(View::Prs(p)) = &mut app.gx.view else {
        return;
    };
    match l {
        Loaded::Prs(res) => {
            p.loading = false;
            match res {
                Ok(items) => {
                    p.items = items;
                    p.error = None;
                    p.sel = p.sel.min(p.items.len().saturating_sub(1));
                }
                Err(e) => p.error = Some(e),
            }
        }
        Loaded::PrText { number, diff, text } => {
            p.scroll = 0;
            p.detail_title = format!("#{number} {}", if diff { "diff" } else { "" })
                .trim()
                .to_string();
            p.detail = match text {
                Ok(t) if diff => highlight::diff_view(&t, true).0,
                Ok(t) => t
                    .lines()
                    .map(|l| Line::styled(l.to_string(), theme::text()))
                    .collect(),
                Err(e) => vec![Line::styled(e, bold(RED))],
            };
        }
    }
}

/// Mouse wheel over an overlay.
pub fn scroll(app: &mut App, delta: isize) {
    let code = if delta > 0 {
        KeyCode::Char('j')
    } else {
        KeyCode::Char('k')
    };
    for _ in 0..delta.unsigned_abs().min(3) {
        on_key(app, KeyEvent::new(code, KeyModifiers::NONE));
    }
}

fn move_sel(sel: &mut usize, len: usize, key: KeyCode) -> bool {
    let max = len.saturating_sub(1);
    match key {
        KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(max),
        KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
        KeyCode::PageDown => *sel = (*sel + 10).min(max),
        KeyCode::PageUp => *sel = sel.saturating_sub(10),
        KeyCode::Home | KeyCode::Char('g') => *sel = 0,
        KeyCode::End | KeyCode::Char('G') => *sel = max,
        _ => return false,
    }
    true
}

fn scroll_by(scroll: &mut usize, total: usize, delta: isize) {
    *scroll = (*scroll as isize + delta).clamp(0, total.saturating_sub(1) as isize) as usize;
}

/// Keys while an overlay is open.
pub fn on_key(app: &mut App, key: KeyEvent) {
    if key.code == KeyCode::Char('?') {
        app.help = true;
        return;
    }
    let Some(mut view) = app.gx.view.take() else {
        return;
    };
    let next = match &mut view {
        View::Hunks(h) => hunks_key(app, h, key),
        View::Rebase(r) => rebase_key(app, r, key),
        View::Conflicts(c) => conflicts_key(app, c, key),
        View::Refs(r) => refs_key(app, r, key),
        View::Prs(p) => prs_key(app, p, key),
        View::Text(t) => text_key(app, t, key),
    };
    match next {
        Next::Keep => {
            if app.gx.view.is_none() {
                app.gx.view = Some(view);
            }
        }
        Next::Close => {}
        Next::Open(v) => app.gx.view = Some(v),
        Next::Push(mut t) => {
            t.back = Some(Box::new(view));
            app.gx.view = Some(View::Text(t));
        }
    }
}

fn hunks_key(app: &mut App, h: &mut Hunks, key: KeyEvent) -> Next {
    let Some(repo) = app.repo.clone() else {
        return Next::Close;
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') if h.anchor.is_some() => h.anchor = None,
        KeyCode::Esc | KeyCode::Char('q') => {
            app.after_change();
            return Next::Close;
        }
        KeyCode::Down | KeyCode::Char('j') => h.step(1),
        KeyCode::Up | KeyCode::Char('k') => h.step(-1),
        KeyCode::Char('n') | KeyCode::PageDown => h.jump_hunk(1),
        KeyCode::Char('N') | KeyCode::PageUp => h.jump_hunk(-1),
        KeyCode::Char('g') | KeyCode::Home => {
            h.cursor = 0;
            h.snap(1);
        }
        KeyCode::Char('G') | KeyCode::End => {
            h.cursor = usize::MAX / 2;
            h.snap(-1);
        }
        KeyCode::Char('v') => {
            h.anchor = if h.anchor.is_some() {
                None
            } else {
                Some(h.cursor)
            }
        }
        KeyCode::Tab | KeyCode::BackTab => {
            h.staged = !h.staged;
            h.cursor = 0;
            if let Err(e) = h.reload(&repo) {
                error(app, &e.to_string());
            }
        }
        KeyCode::Char('d') if h.staged => app.toast(
            Level::Info,
            "Discard works on unstaged changes – tab switches",
        ),
        KeyCode::Char('d') => {
            let rows = h.rows();
            if let Some(&(hi, Some(_))) = rows.get(h.cursor)
                && let Some(patch) = build_patch(&h.patch, hi, &|_| true, false)
            {
                let n = h.patch.hunks[hi]
                    .lines
                    .iter()
                    .filter(|l| l.starts_with(['+', '-']))
                    .count();
                confirm(
                    app,
                    "Discard hunk",
                    &format!(
                        "Throw away this hunk of {} ({n} changed lines)? This cannot be undone.",
                        h.path
                    ),
                    Act::DiscardHunk(patch),
                    true,
                );
            }
        }
        KeyCode::Char(' ') | KeyCode::Char('s') | KeyCode::Enter => {
            let whole = key.code == KeyCode::Char(' ');
            match h.apply(&repo, whole) {
                Ok(()) => {
                    app.after_change();
                    if h.patch.hunks.is_empty() {
                        app.toast(
                            Level::Success,
                            if h.staged {
                                "Everything unstaged"
                            } else {
                                "Everything staged"
                            },
                        );
                    }
                }
                Err(e) => error(app, &e.to_string()),
            }
        }
        _ => {}
    }
    Next::Keep
}

fn rebase_key(app: &mut App, r: &mut Rebase, key: KeyEvent) -> Next {
    let action = match key.code {
        KeyCode::Char('p') => Some(Action::Pick),
        KeyCode::Char('r') => Some(Action::Reword),
        KeyCode::Char('e') => Some(Action::Edit),
        KeyCode::Char('s') => Some(Action::Squash),
        KeyCode::Char('f') => Some(Action::Fixup),
        KeyCode::Char('d') => Some(Action::Drop),
        _ => None,
    };
    if let Some(a) = action {
        if let Some(t) = r.items.get_mut(r.sel) {
            t.action = a;
        }
        r.sel = (r.sel + 1).min(r.items.len().saturating_sub(1));
        return Next::Keep;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return Next::Close,
        KeyCode::Char('J') | KeyCode::Down if ctrl || key.code == KeyCode::Char('J') => {
            if r.sel + 1 < r.items.len() {
                r.items.swap(r.sel, r.sel + 1);
                r.sel += 1;
            }
        }
        KeyCode::Char('K') | KeyCode::Up if ctrl || key.code == KeyCode::Char('K') => {
            if r.sel > 0 {
                r.items.swap(r.sel, r.sel - 1);
                r.sel -= 1;
            }
        }
        KeyCode::Enter => {
            if r.unchanged() {
                app.toast(
                    Level::Info,
                    "Nothing changed – set an action or reorder first",
                );
                return Next::Keep;
            }
            let Some(repo) = app.repo.clone() else {
                return Next::Close;
            };
            let text = match todo_text(&r.items) {
                Ok(t) => t,
                Err(e) => {
                    app.toast(Level::Error, e.to_string());
                    return Next::Keep;
                }
            };
            let file =
                std::env::temp_dir().join(format!("devcmd-rebase-{}.todo", std::process::id()));
            if let Err(e) = std::fs::write(&file, text) {
                app.toast(
                    Level::Error,
                    format!("cannot write {}: {e}", file.display()),
                );
                return Next::Keep;
            }
            let editor = format!(
                "sequence.editor=cp {}",
                shell_quote(&file.to_string_lossy())
            );
            let mut args: Vec<String> = ["git", "-c", &editor, "rebase", "-i", "--autostash"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            args.push(r.base.clone().unwrap_or_else(|| "--root".into()));
            app.gx.check_conflicts = true;
            app.pending = Some(Effect::Command {
                dir: repo,
                args,
                refresh: true,
            });
            return Next::Close;
        }
        code => {
            move_sel(&mut r.sel, r.items.len(), code);
        }
    }
    Next::Keep
}

fn conflicts_key(app: &mut App, c: &mut Conflicts, key: KeyEvent) -> Next {
    let Some(repo) = app.repo.clone() else {
        return Next::Close;
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return Next::Close,
        KeyCode::Char('J') => c.scroll += 3,
        KeyCode::Char('K') => c.scroll = c.scroll.saturating_sub(3),
        KeyCode::Char('o') | KeyCode::Char('t') => {
            match c.take(&repo, key.code == KeyCode::Char('o')) {
                Ok(p) if !p.is_empty() => {
                    app.toast(
                        Level::Success,
                        format!(
                            "{p}: took {}",
                            if key.code == KeyCode::Char('o') {
                                "ours"
                            } else {
                                "theirs"
                            }
                        ),
                    );
                    c.reload(&repo);
                    app.after_change();
                }
                Ok(_) => {}
                Err(e) => error(app, &e.to_string()),
            }
        }
        KeyCode::Char('a') => {
            let Some(p) = c.files.get(c.sel).cloned() else {
                return Next::Keep;
            };
            if has_markers(&repo, &p) {
                confirm(
                    app,
                    "Mark resolved",
                    &format!("{p} still contains conflict markers. Mark it resolved anyway?"),
                    Act::Resolve(p),
                    true,
                );
            } else {
                match git::run(&repo, &["add", "--", &p]) {
                    Ok(_) => {
                        app.toast(Level::Success, format!("Marked {p} as resolved"));
                        c.reload(&repo);
                        app.after_change();
                    }
                    Err(e) => error(app, &e.to_string()),
                }
            }
        }
        KeyCode::Char('e') | KeyCode::Enter => {
            if let Some(p) = c.files.get(c.sel) {
                let editor = std::env::var("VISUAL")
                    .or_else(|_| std::env::var("EDITOR"))
                    .unwrap_or_else(|_| "vi".into());
                app.pending = Some(Effect::Command {
                    dir: repo,
                    args: vec![editor, p.clone()],
                    refresh: true,
                });
            }
        }
        KeyCode::Char('C') => {
            if !c.files.is_empty() {
                app.toast(Level::Error, "Resolve every file first");
                return Next::Keep;
            }
            let args: Vec<String> = match c.op {
                Some(Op::Merge) => vec!["git".into(), "commit".into(), "--no-edit".into()],
                Some(op) => vec!["git".into(), op.name().into(), "--continue".into()],
                None => return Next::Close,
            };
            app.gx.check_conflicts = true;
            app.pending = Some(Effect::Command {
                dir: repo,
                args,
                refresh: true,
            });
            return Next::Close;
        }
        KeyCode::Char('X') => {
            if let Some(op) = c.op {
                confirm(
                    app,
                    "Abort",
                    &format!("Abort the {} and go back to where it started?", op.name()),
                    Act::Abort(op),
                    true,
                );
            }
        }
        code => {
            if move_sel(&mut c.sel, c.files.len(), code) {
                c.load_segs(&repo);
            }
        }
    }
    Next::Keep
}

fn refs_key(app: &mut App, r: &mut Refs, key: KeyEvent) -> Next {
    let Some(repo) = app.repo.clone() else {
        return Next::Close;
    };
    let item = r.selected().cloned();
    match (r.kind, key.code) {
        (_, KeyCode::Esc | KeyCode::Char('q')) => return Next::Close,
        (_, KeyCode::Char('J')) => scroll_by(&mut r.scroll, r.detail.len(), 5),
        (_, KeyCode::Char('K')) => scroll_by(&mut r.scroll, r.detail.len(), -5),
        (RefKind::Reflog, KeyCode::Enter | KeyCode::Char('u')) => {
            if let Some(i) = item {
                confirm(
                    app,
                    "Undo",
                    &format!(
                        "Move {} back to {} ({})?\nUncommitted changes are kept.",
                        app.status.branch, i.name, i.subject
                    ),
                    Act::Reset {
                        to: i.target,
                        hard: false,
                    },
                    false,
                );
            }
        }
        (RefKind::Reflog, KeyCode::Char('U')) => {
            if let Some(i) = item {
                confirm(
                    app,
                    "Hard reset",
                    &format!(
                        "Reset {} to {} and DISCARD all uncommitted changes?",
                        app.status.branch, i.name
                    ),
                    Act::Reset {
                        to: i.target,
                        hard: true,
                    },
                    true,
                );
            }
        }
        (_, KeyCode::Char('c')) => {
            if let Some(i) = item {
                confirm(
                    app,
                    "Checkout",
                    &format!(
                        "Check out {}? (detached HEAD)",
                        if r.kind == RefKind::Tags {
                            &i.name
                        } else {
                            &i.short
                        }
                    ),
                    Act::Checkout(i.target),
                    false,
                );
            }
        }
        (RefKind::Tags, KeyCode::Char('n')) => {
            let at = r.at.clone();
            ask(
                app,
                "New tag",
                &format!("Tag name (at {})", &at[..at.len().min(10)]),
                "",
                Ask::TagName { at },
            );
        }
        (RefKind::Tags, KeyCode::Char('d') | KeyCode::Char('D')) => {
            if let Some(i) = item {
                let remote = key.code == KeyCode::Char('D');
                let msg = if remote {
                    format!("Delete tag {} here and on the remote?", i.name)
                } else {
                    format!("Delete tag {}?", i.name)
                };
                confirm(
                    app,
                    "Delete tag",
                    &msg,
                    Act::DeleteTag {
                        name: i.name,
                        remote,
                    },
                    true,
                );
            }
        }
        (RefKind::Tags, KeyCode::Char('p') | KeyCode::Char('P')) => {
            let Some(remote) = default_remote(&repo) else {
                app.toast(Level::Error, "No remote to push to");
                return Next::Keep;
            };
            if key.code == KeyCode::Char('P') {
                let r2 = remote.clone();
                app.spawn("push tags", move || {
                    match git::run_verbose(&repo, &["push", &r2, "--tags"]) {
                        Ok(_) => JobResult::Done {
                            msg: format!("Pushed all tags to {r2}"),
                            refresh: false,
                        },
                        Err(e) => JobResult::Failed(e.to_string()),
                    }
                });
            } else if let Some(i) = item {
                app.spawn("push tag", move || {
                    match git::run_verbose(
                        &repo,
                        &["push", &remote, &format!("refs/tags/{}", i.name)],
                    ) {
                        Ok(_) => JobResult::Done {
                            msg: format!("Pushed {} to {remote}", i.name),
                            refresh: false,
                        },
                        Err(e) => JobResult::Failed(e.to_string()),
                    }
                });
            }
        }
        (_, code) => {
            if move_sel(&mut r.sel, r.items.len(), code) {
                r.load_detail(&repo);
            }
        }
    }
    Next::Keep
}

fn prs_key(app: &mut App, p: &mut Prs, key: KeyEvent) -> Next {
    let Some(repo) = app.repo.clone() else {
        return Next::Close;
    };
    let number = p.items.get(p.sel).map(|x| x.number);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return Next::Close,
        KeyCode::Char('J') => scroll_by(&mut p.scroll, p.detail.len(), 5),
        KeyCode::Char('K') => scroll_by(&mut p.scroll, p.detail.len(), -5),
        KeyCode::Enter | KeyCode::Char('d') => {
            if let Some(n) = number {
                app.gx.view = Some(View::Prs(std::mem::replace(p, empty_prs())));
                load_pr_text(app, n, key.code == KeyCode::Char('d'));
                return Next::Keep;
            }
        }
        KeyCode::Char('c') => {
            if let Some(n) = number {
                app.spawn("gh pr checkout", move || {
                    match gh(&repo, &["pr", "checkout", &n.to_string()]) {
                        Ok(_) => JobResult::Done {
                            msg: format!("Checked out #{n}"),
                            refresh: true,
                        },
                        Err(e) => JobResult::Failed(e),
                    }
                });
            }
        }
        KeyCode::Char('w') => {
            if let Some(n) = number {
                app.spawn("open pull request", move || {
                    match gh(&repo, &["pr", "view", &n.to_string(), "--web"]) {
                        Ok(_) => JobResult::Done {
                            msg: format!("Opened #{n} in the browser"),
                            refresh: false,
                        },
                        Err(e) => JobResult::Failed(e),
                    }
                });
            }
        }
        KeyCode::Char('a') | KeyCode::Char('r') => {
            if key.code == KeyCode::Char('a') {
                p.all = !p.all;
            }
            p.loading = true;
            let all = p.all;
            app.gx.view = Some(View::Prs(std::mem::replace(p, empty_prs())));
            load_prs(app, all);
            return Next::Keep;
        }
        code => {
            move_sel(&mut p.sel, p.items.len(), code);
        }
    }
    Next::Keep
}

fn empty_prs() -> Prs {
    Prs {
        items: Vec::new(),
        sel: 0,
        all: false,
        loading: false,
        error: None,
        detail_title: String::new(),
        detail: Vec::new(),
        scroll: 0,
    }
}

fn text_key(app: &mut App, t: &mut Text, key: KeyEvent) -> Next {
    let repo = app.repo.clone().unwrap_or_default();
    let page = 20isize;
    let has_cursor = !t.links.is_empty();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            return match t.back.take() {
                Some(b) => Next::Open(*b),
                None => Next::Close,
            };
        }
        KeyCode::Enter if has_cursor => {
            if let Some(Some(h)) = t.links.get(t.cursor) {
                let path = if t.kind == TextKind::History {
                    t.path.clone()
                } else {
                    None
                };
                match commit_text(&repo, h, path.as_deref()) {
                    Ok(c) => return Next::Push(c),
                    Err(e) => error(app, &e.to_string()),
                }
            }
        }
        KeyCode::Char('b') if t.kind == TextKind::History => {
            if let Some(p) = t.path.clone() {
                match blame_view(&repo, &p) {
                    Ok(b) => return Next::Push(b),
                    Err(e) => error(app, &e.to_string()),
                }
            }
        }
        KeyCode::Char('J') | KeyCode::PageDown | KeyCode::Char(' ') => {
            if has_cursor {
                t.cursor = (t.cursor + page as usize).min(t.lines.len().saturating_sub(1));
            } else {
                scroll_by(&mut t.scroll, t.lines.len(), page);
            }
        }
        KeyCode::Char('K') | KeyCode::PageUp => {
            if has_cursor {
                t.cursor = t.cursor.saturating_sub(page as usize);
            } else {
                scroll_by(&mut t.scroll, t.lines.len(), -page);
            }
        }
        code if has_cursor => {
            move_sel(&mut t.cursor, t.lines.len(), code);
        }
        KeyCode::Down | KeyCode::Char('j') => scroll_by(&mut t.scroll, t.lines.len(), 1),
        KeyCode::Up | KeyCode::Char('k') => scroll_by(&mut t.scroll, t.lines.len(), -1),
        KeyCode::Char('g') | KeyCode::Home => t.scroll = 0,
        KeyCode::Char('G') | KeyCode::End => {
            scroll_by(&mut t.scroll, t.lines.len(), isize::MAX / 2)
        }
        _ => {}
    }
    Next::Keep
}

// ================================================================ drawing

fn frame(title: String, extra: Option<String>, color: Color) -> Block<'static> {
    let mut spans = vec![Span::styled(format!(" {title} "), bold(color))];
    if let Some(e) = extra {
        spans.push(Span::styled(format!("· {e} "), Style::new().fg(OVERLAY)));
    }
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Line::from(spans))
        .padding(Padding::horizontal(1))
}

/// First visible row so that `cursor` stays inside `height` rows.
fn follow(scroll: &mut usize, cursor: usize, height: usize) {
    let pad = 2.min(height / 4);
    if cursor < *scroll + pad {
        *scroll = cursor.saturating_sub(pad);
    } else if cursor + pad >= *scroll + height {
        *scroll = cursor + pad + 1 - height.min(cursor + pad + 1);
    }
}

fn split(area: Rect, pct: u16) -> [Rect; 2] {
    Layout::horizontal([
        Constraint::Percentage(pct),
        Constraint::Percentage(100 - pct),
    ])
    .spacing(1)
    .areas(area)
}

fn list(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    items: Vec<ListItem<'static>>,
    sel: usize,
    empty: &str,
) {
    if items.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled(empty.to_string(), subtle()),
            ])
            .alignment(ratatui::layout::Alignment::Center)
            .block(block),
            area,
        );
        return;
    }
    let mut state = ListState::default().with_selected(Some(sel));
    let l = List::new(items)
        .block(block)
        .highlight_style(theme::selected())
        .highlight_symbol(Line::styled("▌ ", Style::new().fg(ACCENT)))
        .highlight_spacing(ratatui::widgets::HighlightSpacing::Always)
        .scroll_padding(2);
    f.render_stateful_widget(l, area, &mut state);
}

fn text_pane(
    f: &mut Frame,
    area: Rect,
    block: Block<'static>,
    lines: &[Line<'static>],
    scroll: &mut usize,
) {
    let inner = block.inner(area);
    *scroll = (*scroll).min(lines.len().saturating_sub(1));
    let visible: Vec<Line> = lines
        .iter()
        .skip(*scroll)
        .take(inner.height as usize)
        .cloned()
        .collect();
    f.render_widget(Paragraph::new(visible).block(block), area);
}

/// Draws the open overlay over the body; clicks then only reach the footer.
pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    if app.gx.view.is_none() {
        return;
    }
    app.hits.retain(|(_, h)| matches!(h, Hit::Key(..)));
    f.render_widget(Clear, area);
    let branch = app.status.branch.clone();
    let Some(view) = app.gx.view.as_mut() else {
        return;
    };
    match view {
        View::Hunks(h) => draw_hunks(f, area, h),
        View::Rebase(r) => draw_rebase(f, area, r, &branch),
        View::Conflicts(c) => draw_conflicts(f, area, c),
        View::Refs(r) => {
            let [l, d] = split(area, 50);
            let (title, empty) = if r.kind == RefKind::Reflog {
                ("Reflog", "No reflog entries")
            } else {
                ("Tags", "No tags yet – n creates one")
            };
            let items = r
                .items
                .iter()
                .map(|i| {
                    let mut spans = vec![Span::styled(
                        format!("{} ", i.short),
                        Style::new().fg(YELLOW),
                    )];
                    if r.kind == RefKind::Tags {
                        spans.extend(highlight::ref_chip(&format!("tag: {}", i.name)));
                        spans.push(Span::raw(" "));
                    } else {
                        spans.push(Span::styled(
                            format!("{:<11}", i.name.replace("HEAD@", "@")),
                            Style::new().fg(MAUVE),
                        ));
                    }
                    spans.push(Span::styled(i.subject.clone(), theme::text()));
                    spans.push(Span::styled(format!("  {}", i.when), subtle()));
                    ListItem::new(Line::from(spans))
                })
                .collect();
            let extra = if r.kind == RefKind::Reflog {
                Some("every position HEAD had".into())
            } else {
                None
            };
            list(
                f,
                l,
                frame(title.into(), extra, ACCENT),
                items,
                r.sel,
                empty,
            );
            let mut scroll = r.scroll;
            text_pane(
                f,
                d,
                frame("Details".into(), None, BORDER),
                &r.detail,
                &mut scroll,
            );
            r.scroll = scroll;
        }
        View::Prs(p) => {
            let [l, d] = split(area, 45);
            let items = p
                .items
                .iter()
                .map(|x| {
                    let mut spans = vec![Span::styled(
                        format!("#{:<5}", x.number),
                        Style::new().fg(YELLOW),
                    )];
                    if x.draft {
                        spans.push(Span::styled("draft ", Style::new().fg(OVERLAY)));
                    } else if x.state != "OPEN" && !x.state.is_empty() {
                        spans.push(Span::styled(
                            format!("{} ", x.state.to_lowercase()),
                            Style::new().fg(if x.state == "MERGED" { MAUVE } else { RED }),
                        ));
                    }
                    spans.push(Span::styled(x.title.clone(), theme::text()));
                    spans.push(Span::styled(
                        format!("  {} · {} · {}", x.branch, x.author, x.updated),
                        subtle(),
                    ));
                    ListItem::new(Line::from(spans))
                })
                .collect();
            let empty = match (&p.error, p.loading) {
                (Some(e), _) => e.clone(),
                (None, true) => "Loading pull requests…".into(),
                (None, false) => "No pull requests".into(),
            };
            let extra = Some(if p.all {
                "all states".to_string()
            } else {
                "open".into()
            });
            list(
                f,
                l,
                frame("Pull requests".into(), extra, ACCENT),
                items,
                p.sel,
                &empty,
            );
            let title = if p.detail_title.is_empty() {
                "⏎ view · d diff".to_string()
            } else {
                p.detail_title.clone()
            };
            let mut scroll = p.scroll;
            text_pane(f, d, frame(title, None, BORDER), &p.detail, &mut scroll);
            p.scroll = scroll;
        }
        View::Text(t) => {
            let block = frame(t.title.clone(), None, ACCENT);
            let inner = block.inner(area);
            let height = inner.height as usize;
            if !t.links.is_empty() {
                t.cursor = t.cursor.min(t.lines.len().saturating_sub(1));
                follow(&mut t.scroll, t.cursor, height);
            }
            let visible: Vec<Line> = t
                .lines
                .iter()
                .enumerate()
                .skip(t.scroll)
                .take(height)
                .map(|(i, l)| {
                    if !t.links.is_empty() && i == t.cursor {
                        l.clone().patch_style(Style::new().bg(SELECTION))
                    } else {
                        l.clone()
                    }
                })
                .collect();
            f.render_widget(Paragraph::new(visible).block(block), area);
        }
    }
}

fn draw_hunks(f: &mut Frame, area: Rect, h: &mut Hunks) {
    let side = if h.staged { "staged" } else { "not staged" };
    let block = frame(
        format!("Stage lines · {}", h.path),
        Some(side.into()),
        if h.staged { GREEN } else { ACCENT },
    );
    let inner = block.inner(area);
    f.render_widget(block, area);
    let rows = h.rows();
    if rows.is_empty() {
        let msg = if h.staged {
            "Nothing staged in this file · tab shows the unstaged changes"
        } else {
            "No unstaged changes in this file · tab shows the staged ones"
        };
        f.render_widget(
            Paragraph::new(vec![Line::raw(""), Line::styled(msg, subtle())])
                .alignment(ratatui::layout::Alignment::Center),
            inner,
        );
        return;
    }
    let height = inner.height as usize;
    follow(&mut h.scroll, h.cursor, height);
    let cur_hunk = rows.get(h.cursor).map(|r| r.0);
    let range = h.anchor.map(|a| (a.min(h.cursor), a.max(h.cursor)));
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(h.scroll)
        .take(height)
        .map(|(i, &(hi, li))| {
            let Some(li) = li else {
                let hk = &h.patch.hunks[hi];
                let style = if Some(hi) == cur_hunk {
                    bold(MAUVE)
                } else {
                    Style::new().fg(MAUVE)
                };
                return Line::from(vec![
                    Span::styled(
                        format!("  @@ -{} +{} @@", hk.old_start, hk.new_start),
                        style,
                    ),
                    Span::styled(hk.context.clone(), subtle()),
                ]);
            };
            let text = &h.patch.hunks[hi].lines[li];
            let (fg, bg) = match text.chars().next() {
                Some('+') => (GREEN, Some(ADD_BG)),
                Some('-') => (RED, Some(DEL_BG)),
                Some('\\') => (OVERLAY, None),
                _ => (TEXT, None),
            };
            let in_range = range.is_some_and(|(lo, hi_r)| {
                (lo..=hi_r).contains(&i) && rows[i].0 == cur_hunk.unwrap_or(usize::MAX)
            });
            let marker = if i == h.cursor {
                Span::styled("▌ ", bold(ACCENT))
            } else if in_range {
                Span::styled("┃ ", Style::new().fg(ACCENT))
            } else {
                Span::raw("  ")
            };
            let mut style = Style::new().fg(fg);
            if let Some(bg) = bg {
                style = style.bg(bg);
            }
            if i == h.cursor || in_range {
                style = style.bg(SELECTION).add_modifier(Modifier::BOLD);
            }
            Line::from(vec![
                marker,
                Span::styled(text.replace('\t', "    "), style),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_rebase(f: &mut Frame, area: Rect, r: &mut Rebase, branch: &str) {
    let onto = r
        .base
        .as_deref()
        .map(|b| b[..b.len().min(10)].to_string())
        .unwrap_or_else(|| "the root".into());
    let block = frame(
        format!("Interactive rebase · {branch}"),
        Some(format!(
            "{} commits onto {onto} · oldest first",
            r.items.len()
        )),
        PEACH,
    );
    let items = r
        .items
        .iter()
        .map(|t| {
            let strike = if t.action == Action::Drop {
                Modifier::CROSSED_OUT
            } else {
                Modifier::empty()
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<7}", t.action.word()), bold(t.action.color())),
                Span::styled(format!("{} ", t.short), Style::new().fg(YELLOW)),
                Span::styled(t.subject.clone(), theme::text().add_modifier(strike)),
            ]))
        })
        .collect();
    list(f, area, block, items, r.sel, "No commits");
}

fn draw_conflicts(f: &mut Frame, area: Rect, c: &mut Conflicts) {
    let [l, d] = split(area, 28);
    let op = c.op.map(|o| format!("{} in progress", o.name()));
    let items = c
        .files
        .iter()
        .map(|p| {
            ListItem::new(Line::from(vec![
                Span::styled("U ", bold(PEACH)),
                Span::styled(p.clone(), theme::text()),
            ]))
        })
        .collect();
    let empty = if c.op.is_some() {
        "All resolved – C continues"
    } else {
        "No conflicts"
    };
    list(
        f,
        l,
        frame("Conflicts".into(), op, PEACH),
        items,
        c.sel,
        empty,
    );

    let block = frame(
        c.files
            .get(c.sel)
            .cloned()
            .unwrap_or_else(|| "3-way".into()),
        Some("J/K scroll".into()),
        BORDER,
    );
    let inner = block.inner(d);
    f.render_widget(block, d);
    let w = inner.width.saturating_sub(4) as usize / 3;
    let (ours_label, theirs_label) = if c.op == Some(Op::Rebase) {
        ("ours · upstream", "theirs · your commit")
    } else {
        ("ours · HEAD", "theirs · incoming")
    };
    let cell = |s: &str, st: Style| Span::styled(clip(&s.replace('\t', "  "), w), st);
    let sep = || Span::styled(" │ ", Style::new().fg(BORDER));
    let mut lines: Vec<Line> = Vec::new();
    let mut n = 0;
    for seg in &c.segs {
        match seg {
            Seg::Same(v) => {
                let show: Vec<&String> = if v.len() > 6 {
                    v.iter().take(2).chain(v.iter().skip(v.len() - 2)).collect()
                } else {
                    v.iter().collect()
                };
                for (i, s) in show.iter().enumerate() {
                    if v.len() > 6 && i == 2 {
                        lines.push(Line::styled(
                            format!("  ⋯ {} unchanged lines", v.len() - 4),
                            Style::new().fg(OVERLAY),
                        ));
                    }
                    lines.push(Line::styled(s.replace('\t', "  "), subtle()));
                }
            }
            Seg::Conflict { ours, base, theirs } => {
                n += 1;
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    cell(&format!("▼ {n} {ours_label}"), bold(GREEN)),
                    sep(),
                    cell("base", bold(SUBTLE)),
                    sep(),
                    cell(theirs_label, bold(ACCENT)),
                ]));
                let rows = ours.len().max(base.len()).max(theirs.len()).max(1);
                for i in 0..rows {
                    let get = |v: &Vec<String>| v.get(i).cloned().unwrap_or_default();
                    lines.push(Line::from(vec![
                        cell(&get(ours), Style::new().fg(GREEN).bg(ADD_BG)),
                        sep(),
                        cell(&get(base), theme::text()),
                        sep(),
                        cell(&get(theirs), Style::new().fg(ACCENT).bg(SELECTION)),
                    ]));
                }
                lines.push(Line::raw(""));
            }
        }
    }
    if c.files.is_empty() {
        lines = vec![
            Line::raw(""),
            Line::styled("Every file is resolved.", theme::text()),
        ];
        if let Some(op) = c.op {
            lines.push(Line::styled(
                format!("Press C to continue the {} or X to abort it.", op.name()),
                subtle(),
            ));
        }
    }
    c.scroll = c.scroll.min(lines.len().saturating_sub(1));
    let visible: Vec<Line> = lines
        .into_iter()
        .skip(c.scroll)
        .take(inner.height as usize)
        .collect();
    f.render_widget(Paragraph::new(visible), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const DIFF: &str = "diff --git a/f.txt b/f.txt\nindex 1..2 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@ ctx\n a\n-b\n+B\n+C\n c\n";

    #[test]
    fn parse_and_build() {
        let p = parse_patch(DIFF);
        assert_eq!(p.hunks.len(), 1);
        assert_eq!(p.hunks[0].lines.len(), 5);
        // Stage only "+C": "-b" stays as context, "+B" is left out.
        let out = build_patch(&p, 0, &|i| i == 3, false).unwrap();
        assert_eq!(
            out,
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,3 +1,4 @@ ctx\n a\n b\n+C\n c\n"
        );
        // Unstage only "-b": "+B" and "+C" become context, nothing dropped.
        let out = build_patch(&p, 0, &|i| i == 1, true).unwrap();
        assert_eq!(
            out,
            "--- a/f.txt\n+++ b/f.txt\n@@ -1,5 +1,4 @@ ctx\n a\n-b\n B\n C\n c\n"
        );
        assert!(build_patch(&p, 0, &|i| i == 0, false).is_none());
    }

    #[test]
    fn conflict_segments() {
        let t = "x\n<<<<<<< ours\na\n||||||| base\nb\n=======\nc\nd\n>>>>>>> theirs\ny\n";
        let s = parse_conflicts(t);
        assert_eq!(s.len(), 3);
        assert_eq!(
            s[1],
            Seg::Conflict {
                ours: vec!["a".into()],
                base: vec!["b".into()],
                theirs: vec!["c".into(), "d".into()]
            }
        );
        let plain = parse_conflicts("<<<<<<< HEAD\na\n=======\nb\n>>>>>>> x\n");
        assert_eq!(
            plain,
            vec![Seg::Conflict {
                ours: vec!["a".into()],
                base: vec![],
                theirs: vec!["b".into()]
            }]
        );
    }

    #[test]
    fn todo_rules() {
        let t = |a, h: &str| Todo {
            action: a,
            hash: h.into(),
            short: h.into(),
            subject: format!("s{h}"),
        };
        assert!(todo_text(&[t(Action::Fixup, "1"), t(Action::Pick, "2")]).is_err());
        assert!(todo_text(&[t(Action::Drop, "1")]).is_err());
        assert_eq!(
            todo_text(&[
                t(Action::Drop, "1"),
                t(Action::Pick, "2"),
                t(Action::Squash, "3")
            ])
            .unwrap(),
            "drop 1 s1\npick 2 s2\nsquash 3 s3\n"
        );
    }

    #[test]
    fn dates_and_search() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(1_700_000_000), "2023-11-14");
        assert_eq!(ymd(951_782_400), "2000-02-29");
        let c = git::CommitSummary {
            hash: "abc123".into(),
            author: "Ada".into(),
            date: "".into(),
            refs: "tag: v1".into(),
            subject: "Fix the parser".into(),
        };
        assert!(log_matches(&c, "ABC"));
        assert!(log_matches(&c, "parser"));
        assert!(log_matches(&c, "ada"));
        assert!(log_matches(&c, "v1"));
        assert!(!log_matches(&c, "beef"));
        let lines = vec![
            LogLine {
                graph: "* ".into(),
                commit: Some(c),
            },
            LogLine {
                graph: "|".into(),
                commit: None,
            },
        ];
        let f = filter_log(lines, "fix");
        assert_eq!(f.len(), 1);
        assert!(f[0].graph.is_empty());
    }

    #[test]
    fn pr_json() {
        let j = r#"[{"number":7,"title":"Add x","headRefName":"feat/x","author":{"login":"ada"},"isDraft":true,"state":"OPEN","updatedAt":"2026-01-02T03:04:05Z"}]"#;
        let p = parse_prs(j).unwrap();
        assert_eq!(
            (
                p[0].number,
                p[0].branch.as_str(),
                p[0].author.as_str(),
                p[0].draft,
                p[0].updated.as_str()
            ),
            (7, "feat/x", "ada", true, "2026-01-02")
        );
    }

    // ------------------------------------------------------------ with real repos

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "merge.conflictStyle=merge",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }

    fn repo(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devcmd-gitx-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q"]);
        d
    }

    fn write(d: &Path, f: &str, s: &str) {
        std::fs::write(d.join(f), s).unwrap();
    }

    #[test]
    fn stage_hunks_and_lines() {
        let d = repo("hunks");
        let base: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        write(&d, "f.txt", &base);
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "init"]);
        let changed = base
            .replace("line 2\n", "line 2\nnew A\nnew B\n")
            .replace("line 18\n", "LINE 18\n");
        write(&d, "f.txt", &changed);

        let mut h = Hunks::open(&d, "f.txt", false).unwrap();
        assert_eq!(h.patch.hunks.len(), 2);
        // Cursor starts on "+new A": stage just that line.
        h.apply(&d, false).unwrap();
        let staged = sh(&d, &["diff", "--cached"]);
        assert!(
            staged.contains("+new A") && !staged.contains("new B") && !staged.contains("LINE 18"),
            "{staged}"
        );
        // Now stage the second hunk as a whole.
        h.jump_hunk(1);
        h.apply(&d, true).unwrap();
        let staged = sh(&d, &["diff", "--cached"]);
        assert!(
            staged.contains("+LINE 18") && !staged.contains("new B"),
            "{staged}"
        );

        // Unstage the single line "+new A" again.
        let mut s = Hunks::open(&d, "f.txt", true).unwrap();
        let rows = s.rows();
        s.cursor = rows
            .iter()
            .position(|&(hi, li)| li.is_some_and(|li| s.patch.hunks[hi].lines[li] == "+new A"))
            .unwrap();
        s.apply(&d, false).unwrap();
        let staged = sh(&d, &["diff", "--cached"]);
        assert!(
            !staged.contains("new A") && staged.contains("+LINE 18"),
            "{staged}"
        );
        // Worktree untouched.
        assert_eq!(std::fs::read_to_string(d.join("f.txt")).unwrap(), changed);

        // A range of lines in a new (intent-to-add) file.
        write(&d, "n.txt", "one\ntwo\nthree\n");
        sh(&d, &["add", "--intent-to-add", "n.txt"]);
        let mut n = Hunks::open(&d, "n.txt", false).unwrap();
        n.anchor = Some(n.cursor);
        n.step(1);
        n.apply(&d, false).unwrap();
        let staged = sh(&d, &["diff", "--cached", "--", "n.txt"]);
        assert!(
            staged.contains("+one") && staged.contains("+two") && !staged.contains("three"),
            "{staged}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn conflicts_blame_reflog_tags() {
        let d = repo("conflicts");
        write(&d, "f.txt", "a\nb\nc\n");
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "init"]);
        sh(&d, &["checkout", "-qb", "other"]);
        write(&d, "f.txt", "a\nTHEIRS\nc\n");
        sh(&d, &["commit", "-qam", "theirs"]);
        sh(&d, &["checkout", "-q", "main"]);
        write(&d, "f.txt", "a\nOURS\nc\n");
        sh(&d, &["commit", "-qam", "ours"]);
        sh(&d, &["merge", "other"]);

        assert_eq!(operation(&d), Some(Op::Merge));
        let mut c = Conflicts::open(&d);
        assert_eq!(c.files, vec!["f.txt".to_string()]);
        let conflict = c
            .segs
            .iter()
            .find(|s| matches!(s, Seg::Conflict { .. }))
            .unwrap();
        assert_eq!(
            conflict,
            &Seg::Conflict {
                ours: vec!["OURS".into()],
                base: vec!["b".into()],
                theirs: vec!["THEIRS".into()]
            }
        );
        c.take(&d, false).unwrap();
        c.reload(&d);
        assert!(c.files.is_empty());
        assert_eq!(
            std::fs::read_to_string(d.join("f.txt")).unwrap(),
            "a\nTHEIRS\nc\n"
        );
        sh(&d, &["commit", "-q", "--no-edit"]);
        assert_eq!(operation(&d), None);

        let b = parse_blame(&git::run(&d, &["blame", "--line-porcelain", "--", "f.txt"]).unwrap());
        assert_eq!(b.len(), 3);
        assert_eq!(
            (b[1].text.as_str(), b[1].summary.as_str(), b[1].line),
            ("THEIRS", "theirs", 2)
        );
        assert!(
            blame_view(&d, "f.txt")
                .unwrap()
                .links
                .iter()
                .all(|l| l.is_some())
        );
        assert_eq!(history_view(&d, "f.txt").unwrap().lines.len(), 3);

        let r = reflog(&d).unwrap();
        assert!(r.len() >= 4 && r[0].name == "HEAD@{0}");
        sh(&d, &["tag", "-a", "v1", "-m", "first"]);
        let t = tags(&d).unwrap();
        assert_eq!((t[0].name.as_str(), t[0].subject.as_str()), ("v1", "first"));

        let rb = Rebase::open(&d, git::run(&d, &["rev-parse", "HEAD~1"]).unwrap().trim());
        assert!(rb.is_err(), "merge commit in range must be refused");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn overlay_flow() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let press = |app: &mut App, c: KeyCode| app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
        let d = repo("flow");
        write(&d, "f.txt", "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n");
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "first"]);
        write(&d, "f.txt", "A\nb\nc\nd\ne\nf\ng\nh\ni\nJ\n");
        sh(&d, &["commit", "-qam", "second"]);
        write(&d, "f.txt", "A\nb\nc\nd\ne\nf\ng\nh\ni\nJJ\n");

        let mut app = App::new(d.clone());
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut draw = |app: &mut App| {
            term.draw(|f| super::super::ui::draw(f, app)).unwrap();
        };
        // Status: stage the hunk through the overlay.
        press(&mut app, KeyCode::Char('v'));
        assert!(matches!(app.gx.view, Some(View::Hunks(_))));
        draw(&mut app);
        press(&mut app, KeyCode::Char(' '));
        assert!(sh(&d, &["diff", "--cached"]).contains("+JJ"));
        press(&mut app, KeyCode::Tab);
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        assert!(app.gx.view.is_none());
        // Blame and history of the file.
        press(&mut app, KeyCode::Char('b'));
        assert!(matches!(&app.gx.view, Some(View::Text(t)) if t.kind == TextKind::Blame));
        draw(&mut app);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(&app.gx.view, Some(View::Text(t)) if t.kind == TextKind::Commit));
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        assert!(matches!(&app.gx.view, Some(View::Text(t)) if t.kind == TextKind::Blame));
        press(&mut app, KeyCode::Esc);

        // Log: search, tags, reflog, rebase editor.
        app.run_action("tool.open:log");
        app.on_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        for c in "first".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.log.len(), 1);
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.log.len(), 2);
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('n'));
        for c in "v0.1".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert!(sh(&d, &["tag"]).contains("v0.1"));
        assert!(matches!(&app.gx.view, Some(View::Refs(r)) if r.items.len() == 1));
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('z'));
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('G'));
        press(&mut app, KeyCode::Char('i'));
        let Some(View::Rebase(r)) = &app.gx.view else {
            panic!("no rebase view")
        };
        assert_eq!(r.items.len(), 2);
        assert!(r.base.is_none());
        press(&mut app, KeyCode::Char('K'));
        draw(&mut app);
        press(&mut app, KeyCode::Esc);
        assert!(app.gx.view.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
