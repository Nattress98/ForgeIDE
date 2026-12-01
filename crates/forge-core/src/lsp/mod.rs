//! A generic, language-agnostic LSP client over stdio.
//!
//! One reader thread parses `Content-Length` framed JSON-RPC from the
//! server's stdout and dispatches it; one writer thread serialises outgoing
//! messages; one stderr thread keeps a bounded diagnostic log. No async
//! runtime. Server-to-client requests are answered automatically (see
//! [`ServerRequestHandler`] to override).
//!
//! Positions use the same units as [`crate::documents`]: 0-based line,
//! UTF-16 character.

mod capabilities;
pub mod framing;
mod uri;

pub use capabilities::{
    STANDARD_TOKEN_MODIFIERS, STANDARD_TOKEN_TYPES, SemanticToken, SemanticTokensLegend,
    decode_semantic_tokens, default_client_capabilities,
};
pub use uri::{path_str_to_uri, path_to_uri, uri_to_path, uri_to_path_str};

use crate::documents::{Position, Range, TextEdit};
use crate::proc_tree;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// JSON-RPC `MethodNotFound`.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// LSP `RequestCancelled`.
pub const REQUEST_CANCELLED: i64 = -32800;
/// LSP `ContentModified`.
pub const CONTENT_MODIFIED: i64 = -32801;

const STDERR_LOG_LINES: usize = 2000;

/// Errors from LSP requests.
#[derive(Debug, Clone, thiserror::Error)]
pub enum LspError {
    /// No response within the timeout (the request may still be pending).
    #[error("request timed out")]
    Timeout,
    /// The request was cancelled with [`PendingRequest::cancel`].
    #[error("request cancelled")]
    Cancelled,
    /// The server connection closed.
    #[error("language server connection closed")]
    Disconnected,
    /// The server answered with a JSON-RPC error.
    #[error("server error {code}: {message}")]
    Server {
        /// JSON-RPC error code.
        code: i64,
        /// Error message.
        message: String,
        /// Optional `data` payload.
        data: Option<Value>,
    },
    /// Local I/O or protocol failure.
    #[error("lsp i/o error: {0}")]
    Io(String),
}

/// Whether a [`ServerNotification`] arrived as a notification or a request
/// (requests have already been answered by the time you see them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// A JSON-RPC notification.
    Notification,
    /// A server-to-client request (already auto-replied).
    Request,
}

/// A message from the server surfaced to the application.
#[derive(Debug, Clone)]
pub struct ServerNotification {
    /// Notification or (already answered) request.
    pub kind: MessageKind,
    /// LSP method, e.g. `textDocument/publishDiagnostics`.
    pub method: String,
    /// Params (`Null` if absent).
    pub params: Value,
}

/// An error reply a [`ServerRequestHandler`] wants to send.
#[derive(Debug, Clone)]
pub struct ResponseError {
    /// JSON-RPC error code.
    pub code: i64,
    /// Message.
    pub message: String,
}

/// Override hook for server-to-client requests. Return `None` to fall back to
/// the built-in behaviour.
pub trait ServerRequestHandler: Send + Sync {
    /// Handle `method`; `Some(result)` replaces the default reply.
    fn handle(&self, method: &str, params: &Value) -> Option<Result<Value, ResponseError>>;
}

/// A dynamic `workspace/didChangeWatchedFiles` registration.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchRegistration {
    /// Registration id.
    pub id: String,
    /// `FileSystemWatcher` objects (`globPattern`, optional `kind`).
    pub watchers: Vec<Value>,
}

/// Parsed `initialize` response.
#[derive(Debug, Clone)]
pub struct InitializeResult {
    /// The raw result.
    pub raw: Value,
    /// `serverInfo.name`.
    pub server_name: Option<String>,
    /// `serverInfo.version`.
    pub server_version: Option<String>,
    /// `capabilities.semanticTokensProvider.legend`, if static.
    pub semantic_legend: Option<SemanticTokensLegend>,
    /// Negotiated `capabilities.positionEncoding`, if any.
    pub position_encoding: Option<String>,
}

impl InitializeResult {
    fn parse(raw: Value) -> Self {
        let caps = &raw["capabilities"];
        Self {
            server_name: raw["serverInfo"]["name"].as_str().map(str::to_owned),
            server_version: raw["serverInfo"]["version"].as_str().map(str::to_owned),
            semantic_legend: SemanticTokensLegend::from_json(
                &caps["semanticTokensProvider"]["legend"],
            ),
            position_encoding: caps["positionEncoding"].as_str().map(str::to_owned),
            raw,
        }
    }
}

type Reply = Result<Value, LspError>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Inner {
    writer: Mutex<Option<Sender<Vec<u8>>>>,
    pending: Mutex<HashMap<i64, Sender<Reply>>>,
    next_id: AtomicI64,
    closed: AtomicBool,
    settings: Mutex<HashMap<String, Value>>,
    handler: Mutex<Option<Arc<dyn ServerRequestHandler>>>,
    watchers: Mutex<Vec<WatchRegistration>>,
    stderr: Mutex<VecDeque<String>>,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
}

impl Inner {
    fn send(&self, msg: &Value) -> Result<(), LspError> {
        let body = serde_json::to_vec(msg).map_err(|e| LspError::Io(e.to_string()))?;
        let framed = framing::encode(&body);
        match lock(&self.writer).as_ref() {
            Some(tx) => tx.send(framed).map_err(|_| LspError::Disconnected),
            None => Err(LspError::Disconnected),
        }
    }

    fn fail_all_pending(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, tx) in lock(&self.pending).drain() {
            let _ = tx.send(Err(LspError::Disconnected));
        }
    }

    fn reply_ok(&self, id: &Value, result: Value) {
        let _ = self.send(&json!({"jsonrpc":"2.0","id":id,"result":result}));
    }

    fn reply_err(&self, id: &Value, code: i64, message: &str) {
        let _ =
            self.send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}));
    }

    /// Built-in answers for server-to-client requests.
    fn default_server_request(&self, method: &str, params: &Value) -> Result<Value, ResponseError> {
        match method {
            "workspace/configuration" => {
                let settings = lock(&self.settings);
                let items = params["items"].as_array().cloned().unwrap_or_default();
                Ok(Value::Array(
                    items
                        .iter()
                        .map(|it| {
                            it["section"]
                                .as_str()
                                .and_then(|s| settings.get(s).cloned())
                                .unwrap_or(Value::Null)
                        })
                        .collect(),
                ))
            }
            "client/registerCapability" => {
                for reg in params["registrations"].as_array().into_iter().flatten() {
                    if reg["method"] == "workspace/didChangeWatchedFiles" {
                        lock(&self.watchers).push(WatchRegistration {
                            id: reg["id"].as_str().unwrap_or_default().to_owned(),
                            watchers: reg["registerOptions"]["watchers"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default(),
                        });
                    }
                }
                Ok(Value::Null)
            }
            "client/unregisterCapability" => {
                let unregs = params["unregisterations"]
                    .as_array()
                    .or_else(|| params["unregistrations"].as_array());
                for u in unregs.into_iter().flatten() {
                    if let Some(id) = u["id"].as_str() {
                        lock(&self.watchers).retain(|w| w.id != id);
                    }
                }
                Ok(Value::Null)
            }
            "window/workDoneProgress/create" | "window/showMessageRequest" => Ok(Value::Null),
            // Standard "please re-query" requests; nothing to do but ack.
            m if m.starts_with("workspace/") && m.ends_with("/refresh") => Ok(Value::Null),
            _ => Err(ResponseError {
                code: METHOD_NOT_FOUND,
                message: format!("method not found: {method}"),
            }),
        }
    }

    fn handle_server_request(&self, method: &str, params: &Value) -> Result<Value, ResponseError> {
        let custom = lock(&self.handler).clone();
        if let Some(h) = custom
            && let Some(r) = h.handle(method, params)
        {
            return r;
        }
        self.default_server_request(method, params)
    }

    fn dispatch(&self, msg: Value, events: &Sender<ServerNotification>) {
        let method = msg.get("method").and_then(Value::as_str);
        match (method, msg.get("id")) {
            (Some(method), Some(id)) => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                match self.handle_server_request(method, &params) {
                    Ok(v) => self.reply_ok(id, v),
                    Err(e) => self.reply_err(id, e.code, &e.message),
                }
                let _ = events.send(ServerNotification {
                    kind: MessageKind::Request,
                    method: method.to_owned(),
                    params,
                });
            }
            (Some(method), None) => {
                let _ = events.send(ServerNotification {
                    kind: MessageKind::Notification,
                    method: method.to_owned(),
                    params: msg.get("params").cloned().unwrap_or(Value::Null),
                });
            }
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { return };
                let Some(tx) = lock(&self.pending).remove(&id) else {
                    return;
                };
                let reply = match msg.get("error") {
                    Some(e) => Err(LspError::Server {
                        code: e["code"].as_i64().unwrap_or(0),
                        message: e["message"].as_str().unwrap_or_default().to_owned(),
                        data: e.get("data").cloned(),
                    }),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(reply);
            }
            (None, None) => {}
        }
    }
}

/// An in-flight request started with [`LspClient::request_async`].
pub struct PendingRequest {
    id: i64,
    rx: Mutex<Receiver<Reply>>,
    inner: Arc<Inner>,
    cancelled: AtomicBool,
}

impl PendingRequest {
    /// The JSON-RPC id.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Wait up to `timeout` for the response. On [`LspError::Timeout`] the
    /// request is still pending: wait again or [`cancel`](Self::cancel).
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Value, LspError> {
        match lock(&self.rx).recv_timeout(timeout) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Err(LspError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(if self.cancelled.load(Ordering::SeqCst) {
                LspError::Cancelled
            } else {
                LspError::Disconnected
            }),
        }
    }

    /// Send `$/cancelRequest` and stop waiting; a late response is dropped.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        lock(&self.inner.pending).remove(&self.id);
        let _ = self
            .inner
            .send(&json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":self.id}}));
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        lock(&self.inner.pending).remove(&self.id);
    }
}

/// A running LSP client. `Send + Sync`: share it behind an `Arc`.
pub struct LspClient {
    inner: Arc<Inner>,
}

impl LspClient {
    /// Spawn `program` with piped stdio and start the I/O threads. The
    /// receiver yields every server notification (and, after auto-reply, every
    /// server request) until the server exits.
    pub fn start(
        program: impl AsRef<OsStr>,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> std::io::Result<(LspClient, Receiver<ServerNotification>)> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        if let Some(c) = cwd {
            cmd.current_dir(c);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        proc_tree::prepare(&mut cmd);
        cmd.stdin(Stdio::piped());
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take();
        let pid = child.id();
        let (client, rx) = Self::from_io(stdout, stdin, Some((child, pid)));
        if let Some(stderr) = stderr {
            let inner = client.inner.clone();
            thread::spawn(move || {
                use std::io::BufRead;
                let mut r = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match r.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&buf)
                                .trim_end_matches(['\r', '\n'])
                                .to_owned();
                            let mut log = lock(&inner.stderr);
                            if log.len() >= STDERR_LOG_LINES {
                                log.pop_front();
                            }
                            log.push_back(line);
                        }
                    }
                }
            });
        }
        Ok((client, rx))
    }

    /// Build a client over arbitrary streams (used for tests and non-process
    /// transports). `process` is `(child, pid)` when we own a process.
    pub(crate) fn from_io(
        reader: impl Read + Send + 'static,
        mut writer: impl Write + Send + 'static,
        process: Option<(Child, u32)>,
    ) -> (LspClient, Receiver<ServerNotification>) {
        let (wtx, wrx) = mpsc::channel::<Vec<u8>>();
        let (etx, erx) = mpsc::channel::<ServerNotification>();
        let (child, pid) = match process {
            Some((c, p)) => (Some(c), Some(p)),
            None => (None, None),
        };
        let inner = Arc::new(Inner {
            writer: Mutex::new(Some(wtx)),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicI64::new(1),
            closed: AtomicBool::new(false),
            settings: Mutex::new(HashMap::new()),
            handler: Mutex::new(None),
            watchers: Mutex::new(Vec::new()),
            stderr: Mutex::new(VecDeque::new()),
            child: Mutex::new(child),
            pid,
        });
        thread::spawn(move || {
            while let Ok(bytes) = wrx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let rin = inner.clone();
        thread::spawn(move || {
            let mut r = BufReader::new(reader);
            while let Ok(Some(body)) = framing::read_frame(&mut r) {
                if let Ok(msg) = serde_json::from_slice::<Value>(&body) {
                    rin.dispatch(msg, &etx);
                }
            }
            rin.fail_all_pending();
        });
        (LspClient { inner }, erx)
    }

    /// Start a request without blocking.
    pub fn request_async(&self, method: &str, params: Value) -> PendingRequest {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        lock(&self.inner.pending).insert(id, tx.clone());
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if let Err(e) = self.inner.send(&msg) {
            lock(&self.inner.pending).remove(&id);
            let _ = tx.send(Err(e));
        } else if self.inner.closed.load(Ordering::SeqCst)
            && lock(&self.inner.pending).remove(&id).is_some()
        {
            let _ = tx.send(Err(LspError::Disconnected));
        }
        PendingRequest {
            id,
            rx: Mutex::new(rx),
            inner: self.inner.clone(),
            cancelled: AtomicBool::new(false),
        }
    }

    /// Send a request and block for the response. On timeout the request is
    /// cancelled with `$/cancelRequest`.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        let p = self.request_async(method, params);
        match p.recv_timeout(timeout) {
            Err(LspError::Timeout) => {
                p.cancel();
                Err(LspError::Timeout)
            }
            other => other,
        }
    }

    /// Send a notification.
    pub fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        self.inner
            .send(&json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    /// Provide `workspace/configuration` answers, keyed by section name.
    /// Unknown sections answer `null`.
    pub fn set_settings(&self, settings: HashMap<String, Value>) {
        *lock(&self.inner.settings) = settings;
    }

    /// Install an override handler for server-to-client requests.
    pub fn set_request_handler(&self, handler: Arc<dyn ServerRequestHandler>) {
        *lock(&self.inner.handler) = Some(handler);
    }

    /// Currently registered `workspace/didChangeWatchedFiles` watchers.
    pub fn watched_file_registrations(&self) -> Vec<WatchRegistration> {
        lock(&self.inner.watchers).clone()
    }

    /// The most recent stderr lines of the server (bounded).
    pub fn stderr_log(&self) -> Vec<String> {
        lock(&self.inner.stderr).iter().cloned().collect()
    }

    /// Whether the connection to the server is still open.
    pub fn is_alive(&self) -> bool {
        !self.inner.closed.load(Ordering::SeqCst)
    }

    /// Process id of the server, if we spawned it.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    /// Send `initialize` (with `root` as root and sole workspace folder) and,
    /// on success, `initialized`.
    pub fn initialize(
        &self,
        root: &Path,
        capabilities: Value,
        initialization_options: Value,
        timeout: Duration,
    ) -> Result<InitializeResult, LspError> {
        let root_uri = path_to_uri(root);
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "Forge", "version": crate::VERSION },
            "locale": "en",
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": capabilities,
        });
        if !initialization_options.is_null() {
            params["initializationOptions"] = initialization_options;
        }
        let raw = self.request("initialize", params, timeout)?;
        self.notify("initialized", json!({}))?;
        Ok(InitializeResult::parse(raw))
    }

    /// `shutdown` then `exit`, then wait for the process (if we own one).
    /// Returns `true` if it exited by itself within `timeout`; otherwise the
    /// process tree is killed and `false` is returned.
    pub fn shutdown_and_exit(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let _ = self.request("shutdown", Value::Null, timeout);
        let _ = self.notify("exit", Value::Null);
        loop {
            let mut guard = lock(&self.inner.child);
            match guard.as_mut() {
                None => return true,
                Some(c) => {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        return true;
                    }
                }
            }
            drop(guard);
            if Instant::now() >= deadline {
                self.kill();
                return false;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    /// Kill the server's whole process tree.
    pub fn kill(&self) {
        let mut guard = lock(&self.inner.child);
        if let Some(c) = guard.as_mut() {
            if matches!(c.try_wait(), Ok(Some(_))) {
                return;
            }
            if let Some(pid) = self.inner.pid {
                proc_tree::kill_tree(pid);
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    // ---- document sync ----

    /// `textDocument/didOpen`.
    pub fn did_open(
        &self,
        uri: &str,
        language_id: &str,
        version: i32,
        text: &str,
    ) -> Result<(), LspError> {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{"uri":uri,"languageId":language_id,"version":version,"text":text}}),
        )
    }

    /// `textDocument/didChange` with incremental changes. `edits` use the
    /// [`crate::documents`] convention (all ranges refer to the document
    /// before the batch); they are sent in descending position order so each
    /// sequentially-applied LSP change stays valid.
    pub fn did_change(&self, uri: &str, version: i32, edits: &[TextEdit]) -> Result<(), LspError> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": content_changes(edits),
            }),
        )
    }

    /// `textDocument/didChange` replacing the whole document.
    pub fn did_change_full(&self, uri: &str, version: i32, text: &str) -> Result<(), LspError> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": [{"text": text}],
            }),
        )
    }

    /// `textDocument/didClose`.
    pub fn did_close(&self, uri: &str) -> Result<(), LspError> {
        self.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))
    }

    /// `textDocument/didSave`, optionally with the full text.
    pub fn did_save(&self, uri: &str, text: Option<&str>) -> Result<(), LspError> {
        let mut p = json!({"textDocument":{"uri":uri}});
        if let Some(t) = text {
            p["text"] = json!(t);
        }
        self.notify("textDocument/didSave", p)
    }

    /// `workspace/didChangeWatchedFiles`.
    pub fn did_change_watched_files(
        &self,
        changes: &[(String, FileChangeKind)],
    ) -> Result<(), LspError> {
        let changes: Vec<Value> = changes
            .iter()
            .map(|(uri, k)| json!({"uri": uri, "type": *k as u8}))
            .collect();
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": changes}),
        )
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        // Closing the writer closes the server's stdin; then make sure the
        // process tree is gone.
        *lock(&self.inner.writer) = None;
        self.kill();
    }
}

/// `FileChangeType` of `workspace/didChangeWatchedFiles`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FileChangeKind {
    /// File created.
    Created = 1,
    /// File changed.
    Changed = 2,
    /// File deleted.
    Deleted = 3,
}

/// Convert a [`Position`] to LSP JSON.
pub fn position_to_json(p: Position) -> Value {
    json!({"line": p.line, "character": p.character})
}

/// Convert a [`Range`] to LSP JSON.
pub fn range_to_json(r: Range) -> Value {
    json!({"start": position_to_json(r.start), "end": position_to_json(r.end)})
}

/// Parse an LSP position object.
pub fn position_from_json(v: &Value) -> Option<Position> {
    Some(Position::new(
        u32::try_from(v["line"].as_u64()?).ok()?,
        u32::try_from(v["character"].as_u64()?).ok()?,
    ))
}

/// Parse an LSP range object.
pub fn range_from_json(v: &Value) -> Option<Range> {
    Some(Range {
        start: position_from_json(&v["start"])?,
        end: position_from_json(&v["end"])?,
    })
}

/// Build `contentChanges` from a batch of simultaneous edits: descending
/// start order, so applying them one after another is equivalent.
fn content_changes(edits: &[TextEdit]) -> Vec<Value> {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    sorted
        .iter()
        .map(|e| json!({"range": range_to_json(e.range), "text": e.text}))
        .collect()
}

#[cfg(test)]
mod tests;
