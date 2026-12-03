//! Client tests against an in-process fake adapter over in-memory pipes.

use super::*;
use std::sync::Condvar;

type PipeState = Arc<(Mutex<(VecDeque<u8>, bool)>, Condvar)>;

fn pipe() -> (PipeReader, PipeWriter) {
    let s: PipeState = Arc::new((Mutex::new((VecDeque::new(), false)), Condvar::new()));
    (PipeReader(s.clone()), PipeWriter(s))
}

struct PipeReader(PipeState);
struct PipeWriter(PipeState);

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let (m, cv) = &*self.0;
        let mut g = lock(m);
        while g.0.is_empty() && !g.1 {
            g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        let n = buf.len().min(g.0.len());
        for b in buf.iter_mut().take(n) {
            *b = g.0.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let (m, cv) = &*self.0;
        lock(m).0.extend(data);
        cv.notify_all();
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        let (m, cv) = &*self.0;
        lock(m).1 = true;
        cv.notify_all();
    }
}

struct Adapter {
    r: BufReader<PipeReader>,
    w: PipeWriter,
    seq: i64,
}

impl Adapter {
    fn recv(&mut self) -> Option<Value> {
        let body = framing::read_frame(&mut self.r).ok()??;
        serde_json::from_slice(&body).ok()
    }
    fn send(&mut self, mut v: Value) {
        self.seq += 1;
        v["seq"] = json!(self.seq);
        let body = serde_json::to_vec(&v).unwrap();
        self.w.write_all(&framing::encode(&body)).unwrap();
    }
    fn ok(&mut self, req: &Value, body: Value) {
        self.send(
            json!({"type":"response","request_seq":req["seq"],"success":true,
            "command":req["command"],"body":body}),
        );
    }
    fn event(&mut self, name: &str, body: Value) {
        self.send(json!({"type":"event","event":name,"body":body}));
    }
}

fn fake(
    f: impl FnOnce(Adapter) + Send + 'static,
) -> (DapClient, Receiver<DapEvent>, thread::JoinHandle<()>) {
    let (c2s_r, c2s_w) = pipe();
    let (s2c_r, s2c_w) = pipe();
    let h = thread::spawn(move || {
        f(Adapter {
            r: BufReader::new(c2s_r),
            w: s2c_w,
            seq: 0,
        })
    });
    let (c, rx) = DapClient::from_io(s2c_r, c2s_w, None);
    (c, rx, h)
}

const T: Duration = Duration::from_secs(5);

#[test]
fn client_is_send_sync() {
    fn check<X: Send + Sync>() {}
    check::<DapClient>();
}

#[test]
fn seq_correlation_out_of_order_and_errors() {
    let (c, _rx, h) = fake(|mut a| {
        let r1 = a.recv().unwrap();
        let r2 = a.recv().unwrap();
        assert_eq!(r1["seq"], 1);
        assert_eq!(r2["seq"], 2);
        assert_eq!(r1["type"], "request");
        // Answer the second first; fail the first.
        a.ok(&r2, json!({"which": "two"}));
        a.send(
            json!({"type":"response","request_seq":r1["seq"],"success":false,
            "command":"threads","message":"boom"}),
        );
    });
    let p1 = c.request_async("threads", Value::Null);
    let p2 = c.request_async("scopes", json!({"frameId": 1}));
    assert_eq!(p2.recv_timeout(T).unwrap()["which"], "two");
    match p1.recv_timeout(T) {
        Err(DapError::Failed {
            command, message, ..
        }) => {
            assert_eq!(command, "threads");
            assert_eq!(message, "boom");
        }
        other => panic!("{other:?}"),
    }
    h.join().unwrap();
}

#[test]
fn timeout_then_disconnect() {
    let (c, rx, h) = fake(|mut a| {
        let _ = a.recv();
        // Exit without answering: closes the pipe.
    });
    let r = c.request("threads", Value::Null, Duration::from_millis(2000));
    assert!(matches!(r, Err(DapError::Disconnected)), "{r:?}");
    h.join().unwrap();
    assert_eq!(rx.iter().last(), Some(DapEvent::Closed));
    assert!(matches!(
        c.request("threads", Value::Null, T),
        Err(DapError::Disconnected)
    ));
}

#[test]
fn request_timeout() {
    let (c, _rx, _h) = fake(|mut a| {
        let _ = a.recv();
        thread::sleep(Duration::from_millis(600));
    });
    let r = c.request("threads", Value::Null, Duration::from_millis(100));
    assert!(matches!(r, Err(DapError::Timeout)), "{r:?}");
}

#[test]
fn events_are_dispatched_typed() {
    let (_c, rx, h) = fake(|mut a| {
        a.event("initialized", Value::Null);
        a.event(
            "stopped",
            json!({"reason":"breakpoint","threadId":7,"allThreadsStopped":true,"hitBreakpointIds":[3]}),
        );
        a.event("continued", json!({"threadId":7}));
        a.event("output", json!({"output":"hi\n"}));
        a.event("thread", json!({"reason":"started","threadId":9}));
        a.event(
            "breakpoint",
            json!({"reason":"changed","breakpoint":{"id":3,"verified":true,"line":12}}),
        );
        a.event("exited", json!({"exitCode":0}));
        a.event("terminated", Value::Null);
        a.event("module", json!({"x":1}));
    });
    h.join().unwrap();
    let evs: Vec<DapEvent> = rx.iter().collect();
    assert_eq!(evs[0], DapEvent::Initialized);
    assert_eq!(
        evs[1],
        DapEvent::Stopped(StoppedEvent {
            reason: "breakpoint".into(),
            thread_id: Some(7),
            all_threads_stopped: true,
            hit_breakpoint_ids: vec![3],
            ..Default::default()
        })
    );
    assert_eq!(
        evs[2],
        DapEvent::Continued {
            thread_id: 7,
            all_threads_continued: true
        }
    );
    assert_eq!(
        evs[3],
        DapEvent::Output {
            category: "console".into(),
            output: "hi\n".into()
        }
    );
    assert_eq!(
        evs[4],
        DapEvent::Thread {
            reason: "started".into(),
            thread_id: 9
        }
    );
    assert_eq!(
        evs[5],
        DapEvent::Breakpoint {
            reason: "changed".into(),
            breakpoint: Breakpoint {
                id: Some(3),
                verified: true,
                line: Some(12),
                message: None
            }
        }
    );
    assert_eq!(evs[6], DapEvent::Exited { exit_code: 0 });
    assert_eq!(evs[7], DapEvent::Terminated);
    assert!(matches!(&evs[8], DapEvent::Other { event, .. } if event == "module"));
    assert_eq!(evs[9], DapEvent::Closed);
}

#[test]
fn run_in_terminal_fails_by_default_and_is_reported() {
    let (_c, rx, h) = fake(|mut a| {
        a.send(json!({"type":"request","command":"runInTerminal","arguments":{"args":["x"]}}));
        let resp = a.recv().unwrap();
        assert_eq!(resp["type"], "response");
        assert_eq!(resp["success"], false);
        assert_eq!(resp["command"], "runInTerminal");
        assert_eq!(resp["request_seq"], 1);
        assert!(resp["message"].as_str().unwrap().contains("runInTerminal"));
    });
    match rx.recv_timeout(T).unwrap() {
        DapEvent::ReverseRequest { command, arguments } => {
            assert_eq!(command, "runInTerminal");
            assert_eq!(arguments["args"][0], "x");
        }
        other => panic!("{other:?}"),
    }
    h.join().unwrap();
}

#[test]
fn custom_reverse_handler_overrides() {
    struct H;
    impl ReverseRequestHandler for H {
        fn handle(&self, command: &str, _a: &Value) -> Option<Result<Value, ReverseRequestError>> {
            (command == "runInTerminal").then(|| Ok(json!({"processId": 42})))
        }
    }
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (c, rx, h) = fake(move |mut a| {
        go_rx.recv().unwrap();
        a.send(json!({"type":"request","command":"runInTerminal","arguments":{}}));
        let resp = a.recv().unwrap();
        assert_eq!(resp["success"], true);
        assert_eq!(resp["body"]["processId"], 42);
    });
    c.set_reverse_request_handler(Arc::new(H));
    go_tx.send(()).unwrap();
    assert!(matches!(
        rx.recv_timeout(T).unwrap(),
        DapEvent::ReverseRequest { .. }
    ));
    h.join().unwrap();
}

#[test]
fn start_session_follows_spec_order() {
    // The adapter delays the launch response until configurationDone, like
    // netcoredbg, and sends `initialized` only after launch arrives.
    let (c, rx, h) = fake(|mut a| {
        let init = a.recv().unwrap();
        assert_eq!(init["command"], "initialize");
        assert_eq!(init["arguments"]["linesStartAt1"], true);
        a.ok(
            &init,
            json!({"supportsConfigurationDoneRequest":true,
                "exceptionBreakpointFilters":[{"filter":"all"}]}),
        );
        let launch = a.recv().unwrap();
        assert_eq!(launch["command"], "launch");
        assert_eq!(launch["arguments"]["program"], "x.dll");
        a.event("initialized", Value::Null);
        let sb = a.recv().unwrap();
        assert_eq!(sb["command"], "setBreakpoints");
        assert_eq!(sb["arguments"]["source"]["name"], "Program.cs");
        assert_eq!(sb["arguments"]["breakpoints"][0]["line"], 5);
        assert_eq!(sb["arguments"]["breakpoints"][0]["condition"], "a > 1");
        a.ok(
            &sb,
            json!({"breakpoints":[{"id":1,"verified":true,"line":5}]}),
        );
        let eb = a.recv().unwrap();
        assert_eq!(eb["command"], "setExceptionBreakpoints");
        a.ok(&eb, Value::Null);
        let cd = a.recv().unwrap();
        assert_eq!(cd["command"], "configurationDone");
        a.ok(&cd, Value::Null);
        a.ok(&launch, Value::Null);
        a.event("stopped", json!({"reason":"entry","threadId":1}));
    });
    let cfg = SessionConfig {
        client_id: "forge".into(),
        adapter_id: "test".into(),
        start: SessionStart::Launch(json!({"program":"x.dll"})),
        breakpoints: vec![(
            PathBuf::from("/src/Program.cs"),
            vec![SourceBreakpoint {
                line: 5,
                condition: Some("a > 1".into()),
                ..Default::default()
            }],
        )],
        exception_filters: vec![],
    };
    let info = c.start_session(&cfg).unwrap();
    assert!(info.capabilities.flag("supportsConfigurationDoneRequest"));
    assert_eq!(info.breakpoints[0].1[0].line, Some(5));
    assert!(info.breakpoints[0].1[0].verified);
    h.join().unwrap();
    let stopped = rx
        .iter()
        .find_map(|e| matches!(e, DapEvent::Stopped(_)).then_some(e));
    assert!(stopped.is_some());
}

#[test]
fn start_session_reports_launch_failure() {
    let (c, _rx, _h) = fake(|mut a| {
        let init = a.recv().unwrap();
        a.ok(&init, json!({}));
        let launch = a.recv().unwrap();
        a.send(
            json!({"type":"response","request_seq":launch["seq"],"success":false,
            "command":"launch","message":"no such program"}),
        );
    });
    let cfg = SessionConfig {
        client_id: "forge".into(),
        adapter_id: "test".into(),
        start: SessionStart::Launch(json!({})),
        breakpoints: vec![],
        exception_filters: vec![],
    };
    match c.start_session(&cfg) {
        Err(DapError::Failed { message, .. }) => assert_eq!(message, "no such program"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn typed_helpers_parse() {
    let (c, _rx, h) = fake(|mut a| {
        let r = a.recv().unwrap();
        assert_eq!(r["command"], "stackTrace");
        assert_eq!(r["arguments"]["levels"], 1);
        a.ok(
            &r,
            json!({"stackFrames":[{"id":1000,"name":"Main","line":9,"column":1,
                "source":{"path":"C:\\a\\Program.cs"}}],"totalFrames":4}),
        );
        let r = a.recv().unwrap();
        assert_eq!(r["command"], "variables");
        a.ok(
            &r,
            json!({"variables":[{"name":"count","value":"41","type":"int","variablesReference":0}]}),
        );
        let r = a.recv().unwrap();
        assert_eq!(r["arguments"]["frameId"], 1000);
        assert_eq!(r["arguments"]["context"], "repl");
        a.ok(
            &r,
            json!({"result":"42","type":"int","variablesReference":0}),
        );
    });
    let st = c.stack_trace(1, 0, 1).unwrap();
    assert_eq!(st.total_frames, Some(4));
    assert_eq!(st.frames[0].name, "Main");
    assert_eq!(st.frames[0].line, 9);
    assert_eq!(
        st.frames[0].source_path.as_deref(),
        Some("C:\\a\\Program.cs")
    );
    let vars = c.variables(5).unwrap();
    assert_eq!(vars[0].name, "count");
    assert_eq!(vars[0].value, "41");
    assert_eq!(
        c.evaluate("count + 1", Some(1000), "repl").unwrap().result,
        "42"
    );
    h.join().unwrap();
}

// ---- startDebugging / session hub ----

/// A scripted adapter: answers the standard start sequence and, once the
/// start request has been answered, runs `after`; then keeps serving until
/// the client goes away. Returns the commands it saw.
fn scripted(mut a: Adapter, after: impl FnOnce(&mut Adapter), seen: Arc<Mutex<Vec<String>>>) {
    let mut start_req: Option<Value> = None;
    let mut after = Some(after);
    while let Some(req) = a.recv() {
        let cmd = req["command"].as_str().unwrap_or_default().to_owned();
        lock(&seen).push(cmd.clone());
        match cmd.as_str() {
            "initialize" => {
                // The client must advertise startDebugging support.
                assert_eq!(req["arguments"]["supportsStartDebuggingRequest"], true);
                a.ok(&req, json!({"supportsConfigurationDoneRequest": true}));
            }
            "launch" | "attach" => {
                start_req = Some(req);
                a.event("initialized", Value::Null);
            }
            "setBreakpoints" => a.ok(
                &req,
                json!({"breakpoints": [{"id": 1, "verified": true, "line": 3}]}),
            ),
            "configurationDone" => {
                a.ok(&req, json!({}));
                if let Some(s) = start_req.take() {
                    a.ok(&s, json!({}));
                }
                if let Some(f) = after.take() {
                    f(&mut a);
                }
            }
            "disconnect" => a.ok(&req, json!({})),
            _ => a.ok(&req, json!({})),
        }
    }
}

#[test]
fn start_debugging_reverse_request_becomes_an_event() {
    let (_c, rx, h) = fake(|mut a| {
        a.send(
            json!({"type":"request","command":"startDebugging","arguments":{
            "request":"attach","configuration":{"__pendingTargetId":"t1","type":"pwa-node"}}}),
        );
        // The client must have acknowledged it with a success response.
        let resp = a.recv().unwrap();
        assert_eq!(resp["type"], "response");
        assert_eq!(resp["command"], "startDebugging");
        assert_eq!(resp["success"], true);
    });
    h.join().unwrap();
    let ev = rx.iter().next().unwrap();
    assert_eq!(
        ev,
        DapEvent::StartDebugging {
            request: "attach".into(),
            configuration: json!({"__pendingTargetId":"t1","type":"pwa-node"}),
        }
    );
}

#[test]
fn hub_opens_child_session_and_routes_to_the_stopped_one() {
    use super::hub::{Hub, HubOptions, ROOT};
    let root_seen = Arc::new(Mutex::new(Vec::new()));
    let child_seen = Arc::new(Mutex::new(Vec::new()));
    let attach_cfg = Arc::new(Mutex::new(None::<Value>));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (rs, cs, calls2) = (root_seen.clone(), child_seen.clone(), calls.clone());
    let connect: Arc<super::hub::Connect> = Arc::new(move || {
        let n = calls2.fetch_add(1, Ordering::SeqCst);
        let seen = if n == 0 { rs.clone() } else { cs.clone() };
        let (c, rx, _h) = fake(move |a| {
            if n == 0 {
                scripted(
                    a,
                    |a| {
                        a.send(json!({"type":"request","command":"startDebugging","arguments":{
                            "request":"attach",
                            "configuration":{"__pendingTargetId":"t1","type":"pwa-node","request":"attach"}}}));
                    },
                    seen,
                )
            } else {
                scripted(
                    a,
                    |a| {
                        a.event(
                            "stopped",
                            json!({"reason":"breakpoint","threadId":1,"allThreadsStopped":true}),
                        )
                    },
                    seen,
                )
            }
        });
        Ok((c, rx))
    });
    let _ = attach_cfg;
    let opts = HubOptions {
        connect,
        breakpoints: Arc::new(|| vec![(PathBuf::from("/p/a.js"), vec![SourceBreakpoint::at(3)])]),
        client_id: "forge".into(),
        adapter_id: "pwa-node".into(),
        exception_filters: vec![],
        keepalive: vec![],
    };
    let (hub, rx) = Hub::start(opts, SessionStart::Launch(json!({"type":"pwa-node"}))).unwrap();
    // Wait for the child's stopped event.
    let mut stopped_in = None;
    while let Ok(ev) = rx.recv_timeout(T) {
        if let DapEvent::Stopped(s) = ev.event {
            assert_eq!(s.thread_id, Some(1));
            stopped_in = Some(ev.session);
            break;
        }
    }
    assert_eq!(
        stopped_in,
        Some(1),
        "stopped must come from the child session"
    );
    assert_eq!(hub.session_count(), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // The child ran the whole start sequence, including breakpoints before
    // configurationDone, using attach.
    let child = lock(&child_seen).clone();
    let pos = |c: &str| child.iter().position(|x| x == c).unwrap_or(usize::MAX);
    assert_eq!(child[0], "initialize");
    assert_eq!(child[1], "attach");
    assert!(
        pos("setBreakpoints") < pos("configurationDone"),
        "{child:?}"
    );
    // Thread-level requests now target the child, breakpoints reach both.
    let before = lock(&root_seen).len();
    let bps = hub
        .set_breakpoints("/p/b.js", &[SourceBreakpoint::at(9)])
        .unwrap();
    assert_eq!(bps.len(), 1);
    assert!(
        lock(&root_seen).len() > before,
        "root got setBreakpoints too"
    );
    assert!(
        lock(&child_seen)
            .iter()
            .filter(|c| *c == "setBreakpoints")
            .count()
            >= 2
    );
    assert!(!Arc::ptr_eq(&hub.current(), &hub.sessions()[ROOT]));
    hub.kill();
}
