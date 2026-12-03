//! A debug session *group*: one root DAP session plus the child sessions the
//! adapter asks for with the `startDebugging` reverse request.
//!
//! js-debug (VS Code's JavaScript debugger) debugs nothing in its root
//! session: for each Node process / worker / browser target it sends
//! `startDebugging` with a configuration (carrying `__pendingTargetId`) and
//! expects the client to open a *new connection to the same server*, run the
//! normal initialise/attach/breakpoints/configurationDone sequence on it, and
//! use that session for stopped events, stack traces and variables. This
//! module does that generically; netcoredbg simply never asks for a child, so
//! it runs as a group of one.
//!
//! Routing: every session's events are tagged with its id and merged into one
//! channel. Requests that act on a paused thread (stack, scopes, variables,
//! stepping, evaluate) go to the *active* session, the one that last reported
//! `stopped` (the root until then). Breakpoints go to every session.

use super::{
    Breakpoint, DapClient, DapError, DapEvent, SessionConfig, SessionStart, SourceBreakpoint, lock,
};
use std::any::Any;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

/// Opens a new connection to the adapter (a new process, or a new TCP
/// connection to a running server). Called once for the root session and once
/// per child session.
pub type Connect = dyn Fn() -> io::Result<(DapClient, Receiver<DapEvent>)> + Send + Sync;
/// Current breakpoints, read each time a session starts.
pub type BreakpointSource = dyn Fn() -> Vec<(PathBuf, Vec<SourceBreakpoint>)> + Send + Sync;

/// Id of the root session.
pub const ROOT: usize = 0;

/// Everything a [`Hub`] needs.
pub struct HubOptions {
    /// Opens a connection to the adapter.
    pub connect: Arc<Connect>,
    /// Breakpoints to apply when a session starts.
    pub breakpoints: Arc<BreakpointSource>,
    /// `clientID` for `initialize`.
    pub client_id: String,
    /// `adapterID` for `initialize`.
    pub adapter_id: String,
    /// Exception breakpoint filter ids.
    pub exception_filters: Vec<String>,
    /// Values dropped when the hub is killed (e.g. the adapter server
    /// process guard).
    pub keepalive: Vec<Box<dyn Any + Send>>,
}

/// An event from one session of the group.
#[derive(Debug, Clone, PartialEq)]
pub struct HubEvent {
    /// Session id ([`ROOT`] for the root).
    pub session: usize,
    /// The event.
    pub event: DapEvent,
}

/// Failure to start the root session.
#[derive(Debug)]
pub struct HubStartError {
    /// What went wrong.
    pub error: DapError,
    /// Tail of the adapter's stderr.
    pub stderr: Vec<String>,
}

struct HubInner {
    connect: Arc<Connect>,
    breakpoints: Arc<BreakpointSource>,
    client_id: String,
    adapter_id: String,
    exception_filters: Vec<String>,
    sessions: Mutex<Vec<(usize, Arc<DapClient>)>>,
    active: AtomicUsize,
    next: AtomicUsize,
    tx: Mutex<Sender<HubEvent>>,
    killed: AtomicBool,
    keepalive: Mutex<Vec<Box<dyn Any + Send>>>,
}

impl HubInner {
    fn emit(&self, session: usize, event: DapEvent) {
        let _ = lock(&self.tx).send(HubEvent { session, event });
    }

    fn client(&self, id: usize) -> Option<Arc<DapClient>> {
        lock(&self.sessions)
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, c)| c.clone())
    }

    fn remove(&self, id: usize) {
        let mut s = lock(&self.sessions);
        s.retain(|(i, _)| *i != id);
        if self.active.load(Ordering::SeqCst) == id {
            let fallback = s.last().map(|(i, _)| *i).unwrap_or(ROOT);
            self.active.store(fallback, Ordering::SeqCst);
        }
    }

    fn config(&self, start: SessionStart) -> SessionConfig {
        SessionConfig {
            client_id: self.client_id.clone(),
            adapter_id: self.adapter_id.clone(),
            start,
            breakpoints: (self.breakpoints)(),
            exception_filters: self.exception_filters.clone(),
        }
    }

    fn kill_all(&self) {
        self.killed.store(true, Ordering::SeqCst);
        let all: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(_, c)| c.clone())
            .collect();
        for c in all {
            c.kill();
        }
        lock(&self.keepalive).clear();
    }
}

/// Spawn the thread that forwards one session's events.
fn pump(inner: Arc<HubInner>, id: usize, rx: Receiver<DapEvent>) {
    thread::spawn(move || {
        for ev in rx {
            match ev {
                DapEvent::Stopped(_) => {
                    inner.active.store(id, Ordering::SeqCst);
                    inner.emit(id, ev);
                }
                DapEvent::StartDebugging {
                    request,
                    configuration,
                } => {
                    let inner = inner.clone();
                    thread::spawn(move || open_child(&inner, &request, configuration));
                }
                DapEvent::Terminated if id != ROOT => {
                    // A child ended (process exited): drop just that session.
                    if let Some(c) = inner.client(id) {
                        let _ = c.disconnect(false);
                        c.kill();
                    }
                }
                DapEvent::Closed => {
                    inner.remove(id);
                    if id == ROOT {
                        inner.kill_all();
                        inner.emit(ROOT, DapEvent::Closed);
                    }
                    break;
                }
                other => inner.emit(id, other),
            }
        }
    });
}

fn open_child(inner: &Arc<HubInner>, request: &str, configuration: serde_json::Value) {
    if inner.killed.load(Ordering::SeqCst) {
        return;
    }
    let id = inner.next.fetch_add(1, Ordering::SeqCst) + 1;
    let (client, rx) = match (inner.connect)() {
        Ok(x) => x,
        Err(e) => {
            return fail_child(inner, &format!("could not open a child debug session: {e}"));
        }
    };
    let client = Arc::new(client);
    lock(&inner.sessions).push((id, client.clone()));
    pump(inner.clone(), id, rx);
    let start = if request == "launch" {
        SessionStart::Launch(configuration)
    } else {
        SessionStart::Attach(configuration)
    };
    if let Err(e) = client.start_session(&inner.config(start)) {
        fail_child(inner, &format!("child debug session failed to start: {e}"));
        client.kill();
    }
}

fn fail_child(inner: &HubInner, message: &str) {
    inner.emit(
        ROOT,
        DapEvent::Output {
            category: "stderr".into(),
            output: format!("{message}\n"),
        },
    );
}

/// A root session plus its children. `Send + Sync`.
pub struct Hub {
    inner: Arc<HubInner>,
}

impl Hub {
    /// Connect the root session and run its start sequence. Events of every
    /// session (ending with the root's [`DapEvent::Closed`]) arrive on the
    /// returned channel while and after this runs.
    pub fn start(
        opts: HubOptions,
        start: SessionStart,
    ) -> Result<(Hub, Receiver<HubEvent>), HubStartError> {
        let (tx, rx) = mpsc::channel();
        let inner = Arc::new(HubInner {
            connect: opts.connect,
            breakpoints: opts.breakpoints,
            client_id: opts.client_id,
            adapter_id: opts.adapter_id,
            exception_filters: opts.exception_filters,
            sessions: Mutex::new(Vec::new()),
            active: AtomicUsize::new(ROOT),
            next: AtomicUsize::new(ROOT),
            tx: Mutex::new(tx),
            killed: AtomicBool::new(false),
            keepalive: Mutex::new(opts.keepalive),
        });
        let hub = Hub {
            inner: inner.clone(),
        };
        let (client, crx) = match (inner.connect)() {
            Ok(x) => x,
            Err(e) => {
                hub.kill();
                return Err(HubStartError {
                    error: DapError::Io(format!("could not start the debug adapter: {e}")),
                    stderr: vec![],
                });
            }
        };
        let client = Arc::new(client);
        lock(&inner.sessions).push((ROOT, client.clone()));
        pump(inner.clone(), ROOT, crx);
        match client.start_session(&inner.config(start)) {
            Ok(_) => Ok((hub, rx)),
            Err(error) => {
                let stderr = client.stderr_log();
                hub.kill();
                Err(HubStartError { error, stderr })
            }
        }
    }

    /// The session that thread-level requests should target.
    pub fn current(&self) -> Arc<DapClient> {
        let id = self.inner.active.load(Ordering::SeqCst);
        self.inner
            .client(id)
            .or_else(|| self.inner.client(ROOT))
            .or_else(|| lock(&self.inner.sessions).first().map(|(_, c)| c.clone()))
            .expect("hub has a root session")
    }

    /// Every live session (root first).
    pub fn sessions(&self) -> Vec<Arc<DapClient>> {
        lock(&self.inner.sessions)
            .iter()
            .map(|(_, c)| c.clone())
            .collect()
    }

    /// Number of live sessions.
    pub fn session_count(&self) -> usize {
        lock(&self.inner.sessions).len()
    }

    /// Replace a file's breakpoints in every session. Returns the active
    /// session's answer; fails only if every session failed.
    pub fn set_breakpoints(
        &self,
        path: &str,
        breakpoints: &[SourceBreakpoint],
    ) -> Result<Vec<Breakpoint>, DapError> {
        let active = self.inner.active.load(Ordering::SeqCst);
        let all: Vec<(usize, Arc<DapClient>)> = lock(&self.inner.sessions).clone();
        let mut chosen: Option<Result<Vec<Breakpoint>, DapError>> = None;
        for (id, c) in all {
            let r = c.set_breakpoints(path, breakpoints);
            let better = match (&chosen, &r) {
                (None, _) => true,
                (Some(Err(_)), Ok(_)) => true,
                (Some(Ok(_)), Ok(_)) => id == active,
                _ => false,
            };
            if better {
                chosen = Some(r);
            }
        }
        chosen.unwrap_or(Err(DapError::Disconnected))
    }

    /// Ask every session to disconnect (terminating the debuggee), then kill
    /// them and the adapter.
    pub fn stop(&self) {
        let all = self.sessions();
        // Children first so the root's `terminated` is the last word.
        for c in all.iter().rev() {
            let _ = c.disconnect(true);
        }
        self.inner.kill_all();
    }

    /// Kill every session and the adapter immediately.
    pub fn kill(&self) {
        self.inner.kill_all();
    }

    /// Whether the root session is still connected.
    pub fn is_alive(&self) -> bool {
        self.inner.client(ROOT).is_some_and(|c| c.is_alive())
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.inner.kill_all();
    }
}
