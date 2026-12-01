//! Client tests against an in-process fake server over in-memory pipes.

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

struct Server {
    r: BufReader<PipeReader>,
    w: PipeWriter,
}

impl Server {
    fn recv(&mut self) -> Option<Value> {
        let body = framing::read_frame(&mut self.r).ok()??;
        serde_json::from_slice(&body).ok()
    }
    fn send(&mut self, v: Value) {
        let body = serde_json::to_vec(&v).unwrap();
        self.w.write_all(&framing::encode(&body)).unwrap();
    }
}

/// Start a client connected to a fake server running `f` on its own thread.
fn fake(
    f: impl FnOnce(Server) + Send + 'static,
) -> (
    LspClient,
    Receiver<ServerNotification>,
    thread::JoinHandle<()>,
) {
    let (c2s_r, c2s_w) = pipe();
    let (s2c_r, s2c_w) = pipe();
    let h = thread::spawn(move || {
        f(Server {
            r: BufReader::new(c2s_r),
            w: s2c_w,
        })
    });
    let (c, rx) = LspClient::from_io(s2c_r, c2s_w, None);
    (c, rx, h)
}

const T: Duration = Duration::from_secs(5);

#[test]
fn client_is_send_sync() {
    fn assert<X: Send + Sync>() {}
    assert::<LspClient>();
    assert::<PendingRequest>();
}

#[test]
fn id_correlation_out_of_order() {
    let (c, _rx, h) = fake(|mut s| {
        let a = s.recv().unwrap();
        let b = s.recv().unwrap();
        s.send(json!({"jsonrpc":"2.0","id":b["id"],"result":{"echo":b["params"]}}));
        s.send(json!({"jsonrpc":"2.0","id":a["id"],"result":{"echo":a["params"]}}));
    });
    let pa = c.request_async("m", json!("A"));
    let pb = c.request_async("m", json!("B"));
    assert_eq!(pb.recv_timeout(T).unwrap(), json!({"echo":"B"}));
    assert_eq!(pa.recv_timeout(T).unwrap(), json!({"echo":"A"}));
    h.join().unwrap();
}

#[test]
fn error_response_and_null_result() {
    let (c, _rx, _h) = fake(|mut s| {
        let a = s.recv().unwrap();
        s.send(
            json!({"jsonrpc":"2.0","id":a["id"],"error":{"code":-32801,"message":"nope","data":1}}),
        );
        let b = s.recv().unwrap();
        s.send(json!({"jsonrpc":"2.0","id":b["id"],"result":null}));
    });
    match c.request("m", Value::Null, T) {
        Err(LspError::Server {
            code,
            message,
            data,
        }) => {
            assert_eq!(code, CONTENT_MODIFIED);
            assert_eq!(message, "nope");
            assert_eq!(data, Some(json!(1)));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(c.request("m", Value::Null, T).unwrap(), Value::Null);
}

#[test]
fn timeout_sends_cancel_request() {
    let (tx, rx) = mpsc::channel();
    let (c, _ev, _h) = fake(move |mut s| {
        let req = s.recv().unwrap();
        let cancel = s.recv().unwrap();
        tx.send((req, cancel)).unwrap();
        // A late reply must be ignored without harm.
        s.send(json!({"jsonrpc":"2.0","id":99,"result":1}));
    });
    let r = c.request("slow", json!({}), Duration::from_millis(100));
    assert!(matches!(r, Err(LspError::Timeout)));
    let (req, cancel) = rx.recv_timeout(T).unwrap();
    assert_eq!(cancel["method"], "$/cancelRequest");
    assert_eq!(cancel["params"]["id"], req["id"]);
}

#[test]
fn explicit_cancel() {
    let (tx, rx) = mpsc::channel();
    let (c, _ev, _h) = fake(move |mut s| {
        let _req = s.recv().unwrap();
        tx.send(s.recv().unwrap()).unwrap();
    });
    let p = c.request_async("slow", json!({}));
    assert!(matches!(
        p.recv_timeout(Duration::from_millis(50)),
        Err(LspError::Timeout)
    ));
    p.cancel();
    assert!(matches!(p.recv_timeout(T), Err(LspError::Cancelled)));
    let cancel = rx.recv_timeout(T).unwrap();
    assert_eq!(cancel["method"], "$/cancelRequest");
    assert_eq!(cancel["params"]["id"], p.id());
}

#[test]
fn disconnect_fails_pending_and_later_requests() {
    let (c, rx, h) = fake(|mut s| {
        let _ = s.recv().unwrap();
        // dropping the server closes the pipe
    });
    let p = c.request_async("m", Value::Null);
    h.join().unwrap();
    assert!(matches!(p.recv_timeout(T), Err(LspError::Disconnected)));
    assert!(rx.recv_timeout(T).is_err());
    assert!(matches!(
        c.request("m", Value::Null, T),
        Err(LspError::Disconnected)
    ));
    assert!(!c.is_alive());
}

#[test]
fn notifications_are_forwarded() {
    let (_c, rx, _h) = fake(|mut s| {
        s.send(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"u"}}));
        s.send(json!({"jsonrpc":"2.0","method":"workspace/projectInitializationComplete"}));
        thread::sleep(Duration::from_millis(200));
    });
    let n = rx.recv_timeout(T).unwrap();
    assert_eq!(n.kind, MessageKind::Notification);
    assert_eq!(n.method, "textDocument/publishDiagnostics");
    assert_eq!(n.params["uri"], "u");
    let n = rx.recv_timeout(T).unwrap();
    assert_eq!(n.method, "workspace/projectInitializationComplete");
    assert!(n.params.is_null());
}

#[test]
fn server_requests_are_auto_answered() {
    let (tx, rx) = mpsc::channel();
    let (c, ev, _h) = fake(move |mut s| {
        let reqs = [
            (
                "workspace/configuration",
                json!({"items":[{"section":"csharp"},{"section":"other"},{}]}),
            ),
            (
                "client/registerCapability",
                json!({"registrations":[
                    {"id":"w1","method":"workspace/didChangeWatchedFiles",
                     "registerOptions":{"watchers":[{"globPattern":"**/*.cs"}]}},
                    {"id":"x","method":"textDocument/semanticTokens","registerOptions":{}}]}),
            ),
            ("window/workDoneProgress/create", json!({"token":"t"})),
            (
                "window/showMessageRequest",
                json!({"type":3,"message":"hi"}),
            ),
            ("workspace/semanticTokens/refresh", Value::Null),
            ("custom/unknown", json!({})),
        ];
        for (i, (m, p)) in reqs.iter().enumerate() {
            s.send(json!({"jsonrpc":"2.0","id":100+i,"method":m,"params":p}));
        }
        for _ in 0..reqs.len() {
            tx.send(s.recv().unwrap()).unwrap();
        }
    });
    c.set_settings(HashMap::from([("csharp".to_string(), json!({"a":1}))]));
    let replies: Vec<Value> = (0..6).map(|_| rx.recv_timeout(T).unwrap()).collect();
    assert_eq!(replies[0]["result"], json!([{"a":1}, null, null]));
    assert!(replies[1]["result"].is_null() && replies[1].get("error").is_none());
    assert!(replies[2]["result"].is_null() && replies[2].get("error").is_none());
    assert!(replies[3]["result"].is_null() && replies[3].get("error").is_none());
    assert!(replies[4]["result"].is_null() && replies[4].get("error").is_none());
    assert_eq!(replies[5]["error"]["code"], METHOD_NOT_FOUND);
    assert_eq!(replies[5]["id"], 105);
    let regs = c.watched_file_registrations();
    assert_eq!(regs.len(), 1);
    assert_eq!(regs[0].id, "w1");
    assert_eq!(regs[0].watchers[0]["globPattern"], "**/*.cs");
    // requests are also surfaced to the app
    let n = ev.recv_timeout(T).unwrap();
    assert_eq!(n.kind, MessageKind::Request);
    assert_eq!(n.method, "workspace/configuration");
}

#[test]
fn unregister_removes_watchers_and_handler_overrides() {
    struct H;
    impl ServerRequestHandler for H {
        fn handle(&self, method: &str, _: &Value) -> Option<Result<Value, ResponseError>> {
            (method == "window/showMessageRequest").then(|| Ok(json!({"title":"OK"})))
        }
    }
    let (tx, rx) = mpsc::channel();
    let (c, _ev, _h) = fake(move |mut s| {
        s.send(json!({"jsonrpc":"2.0","id":1,"method":"client/registerCapability","params":{"registrations":[
            {"id":"w1","method":"workspace/didChangeWatchedFiles","registerOptions":{"watchers":[]}}]}}));
        tx.send(s.recv().unwrap()).unwrap();
        s.send(json!({"jsonrpc":"2.0","id":2,"method":"client/unregisterCapability","params":{"unregisterations":[
            {"id":"w1","method":"workspace/didChangeWatchedFiles"}]}}));
        tx.send(s.recv().unwrap()).unwrap();
        s.send(json!({"jsonrpc":"2.0","id":3,"method":"window/showMessageRequest","params":{}}));
        tx.send(s.recv().unwrap()).unwrap();
    });
    c.set_request_handler(Arc::new(H));
    rx.recv_timeout(T).unwrap();
    rx.recv_timeout(T).unwrap();
    assert!(c.watched_file_registrations().is_empty());
    assert_eq!(rx.recv_timeout(T).unwrap()["result"], json!({"title":"OK"}));
}

#[test]
fn initialize_handshake_and_legend() {
    let (tx, rx) = mpsc::channel();
    let (c, _ev, _h) = fake(move |mut s| {
        let init = s.recv().unwrap();
        s.send(json!({"jsonrpc":"2.0","id":init["id"],"result":{
            "capabilities":{"positionEncoding":"utf-16","semanticTokensProvider":{
                "legend":{"tokenTypes":["class"],"tokenModifiers":["static"]}}},
            "serverInfo":{"name":"fake","version":"1"}}}));
        let initialized = s.recv().unwrap();
        tx.send((init, initialized)).unwrap();
    });
    let r = c
        .initialize(
            Path::new("/work/proj"),
            json!({"textDocument":{}}),
            json!({"opt":1}),
            T,
        )
        .unwrap();
    assert_eq!(r.server_name.as_deref(), Some("fake"));
    assert_eq!(r.semantic_legend.unwrap().token_types, vec!["class"]);
    assert_eq!(r.position_encoding.as_deref(), Some("utf-16"));
    let (init, initialized) = rx.recv_timeout(T).unwrap();
    assert_eq!(init["method"], "initialize");
    assert_eq!(
        init["params"]["rootUri"],
        path_to_uri(Path::new("/work/proj"))
    );
    assert_eq!(init["params"]["initializationOptions"]["opt"], 1);
    assert_eq!(init["params"]["processId"], std::process::id());
    assert_eq!(initialized["method"], "initialized");
}

#[test]
fn document_sync_messages() {
    let (tx, rx) = mpsc::channel();
    let (c, _ev, _h) = fake(move |mut s| {
        while let Some(m) = s.recv() {
            tx.send(m).unwrap();
        }
    });
    c.did_open("file:///a.cs", "csharp", 1, "héllo").unwrap();
    let e = |l1, c1, l2, c2, t: &str| TextEdit {
        range: Range {
            start: Position::new(l1, c1),
            end: Position::new(l2, c2),
        },
        text: t.to_owned(),
    };
    // Given in ascending order; must be sent descending.
    c.did_change("file:///a.cs", 2, &[e(0, 1, 0, 2, "X"), e(3, 0, 3, 0, "Y")])
        .unwrap();
    c.did_save("file:///a.cs", None).unwrap();
    c.did_close("file:///a.cs").unwrap();
    c.did_change_watched_files(&[("file:///b.cs".into(), FileChangeKind::Deleted)])
        .unwrap();
    let m: Vec<Value> = (0..5).map(|_| rx.recv_timeout(T).unwrap()).collect();
    assert_eq!(m[0]["params"]["textDocument"]["text"], "héllo");
    assert_eq!(m[0]["params"]["textDocument"]["languageId"], "csharp");
    let ch = &m[1]["params"]["contentChanges"];
    assert_eq!(m[1]["params"]["textDocument"]["version"], 2);
    assert_eq!(ch[0]["range"]["start"]["line"], 3);
    assert_eq!(ch[0]["text"], "Y");
    assert_eq!(ch[1]["range"]["end"]["character"], 2);
    assert_eq!(m[2]["method"], "textDocument/didSave");
    assert!(m[2]["params"].get("text").is_none());
    assert_eq!(m[3]["method"], "textDocument/didClose");
    assert_eq!(
        m[4]["params"]["changes"][0],
        json!({"uri":"file:///b.cs","type":3})
    );
}

#[test]
fn json_position_helpers_roundtrip() {
    let r = Range {
        start: Position::new(1, 2),
        end: Position::new(3, 4),
    };
    assert_eq!(range_from_json(&range_to_json(r)), Some(r));
    assert_eq!(position_from_json(&json!({"line":-1,"character":0})), None);
}
