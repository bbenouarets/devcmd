//! A client for T3 Code: its WebSocket RPC as T3 Code's own web client speaks
//! it, for `devcmd t3 chat` / `send` and the TUI's T3 chat tool.
//!
//! The socket carries Effect RPC frames as JSON: `Request` (id, tag, payload),
//! answered by `Exit`; streams (`stream: true` methods) send `Chunk`s, each of
//! which the client acknowledges with `Ack` before the next one comes, until
//! an `Exit`. `Interrupt` ends a stream; `Ping`/`Pong` keep the socket alive.
//!
//! Used methods: `orchestration.subscribeShell` (projects and threads with
//! their status), `orchestration.subscribeThread` (one thread: snapshot, then
//! domain events), `orchestration.dispatchCommand` (`message.dispatch`,
//! `thread.stop`, `runtime-request.respond`, `thread.settle`, …),
//! `orchestration.launchThread` (a new thread with its first message) and
//! `server.getConfig` (providers and models).
//!
//! T3 Code is a fast-moving beta: everything is read from `serde_json::Value`
//! with defaults, unknown items and events are skipped, and only the
//! orchestration protocol version (`/.well-known/t3/environment`) must match.
//!
//! Here: T3 Code's server from `server-runtime.json` and a ticket from its
//! `t3` command. On a paired device (`allow t3` there): a ticket from
//! `POST /api/t3/ticket` there and the socket through a `t3` tunnel.

use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

/// The orchestration protocol this client speaks (`orchestrationProtocol=2`).
pub const PROTOCOL: i64 = 2;

// ------------------------------------------------------------------ connecting

/// Which T3 Code a connection reaches and what it said about itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    /// Where: "" here, else the device's name.
    pub place: String,
    pub version: String,
    pub label: String,
}

/// What `POST /api/t3/ticket` answers: a WebSocket ticket for T3 Code there.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Ticket {
    pub ticket: String,
    pub version: String,
    pub protocol: i64,
    pub label: String,
}

/// Checks that T3 Code speaks our protocol.
fn check_protocol(protocol: i64, version: &str) -> Result<()> {
    if protocol != PROTOCOL {
        bail!(
            "T3 Code {version} speaks orchestration protocol {protocol}, devcmd speaks {PROTOCOL} – update {}",
            if protocol < PROTOCOL {
                "T3 Code"
            } else {
                "devcmd (devcmd update)"
            }
        );
    }
    Ok(())
}

/// The running T3 Code here, checked: its origin and description.
fn local_server() -> Result<(String, Ticket)> {
    let origin = crate::t3::running_server()
        .ok_or_else(|| anyhow!("T3 Code is not running here – start the app (or `t3 serve`)"))?;
    if origin.starts_with("https://") {
        bail!("T3 Code serves https here – not supported");
    }
    let d = crate::t3::descriptor(&origin)
        .map_err(|e| anyhow!("T3 Code at {origin} does not answer: {e:#}"))?;
    let version = d["serverVersion"].as_str().unwrap_or("?").to_string();
    let protocol = d["orchestrationProtocolVersion"].as_i64().unwrap_or(1);
    check_protocol(protocol, &version)?;
    Ok((
        origin,
        Ticket {
            ticket: String::new(),
            version,
            protocol,
            label: d["label"].as_str().unwrap_or_default().to_string(),
        },
    ))
}

/// A ticket for T3 Code here (`POST /api/t3/ticket` from a paired device).
pub fn local_ticket() -> Result<Ticket> {
    let (origin, mut t) = local_server()?;
    t.ticket = crate::t3::ws_ticket(&origin)?;
    Ok(t)
}

/// An open, authenticated socket to T3 Code.
pub struct Conn {
    ws: WebSocket<TcpStream>,
    next: u64,
    pub info: Info,
    /// The tunnel to a device's T3 Code (ends with the connection).
    _forward: Option<crate::tunnel::Forwarding>,
}

impl Conn {
    /// Connects to T3 Code here (`on` empty or "local") or on a paired device.
    pub fn open(on: &str) -> Result<Conn> {
        let (host, ticket, info, forward) = if on.is_empty() || on == "local" {
            let (origin, t) = local_server()?;
            let ticket = crate::t3::ws_ticket(&origin)?;
            (
                origin
                    .trim_start_matches("http://")
                    .trim_end_matches('/')
                    .to_string(),
                ticket,
                Info {
                    place: String::new(),
                    version: t.version,
                    label: t.label,
                },
                None,
            )
        } else {
            let (cfg, peer) = crate::t3::paired(on)?;
            let ep = crate::peers::endpoint(&cfg, Some(&peer));
            let (status, body) =
                crate::server::http("POST", &ep, "/api/t3/ticket", None, Duration::from_secs(30))
                    .map_err(|e| e.context(format!("{} is not reachable", peer.name)))?;
            let t: Ticket = match status {
                200 => serde_json::from_str(&body)?,
                404 => bail!(
                    "{} runs an older devcmd without T3 chat – update it (devcmd update --all)",
                    peer.name
                ),
                403 => bail!(
                    "{} does not share T3 Code with this device – there: devcmd allow t3",
                    peer.name
                ),
                _ => bail!("{}: {}", peer.name, body.trim()),
            };
            check_protocol(t.protocol, &t.version)?;
            let fwd = crate::tunnel::Forwarding::start_t3(&peer.slug)?;
            (
                format!("127.0.0.1:{}", fwd.local),
                t.ticket,
                Info {
                    place: peer.name.clone(),
                    version: t.version,
                    label: t.label,
                },
                Some(fwd),
            )
        };
        let stream = TcpStream::connect(&host)?;
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(20)))?;
        let url = format!("ws://{host}/ws?orchestrationProtocol={PROTOCOL}&wsTicket={ticket}");
        let (ws, _) = tungstenite::client(url.as_str(), stream)
            .map_err(|e| anyhow!("connecting to T3 Code: {e}"))?;
        Ok(Conn {
            ws,
            next: 0,
            info,
            _forward: forward,
        })
    }

    fn send(&mut self, v: Value) -> Result<()> {
        self.ws
            .send(Message::text(v.to_string()))
            .map_err(|e| anyhow!("T3 Code closed the connection: {e}"))
    }

    /// Starts a call or stream; returns its request id.
    pub fn request(&mut self, tag: &str, payload: Value) -> Result<String> {
        let id = self.next.to_string();
        self.next += 1;
        self.send(
            json!({ "_tag": "Request", "id": id, "tag": tag, "payload": payload, "headers": [] }),
        )?;
        Ok(id)
    }

    fn ack(&mut self, id: &str) -> Result<()> {
        self.send(json!({ "_tag": "Ack", "requestId": id }))
    }

    fn interrupt(&mut self, id: &str) -> Result<()> {
        self.send(json!({ "_tag": "Interrupt", "requestId": id, "interruptors": [] }))
    }

    fn ping(&mut self) -> Result<()> {
        self.send(json!({ "_tag": "Ping" }))
    }

    /// How long a read waits (`None`: forever).
    fn timeout(&mut self, t: Option<Duration>) {
        let _ = self.ws.get_mut().set_read_timeout(t);
    }

    /// The next frame from T3 Code (pings answered here); `None`: none
    /// arrived within the read timeout.
    pub fn recv(&mut self) -> Result<Option<Value>> {
        loop {
            let msg = match self.ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => bail!("T3 Code closed the connection: {e}"),
            };
            let Message::Text(text) = msg else { continue };
            let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            if v["_tag"] == "Ping" {
                self.send(json!({ "_tag": "Pong" }))?;
                continue;
            }
            return Ok(Some(v));
        }
    }
}

/// An `Exit`'s value, or the readable part of its failure.
fn exit_result(tag: &str, exit: &Value) -> std::result::Result<Value, String> {
    if exit["_tag"] == "Success" {
        return Ok(exit["value"].clone());
    }
    let cause = crate::t3::cause_message(&exit["cause"])
        .unwrap_or_else(|| exit["cause"].to_string().chars().take(400).collect());
    Err(format!("{}: {cause}", short_tag(tag)))
}

fn short_tag(tag: &str) -> &str {
    tag.strip_prefix("orchestration.").unwrap_or(tag)
}

// ------------------------------------------------------------------ background client

/// What the client's owner asks of it.
enum Cmd {
    Call {
        tag: String,
        payload: Value,
        reply: Reply,
    },
    Subscribe {
        key: String,
        tag: String,
        payload: Value,
    },
    Unsubscribe(String),
}

/// Gets a call's answer on the client's thread.
pub type Reply = Box<dyn FnOnce(std::result::Result<Value, String>) + Send>;

/// What the client reports (on its own thread).
#[derive(Debug, Clone)]
pub enum Event {
    Connecting,
    Connected(Info),
    /// The connection failed or ended; the client tries again.
    Disconnected(String),
    /// A stream item of the subscription `key`.
    Item {
        key: String,
        item: Value,
    },
    /// The subscription `key` ended (an error, or the server ended it).
    Ended {
        key: String,
        error: Option<String>,
    },
}

/// A connection to T3 Code on a background thread that reconnects by itself
/// and renews its subscriptions (each starts again with a snapshot).
pub struct Client {
    tx: Sender<Cmd>,
}

impl Client {
    /// Connects to T3 Code here (`on` empty) or on a paired device; `sink`
    /// gets every [`Event`] on the client's thread.
    pub fn start(on: &str, sink: impl Fn(Event) + Send + 'static) -> Client {
        let (tx, rx) = channel();
        let on = on.to_string();
        std::thread::spawn(move || worker(&on, rx, &sink));
        Client { tx }
    }

    /// A call; `reply` gets its answer (or why it failed) on the client's thread.
    pub fn call(&self, tag: &str, payload: Value, reply: Reply) {
        if let Err(std::sync::mpsc::SendError(Cmd::Call { reply, .. })) = self.tx.send(Cmd::Call {
            tag: tag.into(),
            payload,
            reply,
        }) {
            reply(Err("the T3 connection is closed".into()));
        }
    }

    /// Sends one orchestration command.
    pub fn dispatch(&self, command: Value, reply: Reply) {
        self.call(
            "orchestration.dispatchCommand",
            with_command_id(command),
            reply,
        );
    }

    /// Starts (or restarts) the stream `key`.
    pub fn subscribe(&self, key: &str, tag: &str, payload: Value) {
        let _ = self.tx.send(Cmd::Subscribe {
            key: key.into(),
            tag: tag.into(),
            payload,
        });
    }

    pub fn unsubscribe(&self, key: &str) {
        let _ = self.tx.send(Cmd::Unsubscribe(key.into()));
    }
}

/// Runs the connection until the [`Client`] is dropped.
fn worker(on: &str, rx: Receiver<Cmd>, sink: &dyn Fn(Event)) {
    // Subscriptions by key, renewed after every reconnect.
    let mut subs: Vec<(String, String, Value)> = Vec::new();
    let mut backoff = Duration::from_millis(500);
    loop {
        sink(Event::Connecting);
        let error = match Conn::open(on) {
            Ok(conn) => {
                backoff = Duration::from_millis(500);
                sink(Event::Connected(conn.info.clone()));
                match serve(conn, &rx, &mut subs, sink) {
                    None => return,
                    Some(e) => e,
                }
            }
            Err(e) => format!("{e:#}"),
        };
        sink(Event::Disconnected(error));
        // Wait before the next attempt; meanwhile keep track of what is asked.
        let until = Instant::now() + backoff;
        backoff = (backoff * 2).min(Duration::from_secs(10));
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(left) {
                Ok(Cmd::Call { reply, .. }) => reply(Err("not connected to T3 Code".into())),
                Ok(Cmd::Subscribe { key, tag, payload }) => {
                    subs.retain(|s| s.0 != key);
                    subs.push((key, tag, payload));
                }
                Ok(Cmd::Unsubscribe(key)) => subs.retain(|s| s.0 != key),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// One connection's life; `None`: the client was dropped, else why it ended.
fn serve(
    mut conn: Conn,
    rx: &Receiver<Cmd>,
    subs: &mut Vec<(String, String, Value)>,
    sink: &dyn Fn(Event),
) -> Option<String> {
    let mut pending: HashMap<String, (String, Reply)> = HashMap::new();
    // Stream request id → key.
    let mut streams: HashMap<String, String> = HashMap::new();
    let fail_all = |pending: &mut HashMap<String, (String, Reply)>, why: &str| {
        for (_, (_, reply)) in pending.drain() {
            reply(Err(format!("T3 Code connection lost: {why}")));
        }
    };
    for (key, tag, payload) in subs.iter() {
        match conn.request(tag, payload.clone()) {
            Ok(id) => {
                streams.insert(id, key.clone());
            }
            Err(e) => return Some(format!("{e:#}")),
        }
    }
    conn.timeout(Some(Duration::from_millis(40)));
    let mut last_ping = Instant::now();
    loop {
        // What the owner asks.
        loop {
            let cmd = match rx.try_recv() {
                Ok(c) => c,
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    fail_all(&mut pending, "closed");
                    return None;
                }
            };
            let res = match cmd {
                Cmd::Call {
                    tag,
                    payload,
                    reply,
                } => match conn.request(&tag, payload) {
                    Ok(id) => {
                        pending.insert(id, (tag, reply));
                        Ok(())
                    }
                    Err(e) => {
                        reply(Err(format!("{e:#}")));
                        Err(e)
                    }
                },
                Cmd::Subscribe { key, tag, payload } => {
                    if let Some(old) = streams
                        .iter()
                        .find(|(_, k)| **k == key)
                        .map(|(id, _)| id.clone())
                    {
                        streams.remove(&old);
                        let _ = conn.interrupt(&old);
                    }
                    subs.retain(|s| s.0 != key);
                    subs.push((key.clone(), tag.clone(), payload.clone()));
                    conn.request(&tag, payload).map(|id| {
                        streams.insert(id, key);
                    })
                }
                Cmd::Unsubscribe(key) => {
                    subs.retain(|s| s.0 != key);
                    match streams
                        .iter()
                        .find(|(_, k)| **k == key)
                        .map(|(id, _)| id.clone())
                    {
                        Some(id) => {
                            streams.remove(&id);
                            conn.interrupt(&id)
                        }
                        None => Ok(()),
                    }
                }
            };
            if let Err(e) = res {
                let e = format!("{e:#}");
                fail_all(&mut pending, &e);
                return Some(e);
            }
        }
        if last_ping.elapsed() > Duration::from_secs(15) {
            last_ping = Instant::now();
            if let Err(e) = conn.ping() {
                let e = format!("{e:#}");
                fail_all(&mut pending, &e);
                return Some(e);
            }
        }
        // What T3 Code sends.
        let v = match conn.recv() {
            Ok(Some(v)) => v,
            Ok(None) => continue,
            Err(e) => {
                let e = format!("{e:#}");
                fail_all(&mut pending, &e);
                return Some(e);
            }
        };
        let id = v["requestId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| v["requestId"].as_u64().map(|n| n.to_string()))
            .unwrap_or_default();
        match v["_tag"].as_str() {
            Some("Chunk") => {
                if let Some(key) = streams.get(&id) {
                    for item in v["values"].as_array().into_iter().flatten() {
                        sink(Event::Item {
                            key: key.clone(),
                            item: item.clone(),
                        });
                    }
                }
                if let Err(e) = conn.ack(&id) {
                    let e = format!("{e:#}");
                    fail_all(&mut pending, &e);
                    return Some(e);
                }
            }
            Some("Exit") => {
                if let Some((tag, reply)) = pending.remove(&id) {
                    reply(exit_result(&tag, &v["exit"]));
                } else if let Some(key) = streams.remove(&id) {
                    let error = exit_result("subscription", &v["exit"]).err();
                    subs.retain(|s| s.0 != key);
                    sink(Event::Ended { key, error });
                }
            }
            Some("Defect") | Some("ClientProtocolError") => {
                let e = format!(
                    "T3 Code: {}",
                    v.to_string().chars().take(300).collect::<String>()
                );
                fail_all(&mut pending, &e);
                return Some(e);
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ commands

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `command` with a `commandId` (for `orchestration.dispatchCommand`).
pub fn command(command: Value) -> Value {
    with_command_id(command)
}

fn with_command_id(mut command: Value) -> Value {
    if command.get("commandId").is_none() {
        command["commandId"] = json!(format!("devcmd-{}", random_hex(12)));
    }
    command
}

/// A message to the thread's agent: starts a turn, or – while one runs –
/// goes to it as T3 Code decides (`deliveryIntent: auto`, as its composer does).
pub fn message(thread: &str, text: &str) -> Value {
    json!({
        "type": "message.dispatch",
        "createdBy": "user",
        "creationSource": "web",
        "threadId": thread,
        "messageId": format!("message:devcmd:{}", random_hex(12)),
        "text": text,
        "attachments": [],
        "deliveryIntent": "auto",
        "dispatchMode": { "type": "start_immediately" },
    })
}

/// A thread command without arguments (`thread.stop`, `thread.archive`, …).
/// T3 Code's runtime modes (value, label), strictest first.
pub const RUNTIME_MODES: [(&str, &str); 4] = [
    ("approval-required", "Supervised – approve every action"),
    ("auto-accept-edits", "Auto-accept edits"),
    ("auto", "Auto"),
    ("full-access", "Full access"),
];

pub fn thread_cmd(kind: &str, thread: &str) -> Value {
    let mut c = json!({ "type": kind, "threadId": thread });
    if kind == "thread.unsettle" {
        c["reason"] = json!("user");
    }
    c
}

pub fn rename(thread: &str, title: &str) -> Value {
    json!({ "type": "thread.metadata.update", "threadId": thread, "title": title })
}

/// The thread was opened (read watermark).
pub fn visit(thread: &str) -> Value {
    json!({ "type": "thread.visit", "threadId": thread, "visitedAt": iso_now(), "opened": true })
}

/// Answers an approval request (`accept`, `acceptForSession`, `decline`, `cancel`).
pub fn approve(thread: &str, request: &str, decision: &str) -> Value {
    json!({ "type": "runtime-request.respond", "threadId": thread, "requestId": request, "decision": decision })
}

/// Answers a question request: answers by question id (text, or a list for multi-select).
pub fn answer(thread: &str, request: &str, answers: serde_json::Map<String, Value>) -> Value {
    json!({ "type": "runtime-request.respond", "threadId": thread, "requestId": request, "answers": answers })
}

/// `orchestration.launchThread`'s payload: a new thread in `project` at its
/// folder with `text` as the first message. Without a title T3 Code names it.
pub fn launch(project: &str, title: &str, model: &Value, runtime_mode: &str, text: &str) -> Value {
    let generate = title.trim().is_empty();
    let title = if generate {
        text.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("New thread")
            .trim()
            .chars()
            .take(60)
            .collect()
    } else {
        title.trim().to_string()
    };
    json!({
        "commandId": format!("devcmd-{}", random_hex(12)),
        "creationSource": "web",
        "projectId": project,
        "title": title,
        "generateTitle": generate,
        "modelSelection": model,
        "runtimeMode": runtime_mode,
        "interactionMode": "default",
        "workspaceStrategy": { "type": "root" },
        "initialMessage": { "text": text, "attachments": [] },
    })
}

pub fn subscribe_thread(thread: &str) -> Value {
    json!({ "threadId": thread })
}

// ------------------------------------------------------------------ time

/// Milliseconds since 1970 → `2026-12-19T10:30:46.673Z`.
pub fn iso_from_ms(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        ms % 1000
    )
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn iso_now() -> String {
    iso_from_ms(now_ms())
}

pub fn ms(iso: &str) -> Option<u64> {
    crate::t3::parse_iso_ms(iso)
}

// ------------------------------------------------------------------ the shell: projects and threads

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn opt(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// A project of T3 Code.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub root: String,
    /// `defaultModelSelection`, if set.
    pub model: Option<Value>,
}

/// What a thread is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum Activity {
    Idle,
    /// An agent works (the run's status: running, starting, queued …).
    Running(String),
    /// It waits for an answer (`approval`, `question`).
    Waiting(String),
    Failed,
}

/// A thread row (`OrchestrationV2ThreadShell`).
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadRow {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub runtime_mode: String,
    pub activity: Activity,
    pub updated: String,
    pub unread: bool,
    pub settled: bool,
    pub archived: bool,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub last_error: Option<String>,
    /// The latest visible message, one line.
    pub preview: String,
}

/// What a pending runtime request asks, as a word.
fn request_word(kind: &str) -> String {
    match kind {
        "user_input" => "question".into(),
        "auth_refresh" => "sign-in".into(),
        "" => "approval".into(),
        _ => "approval".into(),
    }
}

impl ThreadRow {
    pub fn from(v: &Value, archived: bool) -> ThreadRow {
        let status = s(v, "status");
        let activity = if let Some(r) = v["pendingRuntimeRequest"].as_object() {
            Activity::Waiting(request_word(
                r.get("kind").and_then(Value::as_str).unwrap_or_default(),
            ))
        } else {
            match status.as_str() {
                "" | "idle" | "completed" | "interrupted" | "cancelled" | "rolled_back" => {
                    Activity::Idle
                }
                "failed" => Activity::Failed,
                "waiting" => Activity::Waiting("input".into()),
                other => Activity::Running(other.to_string()),
            }
        };
        let completed = v["latestRunCompletedAt"].as_str().and_then(ms);
        let visited = v["lastVisitedAt"].as_str().and_then(ms);
        let quiet = v["latestRunQuiet"].as_bool().unwrap_or(false);
        let unread = !quiet
            && matches!(activity, Activity::Idle | Activity::Failed)
            && completed.is_some_and(|c| visited.is_none_or(|v| c > v));
        let settled = match v["settledOverride"].as_str() {
            Some("settled") => true,
            Some("active") => false,
            _ => !v["settledAt"].is_null() && v["settledAt"].is_string(),
        };
        ThreadRow {
            id: s(v, "id"),
            project_id: s(v, "projectId"),
            title: s(v, "title"),
            provider: s(v, "providerInstanceId"),
            model: v["modelSelection"]["model"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            runtime_mode: s(v, "runtimeMode"),
            activity,
            updated: s(v, "updatedAt"),
            unread,
            settled,
            archived,
            branch: opt(v, "branch"),
            worktree: opt(v, "worktreePath"),
            last_error: opt(v, "lastError"),
            preview: v["latestVisibleMessage"]["text"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    /// A subagent's thread (shown inside its parent, not in the list).
    pub fn is_child(v: &Value) -> bool {
        v["lineage"]["parentThreadId"].is_string()
    }
}

/// T3 Code's sidebar: projects and their threads, kept current from
/// `orchestration.subscribeShell`.
#[derive(Debug, Clone, Default)]
pub struct Shell {
    pub projects: Vec<Project>,
    threads: Vec<(Value, bool)>,
    /// A snapshot arrived.
    pub loaded: bool,
}

impl Shell {
    /// Applies one stream item; returns whether something changed.
    pub fn apply(&mut self, item: &Value) -> bool {
        match item["kind"].as_str().unwrap_or_default() {
            "snapshot" => {
                let snap = &item["snapshot"];
                // A metadata refresh of the projects (repository identities): its
                // thread lists are empty, not authoritative.
                if !item["resolvedRepositoryIdentityRoots"].is_null() && self.loaded {
                    for p in snap["projects"].as_array().into_iter().flatten() {
                        let p = project(p);
                        if let Some(x) = self.projects.iter_mut().find(|x| x.id == p.id) {
                            *x = p;
                        }
                    }
                    return true;
                }
                self.projects = snap["projects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["archivedAt"].is_null())
                    .map(project)
                    .collect();
                self.threads = snap["threads"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| (t.clone(), false))
                    .collect();
                self.threads.extend(
                    snap["archivedThreads"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|t| (t.clone(), true)),
                );
                self.loaded = true;
                true
            }
            "project.updated" => {
                let p = project(&item["project"]);
                self.projects.retain(|x| x.id != p.id);
                if item["project"]["archivedAt"].is_null() {
                    self.projects.push(p);
                }
                true
            }
            "project.removed" => {
                let id = s(item, "projectId");
                self.projects.retain(|p| p.id != id);
                true
            }
            "thread.updated" => {
                let t = item["thread"].clone();
                let id = s(&t, "id");
                self.threads.retain(|(x, _)| x["id"] != id.as_str());
                self.threads.push((t, item["location"] == "archive"));
                true
            }
            "thread.patched" => {
                let id = s(item, "threadId");
                let Some((t, archived)) = self
                    .threads
                    .iter_mut()
                    .find(|(x, _)| x["id"] == id.as_str())
                else {
                    return false;
                };
                if let (Some(obj), Some(patch)) = (t.as_object_mut(), item["patch"].as_object()) {
                    for (k, v) in patch {
                        obj.insert(k.clone(), v.clone());
                    }
                }
                *archived = item["location"] == "archive";
                true
            }
            "thread.removed" => {
                let id = s(item, "threadId");
                self.threads.retain(|(x, _)| x["id"] != id.as_str());
                true
            }
            _ => false,
        }
    }

    /// Replaces the archived threads with those of `orchestration.getArchivedShellSnapshot`.
    pub fn set_archived(&mut self, snap: &Value) {
        self.threads.retain(|(_, archived)| !archived);
        let fresh: Vec<Value> = snap["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| !self.threads.iter().any(|(x, _)| x["id"] == t["id"]))
            .cloned()
            .collect();
        self.threads.extend(fresh.into_iter().map(|t| (t, true)));
    }

    /// Top-level threads (archived ones only with `archived`), newest first.
    pub fn threads(&self, archived: bool) -> Vec<ThreadRow> {
        let mut rows: Vec<ThreadRow> = self
            .threads
            .iter()
            .filter(|(t, a)| {
                (archived || !a) && !ThreadRow::is_child(t) && t["deletedAt"].is_null()
            })
            .map(|(t, a)| ThreadRow::from(t, *a))
            .collect();
        rows.sort_by(|a, b| b.updated.cmp(&a.updated));
        rows
    }

    pub fn thread(&self, id: &str) -> Option<ThreadRow> {
        self.threads
            .iter()
            .find(|(t, _)| t["id"] == id)
            .map(|(t, a)| ThreadRow::from(t, *a))
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The thread meant by `spec`: id, id prefix or part of the title.
    pub fn resolve(&self, spec: &str) -> Result<ThreadRow> {
        let all = self.threads(true);
        if let Some(t) = all.iter().find(|t| t.id == spec) {
            return Ok(t.clone());
        }
        let lower = spec.to_lowercase();
        let hits: Vec<&ThreadRow> = all
            .iter()
            .filter(|t| {
                !t.archived
                    && (t.id.starts_with(spec)
                        || short_id(&t.id).starts_with(spec)
                        || t.title.to_lowercase().contains(&lower))
            })
            .collect();
        match hits.as_slice() {
            [t] => Ok((*t).clone()),
            [] => bail!("no T3 thread matches '{spec}' – devcmd t3 list shows them"),
            many => bail!(
                "'{spec}' matches {} threads – be more specific:\n{}",
                many.len(),
                many.iter()
                    .map(|t| format!("  {}  {}", short_id(&t.id), t.title))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }
    }
}

fn project(v: &Value) -> Project {
    Project {
        id: s(v, "id"),
        title: s(v, "title"),
        root: s(v, "workspaceRoot"),
        model: v["defaultModelSelection"]
            .as_object()
            .map(|_| v["defaultModelSelection"].clone()),
    }
}

/// The part of a T3 thread id that tells threads apart (`thread:project:<p>:<uuid>` → 8 chars of the uuid).
pub fn short_id(id: &str) -> &str {
    let tail = id.rsplit(':').next().unwrap_or(id);
    &tail[..tail.len().min(8)]
}

// ------------------------------------------------------------------ one thread

/// A thread's conversation, kept current from `orchestration.subscribeThread`.
#[derive(Debug, Clone, Default)]
pub struct ThreadView {
    pub thread: Value,
    pub runs: Vec<Value>,
    pub requests: Vec<Value>,
    /// Top-level turn items in order (user and assistant messages, tools, …).
    pub items: Vec<Value>,
    /// A snapshot arrived.
    pub loaded: bool,
}

fn upsert(list: &mut Vec<Value>, v: &Value) {
    match list.iter_mut().find(|x| x["id"] == v["id"]) {
        Some(x) => *x = v.clone(),
        None => list.push(v.clone()),
    }
}

impl ThreadView {
    /// Applies one stream item; returns whether something changed.
    pub fn apply(&mut self, item: &Value) -> bool {
        match item["kind"].as_str().unwrap_or_default() {
            "snapshot" => {
                let p = &item["projection"];
                self.thread = p["thread"].clone();
                self.runs = p["runs"].as_array().cloned().unwrap_or_default();
                self.requests = p["runtimeRequests"].as_array().cloned().unwrap_or_default();
                // The visible timeline when the server sends one (forks inherit rows), else all items.
                let visible: Vec<Value> = p["visibleTurnItems"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| r["item"].clone())
                    .collect();
                let items = if visible.is_empty() {
                    p["turnItems"].as_array().cloned().unwrap_or_default()
                } else {
                    visible
                };
                self.items = items
                    .into_iter()
                    .filter(|i| i["parentItemId"].is_null())
                    .collect();
                self.loaded = true;
                true
            }
            "event" => self.event(&item["event"]),
            "text-delta" => self.delta(item),
            _ => false,
        }
    }

    fn event(&mut self, e: &Value) -> bool {
        let kind = e["type"].as_str().unwrap_or_default();
        let p = &e["payload"];
        match kind {
            "thread.visit-recorded" => {
                if let Some(o) = self.thread.as_object_mut() {
                    o.insert("lastVisitedAt".into(), p["lastVisitedAt"].clone());
                }
                false
            }
            k if k.starts_with("thread.") && p["id"].is_string() && p["projectId"].is_string() => {
                self.thread = p.clone();
                true
            }
            "run.created" | "run.updated" => {
                upsert(&mut self.runs, p);
                true
            }
            "runtime-request.updated" => {
                upsert(&mut self.requests, p);
                true
            }
            "turn-item.updated" => {
                if !p["parentItemId"].is_null() || !p["id"].is_string() {
                    return false;
                }
                match self.items.iter_mut().find(|x| x["id"] == p["id"]) {
                    Some(x) => {
                        // A body the server left out stays as we have it.
                        let mut next = p.clone();
                        for (body, omitted) in
                            [("text", "textOmitted"), ("output", "outputOmitted")]
                        {
                            if next[omitted] == true && x[body].is_string() {
                                next[body] = x[body].clone();
                            }
                        }
                        *x = next;
                    }
                    None => {
                        let ord = p["ordinal"].as_u64().unwrap_or(u64::MAX);
                        let at = self
                            .items
                            .iter()
                            .position(|x| x["ordinal"].as_u64().unwrap_or(0) > ord)
                            .unwrap_or(self.items.len());
                        self.items.insert(at, p.clone());
                    }
                }
                true
            }
            "message.updated" => {
                // Streaming text also lands on the message; mirror it into its item.
                let mut changed = false;
                for x in self
                    .items
                    .iter_mut()
                    .filter(|x| x["messageId"] == p["id"] && x["type"] == "assistant_message")
                {
                    if x["text"] != p["text"] {
                        x["text"] = p["text"].clone();
                        x["streaming"] = p["streaming"].clone();
                        changed = true;
                    }
                }
                changed
            }
            _ => false,
        }
    }

    fn delta(&mut self, d: &Value) -> bool {
        let chunk = d["chunk"].as_str().unwrap_or_default();
        let offset = d["offset"].as_u64().unwrap_or(0) as usize;
        let id = &d["id"];
        let target = d["target"].as_str().unwrap_or_default();
        let found = self.items.iter_mut().find(|x| match target {
            "message" => {
                x["messageId"] == *id
                    || (d["mirrorItemId"].is_string() && x["id"] == d["mirrorItemId"])
            }
            "plan" => x["planId"] == *id,
            _ => x["id"] == *id,
        });
        let Some(x) = found else { return false };
        let field = if x["type"] == "proposed_plan" {
            "markdown"
        } else {
            "text"
        };
        let mut text = x[field].as_str().unwrap_or_default().to_string();
        if text.len() != offset {
            return false;
        }
        text.push_str(chunk);
        x[field] = json!(text);
        if d["done"] == true {
            x["streaming"] = json!(false);
        }
        true
    }

    /// The run in progress (preparing … waiting), if any.
    pub fn active_run(&self) -> Option<&Value> {
        self.runs.iter().rev().find(|r| {
            matches!(
                r["status"].as_str(),
                Some("preparing" | "queued" | "starting" | "running" | "waiting")
            )
        })
    }

    /// Pending requests with what they ask (from their turn item).
    pub fn pending(&self) -> Vec<Request> {
        self.requests
            .iter()
            .filter(|r| r["status"] == "pending")
            .map(|r| {
                let id = s(r, "id");
                let item = self
                    .items
                    .iter()
                    .rev()
                    .find(|i| i["requestId"] == id.as_str())
                    .cloned()
                    .unwrap_or(Value::Null);
                Request::from(r, &item)
            })
            .collect()
    }

    /// The last answer of the agent (its final message).
    pub fn last_answer(&self) -> Option<String> {
        self.items
            .iter()
            .rev()
            .find(|i| {
                i["type"] == "assistant_message"
                    && i["text"].as_str().is_some_and(|t| !t.trim().is_empty())
            })
            .map(|i| s(i, "text"))
    }

    /// The conversation: (turn item id, entry).
    pub fn entries(&self) -> Vec<(String, Part)> {
        self.items
            .iter()
            .filter_map(|i| Some((s(i, "id"), Part::from(i)?)))
            .collect()
    }

    #[cfg(test)]
    pub fn parts(&self) -> Vec<Part> {
        self.items.iter().filter_map(Part::from).collect()
    }
}

/// A question or approval a run waits on.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: String,
    /// `user_input` (questions) or an approval kind (`command`, `file-change`, …).
    pub kind: String,
    pub prompt: String,
    /// Approval decisions offered (decision, label); empty: the default ones.
    pub options: Vec<(String, String)>,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub id: String,
    pub header: String,
    pub text: String,
    /// (label, value to answer, description).
    pub options: Vec<(String, String, String)>,
    pub multi: bool,
    pub custom: bool,
}

impl Request {
    fn from(r: &Value, item: &Value) -> Request {
        let kind = s(r, "kind");
        let prompt = [opt(item, "prompt"), opt(item, "reason"), opt(item, "title")]
            .into_iter()
            .flatten()
            .next()
            .unwrap_or_else(|| {
                format!(
                    "{} request",
                    if kind.is_empty() {
                        "approval"
                    } else {
                        kind.as_str()
                    }
                )
            });
        let options = item["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| (s(o, "decision"), s(o, "label")))
            .filter(|(d, _)| !d.is_empty())
            .collect();
        let questions = item["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|q| Question {
                id: s(q, "id"),
                header: s(q, "header"),
                text: s(q, "question"),
                options: q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| {
                        (
                            s(o, "label"),
                            opt(o, "value").unwrap_or_else(|| s(o, "label").trim().to_string()),
                            s(o, "description"),
                        )
                    })
                    .collect(),
                multi: q["multiSelect"].as_bool().unwrap_or(false),
                custom: q["allowCustomAnswer"].as_bool().unwrap_or(true),
            })
            .collect();
        Request {
            id: s(r, "id"),
            kind,
            prompt,
            options,
            questions,
        }
    }

    pub fn is_question(&self) -> bool {
        self.kind == "user_input" || !self.questions.is_empty()
    }

    /// The decisions to offer: T3 Code's, else accept / for the session / decline.
    pub fn decisions(&self) -> Vec<(String, String)> {
        if !self.options.is_empty() {
            return self.options.clone();
        }
        vec![
            ("accept".into(), "Approve".into()),
            ("acceptForSession".into(), "Approve for this session".into()),
            ("decline".into(), "Decline".into()),
        ]
    }
}

/// One entry of the conversation, readable without T3 Code's types.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    User(String),
    Assistant {
        text: String,
        streaming: bool,
    },
    Reasoning(String),
    /// A tool call: title (the command or tool), its input, output, state.
    Tool {
        title: String,
        input: String,
        output: String,
        state: String,
    },
    /// A file change with its patch (`diff`) if T3 Code sent one.
    Diff {
        file: String,
        diff: String,
        adds: u64,
        dels: u64,
    },
    Plan(String),
    Todo(Vec<(String, String)>),
    Request {
        prompt: String,
        state: String,
    },
    Notice {
        level: String,
        text: String,
    },
    Error(String),
}

impl Part {
    pub fn from(i: &Value) -> Option<Part> {
        let status = s(i, "status");
        let title = opt(i, "title");
        Some(match i["type"].as_str()? {
            "user_message" => Part::User(s(i, "text")),
            "assistant_message" => Part::Assistant {
                text: s(i, "text"),
                streaming: i["streaming"].as_bool().unwrap_or(false),
            },
            "reasoning" => {
                let t = s(i, "text");
                if t.trim().is_empty() {
                    return None;
                }
                Part::Reasoning(t)
            }
            "proposed_plan" => Part::Plan(s(i, "markdown")),
            "todo_list" => Part::Todo(
                i["steps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|st| (s(st, "status"), s(st, "text")))
                    .collect(),
            ),
            "command_execution" => {
                let input = s(i, "input");
                let mut out = s(i, "output");
                if out.is_empty() && i["outputOmitted"] == true {
                    out = "(output not sent – see T3 Code)".into();
                }
                let state = match i["exitCode"].as_i64() {
                    Some(0) | None => status.clone(),
                    Some(c) => format!("exit {c}"),
                };
                Part::Tool {
                    title: title.unwrap_or_else(|| first_line(&input)),
                    input,
                    output: out,
                    state,
                }
            }
            "file_change" => {
                let file = s(i, "fileName");
                let diff = match (opt(i, "diffStr"), opt(i, "oldStr"), opt(i, "newStr")) {
                    (Some(d), _, _) => d,
                    (None, old, new) if old.is_some() || new.is_some() => mini_diff(
                        &file,
                        old.as_deref().unwrap_or(""),
                        new.as_deref().unwrap_or(""),
                    ),
                    _ => String::new(),
                };
                Part::Diff {
                    file,
                    diff,
                    adds: i["additions"].as_u64().unwrap_or(0),
                    dels: i["deletions"].as_u64().unwrap_or(0),
                }
            }
            "file_search" => Part::Tool {
                title: title.unwrap_or_else(|| "Search files".into()),
                input: s(i, "pattern"),
                output: i["results"]
                    .as_array()
                    .map(|r| {
                        r.iter()
                            .map(|x| s(x, "fileName"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
                state: status,
            },
            "web_search" => Part::Tool {
                title: title.unwrap_or_else(|| "Web search".into()),
                input: i["patterns"]
                    .as_array()
                    .map(|p| {
                        p.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
                output: i["results"]
                    .as_array()
                    .map(|r| {
                        r.iter()
                            .map(|x| format!("{} {}", s(x, "title"), s(x, "url")))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
                state: status,
            },
            "dynamic_tool" => Part::Tool {
                title: title
                    .or_else(|| opt(i, "toolName"))
                    .unwrap_or_else(|| "Tool".into()),
                input: compact(&i["input"]),
                output: compact(&i["output"]),
                state: status,
            },
            "subagent" => Part::Tool {
                title: title.unwrap_or_else(|| "Subagent".into()),
                input: s(i, "prompt"),
                output: opt(i, "result")
                    .or_else(|| opt(i, "progress"))
                    .unwrap_or_default(),
                state: status,
            },
            "approval_request" | "user_input_request" => {
                let q: Vec<String> = i["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|q| s(q, "question"))
                    .collect();
                let prompt = [
                    opt(i, "prompt"),
                    opt(i, "reason"),
                    (!q.is_empty()).then(|| q.join(" · ")),
                    title,
                ]
                .into_iter()
                .flatten()
                .next()
                .unwrap_or_else(|| "A request".into());
                Part::Request {
                    prompt,
                    state: status,
                }
            }
            "checkpoint" => {
                let n = i["filesTotal"]["count"]
                    .as_u64()
                    .unwrap_or(i["files"].as_array().map_or(0, |f| f.len() as u64));
                if n == 0 {
                    return None;
                }
                Part::Notice {
                    level: "info".into(),
                    text: format!("checkpoint · {n} file(s) changed"),
                }
            }
            "error" => Part::Error(
                i["failure"]["message"]
                    .as_str()
                    .unwrap_or("failed")
                    .to_string(),
            ),
            "system_notice" => Part::Notice {
                level: opt(i, "level").unwrap_or_else(|| "warning".into()),
                text: s(i, "message"),
            },
            "run_interrupt_request" | "run_interrupt_result" => Part::Notice {
                level: "info".into(),
                text: s(i, "message"),
            },
            "notification" => Part::Notice {
                level: "info".into(),
                text: s(i, "summary"),
            },
            "compaction" => Part::Notice {
                level: "info".into(),
                text: "context compacted".into(),
            },
            "handoff" | "fork" | "thread_created" => Part::Notice {
                level: "info".into(),
                text: title.unwrap_or_else(|| s(i, "type").replace('_', " ")),
            },
            _ => return None,
        })
    }
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(100)
        .collect()
}

fn compact(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

/// A unified-diff-like view of a replacement (old → new).
fn mini_diff(file: &str, old: &str, new: &str) -> String {
    let mut out = format!("--- a/{file}\n+++ b/{file}\n@@\n");
    for l in old.lines() {
        out.push_str(&format!("-{l}\n"));
    }
    for l in new.lines() {
        out.push_str(&format!("+{l}\n"));
    }
    out
}

// ------------------------------------------------------------------ providers and models

/// A provider T3 Code offers, with its models.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    pub instance: String,
    pub name: String,
    /// `ready`, `error`, … as T3 Code reports it.
    pub status: String,
    /// (slug, name, default).
    pub models: Vec<(String, String, bool)>,
}

/// The enabled, installed providers of `server.getConfig`.
pub fn providers(config: &Value) -> Vec<Provider> {
    config["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["enabled"] != false && p["installed"] != false)
        .map(|p| Provider {
            instance: s(p, "instanceId"),
            name: opt(p, "displayName").unwrap_or_else(|| s(p, "instanceId")),
            status: s(p, "status"),
            models: p["models"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| {
                    (
                        s(m, "slug"),
                        opt(m, "name").unwrap_or_else(|| s(m, "slug")),
                        m["isDefault"] == true,
                    )
                })
                .filter(|m| !m.0.is_empty())
                .collect(),
        })
        .filter(|p| !p.instance.is_empty() && !p.models.is_empty())
        .collect()
}

/// The model a new thread in `project` starts with: the project's, the
/// settings' default, else the first provider's default model.
pub fn default_model(config: &Value, project: Option<&Project>) -> Option<Value> {
    if let Some(m) = project.and_then(|p| p.model.clone()) {
        return Some(m);
    }
    let set = &config["settings"]["defaultModelSelection"];
    if set["model"].is_string() {
        return Some(set.clone());
    }
    let ps = providers(config);
    let p = ps.iter().find(|p| p.status == "ready").or(ps.first())?;
    let m = p.models.iter().find(|m| m.2).or(p.models.first())?;
    Some(json!({ "instanceId": p.instance, "model": m.0 }))
}

/// The runtime mode new threads start with (settings, else full access as in T3 Code).
pub fn default_runtime_mode(config: &Value) -> String {
    config["settings"]["defaultRuntimeMode"]
        .as_str()
        .unwrap_or("full-access")
        .to_string()
}

// ------------------------------------------------------------------ CLI

/// Reads the shell once (the first snapshot).
fn read_shell(conn: &mut Conn) -> Result<Shell> {
    let id = conn.request("orchestration.subscribeShell", json!({}))?;
    let mut shell = Shell::default();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !shell.loaded {
        if Instant::now() > deadline {
            bail!("T3 Code sent no threads");
        }
        let Some(v) = conn.recv()? else { continue };
        if v["requestId"].as_str() != Some(id.as_str()) {
            continue;
        }
        match v["_tag"].as_str() {
            Some("Chunk") => {
                for item in v["values"].as_array().into_iter().flatten() {
                    shell.apply(item);
                }
                conn.ack(&id)?;
            }
            Some("Exit") => {
                return exit_result("subscribeShell", &v["exit"])
                    .map(|_| shell)
                    .map_err(|e| anyhow!(e));
            }
            _ => {}
        }
    }
    let _ = conn.interrupt(&id);
    Ok(shell)
}

/// The thread `spec` names, with the connection to its T3 Code.
pub fn find_thread(on: &str, spec: &str) -> Result<(Conn, ThreadRow)> {
    let mut conn = Conn::open(on)?;
    let shell = read_shell(&mut conn)?;
    let t = shell.resolve(spec)?;
    Ok((conn, t))
}

/// `devcmd t3 send`: one message to a thread; with `wait`, prints the
/// agent's answer once its run ended.
pub fn send(on: &str, spec: &str, text: &str, wait: bool) -> Result<()> {
    if text.trim().is_empty() {
        bail!("the message is empty");
    }
    let (mut conn, t) = find_thread(on, spec)?;
    // Follow the thread from before the message, so no event is missed.
    let sub = conn.request("orchestration.subscribeThread", subscribe_thread(&t.id))?;
    let mut view = ThreadView::default();
    let before: Vec<String>;
    loop {
        let Some(v) = conn.recv()? else { continue };
        if v["requestId"].as_str() == Some(sub.as_str()) && v["_tag"] == "Chunk" {
            for item in v["values"].as_array().into_iter().flatten() {
                view.apply(item);
            }
            conn.ack(&sub)?;
            if view.loaded {
                before = view.runs.iter().map(|r| s(r, "id")).collect();
                break;
            }
        } else if v["requestId"].as_str() == Some(sub.as_str()) && v["_tag"] == "Exit" {
            return exit_result("subscribeThread", &v["exit"])
                .map(|_| ())
                .map_err(|e| anyhow!(e));
        }
    }
    // Send on the same connection, but answer the stream meanwhile.
    let id = conn.request(
        "orchestration.dispatchCommand",
        with_command_id(message(&t.id, text)),
    )?;
    let mut sent = false;
    let mut run: Option<String> = None;
    let started = Instant::now();
    loop {
        let Some(v) = conn.recv()? else {
            if sent && !wait {
                break;
            }
            continue;
        };
        let rid = v["requestId"].as_str().unwrap_or_default();
        match v["_tag"].as_str() {
            Some("Exit") if rid == id => {
                exit_result("message.dispatch", &v["exit"]).map_err(|e| anyhow!(e))?;
                sent = true;
                eprintln!(
                    "\x1b[32m✓\x1b[0m sent to \x1b[1m{}\x1b[0m{}",
                    t.title,
                    if conn.info.place.is_empty() {
                        String::new()
                    } else {
                        format!(" on {}", conn.info.place)
                    }
                );
                if !wait {
                    return Ok(());
                }
            }
            Some("Chunk") if rid == sub => {
                for item in v["values"].as_array().into_iter().flatten() {
                    view.apply(item);
                }
                conn.ack(&sub)?;
            }
            Some("Exit") if rid == sub => bail!(
                "T3 Code ended the thread's stream: {}",
                exit_result("subscribeThread", &v["exit"])
                    .err()
                    .unwrap_or_default()
            ),
            _ => {}
        }
        if !wait || !sent {
            continue;
        }
        // The run this message started (or joined): the newest one not there before.
        if run.is_none() {
            run = view
                .runs
                .iter()
                .rev()
                .find(|r| !before.contains(&s(r, "id")))
                .map(|r| s(r, "id"))
                .or_else(|| view.active_run().map(|r| s(r, "id")));
        }
        let state = run
            .as_ref()
            .and_then(|id| view.runs.iter().find(|r| r["id"] == id.as_str()))
            .map(|r| s(r, "status"));
        if let Some(req) = view.pending().first() {
            eprintln!(
                "\x1b[33m!\x1b[0m the agent waits for an answer: {} – answer it in T3 Code or: devcmd t3 chat {}",
                req.prompt,
                short_id(&t.id)
            );
        }
        match state.as_deref() {
            Some("completed" | "failed" | "interrupted" | "cancelled" | "rolled_back") => {
                let ord = run
                    .as_ref()
                    .and_then(|id| view.items.iter().position(|i| i["runId"] == id.as_str()))
                    .unwrap_or(0);
                let answer = view.items[ord..]
                    .iter()
                    .rev()
                    .find(|i| {
                        i["type"] == "assistant_message" && i["runId"].as_str() == run.as_deref()
                    })
                    .map(|i| s(i, "text"));
                let error = view.items[ord..]
                    .iter()
                    .rev()
                    .find(|i| i["type"] == "error" && i["runId"].as_str() == run.as_deref())
                    .map(|i| {
                        i["failure"]["message"]
                            .as_str()
                            .unwrap_or("failed")
                            .to_string()
                    });
                if let Some(a) = answer {
                    println!("{}", a.trim_end());
                }
                if state.as_deref() != Some("completed") {
                    bail!(
                        "the run {}{}",
                        state.unwrap_or_default(),
                        error.map(|e| format!(": {e}")).unwrap_or_default()
                    );
                }
                return Ok(());
            }
            _ if run.is_none() && started.elapsed() > Duration::from_secs(60) => {
                bail!("no run started for the message")
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_roundtrip() {
        for ms in [0u64, 1_766_140_246_673, 951_782_400_000, 4_102_444_799_999] {
            assert_eq!(super::ms(&iso_from_ms(ms)), Some(ms), "{}", iso_from_ms(ms));
        }
        assert_eq!(iso_from_ms(1_766_140_246_673), "2025-12-19T10:30:46.673Z");
    }

    #[test]
    fn protocol_check() {
        assert!(check_protocol(2, "0.1.16").is_ok());
        let e = check_protocol(3, "0.2.0").unwrap_err().to_string();
        assert!(
            e.contains("protocol 3") && e.contains("devcmd update"),
            "{e}"
        );
        assert!(
            check_protocol(1, "0.0.9")
                .unwrap_err()
                .to_string()
                .contains("update T3 Code")
        );
    }

    fn thread(id: &str, title: &str, extra: Value) -> Value {
        let mut t = json!({
            "id": id, "projectId": "p1", "title": title, "providerInstanceId": "claudeAgent",
            "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
            "runtimeMode": "full-access", "status": "idle", "updatedAt": "2026-12-19T10:00:00.000Z",
            "lineage": { "parentThreadId": null }, "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "settledOverride": null, "settledAt": null, "deletedAt": null, "someFutureField": { "x": 1 },
        });
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        t
    }

    #[test]
    fn shell_snapshot_and_updates() {
        let mut sh = Shell::default();
        let snap = json!({ "kind": "snapshot", "snapshot": {
            "projects": [{ "id": "p1", "title": "web", "workspaceRoot": "/w", "defaultModelSelection": null, "archivedAt": null }],
            "threads": [
                thread("thread:project:p1:aaaa1111-x", "Login form", json!({ "status": "running", "updatedAt": "2026-12-19T11:00:00.000Z" })),
                thread("thread:project:p1:bbbb2222-x", "Docs", json!({ "latestRunCompletedAt": "2026-12-19T09:00:00.000Z", "lastVisitedAt": "2026-12-19T08:00:00.000Z" })),
                thread("thread:project:p1:cccc3333-x", "child", json!({ "lineage": { "parentThreadId": "thread:project:p1:aaaa1111-x" } })),
            ],
            "archivedThreads": [thread("thread:project:p1:dddd4444-x", "Old", json!({}))],
        }});
        assert!(sh.apply(&snap));
        // The projects' metadata refresh keeps the threads.
        sh.apply(&json!({ "kind": "snapshot", "resolvedRepositoryIdentityRoots": ["/w"], "snapshot": { "projects": [{ "id": "p1", "title": "web app", "workspaceRoot": "/w" }], "threads": [], "archivedThreads": [] } }));
        assert_eq!(sh.projects[0].title, "web app");
        assert!(!sh.apply(&json!({ "kind": "unknown-future-kind" })));
        let rows = sh.threads(false);
        assert_eq!(
            rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            ["Login form", "Docs"]
        );
        assert_eq!(rows[0].activity, Activity::Running("running".into()));
        assert!(rows[1].unread && !rows[0].unread);
        assert_eq!(rows[0].model, "claude-opus-5-5");
        assert_eq!(sh.threads(true).len(), 3);
        // A sparse patch and a pending approval.
        sh.apply(&json!({ "kind": "thread.patched", "location": "active", "threadId": "thread:project:p1:aaaa1111-x", "patch": { "title": "Login", "pendingRuntimeRequest": { "id": "r1", "kind": "command" } } }));
        let t = sh.thread("thread:project:p1:aaaa1111-x").unwrap();
        assert_eq!(
            (t.title.as_str(), t.activity.clone()),
            ("Login", Activity::Waiting("approval".into()))
        );
        // Resolving by short id and by title.
        assert_eq!(sh.resolve("bbbb").unwrap().title, "Docs");
        assert_eq!(sh.resolve("logi").unwrap().title, "Login");
        assert!(sh.resolve("zzz").is_err());
        sh.apply(&json!({ "kind": "thread.removed", "location": "active", "threadId": "thread:project:p1:bbbb2222-x" }));
        assert_eq!(sh.threads(false).len(), 1);
        // Archived threads come by request; they replace the archived ones.
        sh.set_archived(&json!({ "threads": [thread("thread:project:p1:bbbb2222-x", "Docs", json!({})), thread("thread:project:p1:aaaa1111-x", "dup", json!({}))] }));
        assert_eq!(
            sh.threads(true)
                .iter()
                .filter(|t| t.archived)
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["Docs"]
        );
        sh.apply(&json!({ "kind": "project.removed", "projectId": "p1" }));
        assert!(sh.projects.is_empty());
    }

    fn item(id: &str, ord: u64, kind: &str, extra: Value) -> Value {
        let mut i = json!({ "id": id, "ordinal": ord, "type": kind, "status": "completed", "parentItemId": null, "title": null, "runId": "run1" });
        for (k, v) in extra.as_object().unwrap() {
            i[k] = v.clone();
        }
        i
    }

    #[test]
    fn thread_view_follows_events() {
        let mut v = ThreadView::default();
        v.apply(&json!({ "kind": "snapshot", "snapshotSequence": 3, "projection": {
            "thread": { "id": "t1", "projectId": "p1", "title": "T" },
            "runs": [{ "id": "run1", "ordinal": 1, "status": "running" }],
            "runtimeRequests": [],
            "turnItems": [],
            "visibleTurnItems": [
                { "item": item("u1", 1, "user_message", json!({ "text": "hello" })) },
                { "item": item("a1", 3, "assistant_message", json!({ "text": "Hi", "streaming": true, "messageId": "m1" })) },
            ],
        }}));
        assert!(v.loaded && v.active_run().is_some());
        // A tool call between them, streamed text, a delta, an unknown event.
        v.apply(&json!({ "kind": "event", "sequence": 4, "event": { "type": "turn-item.updated", "payload": item("c1", 2, "command_execution", json!({ "input": "ls", "output": "a\nb", "exitCode": 0 })) } }));
        v.apply(&json!({ "kind": "event", "sequence": 5, "event": { "type": "message.updated", "payload": { "id": "m1", "text": "Hi there", "streaming": true } } }));
        v.apply(&json!({ "kind": "text-delta", "sequence": 6, "target": "turn-item", "id": "a1", "offset": 8, "chunk": "!", "done": true }));
        v.apply(&json!({ "kind": "event", "sequence": 7, "event": { "type": "some.future-event", "payload": {} } }));
        v.apply(&json!({ "kind": "event", "sequence": 8, "event": { "type": "turn-item.updated", "payload": item("x1", 9, "brand_new_type", json!({})) } }));
        let parts = v.parts();
        assert_eq!(parts[0], Part::User("hello".into()));
        assert!(
            matches!(&parts[1], Part::Tool { title, output, .. } if title == "ls" && output == "a\nb")
        );
        assert_eq!(
            parts[2],
            Part::Assistant {
                text: "Hi there!".into(),
                streaming: false
            }
        );
        assert_eq!(parts.len(), 3);
        assert_eq!(v.last_answer().as_deref(), Some("Hi there!"));
        // An approval request.
        v.apply(&json!({ "kind": "event", "sequence": 9, "event": { "type": "turn-item.updated", "payload": item("q1", 10, "approval_request", json!({ "requestId": "r1", "requestKind": "command", "prompt": "rm -rf build", "options": [{ "decision": "accept", "label": "Run it" }] })) } }));
        v.apply(&json!({ "kind": "event", "sequence": 10, "event": { "type": "runtime-request.updated", "payload": { "id": "r1", "kind": "command", "status": "pending" } } }));
        let p = v.pending();
        assert_eq!(p.len(), 1);
        assert_eq!(
            (
                p[0].prompt.as_str(),
                p[0].decisions()[0].1.as_str(),
                p[0].is_question()
            ),
            ("rm -rf build", "Run it", false)
        );
        v.apply(&json!({ "kind": "event", "sequence": 11, "event": { "type": "run.updated", "payload": { "id": "run1", "ordinal": 1, "status": "completed" } } }));
        assert!(v.active_run().is_none());
        v.apply(&json!({ "kind": "event", "sequence": 12, "event": { "type": "thread.settled", "payload": { "id": "t1", "projectId": "p1", "title": "Renamed" } } }));
        assert_eq!(v.thread["title"], "Renamed");
    }

    #[test]
    fn commands_and_models() {
        let m = message("t1", "hi");
        assert_eq!(
            (
                m["type"].as_str(),
                m["dispatchMode"]["type"].as_str(),
                m["text"].as_str()
            ),
            (
                Some("message.dispatch"),
                Some("start_immediately"),
                Some("hi")
            )
        );
        assert!(
            with_command_id(m)["commandId"]
                .as_str()
                .unwrap()
                .starts_with("devcmd-")
        );
        assert_eq!(thread_cmd("thread.unsettle", "t1")["reason"], "user");
        let l = launch(
            "p1",
            "",
            &json!({ "instanceId": "codex", "model": "gpt" }),
            "full-access",
            "\n  Fix the login form\nplease",
        );
        assert_eq!(
            (l["title"].as_str(), l["generateTitle"].as_bool()),
            (Some("Fix the login form"), Some(true))
        );
        let cfg = json!({ "providers": [
            { "instanceId": "codex", "enabled": true, "installed": true, "status": "error", "models": [] },
            { "instanceId": "claudeAgent", "displayName": "Claude", "enabled": true, "installed": true, "status": "ready", "models": [{ "slug": "opus", "name": "Opus", "isDefault": true }, { "slug": "sonnet", "name": "Sonnet" }] },
            { "instanceId": "off", "enabled": false, "installed": true, "models": [{ "slug": "x", "name": "X" }] },
        ], "settings": { "defaultRuntimeMode": "auto" } });
        let ps = providers(&cfg);
        assert_eq!(ps.len(), 1);
        assert_eq!(
            default_model(&cfg, None).unwrap(),
            json!({ "instanceId": "claudeAgent", "model": "opus" })
        );
        let p = Project {
            model: Some(json!({ "instanceId": "codex", "model": "gpt" })),
            ..Default::default()
        };
        assert_eq!(default_model(&cfg, Some(&p)).unwrap()["model"], "gpt");
        assert_eq!(default_runtime_mode(&cfg), "auto");
        assert_eq!(short_id("thread:project:p1:e11ac1a9-d9cc"), "e11ac1a9");
    }

    #[test]
    fn exit_failures_are_readable() {
        let e = exit_result("orchestration.dispatchCommand", &json!({ "_tag": "Failure", "cause": { "_tag": "Fail", "error": { "_tag": "X", "message": "thread is busy" } } })).unwrap_err();
        assert_eq!(e, "dispatchCommand: thread is busy");
        assert_eq!(
            exit_result("x", &json!({ "_tag": "Success", "value": 1 })),
            Ok(json!(1))
        );
    }
}
