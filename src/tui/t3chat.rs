//! T3 chat tool: T3 Code itself, here or on a paired device – threads by
//! project with their state (running, waiting for an answer, unread), a
//! thread's conversation streamed live (Markdown, code blocks, tool calls and
//! diffs collapsed, plans), a message box, and the thread's actions: stop,
//! answer approvals and questions, settle, archive, rename, model, open its
//! worktree in the Git tools, move or pull it, copy the last answer.
//!
//! The connection (`crate::t3client::Client`) runs on its own thread and
//! reconnects by itself; its events arrive as `JobResult::Tool` closures.

use std::collections::HashSet;
use std::path::PathBuf;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph};
use serde_json::{Value, json};

use super::form::Form;
use super::*;
use crate::t3client::{self as tc, Activity, Client, Event, Part, Shell, ThreadRow, ThreadView};
use crate::tui::theme::{
    self as th, ACCENT, GREEN, MANTLE, MAUVE, OVERLAY, PEACH, RED, TEAL, TEXT, YELLOW,
};
use crate::tui::ui;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// Project id, title.
    Project(String, String),
    Thread(Box<ThreadRow>),
}

/// The connection's state.
#[derive(Debug, Clone, Default)]
pub enum Link {
    #[default]
    Off,
    Connecting,
    Up(tc::Info),
    Down(String),
}

/// A new thread waiting for its first message.
#[derive(Debug, Clone)]
pub struct Draft {
    pub project: String,
    pub project_title: String,
    pub model: Value,
    pub title: String,
}

#[derive(Default)]
pub struct ChatState {
    /// The thread list.
    pub pane: Pane,
    /// The open thread's entries (selection = the entry `⏎` expands).
    pub conv: Pane,
    /// Device whose T3 Code this is (slug; "" = this device).
    pub on: String,
    client: Option<Client>,
    /// Bumped per connection: events of an earlier one are dropped.
    generation: u64,
    pub link: Link,
    pub shell: Shell,
    pub rows: Vec<Row>,
    /// Archived threads are listed too.
    pub archived: bool,
    /// The thread shown (id), with its conversation.
    pub open: Option<String>,
    pub view: ThreadView,
    /// Entries (turn item ids) shown in full.
    pub expanded: HashSet<String>,
    pub input: Option<Editor>,
    pub typing: bool,
    pub draft: Option<Draft>,
    /// `server.getConfig` (providers, models, defaults).
    config: Option<Value>,
    /// A thread to open once the list is there (`devcmd t3 chat <thread>`).
    pending_open: Option<String>,
    /// First line of the conversation shown at the last draw.
    scroll: usize,
    sending: bool,
}

impl ChatState {
    /// Something moves: tick fast.
    pub fn live(&self) -> bool {
        self.client.is_some()
            && (matches!(self.link, Link::Connecting)
                || self.sending
                || (self.open.is_some() && self.view.active_run().is_some()))
    }

    fn thread(&self, id: &str) -> Option<ThreadRow> {
        self.shell.thread(id)
    }
}

/// Threads grouped by project (projects in T3 Code's order, threads newest first).
pub fn rows(shell: &Shell, archived: bool) -> Vec<Row> {
    let threads = shell.threads(archived);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in &shell.projects {
        seen.insert(p.id.clone());
        out.push(Row::Project(p.id.clone(), p.title.clone()));
        out.extend(
            threads
                .iter()
                .filter(|t| t.project_id == p.id)
                .map(|t| Row::Thread(Box::new(t.clone()))),
        );
    }
    let orphans: Vec<&ThreadRow> = threads
        .iter()
        .filter(|t| !seen.contains(&t.project_id))
        .collect();
    if !orphans.is_empty() {
        out.push(Row::Project(String::new(), "(no project)".into()));
        out.extend(
            orphans
                .into_iter()
                .map(|t| Row::Thread(Box::new(t.clone()))),
        );
    }
    out
}

impl App {
    /// (Re)connects to T3 Code on `t3chat.on`.
    fn chat_connect(&mut self) {
        let st = &mut self.t3chat;
        st.generation += 1;
        let generation = st.generation;
        let tx = self.tx.clone();
        let client = Client::start(&st.on, move |ev| {
            let _ = tx.send((
                "t3 chat".into(),
                JobResult::Tool(Box::new(move |app: &mut App| on_event(app, generation, ev))),
            ));
        });
        client.subscribe("shell", "orchestration.subscribeShell", json!({}));
        if let Some(id) = &st.open {
            client.subscribe(
                "thread",
                "orchestration.subscribeThread",
                tc::subscribe_thread(id),
            );
        }
        st.client = Some(client);
        st.link = Link::Connecting;
        st.config = None;
    }

    fn chat_rows(&mut self) {
        let sel = self
            .t3chat
            .rows
            .get(self.t3chat.pane.selected())
            .map(row_key);
        self.t3chat.rows = rows(&self.t3chat.shell, self.t3chat.archived);
        self.t3chat.pane.set_len(self.t3chat.rows.len());
        match sel.and_then(|k| self.t3chat.rows.iter().position(|r| row_key(r) == k)) {
            Some(i) => self.t3chat.pane.select(i),
            None if matches!(self.t3chat.rows.first(), Some(Row::Project(..)))
                && self.t3chat.pane.selected() == 0 =>
            {
                self.t3chat.pane.select(1)
            }
            None => {}
        }
        if self.tab == Tab::T3Chat && self.t3chat.open.is_none() {
            self.reload_detail(true);
        }
    }

    fn chat_selected(&self) -> Option<ThreadRow> {
        match self.t3chat.rows.get(self.t3chat.pane.selected())? {
            Row::Thread(t) => Some((**t).clone()),
            Row::Project(..) => None,
        }
    }

    /// The thread an action is for: the open one, else the selected one.
    fn chat_target(&mut self) -> Option<ThreadRow> {
        let t = match &self.t3chat.open {
            Some(id) => self.t3chat.thread(id),
            None => self.chat_selected(),
        };
        if t.is_none() {
            self.toast(Level::Info, "Select a thread");
        }
        t
    }

    /// Shows `id`'s conversation.
    fn chat_open(&mut self, id: &str) {
        let st = &mut self.t3chat;
        st.open = Some(id.to_string());
        st.view = ThreadView::default();
        st.expanded.clear();
        st.conv = Pane::default();
        st.draft = None;
        st.scroll = 0;
        if st.input.is_none() {
            st.input = Some(new_input());
        }
        if let Some(c) = &st.client {
            c.subscribe(
                "thread",
                "orchestration.subscribeThread",
                tc::subscribe_thread(id),
            );
            c.dispatch(tc::visit(id), Box::new(|_| {}));
        }
        self.focus = Focus::List;
    }

    fn chat_close(&mut self) {
        let st = &mut self.t3chat;
        let was = st.open.take();
        st.draft = None;
        st.typing = false;
        st.view = ThreadView::default();
        if let Some(c) = &st.client {
            c.unsubscribe("thread");
        }
        self.chat_rows();
        // Back in the list on the thread just left.
        if let Some(i) = was.and_then(|id| {
            self.t3chat
                .rows
                .iter()
                .position(|r| matches!(r, Row::Thread(t) if t.id == id))
        }) {
            self.t3chat.pane.select(i);
            self.reload_detail(true);
        }
    }

    /// A command for T3 Code; `ok` is toasted when it went through.
    fn chat_dispatch(&mut self, command: Value, ok: &'static str) {
        let Some(c) = &self.t3chat.client else {
            return self.toast(Level::Error, "Not connected to T3 Code");
        };
        let tx = self.tx.clone();
        c.dispatch(
            command,
            Box::new(move |r| {
                let _ = tx.send((
                    "t3 chat".into(),
                    JobResult::Tool(Box::new(move |app: &mut App| match r {
                        Ok(_) if !ok.is_empty() => app.toast(Level::Success, ok),
                        Ok(_) => {}
                        Err(e) => app.toast(Level::Error, e),
                    })),
                ));
            }),
        );
    }

    /// A call whose answer `then` gets on the UI thread.
    fn chat_call(
        &mut self,
        tag: &str,
        payload: Value,
        then: impl FnOnce(&mut App, Result<Value, String>) + Send + 'static,
    ) {
        let Some(c) = &self.t3chat.client else {
            return self.toast(Level::Error, "Not connected to T3 Code");
        };
        let tx = self.tx.clone();
        c.call(
            tag,
            payload,
            Box::new(move |r| {
                let _ = tx.send((
                    "t3 chat".into(),
                    JobResult::Tool(Box::new(move |app: &mut App| then(app, r))),
                ));
            }),
        );
    }

    /// Archived threads: the shell stream leaves them out, T3 Code sends them on request.
    fn chat_load_archived(&mut self) {
        self.chat_call(
            "orchestration.getArchivedShellSnapshot",
            json!({}),
            |app, r| match r {
                Ok(snap) => {
                    app.t3chat.shell.set_archived(&snap);
                    app.chat_rows();
                }
                Err(e) => app.toast(Level::Error, format!("Archived threads: {e}")),
            },
        );
    }

    /// Runs `then` with T3 Code's configuration (providers, models), loading it once.
    fn chat_with_config(&mut self, then: impl FnOnce(&mut App, Value) + Send + 'static) {
        if let Some(c) = self.t3chat.config.clone() {
            return then(self, c);
        }
        self.chat_call("server.getConfig", json!({}), move |app, r| match r {
            Ok(c) => {
                app.t3chat.config = Some(c.clone());
                then(app, c);
            }
            Err(e) => app.toast(Level::Error, format!("T3 Code's providers: {e}")),
        });
    }

    /// Asks for a model (T3 Code's enabled providers); `current` first.
    fn chat_pick_model(
        &mut self,
        title: &str,
        current: Option<Value>,
        then: impl FnOnce(&mut App, Value) + Send + 'static,
    ) {
        let title = title.to_string();
        self.chat_with_config(move |app, cfg| {
            let mut items = Vec::new();
            let cur = current.as_ref().map(|m| {
                (
                    m["instanceId"].as_str().unwrap_or_default().to_string(),
                    m["model"].as_str().unwrap_or_default().to_string(),
                )
            });
            for p in tc::providers(&cfg) {
                for (slug, name, default) in &p.models {
                    let sel = json!({ "instanceId": p.instance, "model": slug });
                    let mut detail = format!("{} · {slug}", p.name);
                    if *default {
                        detail.push_str(" · default");
                    }
                    if p.status != "ready" && !p.status.is_empty() {
                        detail.push_str(&format!(" · provider {}", p.status));
                    }
                    let item = PickItem::new(name.clone(), detail, sel.to_string());
                    if cur.as_ref() == Some(&(p.instance.clone(), slug.clone())) {
                        items.insert(0, item);
                    } else {
                        items.push(item);
                    }
                }
            }
            if items.is_empty() {
                return app.toast(
                    Level::Error,
                    "T3 Code reports no enabled provider with models",
                );
            }
            app.ask_pick(&title, items, move |app, v| {
                if let Ok(m) = serde_json::from_str::<Value>(&v) {
                    then(app, m);
                }
            });
        });
    }

    /// `n`: a new thread in the selected thread's project.
    fn chat_new(&mut self) {
        let project = match &self.t3chat.open {
            Some(id) => self.t3chat.thread(id).map(|t| t.project_id),
            None => match self.t3chat.rows.get(self.t3chat.pane.selected()) {
                Some(Row::Project(id, _)) => Some(id.clone()),
                Some(Row::Thread(t)) => Some(t.project_id.clone()),
                None => None,
            },
        };
        let go = |app: &mut App, pid: String| {
            let Some(p) = app.t3chat.shell.project(&pid).cloned() else {
                return app.toast(Level::Info, "T3 Code has no such project");
            };
            app.chat_with_config(move |app, cfg| {
                let default = tc::default_model(&cfg, Some(&p));
                app.chat_pick_model(
                    &format!("New thread in {} – model", p.title),
                    default,
                    move |app, model| {
                        app.ask_text(
                            "Title (optional)",
                            "empty: T3 Code names it from the first message",
                            "",
                            move |app, title| {
                                let st = &mut app.t3chat;
                                st.open = None;
                                st.view = ThreadView::default();
                                st.expanded.clear();
                                st.conv = Pane::default();
                                if let Some(c) = &st.client {
                                    c.unsubscribe("thread");
                                }
                                st.draft = Some(Draft {
                                    project: p.id.clone(),
                                    project_title: p.title.clone(),
                                    model,
                                    title,
                                });
                                st.input = Some(new_input());
                                st.typing = true;
                            },
                        );
                    },
                );
            });
        };
        match project.filter(|p| !p.is_empty()) {
            Some(pid) => go(self, pid),
            None => {
                let items: Vec<PickItem> = self
                    .t3chat
                    .shell
                    .projects
                    .iter()
                    .map(|p| PickItem::new(p.title.clone(), p.root.clone(), p.id.clone()))
                    .collect();
                if items.is_empty() {
                    return self.toast(Level::Info, "T3 Code has no projects – add one in T3 Code");
                }
                self.ask_pick("New thread in …", items, go);
            }
        }
    }

    /// Sends the message box: to the open thread, or as a new thread's first message.
    fn chat_send(&mut self) {
        let Some(text) = self.t3chat.input.as_ref().map(Editor::text) else {
            return;
        };
        if text.trim().is_empty() {
            return self.toast(Level::Info, "Write a message first");
        }
        if self.t3chat.client.is_none() || !matches!(self.t3chat.link, Link::Up(_)) {
            return self.toast(
                Level::Error,
                "Not connected to T3 Code – the message stays here",
            );
        }
        let body = text.trim_end().to_string();
        // A failed send puts the text back.
        let restore = move |app: &mut App, e: String| {
            app.t3chat.sending = false;
            if let Some(ed) = app.t3chat.input.as_mut().filter(|ed| ed.is_empty()) {
                ed.set_text(&text);
            }
            app.toast(Level::Error, e);
        };
        if let Some(e) = self.t3chat.input.as_mut() {
            e.set_text("");
        }
        self.t3chat.sending = true;
        if let Some(d) = self.t3chat.draft.clone() {
            let runtime = self
                .t3chat
                .config
                .as_ref()
                .map(tc::default_runtime_mode)
                .unwrap_or_else(|| "full-access".into());
            self.chat_call(
                "orchestration.launchThread",
                tc::launch(&d.project, &d.title, &d.model, &runtime, &body),
                move |app, r| match r {
                    Ok(v) => {
                        app.t3chat.sending = false;
                        app.t3chat.typing = false;
                        app.toast(
                            Level::Success,
                            format!("Thread started in {}", d.project_title),
                        );
                        app.chat_open(v["threadId"].as_str().unwrap_or_default());
                    }
                    Err(e) => restore(app, e),
                },
            );
        } else if let Some(id) = self.t3chat.open.clone() {
            self.chat_call(
                "orchestration.dispatchCommand",
                tc::command(tc::message(&id, &body)),
                move |app, r| match r {
                    Ok(_) => {
                        app.t3chat.sending = false;
                        // Follow the answer.
                        let n = app.t3chat.conv.len;
                        app.t3chat.conv.select(n.saturating_sub(1));
                    }
                    Err(e) => restore(app, e),
                },
            );
        }
    }

    /// `a`: answers the pending approval or question.
    fn chat_answer(&mut self) {
        let Some(id) = self.t3chat.open.clone() else {
            return self.toast(Level::Info, "Open the thread first (⏎)");
        };
        let pending = self.t3chat.view.pending();
        match pending.len() {
            0 => self.toast(Level::Info, "Nothing waits for an answer"),
            1 => self.chat_answer_one(id, pending[0].clone()),
            _ => {
                let items = pending
                    .iter()
                    .map(|r| {
                        PickItem::new(ui::truncate(&r.prompt, 70), r.kind.clone(), r.id.clone())
                    })
                    .collect();
                self.ask_pick("Answer …", items, move |app, rid| {
                    if let Some(r) = pending.into_iter().find(|r| r.id == rid) {
                        app.chat_answer_one(id, r);
                    }
                });
            }
        }
    }

    fn chat_answer_one(&mut self, thread: String, req: tc::Request) {
        if req.is_question() {
            return self.chat_questions(thread, req, 0, serde_json::Map::new());
        }
        let mut items: Vec<PickItem> = req
            .decisions()
            .into_iter()
            .map(|(d, label)| PickItem::new(label, d.clone(), d))
            .collect();
        items.push(PickItem::new("Cancel the turn", "cancel", "cancel"));
        let title = format!(
            "{} – {}",
            if req.kind.is_empty() {
                "Approval"
            } else {
                req.kind.as_str()
            },
            ui::truncate(&req.prompt, 60)
        );
        self.ask_pick(&title, items, move |app, decision| {
            app.chat_dispatch(tc::approve(&thread, &req.id, &decision), "Answered")
        });
    }

    /// Asks question `i` of `req`, then the next; sends all answers at the end.
    fn chat_questions(
        &mut self,
        thread: String,
        req: tc::Request,
        i: usize,
        answers: serde_json::Map<String, Value>,
    ) {
        let Some(q) = req.questions.get(i).cloned() else {
            return self.chat_dispatch(tc::answer(&thread, &req.id, answers), "Answered");
        };
        let title = if q.header.is_empty() {
            ui::truncate(&q.text, 70)
        } else {
            format!("{} – {}", q.header, ui::truncate(&q.text, 60))
        };
        let next =
            move |app: &mut App, answer: Value, mut answers: serde_json::Map<String, Value>| {
                answers.insert(q.id.clone(), answer);
                app.chat_questions(thread, req, i + 1, answers);
            };
        if q.options.is_empty() || q.multi {
            let hint = if q.multi {
                format!(
                    "numbers of the options, comma-separated: {}",
                    q.options
                        .iter()
                        .enumerate()
                        .map(|(n, o)| format!("{} {}", n + 1, o.0))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            } else {
                q.text.clone()
            };
            let opts = q.options.clone();
            let multi = q.multi;
            return self.ask_text(&title, &hint, "", move |app, text| {
                let answer = if multi {
                    let picked: Vec<Value> = text
                        .split([',', ' '])
                        .filter_map(|n| n.trim().parse::<usize>().ok())
                        .filter_map(|n| opts.get(n.wrapping_sub(1)))
                        .map(|o| json!(o.1))
                        .collect();
                    if picked.is_empty() && !text.trim().is_empty() {
                        json!(text.trim())
                    } else {
                        Value::Array(picked)
                    }
                } else {
                    json!(text)
                };
                next(app, answer, answers)
            });
        }
        let mut items: Vec<PickItem> = q
            .options
            .iter()
            .map(|(label, value, desc)| PickItem::new(label.clone(), desc.clone(), value.clone()))
            .collect();
        if q.custom {
            items.push(PickItem::new(
                "Other answer …",
                "type your own",
                "\u{0}custom",
            ));
        }
        self.ask_pick(&title, items, move |app, v| {
            if v == "\u{0}custom" {
                let t = q.text.clone();
                app.ask_text("Your answer", &t, "", move |app, text| {
                    next(app, json!(text), answers)
                });
            } else {
                next(app, json!(v), answers);
            }
        });
    }

    fn chat_settle(&mut self) {
        let Some(t) = self.chat_target() else { return };
        if t.settled {
            self.chat_dispatch(
                tc::thread_cmd("thread.unsettle", &t.id),
                "Back in the active threads",
            );
        } else {
            self.chat_dispatch(tc::thread_cmd("thread.settle", &t.id), "Settled");
        }
    }

    fn chat_archive(&mut self) {
        let Some(t) = self.chat_target() else { return };
        if t.archived {
            return self.chat_dispatch(
                tc::thread_cmd("thread.unarchive", &t.id),
                "Restored from the archive",
            );
        }
        let id = t.id.clone();
        self.ask_yes("Archive the thread", &format!("Archive “{}”? T3 Code can restore it from its archive (here: v shows archived threads).", t.title), false, move |app| {
            if app.t3chat.open.as_deref() == Some(id.as_str()) {
                app.chat_close();
            }
            app.chat_dispatch(tc::thread_cmd("thread.archive", &id), "Archived");
        });
    }

    fn chat_rename(&mut self) {
        let Some(t) = self.chat_target() else { return };
        self.ask_text(
            "Rename the thread",
            "",
            &t.title.clone(),
            move |app, title| {
                if !title.trim().is_empty() {
                    app.chat_dispatch(tc::rename(&t.id, title.trim()), "Renamed");
                }
            },
        );
    }

    fn chat_stop(&mut self) {
        let Some(t) = self.chat_target() else { return };
        if !matches!(t.activity, Activity::Running(_) | Activity::Waiting(_))
            && self.t3chat.view.active_run().is_none()
        {
            return self.toast(Level::Info, "No agent works in this thread");
        }
        let id = t.id.clone();
        self.ask_yes(
            "Stop the agent",
            &format!("Stop the run in “{}”?", t.title),
            true,
            move |app| app.chat_dispatch(tc::thread_cmd("thread.stop", &id), "Stopping"),
        );
    }

    fn chat_model(&mut self) {
        let Some(t) = self.chat_target() else { return };
        let current = json!({ "instanceId": t.provider, "model": t.model });
        self.chat_pick_model("Model for this thread", Some(current), move |app, m| app.chat_dispatch(json!({ "type": "thread.model-selection.set", "threadId": t.id, "modelSelection": m }), "Model changed"));
    }

    /// `p`: the thread's runtime mode (how much the agent may do unasked).
    fn chat_mode(&mut self) {
        let Some(t) = self.chat_target() else { return };
        let items = tc::RUNTIME_MODES
            .iter()
            .map(|(m, label)| {
                PickItem::new(
                    *label,
                    if *m == t.runtime_mode { "current" } else { "" },
                    *m,
                )
            })
            .collect();
        self.ask_pick("Runtime mode", items, move |app, mode| {
            app.chat_dispatch(
                json!({ "type": "thread.runtime-mode.set", "threadId": t.id, "runtimeMode": mode }),
                "Runtime mode changed",
            )
        });
    }

    /// `w`: the thread's worktree (or its project's folder) in the Git tools.
    fn chat_worktree(&mut self) {
        let Some(t) = self.chat_target() else { return };
        if !self.t3chat.on.is_empty() {
            return self.toast(
                Level::Info,
                "The thread is on another device – pull it here first (m)",
            );
        }
        let dir = t
            .worktree
            .clone()
            .or_else(|| {
                self.t3chat
                    .shell
                    .project(&t.project_id)
                    .map(|p| p.root.clone())
            })
            .filter(|d| !d.is_empty());
        match dir.map(PathBuf::from).filter(|d| d.is_dir()) {
            Some(d) => match crate::git::repo_root(&d) {
                Ok(root) => self.switch_repo(root),
                Err(_) => self.toast(Level::Info, format!("{} is no git repository", d.display())),
            },
            None => self.toast(Level::Info, "The thread's folder is not on this device"),
        }
    }

    /// `m`: move the thread to a device (here) or pull it here (on a device).
    fn chat_transfer(&mut self) {
        let Some(t) = self.chat_target() else { return };
        if self.t3chat.on.is_empty() {
            let items = self.device_items(&[]);
            if items.is_empty() {
                return self.toast(Level::Info, "Pair a device first (Devices tab, p)");
            }
            self.ask_pick("Move the thread to …", items, move |app, dev| {
                let f = Form::new(&["t3", "move"])
                    .map(|f| f.set("to", &dev).set("thread", &t.id).focus("keep"));
                app.open_form(f.map(Form::danger));
            });
        } else {
            let from = self.t3chat.on.clone();
            let f = Form::new(&["t3", "pull"])
                .map(|f| f.set("from", &from).set("thread", &t.id).focus("keep"));
            self.open_form(f.map(Form::danger));
        }
    }

    fn chat_copy(&mut self) {
        match self.t3chat.view.last_answer() {
            Some(a) if self.t3chat.open.is_some() => {
                copy_to_clipboard(&a);
                self.toast(
                    Level::Success,
                    format!("Copied the last answer ({} characters)", a.chars().count()),
                );
            }
            _ => self.toast(Level::Info, "Open a thread with an answer first (⏎)"),
        }
    }

    fn chat_device(&mut self) {
        let items = self.device_items(&[("This device", "T3 Code here", "")]);
        self.ask_pick("T3 Code on …", items, |app, v| {
            let st = &mut app.t3chat;
            st.on = v;
            st.shell = Shell::default();
            st.open = None;
            st.draft = None;
            st.typing = false;
            st.view = ThreadView::default();
            st.pane = Pane::default();
            app.chat_connect();
            app.chat_rows();
        });
    }
}

fn new_input() -> Editor {
    Editor::new("", true).prose()
}

fn row_key(r: &Row) -> String {
    match r {
        Row::Project(id, _) => format!("p:{id}"),
        Row::Thread(t) => format!("t:{}", t.id),
    }
}

/// An event of the connection, on the UI thread.
fn on_event(app: &mut App, generation: u64, ev: Event) {
    if app.t3chat.generation != generation {
        return;
    }
    match ev {
        Event::Connecting => {
            if !matches!(app.t3chat.link, Link::Down(_)) {
                app.t3chat.link = Link::Connecting;
            }
        }
        Event::Connected(info) => {
            app.t3chat.link = Link::Up(info);
            app.chat_rows();
        }
        Event::Disconnected(e) => {
            app.t3chat.link = Link::Down(e);
            app.t3chat.sending = false;
            app.chat_rows();
        }
        Event::Item { key, item } if key == "shell" => {
            if app.t3chat.shell.apply(&item) {
                app.chat_rows();
            }
            // Archiving or restoring moves a thread between the lists.
            if app.t3chat.archived && item["kind"] == "thread.removed" {
                app.chat_load_archived();
            }
            if app.t3chat.shell.loaded
                && let Some(spec) = app.t3chat.pending_open.take()
            {
                match app.t3chat.shell.resolve(&spec) {
                    Ok(t) => {
                        if let Some(i) = app
                            .t3chat
                            .rows
                            .iter()
                            .position(|r| matches!(r, Row::Thread(x) if x.id == t.id))
                        {
                            app.t3chat.pane.select(i);
                        }
                        app.chat_open(&t.id);
                    }
                    Err(e) => app.show_error(&format!("{e:#}")),
                }
            }
        }
        Event::Item { key, item } if key == "thread" => {
            let st = &mut app.t3chat;
            let was_running = st.view.active_run().is_some();
            let at_end = st.conv.len == 0 || st.conv.selected() + 1 >= st.conv.len;
            if st.view.apply(&item) {
                st.conv.set_len(st.view.entries().len());
                if at_end {
                    st.conv.select(st.conv.len.saturating_sub(1));
                }
            }
            // The run ended while the thread is open: it is read.
            if was_running
                && st.view.active_run().is_none()
                && let (Some(c), Some(id)) = (&st.client, &st.open)
            {
                c.dispatch(tc::visit(id), Box::new(|_| {}));
            }
        }
        Event::Item { .. } => {}
        Event::Ended { key, error } => {
            if let Some(e) = error {
                app.toast(Level::Error, format!("T3 Code ended the {key} stream: {e}"));
            }
            // Ask again: a server restart or a removed thread.
            let st = &app.t3chat;
            if let Some(c) = &st.client {
                match key.as_str() {
                    "shell" => c.subscribe("shell", "orchestration.subscribeShell", json!({})),
                    "thread" if st.open.is_some() => c.subscribe(
                        "thread",
                        "orchestration.subscribeThread",
                        tc::subscribe_thread(st.open.as_deref().unwrap_or_default()),
                    ),
                    _ => {}
                }
            }
        }
    }
}

/// Opens the chat on `thread` of T3 Code here (`on` empty) or on a device
/// (`devcmd t3 chat`, the T3 tool's ⏎).
pub fn start(app: &mut App, thread: Option<String>, on: String) {
    let st = &mut app.t3chat;
    if st.client.is_none() || st.on != on {
        st.on = on;
        st.shell = Shell::default();
        st.open = None;
        st.client = None;
    }
    st.pending_open = thread.filter(|t| !t.is_empty());
    if app.t3chat.client.is_none() {
        app.chat_connect();
    } else if app.t3chat.shell.loaded
        && let Some(spec) = app.t3chat.pending_open.take()
    {
        match app.t3chat.shell.resolve(&spec) {
            Ok(t) => app.chat_open(&t.id),
            Err(e) => app.show_error(&format!("{e:#}")),
        }
    }
    app.set_tab(Tab::T3Chat);
}

pub fn open(app: &mut App) {
    if app.t3chat.client.is_none() {
        app.chat_connect();
    }
    app.chat_rows();
}

pub fn refresh(app: &mut App) {
    app.chat_connect();
    app.toast(Level::Info, "Reconnecting to T3 Code …");
}

/// The send key setting: `<CR>` sends (`enter`) or `<C-s>` only.
fn enter_sends(app: &App) -> bool {
    app.cfg.tui.t3_send.eq_ignore_ascii_case("enter")
}

/// Keys while writing a message.
pub fn capture(app: &mut App, key: KeyEvent) -> bool {
    if app.tab != Tab::T3Chat || !app.t3chat.typing {
        return false;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('s') if ctrl => app.chat_send(),
        KeyCode::Enter
            if enter_sends(app)
                && !alt
                && !ctrl
                && !key.modifiers.contains(KeyModifiers::SHIFT) =>
        {
            app.chat_send()
        }
        KeyCode::Char('j') if ctrl => {
            if let Some(e) = app.t3chat.input.as_mut() {
                e.handle_key(crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE));
            }
        }
        KeyCode::Enter if alt => {
            if let Some(e) = app.t3chat.input.as_mut() {
                e.handle_key(crate::tui::keys::event(KeyCode::Enter, KeyModifiers::NONE));
            }
        }
        KeyCode::Esc => {
            app.t3chat.typing = false;
            if app.t3chat.draft.is_some() && app.t3chat.input.as_ref().is_none_or(Editor::is_empty)
            {
                app.t3chat.draft = None;
            }
        }
        _ => {
            if let Some(e) = app.t3chat.input.as_mut() {
                e.handle_key(key);
            }
        }
    }
    true
}

pub fn key(app: &mut App, key: KeyEvent) {
    let conv = app.t3chat.open.is_some() || app.t3chat.draft.is_some();
    match key.code {
        KeyCode::Esc if conv => app.chat_close(),
        KeyCode::Enter if conv => {
            let entries = app.t3chat.view.entries();
            match entries.get(app.t3chat.conv.selected()) {
                Some((id, p)) if collapsible(p) => {
                    if !app.t3chat.expanded.remove(id) {
                        app.t3chat.expanded.insert(id.clone());
                    }
                }
                _ => app.t3chat.typing = true,
            }
        }
        KeyCode::Enter => match app.t3chat.rows.get(app.t3chat.pane.selected()).cloned() {
            Some(Row::Thread(t)) => app.chat_open(&t.id),
            Some(Row::Project(..)) => app.chat_new(),
            None => {}
        },
        KeyCode::Char('i') => {
            if !conv {
                match app.chat_selected() {
                    Some(t) => app.chat_open(&t.id),
                    None => return app.toast(Level::Info, "Select a thread (n starts a new one)"),
                }
            }
            app.t3chat.typing = true;
        }
        KeyCode::Char('n') => app.chat_new(),
        KeyCode::Char('x') => app.chat_stop(),
        KeyCode::Char('a') => app.chat_answer(),
        KeyCode::Char('s') => app.chat_settle(),
        KeyCode::Char('A') => app.chat_archive(),
        KeyCode::Char('r') => app.chat_rename(),
        KeyCode::Char('M') => app.chat_model(),
        KeyCode::Char('p') => app.chat_mode(),
        KeyCode::Char('w') => app.chat_worktree(),
        KeyCode::Char('m') => app.chat_transfer(),
        KeyCode::Char('y') => app.chat_copy(),
        KeyCode::Char('d') => app.chat_device(),
        KeyCode::Char('v') => {
            app.t3chat.archived = !app.t3chat.archived;
            app.chat_rows();
            if app.t3chat.archived {
                app.chat_load_archived();
            }
        }
        _ => {}
    }
}

pub fn hints(app: &App) -> Vec<Hint> {
    let st = &app.t3chat;
    if st.typing {
        return vec![
            ctrl_hint("^s", "send", 's'),
            hint("esc", "stop writing", KeyCode::Esc),
        ];
    }
    if st.open.is_some() || st.draft.is_some() {
        let mut h = vec![
            hint("i", "write", KeyCode::Char('i')),
            hint("⏎", "expand", KeyCode::Enter),
        ];
        if !st.view.pending().is_empty() {
            h.push(hint("a", "answer", KeyCode::Char('a')));
        }
        if st.view.active_run().is_some() {
            h.push(hint("x", "stop", KeyCode::Char('x')));
        }
        h.extend([
            hint("y", "copy answer", KeyCode::Char('y')),
            hint("s", "settle", KeyCode::Char('s')),
            hint("r", "rename", KeyCode::Char('r')),
            hint("M", "model", KeyCode::Char('M')),
            hint("p", "mode", KeyCode::Char('p')),
            hint("w", "worktree", KeyCode::Char('w')),
            hint(
                "m",
                if st.on.is_empty() { "move" } else { "pull" },
                KeyCode::Char('m'),
            ),
            hint("A", "archive", KeyCode::Char('A')),
            hint("esc", "threads", KeyCode::Esc),
        ]);
        return h;
    }
    vec![
        hint("⏎", "open", KeyCode::Enter),
        hint("n", "new thread", KeyCode::Char('n')),
        hint("a", "answer", KeyCode::Char('a')),
        hint("s", "settle", KeyCode::Char('s')),
        hint("A", "archive", KeyCode::Char('A')),
        hint("r", "rename", KeyCode::Char('r')),
        hint(
            "m",
            if st.on.is_empty() { "move" } else { "pull" },
            KeyCode::Char('m'),
        ),
        hint("w", "worktree", KeyCode::Char('w')),
        hint(
            "v",
            if st.archived {
                "hide archived"
            } else {
                "archived"
            },
            KeyCode::Char('v'),
        ),
        hint("d", "device", KeyCode::Char('d')),
    ]
}

// ------------------------------------------------------------------ drawing

fn activity_mark(t: &ThreadRow) -> Span<'static> {
    match &t.activity {
        Activity::Running(_) => th::State::Busy.span(),
        Activity::Waiting(_) => Span::styled("? ", th::bold(PEACH)),
        Activity::Failed => th::State::Err.span(),
        Activity::Idle if t.archived => Span::styled("▫ ", Style::new().fg(OVERLAY)),
        Activity::Idle if t.unread => th::State::Info.span(),
        Activity::Idle if t.settled => Span::styled(
            format!("{} ", th::State::Ok.glyph()),
            Style::new().fg(OVERLAY),
        ),
        Activity::Idle => Span::raw("  "),
    }
}

fn activity_text(t: &ThreadRow) -> (String, ratatui::style::Color) {
    match &t.activity {
        Activity::Running(s) => (format!("an agent works ({s})"), YELLOW),
        Activity::Waiting(w) => (
            format!(
                "waits for {}",
                if w == "approval" {
                    "an approval".to_string()
                } else {
                    format!("an answer ({w})")
                }
            ),
            PEACH,
        ),
        Activity::Failed => ("the last run failed".into(), RED),
        Activity::Idle if t.unread => ("idle · unread answer".into(), ACCENT),
        Activity::Idle => ("idle".into(), GREEN),
    }
}

/// `2026-12-19T10:30:46.673Z` → `12-19 10:30` (UTC as T3 Code stores it → local).
fn when(iso: &str) -> String {
    match tc::ms(iso) {
        Some(ms) => {
            let (d, t) = crate::util::local_datetime(ms / 1000);
            format!("{} {}", d.get(5..).unwrap_or(&d), t.get(..5).unwrap_or(&t))
        }
        None => String::new(),
    }
}

fn link_line(app: &App) -> Line<'static> {
    let place = if app.t3chat.on.is_empty() {
        "here".to_string()
    } else {
        app.device_name(&app.t3chat.on)
    };
    match &app.t3chat.link {
        Link::Off => Line::styled(" not connected ", th::subtle()),
        Link::Connecting => Line::styled(
            format!(" connecting to T3 Code {place} … "),
            th::bold(YELLOW),
        ),
        Link::Up(i) => Line::styled(
            format!(" T3 Code {} {place} ", i.version),
            Style::new().fg(OVERLAY),
        ),
        Link::Down(_) => Line::styled(
            format!(" T3 Code {place}: not connected – retrying "),
            th::bold(RED),
        ),
    }
}

pub fn detail(app: &mut App, _force: bool) {
    let mut lines = Vec::new();
    let mut title = "T3 Code".to_string();
    let field = |k: &str, v: String, c| {
        Line::from(vec![
            Span::styled(format!("{k:<10}"), th::subtle()),
            Span::styled(v, Style::new().fg(c)),
        ])
    };
    if let Link::Down(e) = &app.t3chat.link {
        lines.extend(
            e.lines()
                .map(|l| Line::styled(l.to_string(), th::bold(RED))),
        );
        lines.push(Line::styled(
            "devcmd tries again by itself · R reconnects now · d another device",
            th::subtle(),
        ));
        lines.push(Line::raw(""));
    }
    if let Some(t) = app.chat_selected() {
        title = t.title.clone();
        let project = app
            .t3chat
            .shell
            .project(&t.project_id)
            .map(|p| p.title.clone())
            .unwrap_or_default();
        let (state, color) = activity_text(&t);
        lines.push(field("state", state, color));
        lines.push(field("project", project, MAUVE));
        lines.push(field(
            "model",
            format!("{} · {}", t.provider, t.model),
            TEXT,
        ));
        lines.push(field("mode", t.runtime_mode.clone(), TEXT));
        if let Some(b) = &t.branch {
            lines.push(field("branch", b.clone(), TEAL));
        }
        if let Some(w) = &t.worktree {
            lines.push(field("worktree", w.clone(), TEXT));
        }
        lines.push(field("updated", when(&t.updated), TEXT));
        lines.push(field("id", t.id.clone(), OVERLAY));
        if t.settled || t.archived {
            lines.push(field(
                "",
                [
                    t.settled.then_some("settled"),
                    t.archived.then_some("archived"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
                OVERLAY,
            ));
        }
        if let Some(e) = &t.last_error {
            lines.push(Line::raw(""));
            lines.push(Line::styled(e.clone(), th::bold(RED)));
        }
        if !t.preview.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                t.preview.chars().take(600).collect::<String>(),
                th::text(),
            ));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "⏎ open the conversation · i write to it · n new thread in this project",
            th::subtle(),
        ));
    } else if matches!(app.t3chat.link, Link::Connecting) {
        lines.push(Line::styled("Connecting to T3 Code …", th::subtle()));
    } else if app.t3chat.shell.loaded && app.t3chat.rows.is_empty() {
        lines.push(Line::styled(
            "T3 Code has no projects yet – add one in T3 Code (or: t3 project add <folder>).",
            th::text(),
        ));
    } else if let Some(Row::Project(id, name)) = app.t3chat.rows.get(app.t3chat.pane.selected()) {
        title = name.clone();
        if let Some(p) = app.t3chat.shell.project(id) {
            lines.push(field("folder", p.root.clone(), TEXT));
        }
        lines.push(Line::styled("⏎ / n starts a new thread here", th::subtle()));
    }
    let key = format!("t3chat:{}:{}", app.t3chat.pane.selected(), title);
    let scroll = if app.detail.key == key {
        app.detail.scroll
    } else {
        0
    };
    app.detail = Detail {
        key,
        title,
        lines,
        scroll,
        height: app.detail.height,
        wrap: true,
        ..Default::default()
    };
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    if app.t3chat.open.is_some() || app.t3chat.draft.is_some() {
        app.focus = Focus::List;
        return draw_conversation(f, app, area);
    }
    let (list_area, detail_area) = ui::split(area, 50);
    let focused = app.focus == Focus::List;
    let items: Vec<ListItem> = app
        .t3chat
        .rows
        .iter()
        .map(|r| match r {
            Row::Project(_, title) => ListItem::new(Line::styled(title.clone(), th::bold(MAUVE))),
            Row::Thread(t) => {
                let style = if t.archived || t.settled {
                    th::subtle()
                } else if t.unread {
                    th::bold(TEXT)
                } else {
                    th::text()
                };
                let mut spans = vec![
                    activity_mark(t),
                    Span::styled(ui::truncate(&t.title, 52), style),
                ];
                if let Activity::Waiting(w) = &t.activity {
                    spans.push(Span::styled(format!("  {w}"), th::bold(PEACH)));
                }
                spans.push(Span::styled(
                    format!("  {}", t.model),
                    Style::new().fg(OVERLAY),
                ));
                spans.push(Span::styled(
                    format!("  {}", when(&t.updated)),
                    th::subtle(),
                ));
                ListItem::new(Line::from(spans))
            }
        })
        .collect();
    let n = app
        .t3chat
        .rows
        .iter()
        .filter(|r| matches!(r, Row::Thread(_)))
        .count();
    let what = format!(
        "T3 chat · {}",
        if app.t3chat.on.is_empty() {
            "this device".to_string()
        } else {
            app.device_name(&app.t3chat.on)
        }
    );
    let block = ui::pane_block(
        ui::title_line(
            &what,
            Some(if app.t3chat.archived {
                format!("{n} incl. archived")
            } else {
                n.to_string()
            }),
            focused,
        ),
        focused,
    )
    .title_bottom(link_line(app).right_aligned());
    let empty = match &app.t3chat.link {
        Link::Down(_) => "Not connected – see the right side",
        Link::Connecting | Link::Off => "Connecting …",
        Link::Up(_) => "No threads – n starts one",
    };
    ui::render_list(
        f,
        app,
        ListId::Tool(Tab::T3Chat),
        list_area,
        block,
        items,
        focused,
        empty,
    );
    ui::draw_detail(f, app, detail_area);
}

/// Entries that show a one-line summary until expanded.
fn collapsible(p: &Part) -> bool {
    matches!(
        p,
        Part::Tool { .. } | Part::Diff { .. } | Part::Reasoning(_)
    )
}

fn draw_conversation(f: &mut Frame, app: &mut App, area: Rect) {
    let st = &app.t3chat;
    let typing = st.typing;
    let pending = st.view.pending();
    let input_h = st.input.as_ref().map_or(1, |e| e.line_count()).clamp(1, 8) as u16 + 2;
    let banner_h = if pending.is_empty() {
        0
    } else {
        pending.len().min(3) as u16 + 2
    };
    let [conv_area, banner_area, input_area] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(banner_h),
        Constraint::Length(input_h),
    ])
    .areas(area);

    // Title: the thread and its state.
    let row = st.open.as_deref().and_then(|id| st.thread(id));
    let mut title = vec![];
    match (&st.draft, &row) {
        (Some(d), _) => {
            title.push(Span::styled(
                format!(" New thread in {} ", d.project_title),
                th::title(true),
            ));
            title.push(Span::styled(
                format!("· {} ", d.model["model"].as_str().unwrap_or_default()),
                Style::new().fg(OVERLAY),
            ));
        }
        (None, Some(t)) => {
            let (state, color) = activity_text(t);
            title.push(Span::styled(
                format!(" {} ", ui::truncate(&t.title, 50)),
                th::title(true),
            ));
            title.push(Span::styled(format!("· {} ", state), th::bold(color)));
            title.push(Span::styled(
                format!("· {} · {} ", t.model, t.runtime_mode),
                Style::new().fg(OVERLAY),
            ));
            if let Some(b) = &t.branch {
                title.push(Span::styled(format!("· ⎇ {b} "), Style::new().fg(TEAL)));
            }
            if t.worktree.is_some() {
                title.push(Span::styled("· worktree ", Style::new().fg(OVERLAY)));
            }
        }
        _ => title.push(Span::styled(" Thread ", th::title(true))),
    }
    let block =
        ui::pane_block(Line::from(title), !typing).title_bottom(link_line(app).right_aligned());
    let inner = block.inner(conv_area);
    f.render_widget(block, conv_area);

    // The conversation.
    let width = inner.width.saturating_sub(2).max(10) as usize;
    let entries = app.t3chat.view.entries();
    app.t3chat.conv.set_len(entries.len());
    let sel = app.t3chat.conv.selected();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut starts = Vec::with_capacity(entries.len());
    for (i, (id, part)) in entries.iter().enumerate() {
        starts.push(lines.len());
        let body = part_lines(part, app.t3chat.expanded.contains(id));
        let gutter = if i == sel && !typing {
            Span::styled("▌ ", th::bold(ACCENT))
        } else {
            Span::raw("  ")
        };
        for (n, l) in body.into_iter().enumerate() {
            for (k, w) in wrap(l, width).into_iter().enumerate() {
                let g = if n == 0 && k == 0 {
                    gutter.clone()
                } else if i == sel && !typing {
                    Span::styled("▏ ", Style::new().fg(OVERLAY))
                } else {
                    Span::raw("  ")
                };
                let mut spans = vec![g];
                spans.extend(w.spans);
                lines.push(Line::from(spans).style(w.style));
            }
        }
        lines.push(Line::raw(""));
    }
    if entries.is_empty() {
        let text = if app.t3chat.draft.is_some() {
            "Write the first message below – ^s starts the thread."
        } else if app.t3chat.view.loaded {
            "No messages yet – i writes one."
        } else {
            "Loading the conversation …"
        };
        lines.push(Line::styled(text, th::subtle()));
    }
    let h = inner.height as usize;
    let total = lines.len();
    let follow = sel + 1 >= entries.len();
    let mut scroll = app.t3chat.scroll.min(total.saturating_sub(1));
    if follow {
        scroll = total.saturating_sub(h);
    } else if let Some(&start) = starts.get(sel) {
        let end = starts.get(sel + 1).copied().unwrap_or(total);
        if start < scroll {
            scroll = start;
        } else if end > scroll + h {
            scroll = start.min(end.saturating_sub(h));
        }
    }
    app.t3chat.scroll = scroll;
    let shown: Vec<Line> = lines.into_iter().skip(scroll).take(h).collect();
    f.render_widget(Paragraph::new(shown), inner);

    // What waits for an answer.
    if !pending.is_empty() {
        let block = ui::pane_block(
            Line::styled(" Waiting for you · a answers ", th::bold(PEACH)),
            false,
        );
        let inner = block.inner(banner_area);
        f.render_widget(block, banner_area);
        let lines: Vec<Line> = pending
            .iter()
            .take(3)
            .map(|r| {
                Line::from(vec![
                    Span::styled(if r.is_question() { "? " } else { "! " }, th::bold(PEACH)),
                    Span::styled(
                        ui::truncate(
                            &r.prompt.replace('\n', " "),
                            inner.width.saturating_sub(4) as usize,
                        ),
                        th::text(),
                    ),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), inner);
    }

    // The message box.
    let send = if enter_sends(app) {
        "⏎ send · alt+⏎ new line"
    } else {
        "^s send · ⏎ new line"
    };
    let label = if typing {
        format!(" Message · {send} · esc ")
    } else {
        " Message · i writes ".into()
    };
    let block = ui::pane_block(Line::styled(label, th::title(typing)), typing)
        .style(Style::new().bg(MANTLE));
    let inner = block.inner(input_area);
    f.render_widget(block, input_area);
    let sending = app.t3chat.sending;
    if let Some(e) = app.t3chat.input.as_mut() {
        e.placeholder = if sending {
            "sending …".into()
        } else if typing {
            "Message the agent".into()
        } else {
            "i – write a message".into()
        };
        e.render(f, inner, typing && app.modal.is_none());
    }
}

/// An entry as lines (unwrapped).
fn part_lines(p: &Part, expanded: bool) -> Vec<Line<'static>> {
    let arrow = if expanded { "▾ " } else { "▸ " };
    match p {
        Part::User(text) => {
            let mut out = vec![Line::styled("you", th::bold(ACCENT))];
            out.extend(
                text.lines()
                    .map(|l| Line::styled(l.to_string(), th::text())),
            );
            out
        }
        Part::Assistant { text, streaming } => {
            let mut out = vec![Line::from(vec![
                Span::styled("agent", th::bold(MAUVE)),
                Span::styled(
                    if *streaming { "  writing …" } else { "" },
                    th::bold(YELLOW),
                ),
            ])];
            out.extend(markdown(text));
            out
        }
        Part::Reasoning(text) => {
            let first = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default();
            if !expanded {
                return vec![Line::styled(
                    format!("{arrow}thinking · {}", ui::truncate(first.trim(), 90)),
                    th::subtle(),
                )];
            }
            let mut out = vec![Line::styled(format!("{arrow}thinking"), th::subtle())];
            out.extend(
                text.lines().map(|l| {
                    Line::styled(l.to_string(), th::subtle().add_modifier(Modifier::ITALIC))
                }),
            );
            out
        }
        Part::Tool {
            title,
            input,
            output,
            state,
        } => {
            let color = match state.as_str() {
                "running" | "pending" | "waiting" => YELLOW,
                "failed" | "cancelled" | "interrupted" => RED,
                s if s.starts_with("exit") => RED,
                _ => TEAL,
            };
            let mut head = vec![
                Span::styled(arrow, Style::new().fg(OVERLAY)),
                Span::styled(ui::truncate(title, 100), Style::new().fg(color)),
            ];
            if !state.is_empty() && state != "completed" {
                head.push(Span::styled(format!("  {state}"), th::subtle()));
            }
            let mut out = vec![Line::from(head)];
            if expanded {
                if !input.trim().is_empty() && input.trim() != title.trim() {
                    out.extend(
                        input
                            .lines()
                            .map(|l| Line::styled(format!("  {l}"), Style::new().fg(TEAL))),
                    );
                }
                let clean = crate::util::strip_ansi(output);
                let all: Vec<&str> = clean.lines().collect();
                let skip = all.len().saturating_sub(300);
                if skip > 0 {
                    out.push(Line::styled(
                        format!("  … {skip} earlier lines"),
                        th::subtle(),
                    ));
                }
                out.extend(
                    all[skip..]
                        .iter()
                        .map(|l| Line::styled(format!("  {l}"), th::subtle())),
                );
            }
            out
        }
        Part::Diff {
            file,
            diff,
            adds,
            dels,
        } => {
            let mut out = vec![Line::from(vec![
                Span::styled(arrow, Style::new().fg(OVERLAY)),
                Span::styled("✎ ", Style::new().fg(PEACH)),
                Span::styled(file.clone(), th::bold(TEXT)),
                Span::styled(
                    if *adds + *dels > 0 {
                        format!("  +{adds}")
                    } else {
                        String::new()
                    },
                    Style::new().fg(GREEN),
                ),
                Span::styled(
                    if *adds + *dels > 0 {
                        format!(" −{dels}")
                    } else {
                        String::new()
                    },
                    Style::new().fg(RED),
                ),
            ])];
            if expanded {
                if diff.is_empty() {
                    out.push(Line::styled(
                        "  (T3 Code sent no patch for this change)",
                        th::subtle(),
                    ));
                } else {
                    out.extend(highlight::diff(diff));
                }
            }
            out
        }
        Part::Plan(md) => {
            let mut out = vec![Line::styled("☰ plan", th::bold(TEAL))];
            out.extend(markdown(md));
            out
        }
        Part::Todo(steps) => {
            let mut out = vec![Line::styled("☰ to do", th::bold(TEAL))];
            out.extend(steps.iter().map(|(status, text)| {
                let (mark, style) = match status.as_str() {
                    "completed" => ("☑ ", th::subtle()),
                    "running" => ("◐ ", th::bold(YELLOW)),
                    _ => ("☐ ", th::text()),
                };
                Line::from(vec![
                    Span::styled(mark, style),
                    Span::styled(text.clone(), style),
                ])
            }));
            out
        }
        Part::Request { prompt, state } => {
            let open = state == "pending" || state == "waiting" || state == "running";
            vec![Line::from(vec![
                Span::styled("? ", th::bold(PEACH)),
                Span::styled(
                    prompt.clone(),
                    if open { th::bold(PEACH) } else { th::subtle() },
                ),
                Span::styled(
                    if open {
                        "  (a answers)".to_string()
                    } else {
                        format!("  {state}")
                    },
                    th::subtle(),
                ),
            ])]
        }
        Part::Notice { level, text } => {
            let style = match level.as_str() {
                "error" => th::bold(RED),
                "warning" => Style::new().fg(YELLOW),
                _ => th::subtle(),
            };
            vec![Line::styled(format!("· {text}"), style)]
        }
        Part::Error(e) => e
            .lines()
            .enumerate()
            .map(|(i, l)| {
                Line::styled(
                    format!("{}{l}", if i == 0 { "✗ " } else { "  " }),
                    th::bold(RED),
                )
            })
            .collect(),
    }
}

/// Markdown as styled lines: headings, lists, quotes, fenced code (diffs
/// coloured), `inline code` and **bold**.
pub fn markdown(text: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut fence: Option<String> = None;
    let mut code: Vec<String> = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            match fence.take() {
                Some(lang) => {
                    if lang == "diff" || lang == "patch" {
                        out.extend(
                            highlight::diff(&code.join("\n"))
                                .into_iter()
                                .map(|l| l.style(Style::new().bg(MANTLE))),
                        );
                    } else {
                        out.extend(code.iter().map(|l| {
                            Line::styled(format!(" {l}"), Style::new().fg(TEAL).bg(MANTLE))
                        }));
                    }
                    code.clear();
                }
                None => {
                    let lang = trimmed.trim_start_matches(['`', '~']).trim().to_string();
                    out.push(Line::styled(
                        format!("╭ {}", if lang.is_empty() { "code" } else { &lang }),
                        Style::new().fg(OVERLAY),
                    ));
                    fence = Some(lang);
                }
            }
            continue;
        }
        if fence.is_some() {
            code.push(raw.to_string());
            continue;
        }
        let indent = raw.len() - trimmed.len();
        let pad = " ".repeat(indent);
        if let Some(h) = trimmed.strip_prefix('#') {
            let h = h.trim_start_matches('#').trim();
            out.push(Line::styled(h.to_string(), th::bold(ACCENT)));
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let mut spans = vec![Span::raw(pad), Span::styled("• ", Style::new().fg(MAUVE))];
            spans.extend(inline(rest, th::text()));
            out.push(Line::from(spans));
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ", Style::new().fg(OVERLAY))];
            spans.extend(inline(rest, th::subtle().add_modifier(Modifier::ITALIC)));
            out.push(Line::from(spans));
        } else if trimmed == "---" || trimmed == "***" {
            out.push(Line::styled("─".repeat(30), Style::new().fg(OVERLAY)));
        } else {
            let mut spans = vec![Span::raw(pad)];
            spans.extend(inline(trimmed, th::text()));
            out.push(Line::from(spans));
        }
    }
    // An unclosed fence (still streaming).
    if fence.is_some() {
        out.extend(
            code.iter()
                .map(|l| Line::styled(format!(" {l}"), Style::new().fg(TEAL).bg(MANTLE))),
        );
    }
    out
}

/// `code` and **bold** inside a line.
fn inline(s: &str, base: Style) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('`')
            && let Some(end) = r.find('`')
        {
            if !buf.is_empty() {
                out.push(Span::styled(std::mem::take(&mut buf), base));
            }
            out.push(Span::styled(r[..end].to_string(), Style::new().fg(PEACH)));
            rest = &r[end + 1..];
            continue;
        }
        if let Some(r) = rest.strip_prefix("**")
            && let Some(end) = r.find("**")
        {
            if !buf.is_empty() {
                out.push(Span::styled(std::mem::take(&mut buf), base));
            }
            out.push(Span::styled(
                r[..end].to_string(),
                base.add_modifier(Modifier::BOLD),
            ));
            rest = &r[end + 2..];
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        buf.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !buf.is_empty() || out.is_empty() {
        out.push(Span::styled(buf, base));
    }
    out
}

/// Wraps a line to `width` columns, at a space when there is one nearby.
pub fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthChar;
    if line.width() <= width || width == 0 {
        return vec![line];
    }
    let style = line.style;
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(move |c| (c, s.style)))
        .collect();
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut cur: Vec<(char, Style)> = Vec::new();
    let mut w = 0;
    for (c, st) in cells {
        let cw = c.width().unwrap_or(0);
        if w + cw > width && !cur.is_empty() {
            // Break after the last space of the row if it is not too far back.
            let cut = cur
                .iter()
                .rposition(|(c, _)| *c == ' ')
                .filter(|p| cur.len() - p < width / 3 + 1);
            let tail = match cut {
                Some(p) => cur.split_off(p + 1),
                None => Vec::new(),
            };
            rows.push(std::mem::replace(&mut cur, tail));
            w = cur.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
        }
        cur.push((c, st));
        w += cw;
    }
    rows.push(cur);
    rows.into_iter()
        .map(|cells| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (c, st) in cells {
                match spans.last_mut() {
                    Some(s) if s.style == st => s.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), st)),
                }
            }
            Line::from(spans).style(style)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_and_wrapping() {
        let md = markdown(
            "# Title\nSome `code` and **bold**\n- item\n```rust\nfn main() {}\n```\n> quoted",
        );
        let text: Vec<String> = md
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert_eq!(
            text,
            [
                "Title",
                "Some code and bold",
                "• item",
                "╭ rust",
                " fn main() {}",
                "│ quoted"
            ]
        );
        assert_eq!(md[1].spans[2].style.fg, Some(PEACH));
        assert!(md[1].spans[4].style.add_modifier.contains(Modifier::BOLD));
        // Streaming: an open fence still shows its code.
        assert_eq!(markdown("```\nlet x").len(), 2);
        let w = wrap(Line::raw("aaaa bbbb cccc dddd"), 10);
        let rows: Vec<String> = w
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert_eq!(rows, ["aaaa bbbb ", "cccc dddd"]);
        assert!(wrap(Line::raw("x".repeat(25)), 10).len() == 3);
    }

    #[test]
    fn rows_group_threads() {
        let mut sh = Shell::default();
        sh.apply(&json!({ "kind": "snapshot", "snapshot": {
            "projects": [{ "id": "p1", "title": "web", "workspaceRoot": "/w", "archivedAt": null }],
            "threads": [
                { "id": "t1", "projectId": "p1", "title": "a", "updatedAt": "2026-12-19T10:00:00Z", "status": "idle", "lineage": {} },
                { "id": "t2", "projectId": "gone", "title": "b", "updatedAt": "2026-12-19T11:00:00Z", "status": "idle", "lineage": {} },
            ],
            "archivedThreads": [],
        }}));
        let r = rows(&sh, false);
        assert_eq!(r.len(), 4);
        assert!(matches!(&r[0], Row::Project(id, _) if id == "p1"));
        assert!(matches!(&r[3], Row::Thread(t) if t.id == "t2"));
        assert!(collapsible(&Part::Reasoning("x".into())) && !collapsible(&Part::User("x".into())));
        let lines = part_lines(
            &Part::Tool {
                title: "ls".into(),
                input: "ls -la".into(),
                output: "a\nb".into(),
                state: "completed".into(),
            },
            true,
        );
        assert_eq!(lines.len(), 4);
        assert_eq!(
            part_lines(
                &Part::Tool {
                    title: "ls".into(),
                    input: "ls".into(),
                    output: "a".into(),
                    state: "completed".into()
                },
                false
            )
            .len(),
            1
        );
    }
}
