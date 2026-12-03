//! A generic, adapter-agnostic Debug Adapter Protocol client over stdio.
//!
//! Same shape as [`crate::lsp::LspClient`]: a reader thread parses
//! `Content-Length` framed JSON (the framing is shared with LSP), a writer
//! thread serialises outgoing messages, a stderr thread keeps a bounded log.
//! No async runtime. Responses are correlated by `request_seq`; events and
//! reverse requests are surfaced on the events channel.
//!
//! The protocol layer knows nothing about netcoredbg; see
//! [`crate::netcoredbg`] for the engine acquisition and launch recipe.

pub mod hub;
mod types;

pub use types::{
    Breakpoint, Capabilities, EvaluateResult, Scope, SourceBreakpoint, StackFrame, StackTrace,
    StoppedEvent, Thread, Variable,
};

use crate::lsp::framing;
use crate::proc_tree;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const STDERR_LOG_LINES: usize = 2000;
/// Timeout applied by the typed helpers unless changed with
/// [`DapClient::set_default_timeout`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors from DAP requests.
#[derive(Debug, Clone, thiserror::Error)]
pub enum DapError {
    /// No response within the timeout.
    #[error("request timed out")]
    Timeout,
    /// The adapter connection closed.
    #[error("debug adapter connection closed")]
    Disconnected,
    /// The adapter answered with `success: false`.
    #[error("{command} failed: {message}")]
    Failed {
        /// The request command.
        command: String,
        /// The response `message` (or the structured error format string).
        message: String,
        /// The response `body`, if any.
        body: Option<Value>,
    },
    /// Local I/O, protocol or usage failure.
    #[error("dap error: {0}")]
    Io(String),
}

/// A message from the adapter surfaced to the application.
#[derive(Debug, Clone, PartialEq)]
pub enum DapEvent {
    /// `initialized`: the adapter is ready for breakpoint configuration.
    Initialized,
    /// `stopped`.
    Stopped(StoppedEvent),
    /// `continued`.
    Continued {
        /// Thread that continued.
        thread_id: i64,
        /// Whether all threads continued (defaults to true).
        all_threads_continued: bool,
    },
    /// `exited`: the debuggee process exited.
    Exited {
        /// Process exit code.
        exit_code: i64,
    },
    /// `terminated`: the debug session ended.
    Terminated,
    /// `output`.
    Output {
        /// `console`, `stdout`, `stderr`, `important`, ... (default `console`).
        category: String,
        /// The text.
        output: String,
    },
    /// `thread`.
    Thread {
        /// `started` or `exited`.
        reason: String,
        /// Thread id.
        thread_id: i64,
    },
    /// `breakpoint` (changed / new / removed).
    Breakpoint {
        /// `changed`, `new` or `removed`.
        reason: String,
        /// The breakpoint.
        breakpoint: Breakpoint,
    },
    /// Any other event (`module`, `process`, `capabilities`, ...).
    Other {
        /// Event name.
        event: String,
        /// Event body (`Null` if absent).
        body: Value,
    },
    /// A reverse request from the adapter (already answered; see
    /// [`ReverseRequestHandler`]).
    ReverseRequest {
        /// Command, e.g. `runInTerminal`.
        command: String,
        /// Arguments (`Null` if absent).
        arguments: Value,
    },
    /// `startDebugging` reverse request (already acknowledged): the adapter
    /// wants the client to open a child debug session (js-debug does this for
    /// every Node worker, child process and browser target). See [`hub`].
    StartDebugging {
        /// `launch` or `attach`.
        request: String,
        /// The configuration for the child session's launch/attach request.
        configuration: Value,
    },
    /// The adapter connection closed (always the last event).
    Closed,
}

impl DapEvent {
    fn from_wire(name: &str, body: Value) -> DapEvent {
        let i = |k: &str| body[k].as_i64().unwrap_or(0);
        let s = |k: &str, d: &str| body[k].as_str().unwrap_or(d).to_owned();
        match name {
            "initialized" => DapEvent::Initialized,
            "stopped" => DapEvent::Stopped(StoppedEvent::parse(&body)),
            "continued" => DapEvent::Continued {
                thread_id: i("threadId"),
                all_threads_continued: body["allThreadsContinued"].as_bool().unwrap_or(true),
            },
            "exited" => DapEvent::Exited {
                exit_code: i("exitCode"),
            },
            "terminated" => DapEvent::Terminated,
            "output" => DapEvent::Output {
                category: s("category", "console"),
                output: s("output", ""),
            },
            "thread" => DapEvent::Thread {
                reason: s("reason", ""),
                thread_id: i("threadId"),
            },
            "breakpoint" => DapEvent::Breakpoint {
                reason: s("reason", ""),
                breakpoint: Breakpoint::parse(&body["breakpoint"]),
            },
            _ => DapEvent::Other {
                event: name.to_owned(),
                body,
            },
        }
    }
}

/// An error reply a [`ReverseRequestHandler`] wants to send.
#[derive(Debug, Clone)]
pub struct ReverseRequestError {
    /// The response `message`.
    pub message: String,
}

/// Override hook for adapter-to-client requests. Return `None` to fall back
/// to the built-in behaviour (a failure response, for every command).
pub trait ReverseRequestHandler: Send + Sync {
    /// Handle `command`; `Some(Ok(body))` is a success response.
    fn handle(
        &self,
        command: &str,
        arguments: &Value,
    ) -> Option<Result<Value, ReverseRequestError>>;
}

type Reply = Result<Value, DapError>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Inner {
    writer: Mutex<Option<Sender<Vec<u8>>>>,
    pending: Mutex<HashMap<i64, (String, Sender<Reply>)>>,
    next_seq: AtomicI64,
    closed: AtomicBool,
    initialized: (Mutex<bool>, Condvar),
    handler: Mutex<Option<Arc<dyn ReverseRequestHandler>>>,
    stderr: Mutex<VecDeque<String>>,
    child: Mutex<Option<Child>>,
    /// TCP transport: shut down by [`DapClient::kill`] to unblock the reader.
    socket: Mutex<Option<std::net::TcpStream>>,
    pid: Option<u32>,
    timeout: Mutex<Duration>,
}

impl Inner {
    fn send(&self, msg: &Value) -> Result<(), DapError> {
        let body = serde_json::to_vec(msg).map_err(|e| DapError::Io(e.to_string()))?;
        let framed = framing::encode(&body);
        match lock(&self.writer).as_ref() {
            Some(tx) => tx.send(framed).map_err(|_| DapError::Disconnected),
            None => Err(DapError::Disconnected),
        }
    }

    fn fail_all_pending(&self) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, (_, tx)) in lock(&self.pending).drain() {
            let _ = tx.send(Err(DapError::Disconnected));
        }
        self.initialized.1.notify_all();
    }

    fn respond(&self, req: &Value, result: Result<Value, ReverseRequestError>) {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({
            "seq": seq,
            "type": "response",
            "request_seq": req["seq"],
            "command": req["command"],
        });
        match result {
            Ok(body) => {
                msg["success"] = json!(true);
                if !body.is_null() {
                    msg["body"] = body;
                }
            }
            Err(e) => {
                msg["success"] = json!(false);
                msg["message"] = json!(e.message);
            }
        }
        let _ = self.send(&msg);
    }

    fn handle_reverse(
        &self,
        command: &str,
        arguments: &Value,
    ) -> Result<Value, ReverseRequestError> {
        let custom = lock(&self.handler).clone();
        if let Some(h) = custom
            && let Some(r) = h.handle(command, arguments)
        {
            return r;
        }
        Err(ReverseRequestError {
            message: format!("reverse request `{command}` is not supported by this client"),
        })
    }

    fn dispatch(&self, msg: Value, events: &Sender<DapEvent>) {
        match msg["type"].as_str() {
            Some("event") => {
                let name = msg["event"].as_str().unwrap_or_default();
                if name == "initialized" {
                    *lock(&self.initialized.0) = true;
                    self.initialized.1.notify_all();
                }
                let body = msg.get("body").cloned().unwrap_or(Value::Null);
                let _ = events.send(DapEvent::from_wire(name, body));
            }
            Some("request") => {
                let command = msg["command"].as_str().unwrap_or_default().to_owned();
                let arguments = msg.get("arguments").cloned().unwrap_or(Value::Null);
                if command == "startDebugging" && lock(&self.handler).is_none() {
                    self.respond(&msg, Ok(Value::Null));
                    let _ = events.send(DapEvent::StartDebugging {
                        request: arguments["request"].as_str().unwrap_or("attach").to_owned(),
                        configuration: arguments["configuration"].clone(),
                    });
                    return;
                }
                let r = self.handle_reverse(&command, &arguments);
                self.respond(&msg, r);
                let _ = events.send(DapEvent::ReverseRequest { command, arguments });
            }
            Some("response") => {
                let Some(seq) = msg["request_seq"].as_i64() else {
                    return;
                };
                let Some((command, tx)) = lock(&self.pending).remove(&seq) else {
                    return;
                };
                let reply = if msg["success"].as_bool().unwrap_or(false) {
                    Ok(msg.get("body").cloned().unwrap_or(Value::Null))
                } else {
                    let message = msg["message"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| msg["body"]["error"]["format"].as_str().map(str::to_owned))
                        .unwrap_or_else(|| "unknown error".to_owned());
                    Err(DapError::Failed {
                        command,
                        message,
                        body: msg.get("body").cloned(),
                    })
                };
                let _ = tx.send(reply);
            }
            _ => {}
        }
    }
}

/// An in-flight request started with [`DapClient::request_async`].
pub struct PendingRequest {
    seq: i64,
    rx: Mutex<Receiver<Reply>>,
    inner: Arc<Inner>,
}

impl PendingRequest {
    /// The request `seq`.
    pub fn seq(&self) -> i64 {
        self.seq
    }

    /// Wait up to `timeout` for the response. On [`DapError::Timeout`] the
    /// request is still pending: wait again or drop it.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Value, DapError> {
        match lock(&self.rx).recv_timeout(timeout) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Err(DapError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(DapError::Disconnected),
        }
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        lock(&self.inner.pending).remove(&self.seq);
    }
}

/// A running DAP client. `Send + Sync`: share it behind an `Arc`.
pub struct DapClient {
    inner: Arc<Inner>,
}

impl DapClient {
    /// Spawn the adapter `program` with piped stdio and start the I/O
    /// threads. The receiver yields every adapter event (and every reverse
    /// request, after it has been answered), ending with [`DapEvent::Closed`].
    pub fn start(
        program: impl AsRef<OsStr>,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> std::io::Result<(DapClient, Receiver<DapEvent>)> {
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

    /// Build a client over arbitrary streams (tests, TCP transports).
    pub fn from_io(
        reader: impl Read + Send + 'static,
        mut writer: impl Write + Send + 'static,
        process: Option<(Child, u32)>,
    ) -> (DapClient, Receiver<DapEvent>) {
        let (wtx, wrx) = mpsc::channel::<Vec<u8>>();
        let (etx, erx) = mpsc::channel::<DapEvent>();
        let (child, pid) = match process {
            Some((c, p)) => (Some(c), Some(p)),
            None => (None, None),
        };
        let inner = Arc::new(Inner {
            writer: Mutex::new(Some(wtx)),
            pending: Mutex::new(HashMap::new()),
            next_seq: AtomicI64::new(1),
            closed: AtomicBool::new(false),
            initialized: (Mutex::new(false), Condvar::new()),
            handler: Mutex::new(None),
            stderr: Mutex::new(VecDeque::new()),
            child: Mutex::new(child),
            socket: Mutex::new(None),
            pid,
            timeout: Mutex::new(DEFAULT_TIMEOUT),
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
            let _ = etx.send(DapEvent::Closed);
        });
        (DapClient { inner }, erx)
    }

    /// Connect to a DAP server listening on TCP (js-debug's standalone
    /// server). Each connection is an independent debug session.
    pub fn connect_tcp(
        addr: std::net::SocketAddr,
    ) -> std::io::Result<(DapClient, Receiver<DapEvent>)> {
        let stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone()?;
        let keep = stream.try_clone()?;
        let (client, rx) = Self::from_io(reader, stream, None);
        *lock(&client.inner.socket) = Some(keep);
        Ok((client, rx))
    }

    /// Start a request without blocking.
    pub fn request_async(&self, command: &str, arguments: Value) -> PendingRequest {
        let seq = self.inner.next_seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        lock(&self.inner.pending).insert(seq, (command.to_owned(), tx.clone()));
        let mut msg = json!({"seq": seq, "type": "request", "command": command});
        if !arguments.is_null() {
            msg["arguments"] = arguments;
        }
        if let Err(e) = self.inner.send(&msg) {
            lock(&self.inner.pending).remove(&seq);
            let _ = tx.send(Err(e));
        } else if self.inner.closed.load(Ordering::SeqCst)
            && lock(&self.inner.pending).remove(&seq).is_some()
        {
            let _ = tx.send(Err(DapError::Disconnected));
        }
        PendingRequest {
            seq,
            rx: Mutex::new(rx),
            inner: self.inner.clone(),
        }
    }

    /// Send a request and block for the response body.
    pub fn request(
        &self,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, DapError> {
        self.request_async(command, arguments).recv_timeout(timeout)
    }

    fn req(&self, command: &str, arguments: Value) -> Result<Value, DapError> {
        let t = *lock(&self.inner.timeout);
        self.request(command, arguments, t)
    }

    /// Change the timeout used by the typed helpers.
    pub fn set_default_timeout(&self, timeout: Duration) {
        *lock(&self.inner.timeout) = timeout;
    }

    /// Install an override handler for adapter-to-client requests. Without
    /// one, every reverse request (including `runInTerminal`) is answered
    /// with a failure response.
    pub fn set_reverse_request_handler(&self, handler: Arc<dyn ReverseRequestHandler>) {
        *lock(&self.inner.handler) = Some(handler);
    }

    /// The most recent stderr lines of the adapter (bounded).
    pub fn stderr_log(&self) -> Vec<String> {
        lock(&self.inner.stderr).iter().cloned().collect()
    }

    /// Whether the connection to the adapter is still open.
    pub fn is_alive(&self) -> bool {
        !self.inner.closed.load(Ordering::SeqCst)
    }

    /// Process id of the adapter, if we spawned it.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    /// Whether the `initialized` event has been received.
    pub fn is_initialized(&self) -> bool {
        *lock(&self.inner.initialized.0)
    }

    /// Block until the `initialized` event arrives (true) or the timeout /
    /// disconnect happens (false).
    pub fn wait_initialized(&self, timeout: Duration) -> bool {
        let (m, cv) = &self.inner.initialized;
        let deadline = Instant::now() + timeout;
        let mut g = lock(m);
        while !*g {
            let now = Instant::now();
            if now >= deadline || self.inner.closed.load(Ordering::SeqCst) {
                return false;
            }
            g = cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    /// Kill the adapter process tree. Safe to call repeatedly.
    pub fn kill(&self) {
        if let Some(s) = lock(&self.inner.socket).take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        let mut guard = lock(&self.inner.child);
        if let Some(c) = guard.as_mut() {
            if let Some(pid) = self.inner.pid {
                proc_tree::kill_tree(pid);
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    // ---- typed helpers ----

    /// `initialize`, advertising 1-based lines/columns and no
    /// `runInTerminal` support.
    pub fn initialize(&self, client_id: &str, adapter_id: &str) -> Result<Capabilities, DapError> {
        let body = self.req(
            "initialize",
            json!({
                "clientID": client_id,
                "clientName": client_id,
                "adapterID": adapter_id,
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path",
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
                "supportsStartDebuggingRequest": true,
            }),
        )?;
        Ok(Capabilities { raw: body })
    }

    /// `launch` with adapter-specific arguments.
    pub fn launch(&self, args: Value) -> Result<Value, DapError> {
        self.req("launch", args)
    }

    /// `attach` with adapter-specific arguments.
    pub fn attach(&self, args: Value) -> Result<Value, DapError> {
        self.req("attach", args)
    }

    /// `setBreakpoints` for one source file (replaces its breakpoints).
    pub fn set_breakpoints(
        &self,
        path: &str,
        breakpoints: &[SourceBreakpoint],
    ) -> Result<Vec<Breakpoint>, DapError> {
        let name = Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bps: Vec<Value> = breakpoints.iter().map(SourceBreakpoint::to_json).collect();
        let body = self.req(
            "setBreakpoints",
            json!({"source": {"path": path, "name": name}, "breakpoints": bps}),
        )?;
        Ok(body["breakpoints"]
            .as_array()
            .map(|a| a.iter().map(Breakpoint::parse).collect())
            .unwrap_or_default())
    }

    /// `setExceptionBreakpoints` with the given filter ids.
    pub fn set_exception_breakpoints(&self, filters: &[String]) -> Result<Value, DapError> {
        self.req("setExceptionBreakpoints", json!({"filters": filters}))
    }

    /// `configurationDone`.
    pub fn configuration_done(&self) -> Result<Value, DapError> {
        self.req("configurationDone", json!({}))
    }

    /// `threads`.
    pub fn threads(&self) -> Result<Vec<Thread>, DapError> {
        let body = self.req("threads", Value::Null)?;
        Ok(body["threads"]
            .as_array()
            .map(|a| a.iter().map(Thread::parse).collect())
            .unwrap_or_default())
    }

    /// `stackTrace`; `levels == 0` means "all".
    pub fn stack_trace(
        &self,
        thread_id: i64,
        start_frame: i64,
        levels: i64,
    ) -> Result<StackTrace, DapError> {
        let mut args = json!({"threadId": thread_id, "startFrame": start_frame});
        if levels > 0 {
            args["levels"] = json!(levels);
        }
        Ok(StackTrace::parse(self.req("stackTrace", args)?))
    }

    /// `scopes` of a frame.
    pub fn scopes(&self, frame_id: i64) -> Result<Vec<Scope>, DapError> {
        let body = self.req("scopes", json!({"frameId": frame_id}))?;
        Ok(body["scopes"]
            .as_array()
            .map(|a| a.iter().map(Scope::parse).collect())
            .unwrap_or_default())
    }

    /// `variables` of a variables reference.
    pub fn variables(&self, reference: i64) -> Result<Vec<Variable>, DapError> {
        let body = self.req("variables", json!({"variablesReference": reference}))?;
        Ok(body["variables"]
            .as_array()
            .map(|a| a.iter().map(Variable::parse).collect())
            .unwrap_or_default())
    }

    /// `evaluate`; `context` is `watch`, `repl`, `hover`, ...
    pub fn evaluate(
        &self,
        expression: &str,
        frame_id: Option<i64>,
        context: &str,
    ) -> Result<EvaluateResult, DapError> {
        let mut args = json!({"expression": expression, "context": context});
        if let Some(f) = frame_id {
            args["frameId"] = json!(f);
        }
        Ok(EvaluateResult::parse(self.req("evaluate", args)?))
    }

    /// `continue`.
    pub fn continue_(&self, thread_id: i64) -> Result<Value, DapError> {
        self.req("continue", json!({"threadId": thread_id}))
    }

    /// `next` (step over).
    pub fn next(&self, thread_id: i64) -> Result<Value, DapError> {
        self.req("next", json!({"threadId": thread_id}))
    }

    /// `stepIn`.
    pub fn step_in(&self, thread_id: i64) -> Result<Value, DapError> {
        self.req("stepIn", json!({"threadId": thread_id}))
    }

    /// `stepOut`.
    pub fn step_out(&self, thread_id: i64) -> Result<Value, DapError> {
        self.req("stepOut", json!({"threadId": thread_id}))
    }

    /// `pause`.
    pub fn pause(&self, thread_id: i64) -> Result<Value, DapError> {
        self.req("pause", json!({"threadId": thread_id}))
    }

    /// `disconnect`, optionally terminating the debuggee.
    pub fn disconnect(&self, terminate_debuggee: bool) -> Result<Value, DapError> {
        self.req(
            "disconnect",
            json!({"restart": false, "terminateDebuggee": terminate_debuggee}),
        )
    }

    /// `terminate`.
    pub fn terminate(&self) -> Result<Value, DapError> {
        self.req("terminate", json!({}))
    }

    /// Run the spec's initialisation sequence on a fresh client:
    /// `initialize`, `launch`/`attach` (sent without waiting for its
    /// response, because many adapters only answer it after
    /// `configurationDone`), wait for the `initialized` event,
    /// `setBreakpoints` / `setExceptionBreakpoints`, `configurationDone`, and
    /// finally the `launch`/`attach` response.
    ///
    /// Events (including `stopped`) keep flowing on the channel returned by
    /// [`DapClient::start`]; this function does not consume them.
    pub fn start_session(&self, config: &SessionConfig) -> Result<SessionInfo, DapError> {
        let timeout = *lock(&self.inner.timeout);
        let capabilities = self.initialize(&config.client_id, &config.adapter_id)?;
        let (cmd, args) = match &config.start {
            SessionStart::Launch(a) => ("launch", a.clone()),
            SessionStart::Attach(a) => ("attach", a.clone()),
        };
        let start = self.request_async(cmd, args);
        let mut start_reply: Option<Value> = None;
        let deadline = Instant::now() + timeout;
        while !self.is_initialized() {
            if start_reply.is_none() {
                match start.recv_timeout(Duration::from_millis(25)) {
                    Ok(v) => start_reply = Some(v),
                    Err(DapError::Timeout) => {}
                    Err(e) => return Err(e),
                }
            } else {
                self.wait_initialized(Duration::from_millis(25));
            }
            if Instant::now() >= deadline {
                return Err(DapError::Timeout);
            }
            if !self.is_alive() && !self.is_initialized() {
                return Err(DapError::Disconnected);
            }
        }
        let mut breakpoints = Vec::new();
        for (path, bps) in &config.breakpoints {
            let path = path.to_string_lossy();
            breakpoints.push((path.clone().into_owned(), self.set_breakpoints(&path, bps)?));
        }
        if !config.exception_filters.is_empty() || capabilities.has_exception_filters() {
            self.set_exception_breakpoints(&config.exception_filters)?;
        }
        self.configuration_done()?;
        let start_response = match start_reply {
            Some(v) => v,
            None => start.recv_timeout(timeout)?,
        };
        Ok(SessionInfo {
            capabilities,
            breakpoints,
            start_response,
        })
    }
}

impl Drop for DapClient {
    fn drop(&mut self) {
        *lock(&self.inner.writer) = None;
        self.kill();
    }
}

/// How a session begins.
#[derive(Debug, Clone)]
pub enum SessionStart {
    /// DAP `launch` with adapter-specific arguments.
    Launch(Value),
    /// DAP `attach` with adapter-specific arguments.
    Attach(Value),
}

/// Input of [`DapClient::start_session`].
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// `clientID` for `initialize`.
    pub client_id: String,
    /// `adapterID` for `initialize`.
    pub adapter_id: String,
    /// Launch or attach request.
    pub start: SessionStart,
    /// Initial breakpoints per source file.
    pub breakpoints: Vec<(PathBuf, Vec<SourceBreakpoint>)>,
    /// Exception breakpoint filter ids.
    pub exception_filters: Vec<String>,
}

/// Output of [`DapClient::start_session`].
#[derive(Debug, Clone)]
pub struct SessionInfo {
    /// Adapter capabilities.
    pub capabilities: Capabilities,
    /// Per source path, the adapter's breakpoint verification results.
    pub breakpoints: Vec<(String, Vec<Breakpoint>)>,
    /// Body of the `launch`/`attach` response.
    pub start_response: Value,
}

#[cfg(test)]
mod tests;
