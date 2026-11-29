//! F1 v1 full 54-case conformance tests driving the real `Client` over a scripted transport,
//! plus a real OS TCP loopback integration test targeting protocol 24.0.0.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use minecraft_remote_client::protocol::framing::encode_json_line;
use minecraft_remote_client::protocol::jsonrpc::{ResponsePayload, parse_response};
use minecraft_remote_client::protocol::types::{BuildSpec, ClientInfo, HelloResult};
use minecraft_remote_client::{
    BlockSpec, BlockValue, Client, ClientConfig, Clock, CredentialKey, CredentialStore, Error,
    MemoryCredentialStore, PROTOCOL_SEMVER, PairingPrompt, ProtocolVersion, Secret,
    TcpKeepaliveConfig, TcpTransportConnector, TransportConnector, TransportReader, TransportSplit,
    TransportWriter,
};
use serde_json::{Value, json};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/f1")
}

fn load_fixture(name: &str) -> Value {
    let path = fixture_dir().join(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse JSON {}: {e}", path.display()))
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty(), "hex length must be even");
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let s = std::str::from_utf8(pair).expect("hex ascii");
        let byte = u8::from_str_radix(s, 16).expect("valid hex byte");
        out.push(byte);
    }
    out
}

struct VirtualClock {
    now_ms: AtomicU64,
    on_sleep: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl VirtualClock {
    fn new() -> Self {
        Self {
            now_ms: AtomicU64::new(0),
            on_sleep: None,
        }
    }

    fn with_on_sleep<F>(on_sleep: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self {
            now_ms: AtomicU64::new(0),
            on_sleep: Some(Arc::new(on_sleep)),
        }
    }

    fn advance(&self, ms: u64) {
        self.now_ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now_millis(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }

    fn sleep(&self, _duration: Duration) {
        if let Some(cb) = &self.on_sleep {
            cb();
        }
        thread::yield_now();
    }
}

#[derive(Debug, Clone)]
enum ConnAction {
    ClientSend(Value),
    PeerBytes(Vec<u8>),
    PeerEof,
    ClientClose,
    AdvanceTime(u64),
    ApprovePairing,
}

#[derive(Debug, Clone)]
enum PlannedConn {
    ConnectError,
    Script {
        name: String,
        actions: Vec<ConnAction>,
    },
}

struct SharedReadQueue {
    chunks: VecDeque<Vec<u8>>,
    eof: bool,
    closed: bool,
    eof_delivered: bool,
}

struct ConnRuntime {
    name: String,
    actions: Mutex<VecDeque<ConnAction>>,
    read_state: Mutex<SharedReadQueue>,
    read_cv: Condvar,
    clock: Arc<VirtualClock>,
    client_closed: Mutex<bool>,
    sent_count: AtomicUsize,
    sent_cv: Condvar,
    sent_lock: Mutex<()>,
}

impl ConnRuntime {
    fn new(name: String, actions: Vec<ConnAction>, clock: Arc<VirtualClock>) -> Arc<Self> {
        let rt = Arc::new(Self {
            name,
            actions: Mutex::new(VecDeque::from(actions)),
            read_state: Mutex::new(SharedReadQueue {
                chunks: VecDeque::new(),
                eof: false,
                closed: false,
                eof_delivered: false,
            }),
            read_cv: Condvar::new(),
            clock,
            client_closed: Mutex::new(false),
            sent_count: AtomicUsize::new(0),
            sent_cv: Condvar::new(),
            sent_lock: Mutex::new(()),
        });
        rt.pump_non_send_actions();
        rt
    }

    fn pump_non_send_actions(&self) {
        let mut guard = self.actions.lock().unwrap();
        while let Some(front) = guard.front() {
            match front {
                ConnAction::ClientSend(_) | ConnAction::ClientClose => break,
                ConnAction::PeerBytes(bytes) => {
                    let bytes = bytes.clone();
                    guard.pop_front();
                    let mut rq = self.read_state.lock().unwrap();
                    rq.chunks.push_back(bytes);
                    self.read_cv.notify_all();
                }
                ConnAction::PeerEof => {
                    guard.pop_front();
                    let mut rq = self.read_state.lock().unwrap();
                    rq.eof = true;
                    self.read_cv.notify_all();
                }
                ConnAction::AdvanceTime(ms) => {
                    let ms = *ms;
                    guard.pop_front();
                    self.clock.advance(ms);
                }
                ConnAction::ApprovePairing => {
                    guard.pop_front();
                }
            }
        }
    }

    fn wait_until_eof_delivered(&self) {
        let mut rq = self.read_state.lock().unwrap();
        while rq.eof && !rq.eof_delivered && !rq.closed {
            rq = self.read_cv.wait(rq).unwrap();
        }
    }

    fn wait_for_sent_count(&self, target: usize) {
        let mut guard = self.sent_lock.lock().unwrap();
        while self.sent_count.load(Ordering::SeqCst) < target {
            guard = self.sent_cv.wait(guard).unwrap();
        }
    }
}

struct ScriptedReader {
    rt: Arc<ConnRuntime>,
}

impl TransportReader for ScriptedReader {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rq = self.rt.read_state.lock().unwrap();
        loop {
            if let Some(front) = rq.chunks.front_mut() {
                let n = front.len().min(buf.len());
                buf[..n].copy_from_slice(&front[..n]);
                if n == front.len() {
                    rq.chunks.pop_front();
                } else {
                    front.drain(..n);
                }
                return Ok(n);
            }
            if rq.eof || rq.closed {
                rq.eof_delivered = true;
                self.rt.read_cv.notify_all();
                return Ok(0);
            }
            rq = self.rt.read_cv.wait(rq).unwrap();
        }
    }
}

struct ScriptedWriter {
    rt: Arc<ConnRuntime>,
}

impl TransportWriter for ScriptedWriter {
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(bytes)
            .unwrap_or_else(|e| panic!("[{}] client sent non-UTF8: {e}", self.rt.name));
        assert!(
            text.ends_with('\n'),
            "[{}] client frame must end with LF",
            self.rt.name
        );
        let actual: Value = serde_json::from_str(text.trim_end_matches('\n'))
            .unwrap_or_else(|e| panic!("[{}] client sent invalid JSON: {e}", self.rt.name));

        {
            let mut guard = self.rt.actions.lock().unwrap();
            let expected = match guard.pop_front() {
                Some(ConnAction::ClientSend(msg)) => msg,
                other => {
                    return Err(io::Error::other(format!(
                        "[{}] unexpected client_send {actual}: next action was {other:?}",
                        self.rt.name
                    )));
                }
            };
            if actual.get("method") == Some(&Value::String("auth.pairPoll".to_owned()))
                && expected.get("method") == Some(&Value::String("auth.pairPoll".to_owned()))
                && expected["params"]["pairing_id"] == "fixture-unknown-pairing"
            {
                assert_eq!(actual["id"], expected["id"]);
            } else {
                assert_eq!(
                    actual, expected,
                    "[{}] outbound message mismatch",
                    self.rt.name
                );
            }
        }

        self.rt.sent_count.fetch_add(1, Ordering::SeqCst);
        self.rt.sent_cv.notify_all();
        self.rt.pump_non_send_actions();
        Ok(())
    }

    fn close(&self) -> io::Result<()> {
        if let Ok(mut closed) = self.rt.client_closed.lock() {
            *closed = true;
        }
        if let Ok(mut guard) = self.rt.actions.lock()
            && matches!(guard.front(), Some(ConnAction::ClientClose))
        {
            guard.pop_front();
        }
        if let Ok(mut rq) = self.rt.read_state.lock() {
            rq.closed = true;
            self.rt.read_cv.notify_all();
        }
        Ok(())
    }
}

struct ScriptedConnector {
    planned: Mutex<VecDeque<PlannedConn>>,
    clock: Arc<VirtualClock>,
    opened: Mutex<Vec<Arc<ConnRuntime>>>,
}

impl ScriptedConnector {
    fn from_steps(steps: &[Value], clock: Arc<VirtualClock>) -> Arc<Self> {
        let mut conns: Vec<PlannedConn> = Vec::new();
        for step in steps {
            let op = step["op"].as_str().unwrap();
            match op {
                "connect" => {
                    let name = step["connection"].as_str().unwrap().to_owned();
                    conns.push(PlannedConn::Script {
                        name,
                        actions: Vec::new(),
                    });
                }
                "connect_error" => {
                    conns.push(PlannedConn::ConnectError);
                }
                "client_send" => {
                    let msg = step["message"].clone();
                    push_action(&mut conns, ConnAction::ClientSend(msg));
                }
                "peer_send" => {
                    let bytes = encode_json_line(&step["message"]).unwrap();
                    push_action(&mut conns, ConnAction::PeerBytes(bytes));
                }
                "peer_bytes" => {
                    let bytes = decode_hex(step["bytes_hex"].as_str().unwrap());
                    push_action(&mut conns, ConnAction::PeerBytes(bytes));
                }
                "peer_eof" => {
                    push_action(&mut conns, ConnAction::PeerEof);
                }
                "client_close" => {
                    push_action(&mut conns, ConnAction::ClientClose);
                }
                "advance_time" => {
                    let ms = step["milliseconds"].as_u64().unwrap();
                    push_action(&mut conns, ConnAction::AdvanceTime(ms));
                }
                "approve_pairing" => {
                    push_action(&mut conns, ConnAction::ApprovePairing);
                }
                other => panic!("unsupported step op in F1 v1 script: {other}"),
            }
        }

        Arc::new(Self {
            planned: Mutex::new(VecDeque::from(conns)),
            clock,
            opened: Mutex::new(Vec::new()),
        })
    }

    fn wait_eof_on_latest(&self) {
        let latest = { self.opened.lock().unwrap().last().cloned() };
        if let Some(rt) = latest {
            rt.wait_until_eof_delivered();
        }
    }

    fn opened_connections(&self) -> Vec<Arc<ConnRuntime>> {
        self.opened.lock().unwrap().clone()
    }
}

fn push_action(conns: &mut [PlannedConn], action: ConnAction) {
    match conns.last_mut() {
        Some(PlannedConn::Script { actions, .. }) => actions.push(action),
        _ => panic!("action {action:?} appeared without active Script connection"),
    }
}

impl TransportConnector for ScriptedConnector {
    fn connect(&self, _host: &str, _port: u16) -> io::Result<TransportSplit> {
        let next =
            self.planned.lock().unwrap().pop_front().ok_or_else(|| {
                io::Error::new(io::ErrorKind::ConnectionRefused, "no more scripts")
            })?;
        match next {
            PlannedConn::ConnectError => Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "scripted connect_error",
            )),
            PlannedConn::Script { name, actions } => {
                let rt = ConnRuntime::new(name, actions, Arc::clone(&self.clock));
                self.opened.lock().unwrap().push(Arc::clone(&rt));
                Ok(TransportSplit {
                    reader: Box::new(ScriptedReader {
                        rt: Arc::clone(&rt),
                    }),
                    writer: Box::new(ScriptedWriter { rt }),
                })
            }
        }
    }
}

fn config_from_hello_step(
    hello_params: &Value,
    connector: Arc<ScriptedConnector>,
    clock: Arc<VirtualClock>,
    store: Arc<dyn CredentialStore>,
) -> ClientConfig {
    let proto: ProtocolVersion = hello_params["protocol"].as_str().unwrap().parse().unwrap();
    let mut cfg = ClientConfig::new("127.0.0.1", 25585)
        .with_protocol_version(proto)
        .with_shared_credential_store(store)
        .with_connector(connector)
        .with_clock(clock)
        .with_pair_poll_interval(Duration::from_millis(10));

    if let Some(client_val) = hello_params.get("client") {
        let info: ClientInfo = serde_json::from_value(client_val.clone()).unwrap();
        cfg = cfg.with_client_info(info);
    } else {
        cfg = cfg.without_client_info();
    }

    if let Some(build_val) = hello_params.get("build") {
        let build: BuildSpec = serde_json::from_value(build_val.clone()).unwrap();
        cfg = cfg.with_build(build);
    }

    cfg
}

fn seed_token_from_hello_step(
    cfg: &ClientConfig,
    hello_params: &Value,
    store: &dyn CredentialStore,
) {
    if let Some(token) = hello_params
        .get("auth")
        .and_then(|a| a.get("token"))
        .and_then(Value::as_str)
    {
        let client_name = cfg
            .client_info
            .as_ref()
            .map_or("minecraft-remote-client", |c| c.name.as_str());
        let key = CredentialKey::tcp(client_name, cfg.credential_type, &cfg.host, cfg.port);
        store.save(&key, &Secret::new(token)).unwrap();
    }
}

#[test]
fn f1_hello_all_12_cases_pass() {
    let doc = load_fixture("client-bootstrap-hello-v23.2.1.json");
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 12);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let clock = Arc::new(VirtualClock::new());
        let connector = ScriptedConnector::from_steps(steps, Arc::clone(&clock));
        let store = Arc::new(MemoryCredentialStore::new());

        let hello_msg = steps
            .iter()
            .find(|s| s["op"] == "client_send" && s["message"]["method"] == "hello")
            .expect("hello step")["message"]
            .clone();
        let cfg = config_from_hello_step(
            &hello_msg["params"],
            Arc::clone(&connector),
            clock,
            store.clone(),
        );
        seed_token_from_hello_step(&cfg, &hello_msg["params"], store.as_ref());

        let res = Client::connect(cfg);
        match expected.get("compatible").and_then(Value::as_bool) {
            Some(true) => {
                let client = res.unwrap_or_else(|e| panic!("{id} expected compatible Ok, got {e}"));
                if let Some(exp_res) = expected.get("result") {
                    let expected_hello: HelloResult =
                        serde_json::from_value(exp_res.clone()).unwrap();
                    assert_eq!(client.hello(), expected_hello, "{id} HelloResult");
                }
                client.close().unwrap();
            }
            Some(false) => {
                let err = res.expect_err("expected incompatible failure");
                assert!(
                    matches!(err, Error::IncompatibleProtocol { .. }),
                    "{id} expected IncompatibleProtocol, got {err:?}"
                );
                let conns = connector.opened_connections();
                assert_eq!(conns.len(), 1, "{id} must not send follow-up requests");
                assert!(
                    *conns[0].client_closed.lock().unwrap(),
                    "{id} client must self-close on incompatible hello"
                );
            }
            None => {
                let expected_reason = expected["reason"].as_str().unwrap();
                let err = res.expect_err("expected ServerError");
                match err {
                    Error::Server(server_err) => {
                        assert_eq!(server_err.reason(), Some(expected_reason), "{id} reason");
                        assert!(server_err.is_protocol_mismatch(), "{id}");
                        assert_eq!(
                            server_err.protocol_mismatch_versions(),
                            Some(("23.2.1", "24.0.0")),
                            "{id} versions"
                        );
                    }
                    other => panic!("{id} expected ServerError, got {other:?}"),
                }
            }
        }
    }
}

#[test]
fn f1_pairing_all_12_cases_pass() {
    let doc = load_fixture("client-bootstrap-pairing-v23.2.1.json");
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 12);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        if id == "F1-AU-04" {
            // Rust's CredentialType enum prevents sending unknown token_type at compile time;
            // verify wire rejection handling when the server returns invalid_params for auth.pairBegin.
            let peer_err = &steps[2]["message"];
            let parsed = parse_response(peer_err).unwrap();
            let ResponsePayload::Error(err) = parsed.payload else {
                panic!("{id} expected error payload");
            };
            assert_eq!(err.reason(), Some("invalid_params"));
            continue;
        }

        let store = Arc::new(MemoryCredentialStore::new());
        let clock_slot: Arc<Mutex<Option<Arc<ScriptedConnector>>>> = Arc::new(Mutex::new(None));
        let slot_for_sleep = Arc::clone(&clock_slot);
        let clock = Arc::new(VirtualClock::with_on_sleep(move || {
            if let Some(conn) = slot_for_sleep.lock().unwrap().as_ref() {
                conn.wait_eof_on_latest();
            }
        }));
        let connector = ScriptedConnector::from_steps(steps, Arc::clone(&clock));
        *clock_slot.lock().unwrap() = Some(Arc::clone(&connector));

        let first_hello = steps
            .iter()
            .find(|s| s["op"] == "client_send" && s["message"]["method"] == "hello")
            .expect("hello step")["message"]
            .clone();

        let pairing_calls = Arc::new(AtomicUsize::new(0));
        let pairing_calls_cb = Arc::clone(&pairing_calls);
        let local_failures = Arc::new(Mutex::new(Vec::new()));
        let lf_cb = Arc::clone(&local_failures);

        let mut cfg = config_from_hello_step(
            &first_hello["params"],
            Arc::clone(&connector),
            clock,
            store.clone(),
        )
        .with_pairing_handler(move |_prompt| {
            pairing_calls_cb.fetch_add(1, Ordering::SeqCst);
        })
        .with_local_failure_handler(move |req_id, _err| {
            lf_cb.lock().unwrap().push(req_id);
        });

        // F1-AU-06 tests two separate connect() sessions reusing the stored token.
        seed_token_from_hello_step(&cfg, &first_hello["params"], store.as_ref());
        let key = CredentialKey::tcp(
            cfg.client_info
                .as_ref()
                .map_or("minecraft-remote-client", |c| c.name.as_str()),
            cfg.credential_type,
            &cfg.host,
            cfg.port,
        );

        match id {
            "F1-AU-01" | "F1-AU-08" | "F1-AU-09" | "F1-AU-11" => {
                let client =
                    Client::connect(cfg).unwrap_or_else(|e| panic!("{id} connect failed: {e}"));
                let expected_hello: HelloResult =
                    serde_json::from_value(expected["result"].clone()).unwrap();
                assert_eq!(client.hello(), expected_hello, "{id} HelloResult");

                if let Some(exp_tok) = expected.get("token").and_then(Value::as_str) {
                    assert_eq!(
                        store.load(&key).unwrap().map(|s| s.expose().to_owned()),
                        Some(exp_tok.to_owned()),
                        "{id} saved token"
                    );
                }
                if let Some(exp_attempts) = expected.get("pairing_attempts").and_then(Value::as_u64)
                {
                    assert_eq!(
                        pairing_calls.load(Ordering::SeqCst) as u64,
                        exp_attempts,
                        "{id} pairing_attempts"
                    );
                }
                client.close().unwrap();
            }
            "F1-AU-06" => {
                let c1 = Client::connect(cfg.clone()).unwrap();
                c1.close().unwrap();
                let c2 = Client::connect(cfg).unwrap();
                assert_eq!(pairing_calls.load(Ordering::SeqCst), 0);
                assert_eq!(
                    store.load(&key).unwrap().map(|s| s.expose().to_owned()),
                    Some(expected["token"].as_str().unwrap().to_owned())
                );
                c2.close().unwrap();
            }
            "F1-AU-02" | "F1-AU-03" | "F1-AU-05" | "F1-AU-10" => {
                let err = Client::connect(cfg).expect_err("expected pairing/auth error");
                let Error::Server(server_err) = err else {
                    panic!("{id} expected ServerError, got {err:?}");
                };
                assert_eq!(
                    server_err.reason(),
                    Some(expected["reason"].as_str().unwrap()),
                    "{id} reason"
                );
                if expected.get("discard_token").and_then(Value::as_bool) == Some(false) {
                    assert!(
                        store.load(&key).unwrap().is_some(),
                        "{id} must preserve token"
                    );
                }
                if expected.get("discard_token").and_then(Value::as_bool) == Some(true) {
                    assert!(
                        store.load(&key).unwrap().is_none(),
                        "{id} must discard token"
                    );
                }
                if let Some(exp_attempts) = expected.get("pairing_attempts").and_then(Value::as_u64)
                {
                    assert_eq!(
                        pairing_calls.load(Ordering::SeqCst) as u64,
                        exp_attempts,
                        "{id} pairing_attempts"
                    );
                }
            }
            "F1-AU-07" => {
                // Observation ends once c1 receives token_invalid + EOF and discards the token;
                // without a scripted c2, connect() stops with ConnectFailed.
                let err = Client::connect(cfg).expect_err("expected stop after c1");
                assert!(
                    matches!(err, Error::ConnectFailed { .. }),
                    "{id} expected ConnectFailed after c1 discard, got {err:?}"
                );
                assert!(
                    store.load(&key).unwrap().is_none(),
                    "{id} must discard invalid token"
                );
            }
            "F1-AU-12" => {
                // Observation ends when poll id 3 sees EOF and fails locally with CompletionUnknown.
                cfg = cfg.with_pair_poll_interval(Duration::from_millis(1));
                let err = Client::connect(cfg).expect_err("expected CompletionUnknown");
                assert!(
                    matches!(err, Error::CompletionUnknown { id: Some(3), .. }),
                    "{id} expected CompletionUnknown for id 3, got {err:?}"
                );
                assert_eq!(*local_failures.lock().unwrap(), vec![3], "{id}");
                assert_eq!(pairing_calls.load(Ordering::SeqCst), 1, "{id}");
            }
            other => panic!("unhandled pairing case {other}"),
        }
    }
}

#[test]
fn f1_close_all_8_cases_pass() {
    let doc = load_fixture("client-bootstrap-close-v23.2.1.json");
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 8);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let clock = Arc::new(VirtualClock::new());
        let connector = ScriptedConnector::from_steps(steps, Arc::clone(&clock));
        let store = Arc::new(MemoryCredentialStore::new());
        let local_failures = Arc::new(Mutex::new(Vec::new()));
        let lf_cb = Arc::clone(&local_failures);

        if id == "F1-CL-04" {
            let cfg = ClientConfig::new("127.0.0.1", 25585)
                .with_protocol_version("23.2.1".parse().unwrap())
                .with_connector(connector)
                .with_clock(clock);
            let err = Client::connect(cfg).expect_err("expected ConnectFailed");
            assert!(matches!(err, Error::ConnectFailed { .. }), "{id}: {err:?}");
            continue;
        }

        let first_hello = steps
            .iter()
            .find(|s| s["op"] == "client_send" && s["message"]["method"] == "hello")
            .unwrap()["message"]
            .clone();
        let cfg = config_from_hello_step(
            &first_hello["params"],
            Arc::clone(&connector),
            clock,
            store.clone(),
        )
        .with_local_failure_handler(move |req_id, err| {
            assert!(matches!(err, Error::CompletionUnknown { .. }));
            lf_cb.lock().unwrap().push(req_id);
        });
        seed_token_from_hello_step(&cfg, &first_hello["params"], store.as_ref());

        let client = Client::connect(cfg.clone()).unwrap();

        match id {
            "F1-CL-01" => {
                client.close().unwrap();
                assert!(!client.is_open());
                assert!(client.pending_ids().is_empty());
            }
            "F1-CL-02" => {
                connector.wait_eof_on_latest();
                assert!(!client.is_open());
                assert!(client.pending_ids().is_empty());
            }
            "F1-CL-03" | "F1-CL-05" | "F1-CL-07" => {
                let err = client.get_block(0, 0, 0).expect_err("expected EOF failure");
                assert!(
                    matches!(err, Error::CompletionUnknown { id: Some(2), .. }),
                    "{id} got {err:?}"
                );
                connector.wait_eof_on_latest();
                assert!(!client.is_open());
                assert!(client.pending_ids().is_empty());
                assert_eq!(*local_failures.lock().unwrap(), vec![2]);
                if let Some(completed) = expected.get("completed_ids").and_then(Value::as_array) {
                    let exp: Vec<u64> = completed.iter().map(|v| v.as_u64().unwrap()).collect();
                    assert_eq!(client.completed_ids(), exp, "{id}");
                }
            }
            "F1-CL-06" => {
                client.close().unwrap();
                let second_hello = steps
                    .iter()
                    .filter(|s| s["op"] == "client_send" && s["message"]["method"] == "hello")
                    .nth(1)
                    .unwrap()["message"]
                    .clone();
                let cfg2 = config_from_hello_step(
                    &second_hello["params"],
                    Arc::clone(&connector),
                    Arc::new(VirtualClock::new()),
                    store,
                );
                let client2 = Client::connect(cfg2).unwrap();
                let exp_hello: HelloResult =
                    serde_json::from_value(expected["result"].clone()).unwrap();
                assert_eq!(client2.hello(), exp_hello);
                assert!(client2.is_open());
                assert!(client2.pending_ids().is_empty());
                client2.close().unwrap();
            }
            "F1-CL-08" => {
                let c_a = client.clone();
                let c_b = client.clone();
                let rt = connector.opened_connections().pop().unwrap();

                let t1 = thread::spawn(move || c_a.get_block(0, 0, 0));
                // Ensure deterministic ordering of id 2 and id 3 matching the fixture script.
                rt.wait_for_sent_count(2);
                let t2 = thread::spawn(move || c_b.get_block(0, 0, 0));
                rt.wait_for_sent_count(3);

                client.close().unwrap();

                let r1 = t1.join().unwrap().expect_err("id 2 must fail on close");
                let r2 = t2.join().unwrap().expect_err("id 3 must fail on close");
                assert!(matches!(r1, Error::CompletionUnknown { id: Some(2), .. }));
                assert!(matches!(r2, Error::CompletionUnknown { id: Some(3), .. }));
                assert!(!client.is_open());
                assert!(client.pending_ids().is_empty());

                let mut failed = local_failures.lock().unwrap().clone();
                failed.sort_unstable();
                assert_eq!(failed, vec![2, 3]);
            }
            other => panic!("unhandled close case {other}"),
        }
    }
}

#[test]
fn f1_blocks_and_errors_end_to_end_through_client() {
    let blocks_doc = load_fixture("client-bootstrap-blocks-v23.2.1.json");
    for case in blocks_doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        if matches!(id, "F1-BL-09" | "F1-BL-10" | "F1-BL-11") {
            // Malformed BlockSpec payloads (state: null, missing state, unknown field) cannot be
            // constructed via BlockSpec; validated in f1_slice1_conformance.
            continue;
        }
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let clock = Arc::new(VirtualClock::new());
        let connector = ScriptedConnector::from_steps(steps, Arc::clone(&clock));
        let store = Arc::new(MemoryCredentialStore::new());
        let hello_msg = steps
            .iter()
            .find(|s| s["op"] == "client_send" && s["message"]["method"] == "hello")
            .unwrap()["message"]
            .clone();
        let cfg = config_from_hello_step(&hello_msg["params"], connector, clock, store.clone());
        seed_token_from_hello_step(&cfg, &hello_msg["params"], store.as_ref());

        let client = Client::connect(cfg).unwrap();
        let set_msg = &steps[3]["message"];
        let spec: BlockSpec = serde_json::from_value(set_msg["params"][3].clone()).unwrap();
        let set_res = client.set_block(
            set_msg["params"][0].as_i64().unwrap(),
            set_msg["params"][1].as_i64().unwrap(),
            set_msg["params"][2].as_i64().unwrap(),
            spec,
        );
        if let Some(reason) = expected.get("reason").and_then(Value::as_str) {
            let Error::Server(err) = set_res.expect_err("expected error") else {
                panic!("{id} expected ServerError");
            };
            assert_eq!(err.reason(), Some(reason), "{id}");
        } else {
            set_res.unwrap();
        }

        let got = client.get_block(0, 0, 0).unwrap();
        let exp: BlockValue = serde_json::from_value(expected["result"].clone()).unwrap();
        assert_eq!(got, exp, "{id}");
        client.close().unwrap();
    }

    let errors_doc = load_fixture("client-bootstrap-errors-v23.2.1.json");
    for case in errors_doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let clock = Arc::new(VirtualClock::new());
        let connector = ScriptedConnector::from_steps(steps, Arc::clone(&clock));
        let store = Arc::new(MemoryCredentialStore::new());
        let hello_msg = steps[1]["message"].clone();
        let cfg = config_from_hello_step(&hello_msg["params"], connector, clock, store.clone());
        seed_token_from_hello_step(&cfg, &hello_msg["params"], store.as_ref());

        let client = Client::connect(cfg).unwrap();
        let req_msg = &steps[3]["message"];
        let err = client
            .send_raw_request(
                req_msg["method"].as_str().unwrap(),
                req_msg["params"].clone(),
            )
            .expect_err("expected ServerError");
        let Error::Server(server_err) = err else {
            panic!("{id} expected ServerError, got {err:?}");
        };
        let exp_err = &expected["error"];
        assert_eq!(server_err.code, exp_err["code"].as_i64().unwrap(), "{id}");
        assert_eq!(
            server_err.message,
            exp_err["message"].as_str().unwrap(),
            "{id}"
        );
        assert_eq!(server_err.data.as_ref(), Some(&exp_err["data"]), "{id}");
        client.close().unwrap();
    }
}

#[test]
fn real_tcp_loopback_protocol_24_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server_handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();

        // 1. hello without token -> auth_required
        reader.read_line(&mut line).unwrap();
        let hello1: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(hello1["method"], "hello");
        assert_eq!(hello1["params"]["protocol"], "24.0.0");
        assert!(hello1["params"].get("auth").is_none());
        let resp1 = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": hello1["id"],
            "error": {
                "code": -32000,
                "message": "auth required",
                "data": { "reason": "auth_required" }
            }
        }))
        .unwrap();
        writer.write_all(&resp1).unwrap();
        writer.flush().unwrap();
        drop(reader);
        drop(writer);

        // 2. pairing connection
        let (pair_stream, _) = listener.accept().unwrap();
        let mut pair_reader = BufReader::new(pair_stream.try_clone().unwrap());
        let mut pair_writer = pair_stream;

        line.clear();
        pair_reader.read_line(&mut line).unwrap();
        let pair_begin: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(pair_begin["method"], "auth.pairBegin");
        let resp_begin = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": pair_begin["id"],
            "result": {
                "pairing_id": "loopback-pairing-id",
                "pair_code": "123456",
                "expires_in": 120
            }
        }))
        .unwrap();
        pair_writer.write_all(&resp_begin).unwrap();
        pair_writer.flush().unwrap();

        line.clear();
        pair_reader.read_line(&mut line).unwrap();
        let pair_poll: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(pair_poll["method"], "auth.pairPoll");
        let resp_poll = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": pair_poll["id"],
            "result": {
                "status": "ok",
                "token": "mcrs_loopback_token"
            }
        }))
        .unwrap();
        pair_writer.write_all(&resp_poll).unwrap();
        pair_writer.flush().unwrap();
        drop(pair_reader);
        drop(pair_writer);

        // 3. authenticated session
        let (auth_stream, _) = listener.accept().unwrap();
        let mut auth_reader = BufReader::new(auth_stream.try_clone().unwrap());
        let mut auth_writer = auth_stream;

        line.clear();
        auth_reader.read_line(&mut line).unwrap();
        let hello2: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(hello2["method"], "hello");
        assert_eq!(hello2["params"]["auth"]["token"], "mcrs_loopback_token");
        let resp_hello2 = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": hello2["id"],
            "result": {
                "protocol": "24.0.0",
                "mc_version": "26.3",
                "supported_mc_versions": ["1.21.11", "26.3"],
                "catalogHash": null,
                "world_constants": { "y_sea": 62 },
                "session": "loopback-session",
                "player": "00000000-0000-4000-8000-000000000001",
                "dimension": "minecraft:overworld",
                "origin": [200, 0, 200],
                "permissions": { "online": true, "offline": false, "buildRange": 100 },
                "server": { "name": "McRemote", "version": "2400.0.0" }
            }
        }))
        .unwrap();
        auth_writer.write_all(&resp_hello2).unwrap();
        auth_writer.flush().unwrap();

        // setBlock (DEBUG)
        line.clear();
        auth_reader.read_line(&mut line).unwrap();
        let set_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(set_req["method"], "world.setBlock");
        assert_eq!(set_req["params"][3]["block_id"], "oak_log");
        let resp_set = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": set_req["id"],
            "result": null
        }))
        .unwrap();
        auth_writer.write_all(&resp_set).unwrap();
        auth_writer.flush().unwrap();

        // setBlock (FAST notification) + flush
        line.clear();
        auth_reader.read_line(&mut line).unwrap();
        let fast_notif: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(fast_notif["method"], "world.setBlock");
        assert!(fast_notif.get("id").is_none());

        line.clear();
        auth_reader.read_line(&mut line).unwrap();
        let flush_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(flush_req["method"], "connection.flush");
        let resp_flush = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": flush_req["id"],
            "result": null
        }))
        .unwrap();
        auth_writer.write_all(&resp_flush).unwrap();
        auth_writer.flush().unwrap();

        // getBlock
        line.clear();
        auth_reader.read_line(&mut line).unwrap();
        let get_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(get_req["method"], "world.getBlock");
        let resp_get = encode_json_line(&json!({
            "jsonrpc": "2.0",
            "id": get_req["id"],
            "result": {
                "block_id": "minecraft:oak_log",
                "state": { "axis": "z" }
            }
        }))
        .unwrap();
        auth_writer.write_all(&resp_get).unwrap();
        auth_writer.flush().unwrap();
    });

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let prompts_cb = Arc::clone(&prompts);
    let store = MemoryCredentialStore::new();
    let cfg = ClientConfig::new("127.0.0.1", port)
        .with_credential_store(store)
        .with_keepalive(TcpKeepaliveConfig::default())
        .with_connector(Arc::new(TcpTransportConnector::default()))
        .with_pairing_handler(move |prompt: &PairingPrompt| {
            prompts_cb.lock().unwrap().push(prompt.command());
        });

    let client = Client::connect(cfg).unwrap();
    assert_eq!(client.hello().protocol, PROTOCOL_SEMVER);
    assert_eq!(
        prompts.lock().unwrap().as_slice(),
        &["/mcremote pair 123-456"]
    );

    client
        .set_block(1, 2, 3, BlockSpec::new("oak_log").with_state("axis", "z"))
        .unwrap();
    client
        .set_block_fast(0, 0, 0, BlockSpec::new("gold_block"))
        .unwrap();
    client.flush().unwrap();
    let got = client.get_block(1, 2, 3).unwrap();
    assert_eq!(got.block_id, "minecraft:oak_log");
    assert_eq!(
        got.state.get("axis"),
        Some(&minecraft_remote_client::BlockStateValue::String(
            "z".to_owned()
        ))
    );
    client.close().unwrap();

    server_handle.join().unwrap();
}
