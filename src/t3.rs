//! `devcmd t3`: move a T3 Code thread (an agent session) to another device.
//!
//! T3 Code keeps a thread in its SQLite database (`~/.t3/userdata/statev2.sqlite`):
//! the projection tables are what the app reads, keyed by `thread_id`. The
//! provider's own transcript (Claude Code: `~/.claude/projects/<cwd>/<id>.jsonl`,
//! Codex: `~/.codex/sessions/…`) is what lets the agent resume with its context.
//!
//! `devcmd t3 move` copies all of it to a paired device – the thread with its
//! subagent threads, the transcripts, attachments, and the repository state
//! (branch, staged and unstaged changes, T3's checkpoint refs, like
//! `devcmd handoff`) – rewrites the paths for the other device, maps the thread
//! to the matching project there and has T3 Code there import the agent's
//! session (or, with `--full`, writes the thread 1:1 into its database and
//! restarts T3 Code when it is idle), so the thread is simply in the app and
//! can be continued. Nothing has to be set up in T3 Code for it.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tiny_http::{Request, Response};

use crate::build::{self, Http};
use crate::config::{Config, Peer, ShareKind};
use crate::handoff::{self, Handoff};
use crate::{git, peers};

/// Bump when the bundle format changes incompatibly.
const FORMAT: u32 = 1;

/// Tables holding a thread, keyed by `thread_id`, in the order they are written
/// (runs before turn items: triggers count the items per run).
const TABLES: &[&str] = &[
    "orchestration_v2_projection_threads",
    "orchestration_v2_projection_runs",
    "orchestration_v2_projection_run_attempts",
    "orchestration_v2_projection_nodes",
    "orchestration_v2_projection_provider_sessions",
    "orchestration_v2_projection_provider_session_bindings",
    "orchestration_v2_projection_provider_threads",
    "orchestration_v2_projection_provider_turns",
    "orchestration_v2_projection_runtime_requests",
    "orchestration_v2_projection_messages",
    "orchestration_v2_projection_plans",
    "orchestration_v2_projection_checkpoint_scopes",
    "orchestration_v2_projection_checkpoints",
    "orchestration_v2_projection_turn_items",
    "orchestration_v2_turn_item_positions",
    "orchestration_v2_projection_subagents",
];
const TRANSFERS: &str = "orchestration_v2_projection_context_transfers";
const PROJECTS: &str = "projection_projects";

// ------------------------------------------------------------------ places

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// T3 Code's data directory (`T3CODE_HOME`, else `~/.t3`).
pub fn t3_home() -> PathBuf {
    std::env::var_os("T3CODE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".t3"))
}

fn db_path() -> PathBuf {
    t3_home().join("userdata").join("statev2.sqlite")
}

fn claude_home() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".claude"))
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"))
}

/// Claude Code's folder name for a working directory.
fn claude_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

// ------------------------------------------------------------------ database

fn open_ro() -> Result<Connection> {
    let path = db_path();
    if !path.exists() {
        bail!(
            "no T3 Code data here ({}) – is T3 Code installed and opened once?",
            path.display()
        );
    }
    let c = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    c.busy_timeout(Duration::from_secs(10))?;
    Ok(c)
}

fn open_rw() -> Result<Connection> {
    let path = db_path();
    if !path.exists() {
        bail!(
            "T3 Code is not set up on this device ({} missing) – open T3 Code once",
            path.display()
        );
    }
    let c = Connection::open(&path)?;
    c.busy_timeout(Duration::from_secs(30))?;
    Ok(c)
}

fn columns(c: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = c.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
    let cols = st
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(cols)
}

fn has_table(c: &Connection, table: &str) -> bool {
    c.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |_| Ok(()),
    )
    .is_ok()
}

/// Rows of a table, values as JSON (blobs as `{"b64": …}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Table {
    name: String,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

fn to_json(v: Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Integer(i) => json!(i),
        Sql::Real(f) => json!(f),
        Sql::Text(t) => Value::String(t),
        Sql::Blob(b) => json!({ "b64": base64::engine::general_purpose::STANDARD.encode(b) }),
    }
}

fn to_sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .map(Sql::Integer)
            .unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) if o.len() == 1 && o.contains_key("b64") => Sql::Blob(
            o["b64"]
                .as_str()
                .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
                .unwrap_or_default(),
        ),
        other => Sql::Text(other.to_string()),
    }
}

fn select(c: &Connection, table: &str, filter: &str, ids: &[String]) -> Result<Table> {
    let cols = columns(c, table)?;
    let marks = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT * FROM {table} WHERE {}",
        filter.replace("{ids}", &format!("({marks})"))
    );
    let mut st = c.prepare(&sql)?;
    let n = cols.len();
    // The filter may use the id list more than once.
    let times = filter.matches("{ids}").count();
    let params: Vec<&dyn rusqlite::ToSql> = (0..times)
        .flat_map(|_| ids.iter().map(|s| s as &dyn rusqlite::ToSql))
        .collect();
    let rows = st
        .query_map(params.as_slice(), |r| {
            (0..n)
                .map(|i| r.get::<_, Sql>(i).map(to_json))
                .collect::<rusqlite::Result<Vec<_>>>()
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Table {
        name: table.into(),
        columns: cols,
        rows,
    })
}

fn max_migration(c: &Connection) -> i64 {
    c.query_row(
        "SELECT max(migration_id) FROM effect_sql_migrations",
        [],
        |r| r.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
    .unwrap_or(0)
}

pub(crate) fn server_version() -> String {
    fs::read_to_string(t3_home().join("userdata").join("server-runtime.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v["serverVersion"].as_str().map(str::to_string))
        .unwrap_or_default()
}

// ------------------------------------------------------------------ threads

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    pub project: String,
    pub provider: String,
    pub updated: String,
    pub running: bool,
    pub cwd: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_root: String,
}

/// Top-level threads (not subagents), newest first.
pub fn threads() -> Result<Vec<ThreadInfo>> {
    let c = open_ro()?;
    let mut st = c.prepare(
        "SELECT t.thread_id, t.title, coalesce(p.title, ''), coalesce(t.default_provider, ''), t.updated_at,
                EXISTS (SELECT 1 FROM orchestration_v2_projection_runs r WHERE r.thread_id = t.thread_id AND r.status = 'running'),
                coalesce(json_extract(t.payload_json, '$.worktreePath'), p.workspace_root, ''),
                t.project_id, coalesce(p.workspace_root, '')
         FROM orchestration_v2_projection_threads t LEFT JOIN projection_projects p ON p.project_id = t.project_id
         WHERE t.deleted_at IS NULL AND t.archived_at IS NULL AND json_extract(t.payload_json, '$.lineage.parentThreadId') IS NULL
         ORDER BY t.updated_at DESC",
    )?;
    let list = st
        .query_map([], |r| {
            Ok(ThreadInfo {
                id: r.get(0)?,
                title: r.get(1)?,
                project: r.get(2)?,
                provider: r.get(3)?,
                updated: r.get(4)?,
                running: r.get(5)?,
                cwd: r.get(6)?,
                project_id: r.get(7)?,
                project_root: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(list)
}

/// The thread meant by `spec` (id, id prefix or part of the title); without
/// one the thread this runs in (`T3CODE_THREAD_ID`).
fn resolve(list: &[ThreadInfo], spec: Option<&str>) -> Result<ThreadInfo> {
    let spec = match spec {
        Some(s) => s.to_string(),
        None => match std::env::var("T3CODE_THREAD_ID")
            .ok()
            .filter(|s| !s.is_empty())
        {
            Some(id) => {
                // A subagent's thread: move its root thread.
                let c = open_ro()?;
                let root: Option<String> = c
                    .query_row("SELECT json_extract(payload_json, '$.lineage.rootThreadId') FROM orchestration_v2_projection_threads WHERE thread_id = ?1", [&id], |r| r.get(0))
                    .ok()
                    .flatten();
                root.unwrap_or(id)
            }
            None => bail!(
                "which thread? name one (id or part of its title) – devcmd t3 list shows them"
            ),
        },
    };
    if let Some(t) = list.iter().find(|t| t.id == spec) {
        return Ok(t.clone());
    }
    let lower = spec.to_lowercase();
    let hits: Vec<&ThreadInfo> = list
        .iter()
        .filter(|t| t.id.starts_with(&spec) || t.title.to_lowercase().contains(&lower))
        .collect();
    match hits.as_slice() {
        [t] => Ok((*t).clone()),
        [] => bail!("no T3 thread matches '{spec}' – devcmd t3 list shows them"),
        many => bail!(
            "'{spec}' matches {} threads – be more specific:\n{}",
            many.len(),
            many.iter()
                .map(|t| format!("  {}  {}", short(&t.id), t.title))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

fn short(id: &str) -> &str {
    &id[..id.len().min(8)]
}

/// The thread and all threads below it (subagents, delegated tasks).
fn family(c: &Connection, root: &str) -> Result<Vec<String>> {
    let mut ids = vec![root.to_string()];
    let mut seen: HashSet<String> = ids.iter().cloned().collect();
    let mut i = 0;
    while i < ids.len() {
        let parent = ids[i].clone();
        let mut st = c.prepare(
            "SELECT thread_id FROM orchestration_v2_projection_threads WHERE json_extract(payload_json, '$.lineage.parentThreadId') = ?1
             UNION SELECT child_thread_id FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 AND child_thread_id IS NOT NULL",
        )?;
        for id in st.query_map([&parent], |r| r.get::<_, String>(0))? {
            let id = id?;
            if seen.insert(id.clone()) {
                ids.push(id);
            }
        }
        i += 1;
    }
    // Only threads that exist (a subagent row may point to none).
    let mut st =
        c.prepare("SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1")?;
    ids.retain(|id| st.exists([id]).unwrap_or(false));
    Ok(ids)
}

// ------------------------------------------------------------------ bundle

/// What is sent: a JSON line with this, then the files as archive entries
/// (`claude/…`, `codex/…`, `attachments/…`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Bundle {
    format: u32,
    thread_id: String,
    title: String,
    threads: Vec<String>,
    /// Paths on the sending device.
    home: String,
    project_root: String,
    worktree: Option<String>,
    /// Origin URL of the repository, to find it on the other device.
    origin: Option<String>,
    project: Table,
    tables: Vec<Table>,
    migration: i64,
    server_version: String,
    handoff: Option<Handoff>,
    checkpoint_refs: Vec<String>,
    /// Claude Code session ids (for the transcript folder there).
    claude_sessions: Vec<String>,
    restart: bool,
    /// Copy the thread 1:1 into T3 Code's data instead of T3 Code's session import.
    #[serde(default)]
    full: bool,
}

/// What the receiving device reports back.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Imported {
    pub thread_id: String,
    pub title: String,
    pub project_root: String,
    pub cwd: String,
    pub threads: usize,
    pub rows: usize,
    pub files: usize,
    pub restarted: bool,
    /// Through T3 Code's own session import (else copied 1:1).
    #[serde(default)]
    pub imported: bool,
    pub notes: Vec<String>,
}

fn origin_url(dir: &Path) -> Option<String> {
    git::run(dir, &["config", "--get", "remote.origin.url"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `git@github.com:a/b.git`, `https://github.com/a/b` → `github.com/a/b`.
fn normalize_url(u: &str) -> String {
    let u = u.trim().trim_end_matches('/').trim_end_matches(".git");
    let u = u.split_once("://").map(|(_, r)| r).unwrap_or(u);
    let u = u.rsplit_once('@').map(|(_, r)| r).unwrap_or(u);
    u.replacen(':', "/", 1).to_lowercase()
}

fn files_below(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        match e.file_type() {
            Ok(t) if t.is_dir() => files_below(&p, &name, out),
            Ok(t) if t.is_file() => out.push((name, p)),
            _ => {}
        }
    }
}

fn find_codex_rollout(id: &str) -> Option<(String, PathBuf)> {
    fn walk(dir: &Path, base: &Path, id: &str) -> Option<(String, PathBuf)> {
        for e in fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(hit) = walk(&p, base, id) {
                    return Some(hit);
                }
            } else if e.file_name().to_string_lossy().contains(id) {
                return Some((
                    p.strip_prefix(base)
                        .ok()?
                        .to_string_lossy()
                        .replace('\\', "/"),
                    p,
                ));
            }
        }
        None
    }
    let base = codex_home();
    walk(&base.join("sessions"), &base, id)
}

pub struct MoveOpts {
    pub thread: Option<String>,
    pub to: String,
    /// Move all threads of a project (`Some("")`: the project of `thread`).
    pub project: Option<String>,
    pub env: bool,
    pub no_restart: bool,
    pub full: bool,
    pub keep: bool,
    pub dry_run: bool,
}

/// A thread ready to go: its bundle and files. The repository state comes
/// with `attach_repo`, once per working directory.
struct Prepared {
    bundle: Bundle,
    files: Vec<(String, PathBuf)>,
    workdir: PathBuf,
    repo: Option<PathBuf>,
    /// T3's checkpoint refs of the thread.
    refs: Vec<String>,
    rows: usize,
    size: u64,
}

/// Collects thread `t` with its subagent threads, rows, transcripts and attachments.
fn prepare(t: &ThreadInfo, full: bool, restart: bool) -> Result<Prepared> {
    let c = open_ro()?;
    let ids = family(&c, &t.id)?;

    let (project_id, payload): (String, String) =
        c.query_row("SELECT project_id, payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1", [&t.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let payload: Value = serde_json::from_str(&payload)?;
    let project = select(
        &c,
        PROJECTS,
        "project_id IN {ids}",
        std::slice::from_ref(&project_id),
    )?;
    let root_col = project
        .columns
        .iter()
        .position(|c| c == "workspace_root")
        .ok_or_else(|| anyhow!("unexpected T3 Code data (no workspace_root)"))?;
    let project_root = project
        .rows
        .first()
        .and_then(|r| r[root_col].as_str())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("the thread's project is missing"))?;
    let worktree = payload["worktreePath"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let workdir = PathBuf::from(worktree.clone().unwrap_or_else(|| project_root.clone()));

    let mut tables = Vec::new();
    for name in TABLES {
        if has_table(&c, name) {
            tables.push(select(&c, name, "thread_id IN {ids}", &ids)?);
        }
    }
    if has_table(&c, TRANSFERS) {
        tables.push(select(
            &c,
            TRANSFERS,
            "source_thread_id IN {ids} OR target_thread_id IN {ids}",
            &ids,
        )?);
    }
    let rows: usize = tables.iter().map(|t| t.rows.len()).sum();

    // Provider transcripts and checkpoint refs, from the rows.
    let col = |t: &Table, name: &str| t.columns.iter().position(|c| c == name);
    let mut claude_sessions = Vec::new();
    let mut codex_ids = Vec::new();
    let mut refs = Vec::new();
    for tb in &tables {
        let Some(pc) = col(tb, "payload_json") else {
            continue;
        };
        for row in &tb.rows {
            let Some(p) = row[pc]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
            else {
                continue;
            };
            if tb.name.ends_with("provider_threads") {
                let native = p["nativeThreadRef"]["nativeId"]
                    .as_str()
                    .or(p["nativeThreadId"].as_str())
                    .unwrap_or_default()
                    .to_string();
                let driver = p["driver"].as_str().unwrap_or_default();
                if native.is_empty() || native.starts_with("pending") {
                    continue;
                }
                if driver.starts_with("claude") {
                    claude_sessions.push(native);
                } else if driver.starts_with("codex") {
                    codex_ids.push(native);
                }
            } else if tb.name.ends_with("projection_checkpoints")
                && let Some(r) = p["ref"].as_str()
            {
                refs.push(r.to_string());
            }
        }
    }
    claude_sessions.sort();
    claude_sessions.dedup();

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let projects_dir = claude_home().join("projects");
    for id in &claude_sessions {
        // Under the folder of the session's working directory – or wherever it is.
        let mut dirs = vec![
            projects_dir.join(claude_slug(&path_str(&workdir))),
            projects_dir.join(claude_slug(&project_root)),
        ];
        if let Ok(rd) = fs::read_dir(&projects_dir) {
            dirs.extend(rd.flatten().map(|e| e.path()));
        }
        match dirs
            .iter()
            .find(|d| d.join(format!("{id}.jsonl")).is_file())
        {
            Some(d) => {
                files.push((format!("claude/{id}.jsonl"), d.join(format!("{id}.jsonl"))));
                files_below(&d.join(id), &format!("claude/{id}"), &mut files);
            }
            None => eprintln!(
                "\x1b[33m!\x1b[0m Claude Code transcript {id} not found – the thread moves, but the agent starts without its memory"
            ),
        }
    }
    for id in &codex_ids {
        match find_codex_rollout(id) {
            Some((rel, p)) => files.push((format!("codex/{rel}"), p)),
            None => eprintln!(
                "\x1b[33m!\x1b[0m Codex session {id} not found – the thread moves, but the agent starts without its memory"
            ),
        }
    }
    let attachments = t3_home().join("userdata").join("attachments");
    if let Ok(rd) = fs::read_dir(&attachments) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.path().is_file() && ids.iter().any(|id| name.starts_with(&format!("{id}-"))) {
                files.push((format!("attachments/{name}"), e.path()));
            }
        }
    }
    let size: u64 = files
        .iter()
        .filter_map(|(_, p)| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    let repo = git::repo_root(&workdir).ok();

    let bundle = Bundle {
        format: FORMAT,
        thread_id: t.id.clone(),
        title: t.title.clone(),
        threads: ids,
        home: path_str(&home()),
        project_root,
        worktree,
        origin: repo.as_deref().and_then(origin_url),
        project,
        tables,
        migration: max_migration(&c),
        server_version: server_version(),
        handoff: None,
        checkpoint_refs: Vec::new(),
        claude_sessions,
        restart,
        full,
    };
    Ok(Prepared {
        bundle,
        files,
        workdir,
        repo,
        refs,
        rows,
        size,
    })
}

/// Checkpoint refs of thread `root` and its subagent threads.
fn thread_refs(root: &str) -> Vec<String> {
    let Ok(c) = open_ro() else { return Vec::new() };
    let Ok(ids) = family(&c, root) else {
        return Vec::new();
    };
    let Ok(t) = select(
        &c,
        "orchestration_v2_projection_checkpoints",
        "thread_id IN {ids}",
        &ids,
    ) else {
        return Vec::new();
    };
    let Some(pc) = t.columns.iter().position(|c| c == "payload_json") else {
        return Vec::new();
    };
    t.rows
        .iter()
        .filter_map(|r| {
            r[pc]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
        })
        .filter_map(|p| p["ref"].as_str().map(str::to_string))
        .collect()
}

impl Prepared {
    /// Snapshots the repository state of the working directory (with the
    /// checkpoint refs `refs`) into this device's server, where the receiver
    /// fetches it. Nothing without a repository.
    fn attach_repo(&mut self, cfg: &Config, env: bool, refs: &[String]) -> Result<()> {
        let Some(repo) = &self.repo else {
            return Ok(());
        };
        let mut refs: Vec<String> = refs
            .iter()
            .filter(|x| git::run(repo, &["rev-parse", "--verify", "--quiet", x]).is_ok())
            .cloned()
            .collect();
        refs.sort();
        refs.dedup();
        let name = Path::new(&self.bundle.project_root)
            .file_name()
            .map(|n| n.to_string_lossy().to_string());
        self.bundle.handoff = Some(handoff::snapshot(
            cfg,
            repo,
            name.as_deref(),
            env,
            &[],
            &refs,
        )?);
        self.bundle.checkpoint_refs = refs;
        Ok(())
    }

    /// Removes the snapshot: fetched by now, or the move failed.
    fn drop_snapshot(&self, cfg: &Config) {
        if let Some(h) = &self.bundle.handoff {
            let _ = fs::remove_dir_all(cfg.repo_root().join(&h.repo));
        }
    }

    /// What is sent: its length, and a writer for it (a JSON line, then the files).
    fn encode(
        &self,
    ) -> Result<(
        u64,
        impl FnOnce(&mut dyn Write) -> Result<()> + Send + 'static,
    )> {
        let mut head = serde_json::to_vec(&self.bundle)?;
        head.push(b'\n');
        let mut open = Vec::new();
        for (name, p) in &self.files {
            if let (Ok(m), Ok(f)) = (fs::metadata(p), File::open(p)) {
                open.push((name.clone(), m.len(), f));
            }
        }
        let len = head.len() as u64
            + open
                .iter()
                .map(|(n, size, _)| build::entry_len(n, *size))
                .sum::<u64>();
        Ok((len, move |w: &mut dyn Write| -> Result<()> {
            let mut w = BufWriter::with_capacity(256 * 1024, w);
            w.write_all(&head)?;
            for (name, size, f) in open {
                build::write_entry(&mut w, &name, false, size, f)?;
            }
            w.flush()?;
            Ok(())
        }))
    }

    /// Sends the thread to `peer`, which imports it.
    fn send(&self, cfg: &Config, peer: &Peer) -> Result<Imported> {
        let (len, write) = self.encode()?;
        let http = Http {
            ep: peers::endpoint(cfg, Some(peer)),
        };
        let mut s = http
            .send("POST", "/api/t3/import", "application/octet-stream", len)
            .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
        write(&mut s)?;
        let (status, mut body) = Http::receive(s, Duration::from_secs(900))?;
        let mut text = Vec::new();
        body.read_to_end(&mut text)?;
        match status {
            200 => Ok(serde_json::from_slice(&text)?),
            404 => bail!(
                "{} runs an older devcmd without `t3` – update it (devcmd update --all)",
                peer.name
            ),
            403 => bail!(
                "{} does not accept T3 threads from this device – there: devcmd allow t3",
                peer.name
            ),
            _ => bail!("{}: {}", peer.name, String::from_utf8_lossy(&text).trim()),
        }
    }
}

/// The paired device `spec`, with a fresh address if none is known.
pub(crate) fn paired(spec: &str) -> Result<(Config, Peer)> {
    let mut cfg = Config::load()?;
    cfg.ensure_device_id()?;
    let peer = cfg
        .peer(spec)
        .cloned()
        .ok_or_else(|| anyhow!("'{spec}' is not paired – see `devcmd devices`"))?;
    if peer.addr.is_empty() {
        peers::refresh(&mut cfg);
    }
    let peer = cfg.peer(&peer.id).cloned().unwrap_or(peer);
    Ok((cfg, peer))
}

/// Prints how a thread arrived (`place`: "on macbook", "here").
fn print_imported(r: &Imported, place: &str) {
    println!(
        "\x1b[32m✓\x1b[0m \x1b[1m{}\x1b[0m is {place} now – in {}",
        r.title, r.cwd
    );
    for n in &r.notes {
        println!("  {n}");
    }
    if r.imported {
        println!(
            "  In T3 Code {} through its session import – the agent resumes its own session with the full context.",
            if place == "here" { "here" } else { "there" }
        );
    } else if r.restarted {
        println!("  Copied 1:1 into T3 Code, which was restarted – the thread is in its sidebar.");
    }
}

/// Archives the moved thread here, unless `keep`.
fn leave_here(thread: &str, keep: bool, there: &str) {
    if keep {
        println!("  \x1b[2mThe thread stays here as well (--keep).\x1b[0m");
        return;
    }
    match archive_moved(thread) {
        Ok(what) => println!(
            "  Here the thread is {what} – continue on {there} (T3 Code's archive restores it)."
        ),
        Err(e) => println!(
            "  \x1b[33m!\x1b[0m Not archived here ({e:#}) – archive it in T3 Code and continue on {there}."
        ),
    }
}

pub fn move_thread(o: MoveOpts) -> Result<()> {
    if o.project.is_some() {
        return move_project(o);
    }
    let list = threads()?;
    let t = resolve(&list, o.thread.as_deref())?;
    let mut p = prepare(&t, o.full, !o.no_restart)?;
    let (cfg, peer) = paired(&o.to)?;
    println!(
        "Moving \x1b[1m{}\x1b[0m to {}: {} thread(s), {} rows, {} file(s) ({}){}",
        t.title,
        peer.name,
        p.bundle.threads.len(),
        p.rows,
        p.files.len(),
        crate::sysinfo::human_bytes(p.size),
        if p.repo.is_some() {
            ", repository state"
        } else {
            ""
        }
    );
    if t.running {
        println!(
            "  \x1b[33m!\x1b[0m The thread is busy here – it moves as it is now; what the agent does from now on stays here."
        );
    }
    if o.dry_run {
        for (name, p) in &p.files {
            println!("  {name}  \x1b[2m{}\x1b[0m", p.display());
        }
        return Ok(());
    }
    if p.repo.is_some() && !crate::sync::service::running() {
        bail!(
            "devcmd is not running here – {} fetches the repository from this device (devcmd service install)",
            peer.name
        );
    }
    let refs = p.refs.clone();
    p.attach_repo(&cfg, o.env, &refs)?;
    let res = p.send(&cfg, &peer);
    p.drop_snapshot(&cfg);
    let r = res?;
    print_imported(&r, &format!("on {}", peer.name));
    leave_here(&t.id, o.keep, &peer.name);
    Ok(())
}

/// The project meant by `spec` (title, folder, folder name or id) among the
/// threads in `list`; empty: the project of thread `thread`. Its id and title.
fn pick_project(
    list: &[ThreadInfo],
    spec: &str,
    thread: Option<&str>,
    local: bool,
) -> Result<(String, String)> {
    if spec.is_empty() {
        if thread.is_none() && !local {
            bail!("which project? name it (--project <name>) or one of its threads");
        }
        let t = resolve(list, thread)?;
        return Ok((t.project_id, t.project));
    }
    let mut projects: Vec<(&str, &str, &str)> = list
        .iter()
        .map(|t| {
            (
                t.project_id.as_str(),
                t.project.as_str(),
                t.project_root.as_str(),
            )
        })
        .collect();
    projects.sort();
    projects.dedup();
    let lower = spec.to_lowercase();
    let base = |root: &str| {
        Path::new(root)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let exact: Vec<_> = projects
        .iter()
        .filter(|(id, title, root)| {
            *id == spec
                || title.to_lowercase() == lower
                || *root == spec.trim_end_matches('/')
                || base(root) == lower
        })
        .collect();
    let hits = if exact.is_empty() {
        projects
            .iter()
            .filter(|(_, title, _)| title.to_lowercase().contains(&lower))
            .collect()
    } else {
        exact
    };
    match hits.as_slice() {
        [(id, title, _)] => Ok((id.to_string(), title.to_string())),
        [] => bail!("no T3 project with threads matches '{spec}' – devcmd t3 list shows them"),
        many => bail!(
            "'{spec}' matches {} projects – be more specific: {}",
            many.len(),
            many.iter().map(|p| p.1).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Threads of project `id` in `list`, oldest first.
fn project_threads(list: &[ThreadInfo], id: &str) -> Vec<ThreadInfo> {
    list.iter()
        .rev()
        .filter(|t| t.project_id == id)
        .cloned()
        .collect()
}

/// Prints the outcome of moving or pulling (`verb`) several threads; `Err` if any failed.
fn summary(verb: &str, done: usize, failed: &[(String, anyhow::Error)]) -> Result<()> {
    println!();
    if failed.is_empty() {
        println!("\x1b[32m✓\x1b[0m All {done} thread(s) {verb}.");
        return Ok(());
    }
    println!(
        "{done} thread(s) {verb}, \x1b[31m{} failed\x1b[0m:",
        failed.len()
    );
    for (title, e) in failed {
        println!("  \x1b[31m✗\x1b[0m {title}: {e:#}");
    }
    bail!(
        "{} of {} thread(s) failed",
        failed.len(),
        done + failed.len()
    )
}

/// `devcmd t3 move --project`: all threads of a project, the repository once
/// per working directory, one thread after the other.
fn move_project(o: MoveOpts) -> Result<()> {
    let list = threads()?;
    let (pid, name) = pick_project(
        &list,
        o.project.as_deref().unwrap_or_default(),
        o.thread.as_deref(),
        true,
    )?;
    let mine = project_threads(&list, &pid);
    let (cfg, peer) = paired(&o.to)?;
    println!(
        "Moving project \x1b[1m{name}\x1b[0m to {}: {} thread(s)",
        peer.name,
        mine.len()
    );
    let mut failed: Vec<(String, anyhow::Error)> = Vec::new();
    let mut ready = Vec::new();
    for t in &mine {
        match prepare(t, o.full, !o.no_restart) {
            Ok(p) => ready.push((t, p)),
            Err(e) => failed.push((t.title.clone(), e)),
        }
    }
    if o.dry_run {
        for (t, p) in &ready {
            println!(
                "  {}  {}  \x1b[2m{} rows, {} file(s), {}\x1b[0m",
                short(&t.id),
                t.title,
                p.rows,
                p.files.len(),
                p.workdir.display()
            );
        }
        return Ok(());
    }
    if ready.iter().any(|(_, p)| p.repo.is_some()) && !crate::sync::service::running() {
        bail!(
            "devcmd is not running here – {} fetches the repository from this device (devcmd service install)",
            peer.name
        );
    }
    // The checkpoint refs of all threads that share a working directory go with its one snapshot.
    let mut refs: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for (_, p) in &ready {
        refs.entry(p.workdir.clone())
            .or_default()
            .extend(p.refs.iter().cloned());
    }
    let mut repo_sent: HashSet<PathBuf> = HashSet::new();
    let mut done = 0;
    for (t, mut p) in ready {
        println!(
            "\n\x1b[1m{}\x1b[0m \x1b[2m({}, {} rows, {} file(s))\x1b[0m",
            t.title,
            short(&t.id),
            p.rows,
            p.files.len()
        );
        let res = (|| {
            if !repo_sent.contains(&p.workdir) {
                p.attach_repo(&cfg, o.env, &refs[&p.workdir])?;
            }
            let r = p.send(&cfg, &peer);
            p.drop_snapshot(&cfg);
            r
        })();
        match res {
            Ok(r) => {
                if p.bundle.handoff.is_some() {
                    repo_sent.insert(p.workdir.clone());
                }
                print_imported(&r, &format!("on {}", peer.name));
                leave_here(&t.id, o.keep, &peer.name);
                done += 1;
            }
            Err(e) => {
                println!("  \x1b[31m✗\x1b[0m {e:#}");
                failed.push((t.title.clone(), e));
            }
        }
    }
    summary("moved", done, &failed)
}

// ------------------------------------------------------------------ pull

pub struct PullOpts {
    pub thread: Option<String>,
    pub from: String,
    /// Pull all threads of a project (`Some("")`: the project of `thread`).
    pub project: Option<String>,
    pub env: bool,
    pub no_restart: bool,
    pub full: bool,
    pub keep: bool,
}

/// What `POST /api/t3/export` asks for.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ExportReq {
    thread: String,
    full: bool,
    env: bool,
    restart: bool,
    /// With the repository state of its working directory …
    repo: bool,
    /// … and the checkpoint refs of these threads too (same working directory).
    siblings: Vec<String>,
}

/// The threads on `peer`.
fn remote_threads(cfg: &Config, peer: &Peer) -> Result<Vec<ThreadInfo>> {
    let (status, body) = crate::server::http(
        "GET",
        &peers::endpoint(cfg, Some(peer)),
        "/api/t3/threads",
        None,
        Duration::from_secs(30),
    )
    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    match status {
        200 => Ok(serde_json::from_str(&body)?),
        404 => bail!(
            "{} runs an older devcmd without `t3` – update it (devcmd update --all)",
            peer.name
        ),
        403 => bail!(
            "{} does not share its T3 threads with this device – there: devcmd allow t3",
            peer.name
        ),
        _ => bail!("{}: {}", peer.name, body.trim()),
    }
}

/// `devcmd t3 pull`: fetches threads from another device and imports them
/// here, as `move` there would; that device archives them afterwards.
pub fn pull(o: PullOpts) -> Result<()> {
    let (cfg, peer) = paired(&o.from)?;
    let list = remote_threads(&cfg, &peer)?;
    let picked = match &o.project {
        Some(spec) => {
            let (pid, name) = pick_project(&list, spec, o.thread.as_deref(), false)?;
            let ts = project_threads(&list, &pid);
            println!(
                "Pulling project \x1b[1m{name}\x1b[0m from {}: {} thread(s)",
                peer.name,
                ts.len()
            );
            ts
        }
        None => {
            let spec = o.thread.as_deref().ok_or_else(|| anyhow!("which thread? name one (id or part of its title) – devcmd t3 list --on {} shows them", peer.name))?;
            vec![resolve(&list, Some(spec))?]
        }
    };
    let many = o.project.is_some();
    let mut repo_sent: HashSet<String> = HashSet::new();
    let mut failed: Vec<(String, anyhow::Error)> = Vec::new();
    let mut done = 0;
    for t in &picked {
        if many {
            println!(
                "\n\x1b[1m{}\x1b[0m \x1b[2m({})\x1b[0m",
                t.title,
                short(&t.id)
            );
        } else {
            println!("Pulling \x1b[1m{}\x1b[0m from {}", t.title, peer.name);
        }
        if t.running {
            println!(
                "  \x1b[33m!\x1b[0m An agent is working in it on {} – it comes as it is now; what the agent does from now on stays there.",
                peer.name
            );
        }
        let with_repo = !repo_sent.contains(&t.cwd);
        let siblings = if with_repo {
            picked
                .iter()
                .filter(|x| x.cwd == t.cwd && x.id != t.id)
                .map(|x| x.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let req = ExportReq {
            thread: t.id.clone(),
            full: o.full,
            env: o.env,
            restart: !o.no_restart,
            repo: with_repo,
            siblings,
        };
        match pull_one(&cfg, &peer, &req, o.keep) {
            Ok(()) => {
                if with_repo {
                    repo_sent.insert(t.cwd.clone());
                }
                done += 1;
            }
            Err(e) if many => {
                println!("  \x1b[31m✗\x1b[0m {e:#}");
                failed.push((t.title.clone(), e));
            }
            Err(e) => return Err(e),
        }
    }
    if many {
        summary("pulled", done, &failed)
    } else {
        Ok(())
    }
}

fn pull_one(cfg: &Config, peer: &Peer, req: &ExportReq, keep: bool) -> Result<()> {
    let http = Http {
        ep: peers::endpoint(cfg, Some(peer)),
    };
    let body = serde_json::to_vec(req)?;
    let mut s = http
        .send(
            "POST",
            "/api/t3/export",
            "application/json",
            body.len() as u64,
        )
        .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
    s.write_all(&body)?;
    let (status, mut resp) = Http::receive(s, Duration::from_secs(900))?;
    if status != 200 {
        let mut text = Vec::new();
        resp.read_to_end(&mut text)?;
        match status {
            404 if text.starts_with(b"not found") => bail!(
                "{} runs an older devcmd without `t3 pull` – update it (devcmd update --all)",
                peer.name
            ),
            403 if !text.windows(4).any(|w| w == b".env") => bail!(
                "{} does not share its T3 threads with this device – there: devcmd allow t3",
                peer.name
            ),
            403 => bail!("{}", String::from_utf8_lossy(&text).trim()),
            _ => bail!("{}: {}", peer.name, String::from_utf8_lossy(&text).trim()),
        }
    }
    let res = import(cfg, &peer.id, &peer.name, &mut resp, &|m| {
        println!("  \x1b[2m{}\x1b[0m", m.trim_start_matches("t3: "))
    });
    drop(resp);
    // Tell the other device: it removes the snapshot and archives the thread there.
    let archive = res.is_ok() && !keep;
    let done = http.json::<Value>(
        "POST",
        "/api/t3/pulled",
        &serde_json::to_vec(&json!({ "thread": req.thread, "archive": archive }))?,
    );
    let r = res?;
    print_imported(&r, "here");
    match done {
        _ if keep => println!(
            "  \x1b[2mThe thread stays on {} as well (--keep).\x1b[0m",
            peer.name
        ),
        Ok(v) if v["error"].is_string() => println!(
            "  \x1b[33m!\x1b[0m Not archived on {} ({}) – archive it there and continue here.",
            peer.name,
            v["error"].as_str().unwrap_or_default()
        ),
        Ok(v) => println!(
            "  On {} the thread is {} – continue here.",
            peer.name,
            v["archived"].as_str().unwrap_or("archived")
        ),
        Err(e) => println!(
            "  \x1b[33m!\x1b[0m Not archived on {} ({e:#}) – archive it there and continue here.",
            peer.name
        ),
    }
    Ok(())
}

/// A thread handed out with `/api/t3/export`, until `/api/t3/pulled`.
struct Pull {
    peer: String,
    thread: String,
    repo: Option<String>,
    at: std::time::Instant,
}

static PULLS: std::sync::Mutex<Vec<Pull>> = std::sync::Mutex::new(Vec::new());

/// Removes the snapshot repository `repo`, unless another pull still uses it.
fn drop_pull_repo(cfg: &Config, pulls: &[Pull], repo: &Option<String>) {
    if let Some(r) = repo
        && !pulls.iter().any(|p| p.repo.as_ref() == Some(r))
    {
        let _ = fs::remove_dir_all(cfg.repo_root().join(r));
    }
}

/// `POST /api/t3/export`: the thread, as `move` would send it, as the response.
fn export(
    req: &mut Request,
    cfg: &Config,
    client: &str,
    log: &dyn Fn(String),
) -> Result<Response<std::io::PipeReader>, (u16, String)> {
    let mut body = String::new();
    req.as_reader()
        .take(1 << 20)
        .read_to_string(&mut body)
        .map_err(|e| (400, format!("{e}\n")))?;
    let e: ExportReq =
        serde_json::from_str(&body).map_err(|_| (400, "invalid request\n".to_string()))?;
    if e.env && !cfg.allows(ShareKind::Env, client) {
        return Err((
            403,
            format!(
                "{} does not share .env files with this device – there: devcmd allow env\n",
                cfg.device_name()
            ),
        ));
    }
    let err = |e: anyhow::Error| (400, format!("{e:#}\n"));
    let t = threads()
        .map_err(err)?
        .into_iter()
        .find(|t| t.id == e.thread)
        .ok_or_else(|| {
            (
                404,
                format!("no T3 thread {} on {}\n", e.thread, cfg.device_name()),
            )
        })?;
    let mut p = prepare(&t, e.full, e.restart).map_err(err)?;
    if e.repo {
        let mut refs = p.refs.clone();
        refs.extend(e.siblings.iter().flat_map(|s| thread_refs(s)));
        p.attach_repo(cfg, e.env, &refs).map_err(err)?;
    }
    let (len, write) = p.encode().map_err(err)?;
    let name = cfg
        .peers
        .iter()
        .find(|x| x.id == client)
        .map(|x| x.name.clone())
        .unwrap_or_else(|| client.to_string());
    {
        let mut pulls = PULLS.lock().unwrap_or_else(|e| e.into_inner());
        // Snapshots of pulls that never finished.
        let (stale, keep): (Vec<Pull>, Vec<Pull>) =
            std::mem::take(&mut *pulls).into_iter().partition(|x| {
                x.at.elapsed() > Duration::from_secs(3600) || (x.peer == client && x.thread == t.id)
            });
        *pulls = keep;
        for s in &stale {
            drop_pull_repo(cfg, &pulls, &s.repo);
        }
        pulls.push(Pull {
            peer: client.to_string(),
            thread: t.id.clone(),
            repo: p.bundle.handoff.as_ref().map(|h| h.repo.clone()),
            at: std::time::Instant::now(),
        });
    }
    crate::audit::record(client, "t3", &format!("thread {} taken", t.title));
    log(format!("t3: thread '{}' taken by {name}", t.title));
    let (r, mut w) = std::io::pipe().map_err(|e| (500, format!("{e}\n")))?;
    std::thread::spawn(move || {
        let _ = write(&mut w);
    });
    let header = tiny_http::Header::from_bytes("Content-Type", "application/octet-stream")
        .expect("valid header");
    Ok(Response::new(
        200.into(),
        vec![header],
        r,
        Some(len as usize),
        None,
    ))
}

/// `POST /api/t3/pulled`: the thread arrived (or not); the snapshot goes,
/// and the thread is archived here when asked.
fn pulled(req: &mut Request, cfg: &Config, client: &str) -> (u16, String) {
    #[derive(Deserialize)]
    struct Done {
        thread: String,
        #[serde(default)]
        archive: bool,
    }
    let mut body = String::new();
    let _ = req.as_reader().take(1 << 16).read_to_string(&mut body);
    let Ok(d) = serde_json::from_str::<Done>(&body) else {
        return (400, "invalid request\n".into());
    };
    let mut pulls = PULLS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(i) = pulls
        .iter()
        .position(|p| p.peer == client && p.thread == d.thread)
    else {
        return (404, "no such pull\n".into());
    };
    let p = pulls.remove(i);
    drop_pull_repo(cfg, &pulls, &p.repo);
    drop(pulls);
    if !d.archive {
        return (200, "{}".into());
    }
    match archive_moved(&d.thread) {
        Ok(what) => (200, json!({ "archived": what }).to_string()),
        Err(e) => (200, json!({ "error": format!("{e:#}") }).to_string()),
    }
}

// ------------------------------------------------------------------ receiver

/// `GET /api/t3/threads`, `POST /api/t3/import`, `/api/t3/export`,
/// `/api/t3/pulled`, `/api/t3/link` and `/api/t3/ticket` (paired devices with the `t3` share);
/// `GET /api/t3/ca` for every paired device.
pub fn serve(
    mut req: Request,
    path: &str,
    own_token: Option<&str>,
    password: Option<String>,
    log: &dyn Fn(String),
) -> Result<()> {
    let Some(client) = build::requester(own_token, password.as_deref()) else {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    };
    if path == "/api/t3/ca" {
        // Public by nature: what a device installs to trust `devcmd t3 proxy` here.
        return match crate::t3proxy::ca_pem() {
            Ok(pem) => req.respond(Response::from_string(pem)),
            Err(e) => req.respond(Response::from_string(format!("{e:#}\n")).with_status_code(500)),
        }
        .map_err(Into::into);
    }
    let cfg = Config::load()?;
    if path == "/api/t3/status" {
        // Read-only and without secrets (`devcmd t3 doctor`): also for devices without the share.
        return req
            .respond(Response::from_string(serde_json::to_string(
                &crate::t3doctor::local_status(&cfg, &client),
            )?))
            .map_err(Into::into);
    }
    if !cfg.allows(ShareKind::T3, &client) {
        return req
            .respond(
                Response::from_string(
                    "T3 threads are not shared with this device – here: devcmd allow t3\n",
                )
                .with_status_code(403),
            )
            .map_err(Into::into);
    }
    match path {
        "/api/t3/threads" => {
            let body = match threads() {
                Ok(l) => serde_json::to_string(&l)?,
                Err(e) => {
                    return req
                        .respond(Response::from_string(format!("{e:#}\n")).with_status_code(400))
                        .map_err(Into::into);
                }
            };
            req.respond(Response::from_string(body)).map_err(Into::into)
        }
        "/api/t3/link" => {
            let mut body = String::new();
            req.as_reader().take(64 * 1024).read_to_string(&mut body)?;
            match crate::t3link::offer(&client, &body, log) {
                Ok(o) => req
                    .respond(Response::from_string(serde_json::to_string(&o)?))
                    .map_err(Into::into),
                Err(e) => {
                    log(format!("t3: link: {e:#}"));
                    req.respond(Response::from_string(format!("{e:#}\n")).with_status_code(400))
                        .map_err(Into::into)
                }
            }
        }
        "/api/t3/ticket" => {
            // A WebSocket ticket for T3 Code here (`devcmd t3 chat --on`); the
            // socket itself comes through a `t3` tunnel.
            let res = crate::t3client::local_ticket();
            match res {
                Ok(t) => {
                    crate::audit::record(&client, "t3", "T3 Code session (chat)");
                    req.respond(Response::from_string(serde_json::to_string(&t)?))
                        .map_err(Into::into)
                }
                Err(e) => req
                    .respond(Response::from_string(format!("{e:#}\n")).with_status_code(503))
                    .map_err(Into::into),
            }
        }
        "/api/t3/export" => match export(&mut req, &cfg, &client, log) {
            Ok(resp) => req.respond(resp).map_err(Into::into),
            Err((code, text)) => req
                .respond(Response::from_string(text).with_status_code(code))
                .map_err(Into::into),
        },
        "/api/t3/pulled" => {
            let (code, text) = pulled(&mut req, &cfg, &client);
            req.respond(Response::from_string(text).with_status_code(code))
                .map_err(Into::into)
        }
        "/api/t3/import" => {
            let name = cfg
                .peers
                .iter()
                .find(|p| p.id == client)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| client.clone());
            let res = import(&cfg, &client, &name, req.as_reader(), log);
            match res {
                Ok(r) => {
                    crate::audit::record(&client, "t3", &format!("thread {} ({})", r.title, r.cwd));
                    log(format!("t3: thread '{}' from {name} → {}", r.title, r.cwd));
                    req.respond(Response::from_string(serde_json::to_string(&r)?))
                        .map_err(Into::into)
                }
                Err(e) => {
                    log(format!("t3: import from {name} failed: {e:#}"));
                    req.respond(Response::from_string(format!("{e:#}\n")).with_status_code(400))
                        .map_err(Into::into)
                }
            }
        }
        _ => req
            .respond(Response::from_string("not found\n").with_status_code(404))
            .map_err(Into::into),
    }
}

/// Path rewriting from the sending device to this one, longest prefix first.
struct Paths(Vec<(String, String)>);

impl Paths {
    fn new(mut pairs: Vec<(String, String)>) -> Self {
        pairs.retain(|(a, b)| !a.is_empty() && a != b);
        pairs.sort_by_key(|(a, _)| std::cmp::Reverse(a.len()));
        pairs.dedup_by(|x, y| x.0 == y.0);
        Paths(pairs)
    }

    fn map(&self, s: &str) -> String {
        // Replace each match once, longest prefix first, without rewriting
        // what an earlier pair already produced.
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        'outer: while !rest.is_empty() {
            for (a, b) in &self.0 {
                if rest.starts_with(a.as_str()) {
                    let next = rest[a.len()..].chars().next();
                    // Only whole path components: /home/x must not match /home/xy.
                    if next.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.')
                        || a.ends_with('/')
                    {
                        out.push_str(b);
                        rest = &rest[a.len()..];
                        continue 'outer;
                    }
                }
            }
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
        out
    }

    fn apply(&self, v: &mut Value) {
        if let Value::String(s) = v
            && self.0.iter().any(|(a, _)| s.contains(a.as_str()))
        {
            *s = self.map(s);
        }
    }
}

/// `/home/a/x` with home `/home/a` → `<this home>/x`; elsewhere unchanged.
fn rebase_home(p: &str, from_home: &str) -> PathBuf {
    match Path::new(p).strip_prefix(from_home) {
        Ok(rel) => home().join(rel),
        Err(_) => PathBuf::from(p),
    }
}

fn project_id_of(t: &Table) -> Option<String> {
    let i = t.columns.iter().position(|c| c == "project_id")?;
    t.rows.first()?.get(i)?.as_str().map(str::to_string)
}

/// The project here: one T3 Code already has for the same repository, else
/// the same place below the home folder.
fn find_project(c: &Connection, b: &Bundle) -> Result<(Option<String>, PathBuf)> {
    let mut st = c.prepare(
        "SELECT project_id, workspace_root FROM projection_projects WHERE deleted_at IS NULL",
    )?;
    let known = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let want = b.origin.as_deref().map(normalize_url);
    let base = Path::new(&b.project_root)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mapped = rebase_home(&b.project_root, &b.home);
    if let Some((id, root)) = known.iter().find(|(_, root)| Path::new(root) == mapped) {
        return Ok((Some(id.clone()), PathBuf::from(root)));
    }
    if let Some(w) = &want
        && let Some((id, root)) = known.iter().find(|(_, root)| {
            origin_url(Path::new(root))
                .map(|u| normalize_url(&u))
                .as_ref()
                == Some(w)
        })
    {
        return Ok((Some(id.clone()), PathBuf::from(root)));
    }
    if let Some((id, root)) = known
        .iter()
        .find(|(id, _)| project_id_of(&b.project).as_deref() == Some(id.as_str()))
    {
        return Ok((Some(id.clone()), PathBuf::from(root)));
    }
    if want.is_none()
        && let Some((id, root)) = known.iter().find(|(_, root)| {
            Path::new(root)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                == Some(base.clone())
        })
    {
        return Ok((Some(id.clone()), PathBuf::from(root)));
    }
    Ok((None, rebase_home(&b.project_root, &b.home)))
}

fn import(
    cfg: &Config,
    peer_id: &str,
    peer_name: &str,
    body: &mut dyn Read,
    log: &dyn Fn(String),
) -> Result<Imported> {
    let mut body = BufReader::with_capacity(256 * 1024, body);
    let mut line = Vec::new();
    (&mut body)
        .take(512 * 1024 * 1024)
        .read_until(b'\n', &mut line)?;
    let b: Bundle = serde_json::from_slice(&line).map_err(|e| anyhow!("invalid request: {e}"))?;
    if b.format != FORMAT {
        bail!("this device runs a different devcmd version – update both (devcmd update --all)");
    }
    let mut notes = Vec::new();

    // Everything sent lands in a staging folder first.
    let stage = t3_home()
        .join("userdata")
        .join(format!(".devcmd-import-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage)?;
    let _cleanup = Cleanup(stage.clone());
    let mut received = Vec::new();
    while let Some((name, exec, size)) = build::read_entry_header(&mut body)? {
        build::extract_entry(&mut body, &stage, &name, exec, size)?;
        received.push(name);
    }

    let c = open_ro()?;
    // Project and repository.
    let (project_id, root) = find_project(&c, &b)?;
    let workdir = match &b.worktree {
        Some(w) => rebase_home(w, &b.home),
        None => root.clone(),
    };
    if let Some(h) = &b.handoff {
        let mut h = h.clone();
        let peer = cfg
            .peers
            .iter()
            .find(|p| p.id == peer_id)
            .ok_or_else(|| anyhow!("not paired"))?;
        h.from = peer.slug.clone();
        h.from_name = peer_name.to_string();
        if !root.join(".git").exists() {
            if root.exists()
                && fs::read_dir(&root)
                    .map(|mut r| r.next().is_some())
                    .unwrap_or(true)
            {
                bail!(
                    "{} exists here but is no git repository – move it away first",
                    root.display()
                );
            }
            log(format!("t3: cloning {} → {}", h.repo, root.display()));
            fs::create_dir_all(root.parent().unwrap_or(&root))?;
            handoff::clone_for(cfg, &h, &root)?;
            notes.push(format!("Cloned the repository to {}", root.display()));
        }
        if workdir != root && !workdir.exists() {
            fs::create_dir_all(workdir.parent().unwrap_or(&workdir))?;
            git::run(
                &root,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "--detach",
                    &path_str(&workdir),
                ],
            )?;
        }
        let refspecs: Vec<String> = b
            .checkpoint_refs
            .iter()
            .map(|r| format!("+{r}:{r}"))
            .collect();
        let refspecs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
        let at_head = git::run(&workdir, &["rev-parse", "HEAD"])
            .map(|s| s.trim() == h.head)
            .unwrap_or(false)
            && git::run(&workdir, &["status", "--porcelain"])
                .map(|s| s.trim().is_empty())
                .unwrap_or(false)
            && h.files == 0;
        if !at_head {
            let dirty = git::run(&workdir, &["status", "--porcelain"])
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if dirty {
                git::run(
                    &workdir,
                    &[
                        "stash",
                        "push",
                        "--include-untracked",
                        "--quiet",
                        "-m",
                        &format!("devcmd t3 move: before '{}'", b.title),
                    ],
                )?;
                notes.push(format!(
                    "Uncommitted changes in {} were stashed first (git stash list)",
                    workdir.display()
                ));
            }
            handoff::restore(cfg, &workdir, &h, None, &refspecs).map_err(|e| {
                e.context(format!("restoring the repository in {}", workdir.display()))
            })?;
        }
        if h.files > 0 {
            notes.push(format!("{} uncommitted file(s) restored", h.files));
        }
    } else if !workdir.exists() {
        notes.push(format!(
            "{} does not exist here – copy the project there to work in it",
            workdir.display()
        ));
    }

    let paths = Paths::new(vec![
        (b.worktree.clone().unwrap_or_default(), path_str(&workdir)),
        (b.project_root.clone(), path_str(&root)),
        (b.home.clone(), path_str(&home())),
    ]);
    let src_project = project_id_of(&b.project).unwrap_or_default();

    // Files: transcripts under this device's folder for the working directory.
    let mut files = 0;
    let claude_dir = claude_home()
        .join("projects")
        .join(claude_slug(&path_str(&workdir)));
    for name in &received {
        let src = stage.join(name);
        let dest = if let Some(rest) = name.strip_prefix("claude/") {
            claude_dir.join(rest)
        } else if let Some(rest) = name.strip_prefix("codex/") {
            codex_home().join(rest)
        } else if let Some(rest) = name.strip_prefix("attachments/") {
            t3_home().join("userdata").join("attachments").join(rest)
        } else {
            continue;
        };
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        if name.ends_with(".jsonl") || name.ends_with(".json") {
            // Paths inside the transcript (tool calls, cwd) as they are here.
            let text = fs::read_to_string(&src).unwrap_or_default();
            if !text.is_empty() {
                fs::write(&dest, paths.map(&text))?;
                files += 1;
                continue;
            }
        }
        if fs::rename(&src, &dest).is_err() {
            fs::copy(&src, &dest)?;
        }
        files += 1;
    }

    let sessions = received
        .iter()
        .filter(|n| {
            (n.starts_with("claude/") && n.matches('/').count() == 1 && n.ends_with(".jsonl"))
                || n.starts_with("codex/")
        })
        .count();
    if !b.full {
        match official_import(&c, &root, project_id.as_deref(), &b, sessions, log) {
            Ok(thread_id) => {
                return Ok(Imported {
                    thread_id,
                    title: b.title,
                    project_root: path_str(&root),
                    cwd: path_str(&workdir),
                    threads: 1,
                    rows: 0,
                    files,
                    restarted: false,
                    imported: true,
                    notes,
                });
            }
            Err(why) => {
                if !why.is_empty() {
                    log(format!("t3: copying the thread 1:1 – {why}"));
                    notes.push(format!("Copied 1:1 – {why}"));
                }
            }
        }
    }
    // A project T3 Code may just have added for it.
    let (project_id, root) = match project_id {
        Some(id) => (Some(id), root),
        None => find_project(&c, &b)?,
    };
    let target_project = project_id.clone().unwrap_or_else(|| src_project.clone());
    drop(c);
    let c = open_rw()?;
    let here = max_migration(&c);
    if here < b.migration {
        bail!("T3 Code here is older than on {peer_name} – update T3 Code here first");
    }
    // Every column sent must exist here.
    for t in b.tables.iter().chain(std::iter::once(&b.project)) {
        if t.rows.is_empty() {
            continue;
        }
        if !has_table(&c, &t.name) {
            bail!(
                "T3 Code here does not know {} – update T3 Code here first",
                t.name
            );
        }
        let cols: HashSet<String> = columns(&c, &t.name)?.into_iter().collect();
        if let Some(missing) = t.columns.iter().find(|x| !cols.contains(*x)) {
            bail!(
                "T3 Code here does not know {}.{missing} – update T3 Code here first",
                t.name
            );
        }
    }

    // Stop T3 Code while its data changes (when it is idle), then write.
    let restart = if b.restart {
        Restart::prepare(&c, &b.threads, &cfg.device_name())
    } else {
        Restart::Skip(String::new())
    };
    if let Restart::Skip(why) = &restart
        && !why.is_empty()
    {
        notes.push(why.clone());
    }
    let stopped = match &restart {
        Restart::App(app) => app.stop(log),
        _ => false,
    };

    let mut rows = 0;
    let res = (|| -> Result<()> {
        let tx = c.unchecked_transaction()?;
        // Again: replace what an earlier move brought.
        let marks = vec!["?"; b.threads.len()].join(",");
        let ids: Vec<&dyn rusqlite::ToSql> = b
            .threads
            .iter()
            .map(|s| s as &dyn rusqlite::ToSql)
            .collect();
        for t in b.tables.iter().rev() {
            if t.name == TRANSFERS {
                let both: Vec<&dyn rusqlite::ToSql> =
                    ids.iter().chain(ids.iter()).copied().collect();
                tx.execute(&format!("DELETE FROM {} WHERE source_thread_id IN ({marks}) OR target_thread_id IN ({marks})", t.name), both.as_slice())?;
            } else {
                tx.execute(
                    &format!("DELETE FROM {} WHERE thread_id IN ({marks})", t.name),
                    ids.as_slice(),
                )?;
            }
        }
        if project_id.is_none() {
            let mut p = b.project.clone();
            for row in &mut p.rows {
                for (i, col) in p.columns.iter().enumerate() {
                    if col == "workspace_root" {
                        row[i] = Value::String(path_str(&root));
                    } else if col == "tracked_folders_json" || col == "favicon_path" {
                        paths.apply(&mut row[i]);
                    }
                }
            }
            insert(&tx, &p, "INSERT OR IGNORE")?;
        }
        for t in &b.tables {
            let mut t = t.clone();
            for row in &mut t.rows {
                for (i, col) in t.columns.iter().enumerate() {
                    let v = &mut row[i];
                    if col == "project_id" && v.as_str() == Some(src_project.as_str()) {
                        *v = Value::String(target_project.clone());
                        continue;
                    }
                    if col == "payload_json"
                        && src_project != target_project
                        && let Some(s) = v.as_str()
                    {
                        *v = Value::String(s.replace(
                            &format!("\"projectId\":\"{src_project}\""),
                            &format!("\"projectId\":\"{target_project}\""),
                        ));
                    }
                    paths.apply(v);
                }
            }
            rows += insert(&tx, &t, "INSERT OR REPLACE")?;
        }
        tx.commit()?;
        Ok(())
    })();
    let restarted = match &restart {
        Restart::App(app) if stopped => app.start(log),
        Restart::Service(cmd) => {
            res.is_ok() && {
                let ok = std::process::Command::new(&cmd[0])
                    .args(&cmd[1..])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if !ok {
                    notes.push(format!(
                        "Restart T3 Code on {} to see the thread.",
                        cfg.device_name()
                    ));
                }
                ok
            }
        }
        _ => false,
    };
    res?;
    if !restarted && !matches!(restart, Restart::Skip(_)) {
        notes.push(format!(
            "Restart T3 Code on {} to see the thread.",
            cfg.device_name()
        ));
    }
    if b.claude_sessions.is_empty() && !received.iter().any(|n| n.starts_with("codex/")) {
        notes.push("No provider transcript came along – the agent continues from the thread's messages only.".into());
    }
    Ok(Imported {
        thread_id: b.thread_id,
        title: b.title,
        project_root: path_str(&root),
        cwd: path_str(&workdir),
        threads: b.threads.len(),
        rows,
        files,
        restarted,
        imported: false,
        notes,
    })
}

// ------------------------------------------------------------------ T3 Code's own session import

/// What the running T3 Code server wrote about itself (`server-runtime.json`),
/// when its process lives.
fn runtime() -> Option<Value> {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(t3_home().join("userdata").join("server-runtime.json")).ok()?,
    )
    .ok()?;
    alive(v["pid"].as_u64()? as u32).then_some(v)
}

/// The running T3 Code server here: its origin (`http://127.0.0.1:3773`).
pub(crate) fn running_server() -> Option<String> {
    runtime()?["origin"].as_str().map(str::to_string)
}

/// How to run T3 Code's `t3` command here: the launcher it installs, `t3` on
/// the PATH, or the server inside the app (as the launcher does).
fn t3_command() -> Option<(PathBuf, Vec<String>)> {
    let launcher = t3_home()
        .join("bin")
        .join(if cfg!(windows) { "t3.cmd" } else { "t3" });
    if launcher.exists() {
        return Some((launcher, Vec::new()));
    }
    if let Some(p) = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join("t3"))
            .find(|p| p.is_file())
    }) {
        return Some((p, Vec::new()));
    }
    // The app's bundled server, run by its Electron as Node.
    let mut apps: Vec<(PathBuf, PathBuf)> = Vec::new();
    if cfg!(target_os = "macos") {
        for dir in [PathBuf::from("/Applications"), home().join("Applications")] {
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("T3 Code") && name.ends_with(".app") {
                    let app = e.path();
                    let exe = app
                        .join("Contents/MacOS")
                        .join(name.trim_end_matches(".app"));
                    apps.push((
                        exe,
                        app.join("Contents/Resources/app.asar/apps/server/dist/bin.mjs"),
                    ));
                }
            }
        }
    } else {
        for e in fs::read_dir("/opt").into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("T3 Code") {
                apps.push((
                    e.path().join("t3code"),
                    e.path().join("resources/app.asar/apps/server/dist/bin.mjs"),
                ));
            }
        }
    }
    apps.into_iter()
        .find(|(exe, _)| exe.exists())
        .map(|(exe, script)| (exe, vec![path_str(&script)]))
}

/// Runs T3 Code's `t3` command.
fn t3_cmd(args: &[&str]) -> Result<String> {
    let (exe, pre) = t3_command().ok_or_else(|| anyhow!("T3 Code's t3 command was not found"))?;
    let mut cmd = std::process::Command::new(&exe);
    if !pre.is_empty() {
        cmd.env("ELECTRON_RUN_AS_NODE", "1");
    }
    let out = cmd
        .args(&pre)
        .args(args)
        .env("T3CODE_HOME", t3_home())
        .current_dir(home())
        .output()?;
    if !out.status.success() {
        bail!(
            "t3 {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// A minimal HTTP/1.1 request to the local T3 Code server (JSON body).
fn local_http(
    method: &str,
    host: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> Result<(u16, String)> {
    let mut s = std::net::TcpStream::connect(host)?;
    s.set_read_timeout(Some(Duration::from_secs(30)))?;
    let auth = bearer
        .map(|b| format!("Authorization: Bearer {b}\r\n"))
        .unwrap_or_default();
    let body = body.unwrap_or_default();
    let kind = if body.is_empty() {
        ""
    } else {
        "Content-Type: application/json\r\n"
    };
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{auth}{kind}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:")
            && l.to_ascii_lowercase().contains("chunked")
    });
    let body = if chunked {
        let mut out = String::new();
        let mut rest = body;
        while let Some((size, tail)) = rest.split_once("\r\n") {
            let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
            if n == 0 || tail.len() < n {
                break;
            }
            out.push_str(&tail[..n]);
            rest = tail[n..].trim_start_matches("\r\n");
        }
        out
    } else {
        body.to_string()
    };
    Ok((status, body))
}

/// `http://127.0.0.1:3773` → `127.0.0.1:3773`.
fn host_of(origin: &str) -> String {
    origin
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

/// An owner session for T3 Code's API here, issued by its `t3` command.
fn session_token(label: &str) -> Result<String> {
    let issued = t3_cmd(&[
        "auth",
        "session",
        "issue",
        "--token-only",
        "--ttl",
        "10m",
        "--label",
        label,
    ])?;
    Ok(issued
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .ok_or_else(|| anyhow!("t3 issued no token"))?
        .to_string())
}

/// The running T3 Code's own description (`environmentId`, `label`, `capabilities`).
pub(crate) fn descriptor(origin: &str) -> Result<Value> {
    let (status, body) = local_http(
        "GET",
        &host_of(origin),
        "/.well-known/t3/environment",
        None,
        None,
    )?;
    if status != 200 {
        bail!("T3 Code did not describe itself ({status})");
    }
    Ok(serde_json::from_str(&body)?)
}

/// A one-time pairing code with which another T3 Code links to this one at
/// `access` (what *Link* → pairing code in T3 Code's settings issues).
pub(crate) fn link_code(origin: &str, access: &str) -> Result<String> {
    let token = session_token("devcmd t3 link")?;
    let body =
        json!({ "label": "devcmd t3 link", "access": access, "purpose": "peer-link" }).to_string();
    let (status, text) = local_http(
        "POST",
        &host_of(origin),
        "/api/auth/pairing-token",
        Some(&token),
        Some(&body),
    )?;
    if status != 200 {
        bail!(
            "T3 Code issued no pairing code ({status}): {}",
            text.trim().chars().take(300).collect::<String>()
        );
    }
    let v: Value = serde_json::from_str(&text)?;
    if v["purpose"].as_str() != Some("peer-link") {
        bail!("this T3 Code version issues no link pairing codes – update it");
    }
    v["credential"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("T3 Code sent no pairing code"))
}

/// A one-time ticket for T3 Code's WebSocket at `origin` (here), with an
/// owner session the local `t3` command issues.
pub(crate) fn ws_ticket(origin: &str) -> Result<String> {
    let token = session_token("devcmd")?;
    let (status, body) = local_http(
        "POST",
        &host_of(origin),
        "/api/auth/websocket-ticket",
        Some(&token),
        None,
    )?;
    if status != 200 {
        bail!("T3 Code refused the session ({status}): {}", body.trim());
    }
    let ticket: Value = serde_json::from_str(&body)?;
    ticket["ticket"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("T3 Code sent no ticket"))
}

/// The readable part of a failed RPC's cause (`{"_tag":"Fail","error":{"message":…}}`).
pub(crate) fn cause_message(v: &Value) -> Option<String> {
    match v {
        Value::Object(o) => o
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| o.values().find_map(cause_message)),
        Value::Array(a) => a.iter().find_map(cause_message),
        _ => None,
    }
}

/// Calls on T3 Code's WebSocket RPC (JSON, as its own clients do), with an
/// owner session the local `t3` command issues.
pub(crate) struct Rpc {
    ws: tungstenite::WebSocket<std::net::TcpStream>,
    next: u64,
}

impl Rpc {
    pub(crate) fn connect(origin: &str) -> Result<Rpc> {
        let host = host_of(origin);
        if origin.starts_with("https://") {
            bail!("T3 Code serves https here – not supported");
        }
        let ticket = ws_ticket(origin)?;
        let stream = std::net::TcpStream::connect(&host)?;
        stream.set_read_timeout(Some(Duration::from_secs(300)))?;
        let url = format!("ws://{host}/ws?orchestrationProtocol=2&wsTicket={ticket}");
        let (ws, _) = tungstenite::client(url.as_str(), stream)
            .map_err(|e| anyhow!("connecting to T3 Code: {e}"))?;
        Ok(Rpc { ws, next: 0 })
    }

    pub(crate) fn call(&mut self, tag: &str, payload: Value) -> Result<Value> {
        use tungstenite::Message;
        let id = self.next.to_string();
        self.next += 1;
        let req =
            json!({ "_tag": "Request", "id": id, "tag": tag, "payload": payload, "headers": [] });
        self.ws.send(Message::text(req.to_string()))?;
        loop {
            let msg = self
                .ws
                .read()
                .map_err(|e| anyhow!("T3 Code closed the connection: {e}"))?;
            let Message::Text(text) = msg else { continue };
            let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            match v["_tag"].as_str() {
                Some("Ping") => self
                    .ws
                    .send(Message::text(json!({ "_tag": "Pong" }).to_string()))?,
                Some("Exit") if v["requestId"].as_str() == Some(id.as_str()) => {
                    let exit = &v["exit"];
                    if exit["_tag"] == "Success" {
                        return Ok(exit["value"].clone());
                    }
                    let cause = cause_message(&exit["cause"])
                        .unwrap_or_else(|| exit["cause"].to_string().chars().take(400).collect());
                    bail!("T3 Code: {tag} failed: {cause}");
                }
                _ => {}
            }
        }
    }
}

impl Rpc {
    /// Sends one orchestration command (as T3 Code's own client does).
    fn dispatch(&mut self, mut command: Value) -> Result<Value> {
        command["commandId"] = json!(format!("devcmd-{}", random_hex()));
        self.call("orchestration.dispatchCommand", command)
    }
}

fn random_hex() -> String {
    let mut b = [0u8; 12];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Imports the transcripts that came along through T3 Code's own session
/// import: the thread resumes the agent's session with its full context, and
/// T3 Code shows it right away. `Err` holds why not (empty: nothing to say).
fn official_import(
    c: &Connection,
    root: &Path,
    project_id: Option<&str>,
    b: &Bundle,
    sessions: usize,
    log: &dyn Fn(String),
) -> std::result::Result<String, String> {
    if sessions == 0 {
        return Err("no Claude Code or Codex transcript came along".into());
    }
    // Not running: copying is safe now, and T3 Code shows it when it starts.
    let Some(origin) = running_server() else {
        return Err(String::new());
    };
    let root_s = path_str(root);
    let project = match project_id {
        Some(id) => id.to_string(),
        None => {
            log(format!("t3: adding project {root_s}"));
            t3_cmd(&["project", "add", &root_s]).map_err(|e| format!("{e:#}"))?;
            c.query_row("SELECT project_id FROM projection_projects WHERE workspace_root = ?1 AND deleted_at IS NULL", [&root_s], |r| r.get::<_, String>(0))
                .map_err(|_| "T3 Code did not add the project".to_string())?
        }
    };
    let mut rpc = Rpc::connect(&origin).map_err(|e| format!("{e:#}"))?;
    let scan = rpc
        .call("agentSessions.scan", json!({}))
        .map_err(|e| format!("{e:#}"))?;
    let count = scan["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["projectId"].as_str() == Some(project.as_str()))
        .and_then(|c| c["threadCount"].as_u64())
        .unwrap_or(0) as usize;
    // Sessions T3 Code imported before (an earlier move into this project) count, but don't come again.
    let before = imported_before(c, &project, &b.claude_sessions);
    if count > sessions + before {
        return Err(format!(
            "T3 Code's session import would also bring in {} other recent session(s) of this project",
            count - sessions - before
        ));
    }
    let res = rpc
        .call(
            "agentSessions.import",
            json!({ "projectId": project, "expectedWorkspaceRoot": root_s }),
        )
        .map_err(|e| format!("{e:#}"))?;
    log(format!("t3: session import: {res}"));
    // The thread T3 Code made for the main session.
    let found = b
        .claude_sessions
        .iter()
        .find_map(|sid| c.query_row("SELECT thread_id FROM orchestration_v2_projection_threads WHERE thread_id LIKE 'import:%:' || ?1 AND deleted_at IS NULL", [sid], |r| r.get::<_, String>(0)).ok());
    let id = match found {
        Some(id) => id,
        None => c
            .query_row("SELECT thread_id FROM orchestration_v2_projection_threads WHERE thread_id LIKE 'import:%' ORDER BY created_at DESC LIMIT 1", [], |r| r.get(0))
            .map_err(|_| "T3 Code did not import the session".to_string())?,
    };
    // T3 Code names an imported thread after its first message and files it
    // under Settled; a moved thread keeps its title and is active.
    if !b.title.trim().is_empty()
        && let Err(e) = rpc.dispatch(
            json!({ "type": "thread.metadata.update", "threadId": id, "title": b.title.trim() }),
        )
    {
        log(format!("t3: keeping the title: {e:#}"));
    }
    // Moved away from here before: the import finds it in the archive.
    let archived = c.query_row("SELECT archived_at IS NOT NULL FROM orchestration_v2_projection_threads WHERE thread_id = ?1", [&id], |r| r.get::<_, bool>(0)).unwrap_or(false);
    if archived && let Err(e) = rpc.dispatch(json!({ "type": "thread.unarchive", "threadId": id }))
    {
        log(format!("t3: restoring the thread from the archive: {e:#}"));
    }
    if let Err(e) =
        rpc.dispatch(json!({ "type": "thread.unsettle", "threadId": id, "reason": "user" }))
    {
        log(format!("t3: moving the thread to Active: {e:#}"));
    }
    Ok(id)
}

/// Threads of `project` T3 Code's session import made (and that are still
/// there), except those of `sessions`.
fn imported_before(c: &Connection, project: &str, sessions: &[String]) -> usize {
    let Ok(mut st) = c.prepare("SELECT thread_id FROM orchestration_v2_projection_threads WHERE project_id = ?1 AND thread_id LIKE 'import:%' AND deleted_at IS NULL AND archived_at IS NULL") else { return 0 };
    let ids: Vec<String> = st
        .query_map([project], |r| r.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default();
    ids.iter()
        .filter(|id| !sessions.iter().any(|s| id.ends_with(&format!(":{s}"))))
        .count()
}

/// Whether an agent is working in `thread` here (a run that is not done:
/// queued, starting, running or waiting for an answer).
fn thread_busy(c: &Connection, thread: &str) -> bool {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE thread_id = ?1 AND status IN ('queued', 'preparing', 'starting', 'running', 'waiting'))",
        [thread],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Archives the moved thread here – in T3 Code it can be restored from the
/// archive. While its agent still works (the move ran inside it), a detached
/// `devcmd t3 archive-when-idle` does it once that run ends.
fn archive_moved(thread: &str) -> Result<&'static str> {
    if running_server().is_none() {
        bail!("T3 Code is not running here");
    }
    let busy = open_ro().map(|c| thread_busy(&c, thread)).unwrap_or(false);
    if !busy {
        archive_now(thread)?;
        return Ok("archived");
    }
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["t3", "archive-when-idle", thread])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own session: it outlives the agent's tool call that ran the move.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    cmd.spawn().context("starting the archiver")?;
    Ok("archived once its agent's current answer is done")
}

fn archive_now(thread: &str) -> Result<()> {
    let origin = running_server().ok_or_else(|| anyhow!("T3 Code is not running here"))?;
    Rpc::connect(&origin)?.dispatch(json!({ "type": "thread.archive", "threadId": thread }))?;
    Ok(())
}

/// `devcmd t3 archive-when-idle`: waits until `thread`'s run ended (at most
/// two hours), then archives it.
pub fn archive_when_idle(thread: &str) -> Result<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2 * 3600);
    // A moment for the agent to finish its answer after the move returned.
    std::thread::sleep(Duration::from_secs(3));
    if !wait_idle(
        || open_ro().map(|c| thread_busy(&c, thread)).unwrap_or(true),
        Duration::from_secs(3),
        deadline,
    ) {
        return Ok(());
    }
    // The run just ended: let T3 Code settle it first.
    std::thread::sleep(Duration::from_secs(2));
    archive_now(thread)
}

/// Polls `busy` every `poll` until it says no (true) or `deadline` passes (false).
fn wait_idle(busy: impl Fn() -> bool, poll: Duration, deadline: std::time::Instant) -> bool {
    while std::time::Instant::now() < deadline {
        if !busy() {
            return true;
        }
        std::thread::sleep(poll);
    }
    false
}

fn insert(tx: &Connection, t: &Table, verb: &str) -> Result<usize> {
    if t.rows.is_empty() {
        return Ok(0);
    }
    let sql = format!(
        "{verb} INTO {} ({}) VALUES ({})",
        t.name,
        t.columns.join(","),
        vec!["?"; t.columns.len()].join(",")
    );
    let mut st = tx.prepare(&sql)?;
    let mut n = 0;
    for row in &t.rows {
        let vals: Vec<Sql> = row.iter().map(to_sql).collect();
        n += st.execute(rusqlite::params_from_iter(vals.iter()))?;
    }
    Ok(n)
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ------------------------------------------------------------------ restarting T3 Code

enum Restart {
    /// Not restarted (with the reason to tell, if any).
    Skip(String),
    /// The desktop app runs the server.
    App(DesktopApp),
    /// The background service runs it: this command restarts it.
    Service(Vec<String>),
}

struct DesktopApp {
    /// The app's main process and the server process.
    main: u32,
    server: u32,
    /// How to start it again.
    #[cfg(target_os = "macos")]
    bundle: PathBuf,
    #[cfg(not(target_os = "macos"))]
    exe: PathBuf,
    #[cfg(not(target_os = "macos"))]
    env: Vec<(String, String)>,
}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn term(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn parent_of(pid: u32) -> Option<u32> {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn command_of(pid: u32) -> String {
    std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

impl Restart {
    /// How T3 Code runs here, and whether it may be restarted now.
    fn prepare(c: &Connection, moved: &[String], here: &str) -> Restart {
        let runtime = fs::read_to_string(t3_home().join("userdata").join("server-runtime.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok());
        let Some(pid) = runtime
            .as_ref()
            .and_then(|v| v["pid"].as_u64())
            .map(|p| p as u32)
            .filter(|p| alive(*p))
        else {
            // Not running: it reads the thread when it starts.
            return Restart::Skip(format!(
                "T3 Code is not running on {here} – the thread is there when you open it."
            ));
        };
        // Busy with another thread: don't interrupt that.
        let busy: Vec<String> = c
            .prepare("SELECT DISTINCT thread_id FROM orchestration_v2_projection_runs WHERE status = 'running'")
            .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|t| !moved.contains(t))
            .collect();
        if !busy.is_empty() {
            return Restart::Skip(format!(
                "T3 Code on {here} is busy (an agent is working) – restart it there once it is done to see the thread."
            ));
        }
        let parent = parent_of(pid).unwrap_or(1);
        let parent_cmd = command_of(parent);
        let is_app =
            parent > 1 && (parent_cmd.contains("T3 Code") || parent_cmd.contains("t3code"));
        if is_app {
            #[cfg(target_os = "macos")]
            {
                let exe = parent_cmd
                    .split(".app/")
                    .next()
                    .map(|s| format!("{s}.app"))
                    .unwrap_or_default();
                if exe.ends_with(".app") {
                    return Restart::App(DesktopApp {
                        main: parent,
                        server: pid,
                        bundle: PathBuf::from(exe),
                    });
                }
            }
            #[cfg(target_os = "linux")]
            {
                let exe = fs::read_link(format!("/proc/{parent}/exe")).unwrap_or_default();
                let env: Vec<(String, String)> = fs::read(format!("/proc/{parent}/environ"))
                    .unwrap_or_default()
                    .split(|b| *b == 0)
                    .filter_map(|kv| {
                        String::from_utf8_lossy(kv)
                            .split_once('=')
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                    })
                    .collect();
                if exe.exists() && !env.is_empty() {
                    return Restart::App(DesktopApp {
                        main: parent,
                        server: pid,
                        exe,
                        env,
                    });
                }
            }
            return Restart::Skip(format!("Restart T3 Code on {here} to see the thread."));
        }
        // The background service (`t3 up`).
        let t3 = t3_home().join("bin").join("t3");
        let service = if cfg!(target_os = "macos") {
            home().join("Library/LaunchAgents/com.t3tools.t3code.service.plist")
        } else {
            dirs::config_dir()
                .unwrap_or_default()
                .join("systemd/user/t3code.service")
        };
        if t3.exists() && service.exists() {
            return Restart::Service(vec![path_str(&t3), "service".into(), "restart".into()]);
        }
        Restart::Skip(format!("Restart T3 Code on {here} to see the thread."))
    }
}

impl DesktopApp {
    fn wait_gone(&self, secs: u64) -> bool {
        for _ in 0..secs * 10 {
            if !alive(self.main) && !alive(self.server) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn stop(&self, log: &dyn Fn(String)) -> bool {
        log("t3: quitting T3 Code".into());
        #[cfg(target_os = "macos")]
        {
            let name = self
                .bundle
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let _ = std::process::Command::new("osascript")
                .args([
                    "-e",
                    &format!("tell application \"{}\" to quit", name.replace('"', "")),
                ])
                .status();
        }
        if !cfg!(target_os = "macos") {
            term(self.main);
        }
        if self.wait_gone(20) {
            return true;
        }
        term(self.server);
        term(self.main);
        self.wait_gone(10)
    }

    fn start(&self, log: &dyn Fn(String)) -> bool {
        log("t3: starting T3 Code again".into());
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&self.bundle)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(not(target_os = "macos"))]
        {
            use std::process::Stdio;
            let mut cmd = std::process::Command::new(&self.exe);
            cmd.env_clear()
                .envs(self.env.iter().cloned())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .current_dir(home());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                unsafe {
                    cmd.pre_exec(|| {
                        libc::setsid();
                        Ok(())
                    });
                }
            }
            cmd.spawn().is_ok()
        }
    }
}

/// The port T3 Code's server listens on here, when it runs.
pub fn server_port() -> Option<u16> {
    let origin = running_server()?;
    origin
        .rsplit(':')
        .next()?
        .trim_end_matches('/')
        .parse()
        .ok()
}

// ------------------------------------------------------------------ restart (certificates)

/// `2026-12-19T10:30:46.673Z` → milliseconds since 1970 (UTC only).
pub(crate) fn parse_iso_ms(s: &str) -> Option<u64> {
    let (date, time) = s.trim().trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':').map(|x| x.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next()??);
    let ms: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + hh) * 60 + mm) * 60 * 1000 + ss * 1000 + ms).ok()
}

/// When the running T3 Code server started (ms since 1970).
pub fn server_started() -> Option<u64> {
    parse_iso_ms(runtime()?["startedAt"].as_str()?)
}

/// Whether the running T3 Code server started before the trusted certificates
/// (`t3-trusted.pem`) last changed: its Node reads them only at start. `None`:
/// T3 Code is not running here.
pub fn restart_needed() -> Option<bool> {
    let started = server_started()?;
    let changed = fs::metadata(crate::t3proxy::bundle_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Some(changed.is_some_and(|c| c.as_millis() as u64 > started))
}

/// What [`restart_now`] did.
#[derive(Debug, PartialEq)]
pub enum Restarted {
    Yes,
    NotRunning,
    /// An agent is working: not restarted.
    Busy,
    /// devcmd can't restart it (not the desktop app or T3 Code's service), or it did not come back.
    No(String),
}

fn any_busy(c: &Connection) -> bool {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs WHERE status = 'running')",
        [],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Restarts T3 Code here (the desktop app or its service) – only while no
/// agent works – and waits until its server answers again.
pub fn restart_now(log: &dyn Fn(String)) -> Restarted {
    let Some(before) = server_started() else {
        return Restarted::NotRunning;
    };
    let Ok(c) = open_ro() else {
        return Restarted::No("T3 Code's data is not readable".into());
    };
    if any_busy(&c) {
        return Restarted::Busy;
    }
    let here = Config::load().map(|c| c.device_name()).unwrap_or_default();
    let restart = Restart::prepare(&c, &[], &here);
    drop(c);
    match restart {
        Restart::App(app) => {
            if !app.stop(log) {
                return Restarted::No("T3 Code did not quit".into());
            }
            if !app.start(log) {
                return Restarted::No("T3 Code did not start again – open it".into());
            }
        }
        Restart::Service(cmd) => {
            log("t3: restarting T3 Code's service".into());
            if !std::process::Command::new(&cmd[0])
                .args(&cmd[1..])
                .status()
                .is_ok_and(|s| s.success())
            {
                return Restarted::No(format!("{} failed", cmd.join(" ")));
            }
        }
        Restart::Skip(_) => {
            return Restarted::No(
                "this T3 Code is neither the desktop app nor its service – restart it yourself"
                    .into(),
            );
        }
    }
    // Up again: a new server that answers.
    for _ in 0..180 {
        std::thread::sleep(Duration::from_millis(500));
        if server_started().is_some_and(|s| s != before)
            && let Some(origin) = running_server()
            && std::net::TcpStream::connect(host_of(&origin)).is_ok()
        {
            return Restarted::Yes;
        }
    }
    Restarted::No("T3 Code did not come back within 90 seconds".into())
}

/// After trust changed: says whether T3 Code must restart, and restarts it when
/// `yes` or confirmed at the terminal. `true`: T3 Code uses the certificates now
/// (or is not running and will when it starts).
pub fn offer_restart(yes: bool) -> bool {
    use std::io::IsTerminal;
    if restart_needed() != Some(true) {
        return true;
    }
    println!(
        "\x1b[33m!\x1b[0m T3 Code here started before the certificates changed – its server reads them only when it starts."
    );
    let go = yes || {
        std::io::stdin().is_terminal() && {
            print!("  Restart T3 Code now? [y/N] ");
            let _ = std::io::stdout().flush();
            let mut a = String::new();
            std::io::stdin().read_line(&mut a).is_ok() && matches!(a.trim(), "y" | "Y" | "yes")
        }
    };
    if !go {
        println!("  Restart it: devcmd t3 restart (or --when-idle: once no agent is working).");
        return false;
    }
    match restart_now(&|m| println!("  \x1b[2m{m}\x1b[0m")) {
        Restarted::Yes | Restarted::NotRunning => {
            println!("\x1b[32m✓\x1b[0m T3 Code restarted");
            true
        }
        Restarted::Busy => {
            println!(
                "  An agent is working in T3 Code – devcmd t3 restart --when-idle restarts it once all are done."
            );
            false
        }
        Restarted::No(why) => {
            println!("  Not restarted: {why}.");
            false
        }
    }
}

/// `devcmd t3 restart [--when-idle]`; `--auto on|off` sets whether the
/// background service may restart T3 Code by itself after a certificate changed.
pub fn restart(when_idle: bool, wait: bool, auto: Option<bool>) -> Result<()> {
    if let Some(on) = auto {
        let mut cfg = Config::load_raw()?;
        cfg.t3.auto_restart = on;
        cfg.save()?;
        println!(
            "\x1b[32m✓\x1b[0m {}",
            if on {
                "The background service restarts T3 Code by itself when a trusted certificate changed and no agent is working."
            } else {
                "The background service only tells you when T3 Code needs a restart."
            }
        );
        return Ok(());
    }
    let log = |m: String| println!("  \x1b[2m{m}\x1b[0m");
    let deadline = std::time::Instant::now() + Duration::from_secs(12 * 3600);
    loop {
        match restart_now(&log) {
            Restarted::Yes => {
                println!("\x1b[32m✓\x1b[0m T3 Code restarted");
                return Ok(());
            }
            Restarted::NotRunning => {
                println!("T3 Code is not running here.");
                return Ok(());
            }
            Restarted::No(why) => bail!("{why}"),
            Restarted::Busy if !when_idle => bail!(
                "an agent is working in T3 Code – devcmd t3 restart --when-idle restarts it once all are done"
            ),
            Restarted::Busy if !wait => {
                // In the background: this may run inside one of those agents.
                let mut cmd = std::process::Command::new(std::env::current_exe()?);
                cmd.args(["t3", "restart", "--when-idle", "--wait"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                #[cfg(unix)]
                {
                    use std::os::unix::process::CommandExt;
                    // SAFETY: setsid is async-signal-safe.
                    unsafe {
                        cmd.pre_exec(|| {
                            libc::setsid();
                            Ok(())
                        });
                    }
                }
                cmd.spawn()
                    .context("starting the restart in the background")?;
                println!("T3 Code restarts once no agent is working.");
                return Ok(());
            }
            Restarted::Busy if std::time::Instant::now() > deadline => {
                bail!("agents kept working for 12 hours – not restarted")
            }
            Restarted::Busy => std::thread::sleep(Duration::from_secs(5)),
        }
    }
}

// ------------------------------------------------------------------ CLI

/// Threads here (`None`, "local") or on a paired device.
pub fn list_threads(on: Option<&str>) -> Result<Vec<ThreadInfo>> {
    match on.filter(|s| !s.is_empty() && *s != "local") {
        None => threads(),
        Some(spec) => {
            let (cfg, peer) = paired(spec)?;
            remote_threads(&cfg, &peer)
        }
    }
}

pub fn list(on: Option<&str>) -> Result<()> {
    let list = list_threads(on)?;
    if list.is_empty() {
        println!("No T3 Code threads.");
        return Ok(());
    }
    let current = std::env::var("T3CODE_THREAD_ID").unwrap_or_default();
    let by_project: BTreeMap<&str, Vec<&ThreadInfo>> =
        list.iter().fold(BTreeMap::new(), |mut m, t| {
            m.entry(t.project.as_str()).or_default().push(t);
            m
        });
    for (project, ts) in by_project {
        println!(
            "\x1b[1m{}\x1b[0m",
            if project.is_empty() {
                "(no project)"
            } else {
                project
            }
        );
        for t in ts {
            let mark = if t.id == current {
                "\x1b[32m●\x1b[0m"
            } else if t.running {
                "\x1b[33m◐\x1b[0m"
            } else {
                " "
            };
            println!(
                "  {mark} {}  {:<50}  \x1b[2m{}  {}\x1b[0m",
                short(&t.id),
                t.title,
                t.provider,
                t.updated.get(..16).unwrap_or(&t.updated).replace('T', " ")
            );
        }
    }
    println!(
        "\x1b[2m● this thread  ◐ an agent is working · move one: devcmd t3 move <id|title> --to <device> · fetch one: devcmd t3 pull <id|title> --from <device>\x1b[0m"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_urls() {
        assert_eq!(
            claude_slug("/home/a/Projects/devcmd"),
            "-home-a-Projects-devcmd"
        );
        assert_eq!(
            claude_slug("/home/a/.t3/worktrees/x_y"),
            "-home-a--t3-worktrees-x-y"
        );
        assert_eq!(normalize_url("git@github.com:A/b.git"), "github.com/a/b");
        assert_eq!(normalize_url("https://github.com/a/b/"), "github.com/a/b");
    }

    #[test]
    fn path_mapping() {
        let p = Paths::new(vec![
            (
                "/home/a/.t3/worktrees/p/t1".into(),
                "/Users/a/.t3/worktrees/p/t1".into(),
            ),
            ("/home/a/Projects/p".into(), "/Users/a/Code/p".into()),
            ("/home/a".into(), "/Users/a".into()),
        ]);
        assert_eq!(
            p.map("cd /home/a/Projects/p/src && ls /home/a/x"),
            "cd /Users/a/Code/p/src && ls /Users/a/x"
        );
        assert_eq!(p.map("/home/ab/y"), "/home/ab/y");
        assert_eq!(
            p.map("\"cwd\":\"/home/a/.t3/worktrees/p/t1\""),
            "\"cwd\":\"/Users/a/.t3/worktrees/p/t1\""
        );
        assert_eq!(p.map("/home/a/Projects/pq"), "/Users/a/Projects/pq");
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso_ms("2026-01-01T00:00:01.5Z"),
            Some(20_454 * 86_400_000 + 1500)
        );
        assert_eq!(
            parse_iso_ms("2000-03-01T12:00:00Z"),
            Some((11_017 * 24 + 12) * 3_600_000)
        );
        assert_eq!(parse_iso_ms("nonsense"), None);
    }

    #[test]
    fn rpc_causes() {
        let cause = json!({ "_tag": "Fail", "error": { "_tag": "PeerLinkError", "reason": "unreachable", "message": "x did not answer." } });
        assert_eq!(cause_message(&cause).as_deref(), Some("x did not answer."));
        assert_eq!(cause_message(&json!([{ "a": 1 }])), None);
    }

    #[test]
    fn rows_roundtrip() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE t (thread_id TEXT, n INTEGER, f REAL, b BLOB, x TEXT); INSERT INTO t VALUES ('a', 1, 1.5, x'0102', NULL), ('b', 2, 0, x'', 'z');").unwrap();
        let t = select(&c, "t", "thread_id IN {ids}", &["a".into()]).unwrap();
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0][1], json!(1));
        c.execute("DELETE FROM t", []).unwrap();
        insert(&c, &t, "INSERT").unwrap();
        let (n, b): (i64, Vec<u8>) = c
            .query_row("SELECT n, b FROM t", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((n, b), (1, vec![1, 2]));
    }

    fn info(id: &str, project_id: &str, project: &str, root: &str) -> ThreadInfo {
        ThreadInfo {
            id: id.into(),
            title: format!("thread {id}"),
            project: project.into(),
            provider: String::new(),
            updated: String::new(),
            running: false,
            cwd: root.into(),
            project_id: project_id.into(),
            project_root: root.into(),
        }
    }

    #[test]
    fn projects() {
        // Newest first, as `threads()` lists them.
        let list = vec![
            info("c3", "p1", "devcmd", "/h/devcmd"),
            info("b2", "p2", "Website", "/h/web"),
            info("a1", "p1", "devcmd", "/h/devcmd"),
        ];
        assert_eq!(pick_project(&list, "devcmd", None, false).unwrap().0, "p1");
        assert_eq!(pick_project(&list, "/h/web/", None, false).unwrap().0, "p2");
        assert_eq!(pick_project(&list, "web", None, false).unwrap().0, "p2");
        assert_eq!(pick_project(&list, "", Some("b2"), false).unwrap().0, "p2");
        assert!(pick_project(&list, "", None, false).is_err());
        assert!(pick_project(&list, "nothing", None, false).is_err());
        let ids: Vec<String> = project_threads(&list, "p1")
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, ["a1", "c3"]);
    }

    #[test]
    fn imported_sessions() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, project_id TEXT, deleted_at TEXT, archived_at TEXT);
             INSERT INTO orchestration_v2_projection_threads VALUES ('import:claude:s1', 'p', NULL, NULL), ('import:claude:s2', 'p', NULL, NULL),
               ('import:claude:s3', 'p', NULL, '2026'), ('import:claude:s4', 'q', NULL, NULL), ('plain', 'p', NULL, NULL);",
        )
        .unwrap();
        assert_eq!(imported_before(&c, "p", &[]), 2);
        assert_eq!(imported_before(&c, "p", &["s2".into()]), 1);
    }

    /// The deferred archive (`archive-when-idle`): it waits while the thread
    /// has a running run, and goes on once that run ended.
    #[test]
    fn archive_waits_for_the_run() {
        let dir = std::env::temp_dir().join(format!("devcmd-t3-busy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db = dir.join("state.sqlite");
        let c = Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE orchestration_v2_projection_runs (run_id TEXT, thread_id TEXT, status TEXT);
             INSERT INTO orchestration_v2_projection_runs VALUES ('r0', 't', 'completed'), ('r1', 't', 'running'), ('r2', 'other', 'running');",
        )
        .unwrap();
        assert!(thread_busy(&c, "t"));
        assert!(!thread_busy(&c, "idle"));
        c.execute("INSERT INTO orchestration_v2_projection_runs VALUES ('r3', 'w', 'waiting'), ('r4', 'd', 'cancelled')", []).unwrap();
        assert!(thread_busy(&c, "w"));
        assert!(!thread_busy(&c, "d"));
        let ro = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        // Still running at the deadline: no archive.
        let soon = std::time::Instant::now() + Duration::from_millis(200);
        assert!(!wait_idle(
            || thread_busy(&ro, "t"),
            Duration::from_millis(20),
            soon
        ));
        // The run ends meanwhile: archived after it, not before.
        let start = std::time::Instant::now();
        let ender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            c.execute("UPDATE orchestration_v2_projection_runs SET status = 'completed' WHERE run_id = 'r1'", []).unwrap();
        });
        assert!(wait_idle(
            || thread_busy(&ro, "t"),
            Duration::from_millis(20),
            start + Duration::from_secs(10)
        ));
        assert!(start.elapsed() >= Duration::from_millis(300));
        assert!(thread_busy(&ro, "other"));
        ender.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
