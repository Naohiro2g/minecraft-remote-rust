//! F1 v2 operations conformance tests (all 12 cases: F1-OP-01..F1-OP-12)
//! plus additional E2 boundary checks.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use minecraft_remote_client::protocol::framing::encode_json_line;
use minecraft_remote_client::protocol::types::{BuildSpec, ClientInfo};
use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, ClientEvent, Clock, CredentialKey, CredentialStore,
    CredentialType, Error, FlushReport, MemoryCredentialStore, NotSentCause, ReconnectPolicy,
    Secret, TransportConnector, TransportReader, TransportSplit, TransportWriter,
};
use serde_json::{Value, json};

fn load_operations_fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/f1/client-bootstrap-operations-v23.2.1.json");
    let raw = fs::read_to_string(&path).expect("read F1 v2 operations fixture");
    serde_json::from_str(&raw).expect("parse F1 v2 operations fixture")
}

struct VirtualClock {
    now_ms: AtomicU64,
    on_sleep: Option<Arc<dyn Fn(Duration) + Send + Sync>>,
}

impl VirtualClock {
    fn new() -> Self {
        Self {
            now_ms: AtomicU64::new(0),
            on_sleep: None,
        }
    }

    fn with_on_sleep<F>(f: F) -> Self
    where
        F: Fn(Duration) + Send + Sync + 'static,
    {
        Self {
            now_ms: AtomicU64::new(0),
            on_sleep: Some(Arc::new(f)),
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

    fn sleep(&self, duration: Duration) {
        if let Some(cb) = &self.on_sleep {
            cb(duration);
        }
        thread::yield_now();
    }

    fn wait_step(&self, remaining: Duration) -> Duration {
        remaining.min(Duration::from_millis(2))
    }
}

struct ReadQueue {
    chunks: VecDeque<Vec<u8>>,
    eof: bool,
    socket_error: Option<String>,
    closed: bool,
}

struct ConnRuntime {
    name: String,
    allow_unordered: bool,
    expected_sends: Mutex<VecDeque<Value>>,
    sent_messages: Mutex<Vec<Value>>,
    sent_cv: Condvar,
    read_queue: Mutex<ReadQueue>,
    read_cv: Condvar,
    client_closed: Mutex<bool>,
}

impl ConnRuntime {
    fn new(name: String, allow_unordered: bool) -> Arc<Self> {
        Arc::new(Self {
            name,
            allow_unordered,
            expected_sends: Mutex::new(VecDeque::new()),
            sent_messages: Mutex::new(Vec::new()),
            sent_cv: Condvar::new(),
            read_queue: Mutex::new(ReadQueue {
                chunks: VecDeque::new(),
                eof: false,
                socket_error: None,
                closed: false,
            }),
            read_cv: Condvar::new(),
            client_closed: Mutex::new(false),
        })
    }

    fn expect_send(&self, msg: Value) {
        self.expected_sends.lock().unwrap().push_back(msg);
    }

    fn push_peer_json(&self, msg: &Value) {
        let bytes = encode_json_line(msg).unwrap();
        let mut rq = self.read_queue.lock().unwrap();
        rq.chunks.push_back(bytes);
        self.read_cv.notify_all();
    }

    fn push_eof(&self) {
        let mut rq = self.read_queue.lock().unwrap();
        rq.eof = true;
        self.read_cv.notify_all();
    }

    fn push_socket_error(&self, msg: &str) {
        let mut rq = self.read_queue.lock().unwrap();
        rq.socket_error = Some(msg.to_owned());
        self.read_cv.notify_all();
    }

    fn wait_sent_count(&self, count: usize) {
        let mut guard = self.sent_messages.lock().unwrap();
        while guard.len() < count {
            guard = self.sent_cv.wait(guard).unwrap();
        }
    }

    fn sent_count(&self) -> usize {
        self.sent_messages.lock().unwrap().len()
    }

    fn sent_messages(&self) -> Vec<Value> {
        self.sent_messages.lock().unwrap().clone()
    }
}

struct OpsReader {
    rt: Arc<ConnRuntime>,
}

impl TransportReader for OpsReader {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut rq = self.rt.read_queue.lock().unwrap();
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
            if let Some(err) = &rq.socket_error {
                return Err(io::Error::new(io::ErrorKind::ConnectionReset, err.clone()));
            }
            if rq.eof || rq.closed {
                return Ok(0);
            }
            rq = self.rt.read_cv.wait(rq).unwrap();
        }
    }
}

struct OpsWriter {
    rt: Arc<ConnRuntime>,
}

impl TransportWriter for OpsWriter {
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(bytes).expect("utf8 outbound");
        let actual: Value = serde_json::from_str(text.trim_end_matches('\n')).expect("valid json");

        {
            let mut expected_q = self.rt.expected_sends.lock().unwrap();
            if self.rt.allow_unordered {
                let pos = expected_q
                    .iter()
                    .position(|exp| {
                        exp["method"] == actual["method"] && exp["params"] == actual["params"]
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "[{}] unexpected unordered send: {actual}, remaining expected: {expected_q:?}",
                            self.rt.name
                        )
                    });
                expected_q.remove(pos);
            } else {
                let expected = expected_q.pop_front().unwrap_or_else(|| {
                    panic!("[{}] unexpected extra send: {actual}", self.rt.name)
                });
                assert_eq!(actual, expected, "[{}] send mismatch", self.rt.name);
            }
        }

        let mut sent = self.rt.sent_messages.lock().unwrap();
        sent.push(actual);
        self.rt.sent_cv.notify_all();
        Ok(())
    }

    fn close(&self) -> io::Result<()> {
        if let Ok(mut c) = self.rt.client_closed.lock() {
            *c = true;
        }
        if let Ok(mut rq) = self.rt.read_queue.lock() {
            rq.closed = true;
            self.rt.read_cv.notify_all();
        }
        Ok(())
    }
}

enum PlannedOutcome {
    Open(Arc<ConnRuntime>),
    ConnectError,
}

struct OpsConnector {
    planned: Mutex<VecDeque<PlannedOutcome>>,
    connect_attempts: AtomicUsize,
    connect_cv: Condvar,
    connect_lock: Mutex<()>,
}

impl OpsConnector {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            planned: Mutex::new(VecDeque::new()),
            connect_attempts: AtomicUsize::new(0),
            connect_cv: Condvar::new(),
            connect_lock: Mutex::new(()),
        })
    }

    fn push_open(&self, name: &str, allow_unordered: bool) -> Arc<ConnRuntime> {
        let rt = ConnRuntime::new(name.to_owned(), allow_unordered);
        self.planned
            .lock()
            .unwrap()
            .push_back(PlannedOutcome::Open(Arc::clone(&rt)));
        rt
    }

    fn push_connect_error(&self) {
        self.planned
            .lock()
            .unwrap()
            .push_back(PlannedOutcome::ConnectError);
    }

    fn attempts(&self) -> usize {
        self.connect_attempts.load(Ordering::SeqCst)
    }

    fn wait_attempts(&self, target: usize) {
        let mut g = self.connect_lock.lock().unwrap();
        while self.connect_attempts.load(Ordering::SeqCst) < target {
            g = self.connect_cv.wait(g).unwrap();
        }
    }
}

impl TransportConnector for OpsConnector {
    fn connect(&self, _host: &str, _port: u16) -> io::Result<TransportSplit> {
        self.connect_attempts.fetch_add(1, Ordering::SeqCst);
        self.connect_cv.notify_all();
        let outcome =
            self.planned.lock().unwrap().pop_front().ok_or_else(|| {
                io::Error::new(io::ErrorKind::ConnectionRefused, "no planned conn")
            })?;
        match outcome {
            PlannedOutcome::ConnectError => Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "connection refused (fixture)",
            )),
            PlannedOutcome::Open(rt) => Ok(TransportSplit {
                reader: Box::new(OpsReader {
                    rt: Arc::clone(&rt),
                }),
                writer: Box::new(OpsWriter { rt }),
            }),
        }
    }
}

enum CallResult {
    Success,
    Flush(FlushReport),
    Err(Error),
}

fn spawn_app_call(
    client: Client,
    method: String,
    params: Value,
    mode: String,
) -> JoinHandle<CallResult> {
    thread::spawn(move || match (method.as_str(), mode.as_str()) {
        ("world.setBlock", "FAST") => {
            let x = params[0].as_i64().unwrap();
            let y = params[1].as_i64().unwrap();
            let z = params[2].as_i64().unwrap();
            let spec: BlockSpec = serde_json::from_value(params[3].clone()).unwrap();
            match client.set_block_fast(x, y, z, spec) {
                Ok(()) => CallResult::Success,
                Err(e) => CallResult::Err(e),
            }
        }
        ("world.setBlock", "DEBUG") => {
            let x = params[0].as_i64().unwrap();
            let y = params[1].as_i64().unwrap();
            let z = params[2].as_i64().unwrap();
            let spec: BlockSpec = serde_json::from_value(params[3].clone()).unwrap();
            match client.set_block(x, y, z, spec) {
                Ok(()) => CallResult::Success,
                Err(e) => CallResult::Err(e),
            }
        }
        ("build.setDimension", _) => match client.set_dimension(params[0].as_str().unwrap()) {
            Ok(_) => CallResult::Success,
            Err(e) => CallResult::Err(e),
        },
        ("build.setOrigin", _) => match client.set_origin(
            params[0].as_i64().unwrap(),
            params[1].as_i64().unwrap(),
            params[2].as_i64().unwrap(),
        ) {
            Ok(_) => CallResult::Success,
            Err(e) => CallResult::Err(e),
        },
        ("connection.flush", _) => match client.flush_with_report() {
            Ok(report) => CallResult::Flush(report),
            Err(e) => CallResult::Err(e),
        },
        _ => match client.send_raw_request(&method, params) {
            Ok(_) => CallResult::Success,
            Err(e) => CallResult::Err(e),
        },
    })
}

#[test]
fn f1_v2_operations_all_12_cases_pass() {
    let doc = load_operations_fixture();
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 12);

    const RECEIVE_IDLE_MS: u64 = 4_000;
    const PAIRING_TTL_MS: u64 = 120_000;

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let clock_ref: Arc<Mutex<Option<Arc<VirtualClock>>>> = Arc::new(Mutex::new(None));
        let clock_ref_sleep = Arc::clone(&clock_ref);
        let pairing_sleep_gate: Arc<(Mutex<bool>, Condvar)> =
            Arc::new((Mutex::new(id != "F1-OP-08"), Condvar::new()));
        let gate_for_sleep = Arc::clone(&pairing_sleep_gate);
        let clock = Arc::new(VirtualClock::with_on_sleep(move |dur| {
            let (lock, cv) = &*gate_for_sleep;
            if let Ok(mut open) = lock.lock() {
                while !*open {
                    let Ok(next) = cv.wait(open) else {
                        return;
                    };
                    open = next;
                }
            }
            if let Ok(guard) = clock_ref_sleep.lock()
                && let Some(clk) = guard.as_ref()
            {
                let ms = u64::try_from(dur.as_millis()).unwrap_or(0);
                if ms > 0 {
                    clk.advance(ms);
                }
            }
        }));
        *clock_ref.lock().unwrap() = Some(Arc::clone(&clock));

        let connector = OpsConnector::new();
        let store = Arc::new(MemoryCredentialStore::new());
        let events: Arc<Mutex<Vec<ClientEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);

        // Pre-plan connections and expected outbound messages from fixture steps
        // before launching Client::connect or app_call threads.
        let mut conns: HashMap<String, Arc<ConnRuntime>> = HashMap::new();
        let mut i = 0;
        while i < steps.len() {
            match steps[i]["op"].as_str().unwrap() {
                "expect_connect" => {
                    let cname = steps[i]["connection"].as_str().unwrap().to_owned();
                    let is_connect_error =
                        i + 1 < steps.len() && steps[i + 1]["op"] == "connect_error";
                    if is_connect_error {
                        connector.push_connect_error();
                    } else {
                        let allow_unordered = id == "F1-OP-10" && cname == "c2";
                        let rt = connector.push_open(&cname, allow_unordered);
                        conns.insert(cname, rt);
                    }
                }
                "expect_send" => {
                    let cname = steps[i]["connection"].as_str().unwrap();
                    conns[cname].expect_send(steps[i]["message"].clone());
                }
                _ => {}
            }
            i += 1;
        }

        // Derive ClientConfig from the first hello step in the fixture.
        let first_hello = steps
            .iter()
            .find(|s| s["op"] == "expect_send" && s["message"]["method"] == "hello")
            .unwrap()["message"]
            .clone();
        let hello_params = &first_hello["params"];
        let client_info: ClientInfo =
            serde_json::from_value(hello_params["client"].clone()).unwrap();
        let build: BuildSpec = serde_json::from_value(hello_params["build"].clone()).unwrap();

        let mut cfg = ClientConfig::new("127.0.0.1", 25585)
            .with_protocol_version(hello_params["protocol"].as_str().unwrap().parse().unwrap())
            .with_client_info(client_info.clone())
            .with_build(build)
            .with_shared_credential_store(store.clone())
            .with_connector(Arc::clone(&connector) as Arc<dyn TransportConnector>)
            .with_clock(Arc::clone(&clock) as Arc<dyn Clock>)
            .with_response_timeout(Duration::from_millis(RECEIVE_IDLE_MS))
            .with_pair_poll_interval(Duration::from_millis(10))
            .with_reconnect_policy(ReconnectPolicy {
                enabled: true,
                initial_backoff: Duration::from_millis(5),
                max_backoff: Duration::from_millis(20),
                max_elapsed: Duration::from_millis(10),
                max_attempts: Some(1),
            })
            .with_event_handler(move |ev| {
                events_cb.lock().unwrap().push(ev);
            });

        if id == "F1-OP-08" {
            cfg = cfg.with_pairing_handler(|_prompt| {});
        }

        if let Some(tok) = hello_params
            .get("auth")
            .and_then(|a| a.get("token"))
            .and_then(Value::as_str)
        {
            let key = CredentialKey::tcp(
                &client_info.name,
                CredentialType::Session,
                "127.0.0.1",
                25585,
            );
            store.save(&key, &Secret::new(tok)).unwrap();
        }

        let mut client_opt: Option<Client> = None;
        let mut connect_join: Option<(String, JoinHandle<Result<Client, Error>>)> = None;
        let mut call_joins: HashMap<String, JoinHandle<CallResult>> = HashMap::new();
        let mut completed_calls: HashMap<String, CallResult> = HashMap::new();
        let mut conn_expected_sent_count: HashMap<String, usize> = HashMap::new();
        let mut known_epochs: HashMap<String, u64> = HashMap::new();
        known_epochs.insert("c1".to_owned(), 1);
        known_epochs.insert("c2".to_owned(), 2);

        for (step_idx, step) in steps.iter().enumerate() {
            match step["op"].as_str().unwrap() {
                "app_connect" => {
                    let call_name = step["call"].as_str().unwrap().to_owned();
                    let cfg_clone = cfg.clone();
                    connect_join =
                        Some((call_name, thread::spawn(move || Client::connect(cfg_clone))));
                }
                "expect_connect" => {
                    let cname = step["connection"].as_str().unwrap();
                    let target_attempt = if cname == "c1" { 1 } else { 2 };
                    connector.wait_attempts(target_attempt);
                }
                "connect_error" => {}
                "expect_send" => {
                    let cname = step["connection"].as_str().unwrap().to_owned();
                    let rt = &conns[&cname];
                    let new_count = {
                        let entry = conn_expected_sent_count.entry(cname.clone()).or_insert(0);
                        *entry += 1;
                        *entry
                    };
                    // Wait for the message to actually be transmitted before advancing to peer response/EOF,
                    // unless a second overlapping app_call in F1-OP-10 needs to enqueue first.
                    let next_is_app_call = steps
                        .get(step_idx + 1)
                        .is_some_and(|s| s["op"] == "app_call");
                    if !(id == "F1-OP-10" && next_is_app_call) {
                        rt.wait_sent_count(new_count);
                    }
                }
                "peer_send" => {
                    let cname = step["connection"].as_str().unwrap();
                    let rt = &conns[cname];
                    let mut msg = step["message"].clone();
                    if id == "F1-OP-10" && cname == "c2" {
                        // In case threads a/b raced on id=2 vs id=3 after single-flight reconnect,
                        // match response id by the parameter coordinates sent to the wire.
                        let target_x = if msg["id"] == 2 { 0 } else { 1 };
                        let sent = rt.sent_messages();
                        if let Some(actual_req) = sent
                            .iter()
                            .find(|m| m["method"] == "world.getBlock" && m["params"][0] == target_x)
                        {
                            msg["id"] = actual_req["id"].clone();
                        }
                    }
                    rt.push_peer_json(&msg);
                    if let (Some(c), Some(resp_id)) =
                        (&client_opt, msg.get("id").and_then(Value::as_u64))
                    {
                        while c.is_open() && c.pending_ids().contains(&resp_id) {
                            thread::yield_now();
                        }
                    }
                }
                "peer_eof" => {
                    let cname = step["connection"].as_str().unwrap();
                    conns[cname].push_eof();
                    // Wait until background reader transitions connection to closed.
                    if let Some(c) = &client_opt {
                        while c.is_open() {
                            thread::yield_now();
                        }
                    } else {
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                "socket_error" | "liveness_lost" => {
                    let cname = step["connection"].as_str().unwrap();
                    conns[cname].push_socket_error("simulated transport failure");
                    if let Some(c) = &client_opt {
                        while c.is_open() {
                            thread::yield_now();
                        }
                    }
                }
                "advance_clock" => {
                    let timer = step["timer"].as_str().unwrap();
                    let num = step["fraction"]["numerator"].as_u64().unwrap();
                    let den = step["fraction"]["denominator"].as_u64().unwrap();
                    let base = match timer {
                        "receive_idle" => RECEIVE_IDLE_MS,
                        "pairing_ttl" => PAIRING_TTL_MS,
                        other => panic!("unknown timer {other}"),
                    };
                    clock.advance(base * num / den);
                    if timer == "pairing_ttl" {
                        let (lock, cv) = &*pairing_sleep_gate;
                        if let Ok(mut open) = lock.lock() {
                            *open = true;
                            cv.notify_all();
                        }
                    }
                    if let Some(c) = &client_opt {
                        c.check_timers();
                    }
                }
                "seed_epoch_state" => {
                    let c = client_opt
                        .as_ref()
                        .expect("seed_epoch_state needs active client");
                    let handles: Vec<String> = step["entity_handles"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap().to_owned())
                        .collect();
                    let cursors: Vec<u64> = step["event_cursors"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_u64().unwrap())
                        .collect();
                    let hash = step["catalog_hash"].as_str().map(ToOwned::to_owned);
                    c.seed_epoch_state(handles, cursors, hash);
                }
                "app_call" => {
                    let call_name = step["call"].as_str().unwrap().to_owned();
                    let method = step["method"].as_str().unwrap().to_owned();
                    let params = step["params"].clone();
                    let mode = step["mode"].as_str().unwrap().to_owned();
                    let c = client_opt
                        .as_ref()
                        .expect("app_call needs connected client")
                        .clone();

                    let handle = spawn_app_call(c, method, params, mode);
                    if id == "F1-OP-10" && call_name == "a" {
                        // Ensure call "a" enters single-flight reconnect before spawning "b".
                        connector.wait_attempts(2);
                    }
                    call_joins.insert(call_name, handle);
                }
                "observe" => {
                    let obs = &step["expected"];
                    if let Some(calls) = obs.get("calls").and_then(Value::as_array) {
                        for call_exp in calls {
                            let cname = call_exp["call"].as_str().unwrap();
                            let outcome = call_exp["outcome"].as_str().unwrap();
                            if connect_join.as_ref().is_some_and(|(n, _)| n == cname) {
                                let (_, jh) = connect_join.take().unwrap();
                                let client = jh.join().unwrap().unwrap_or_else(|e| {
                                    panic!("{id} connect {cname} failed unexpectedly: {e}")
                                });
                                assert_eq!(outcome, "success", "{id}");
                                client_opt = Some(client);
                            } else if outcome == "pending" {
                                assert!(
                                    !call_joins[cname].is_finished(),
                                    "{id} call {cname} should still be pending"
                                );
                            } else if let Some(jh) = call_joins.remove(cname) {
                                let res = jh.join().unwrap();
                                assert_call_outcome(id, cname, &res, call_exp);
                                completed_calls.insert(cname.to_owned(), res);
                            }
                        }
                    }
                    if let Some(conns_obs) = obs.get("connections").and_then(Value::as_array) {
                        for co in conns_obs {
                            let cname = co["connection"].as_str().unwrap();
                            let rt = &conns[cname];
                            assert_eq!(
                                rt.sent_count() as u64,
                                co["sent_count"].as_u64().unwrap(),
                                "{id}"
                            );
                            if let Some(c) = &client_opt {
                                if co["state"] == "closed" {
                                    assert!(
                                        !c.is_open() || c.current_epoch() > known_epochs[cname],
                                        "{id}"
                                    );
                                } else if co["state"] == "open" {
                                    assert!(c.is_open(), "{id}");
                                }
                                if let Some(exp_pending) =
                                    co.get("pending_ids").and_then(Value::as_array)
                                {
                                    let exp: Vec<u64> =
                                        exp_pending.iter().map(|v| v.as_u64().unwrap()).collect();
                                    assert_eq!(c.pending_ids(), exp, "{id} pending_ids");
                                }
                            }
                        }
                    }
                    if let Some(att) = obs.get("connect_attempts").and_then(Value::as_u64) {
                        assert_eq!(connector.attempts() as u64, att, "{id} connect_attempts");
                    }
                }
                other => panic!("unhandled op {other} in {id}"),
            }
        }

        // Join any remaining connect/call handles and assert final expected assertions.
        if let Some((cname, jh)) = connect_join.take() {
            match jh.join().unwrap() {
                Ok(c) => {
                    client_opt = Some(c);
                }
                Err(e) => {
                    completed_calls.insert(cname, CallResult::Err(e));
                }
            }
        }
        for (cname, jh) in call_joins.drain() {
            let res = jh.join().unwrap();
            completed_calls.insert(cname, res);
        }

        // Validate top-level expected assertions.
        if let Some(calls) = expected.get("calls").and_then(Value::as_array) {
            for call_exp in calls {
                let cname = call_exp["call"].as_str().unwrap();
                let res = completed_calls
                    .get(cname)
                    .unwrap_or_else(|| panic!("{id} missing completed call {cname}"));
                assert_call_outcome(id, cname, res, call_exp);
            }
        }
        if let Some(att) = expected.get("connect_attempts").and_then(Value::as_u64) {
            assert_eq!(
                connector.attempts() as u64,
                att,
                "{id} final connect_attempts"
            );
        }
        if let Some(conns_exp) = expected.get("connections").and_then(Value::as_array) {
            for co in conns_exp {
                let cname = co["connection"].as_str().unwrap();
                if co.get("state").and_then(Value::as_str) == Some("failed") {
                    assert_eq!(co["sent_count"].as_u64().unwrap(), 0);
                    continue;
                }
                let rt = &conns[cname];
                assert_eq!(
                    rt.sent_count() as u64,
                    co["sent_count"].as_u64().unwrap(),
                    "{id} {cname} sent_count"
                );
                if let Some(exp_pending) = co.get("pending_ids").and_then(Value::as_array) {
                    assert!(exp_pending.is_empty(), "{id}");
                    if let Some(c) = &client_opt
                        && c.current_epoch() == known_epochs[cname]
                    {
                        assert!(c.pending_ids().is_empty(), "{id} pending_ids");
                    }
                }
            }
        }
        if let Some(flushes) = expected.get("flushes").and_then(Value::as_array) {
            for f in flushes {
                let cname = f["call"].as_str().unwrap();
                let CallResult::Flush(report) = completed_calls.get(cname).unwrap() else {
                    panic!("{id} expected FlushReport for {cname}");
                };
                assert_eq!(report.epoch, 2, "{id}");
                assert_eq!(report.excluded_epochs, vec![1], "{id}");
                assert_eq!(
                    report.reconnected_since_previous_flush,
                    f["reconnected_since_previous_flush"].as_bool().unwrap(),
                    "{id}"
                );
            }
        }
        if let Some(exp_events) = expected.get("events").and_then(Value::as_array) {
            let recorded = events.lock().unwrap();
            for ev in exp_events {
                match ev["kind"].as_str().unwrap() {
                    "reconnected" => assert!(
                        recorded.iter().any(|e| matches!(
                            e,
                            ClientEvent::Reconnected {
                                epoch: 2,
                                previous_epoch: 1,
                                ..
                            }
                        )),
                        "{id} missing Reconnected"
                    ),
                    "events_lost" => assert!(
                        recorded.iter().any(|e| matches!(
                            e,
                            ClientEvent::EventsLost {
                                epoch: 2,
                                previous_epoch: 1
                            }
                        )),
                        "{id} missing EventsLost"
                    ),
                    "server_changed" => assert!(
                        recorded.iter().any(|e| matches!(
                            e,
                            ClientEvent::ServerChanged {
                                epoch: 2,
                                previous_epoch: 1,
                                ..
                            }
                        )),
                        "{id} missing ServerChanged"
                    ),
                    "session_changed" => assert!(
                        recorded.iter().any(|e| matches!(
                            e,
                            ClientEvent::SessionChanged {
                                epoch: 2,
                                previous_epoch: 1,
                                ..
                            }
                        )),
                        "{id} missing SessionChanged"
                    ),
                    other => panic!("unexpected expected event kind {other}"),
                }
            }
        }
        if let Some(epoch_states) = expected.get("epoch_states").and_then(Value::as_array) {
            let recorded = events.lock().unwrap();
            for es in epoch_states {
                let exp_handles: Vec<String> = es["invalidated_handles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect();
                let exp_cursors: Vec<u64> = es["invalidated_cursors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect();
                assert!(recorded.iter().any(|e| matches!(
                    e,
                    ClientEvent::EpochInvalidated {
                        epoch: 2,
                        previous_epoch: 1,
                        invalidated_handles,
                        invalidated_cursors,
                    } if invalidated_handles == &exp_handles && invalidated_cursors == &exp_cursors
                )));
            }
        }
        if let Some(catalogs) = expected.get("catalogs").and_then(Value::as_array) {
            let c = client_opt.as_ref().unwrap();
            for cat in catalogs {
                let exp_match = cat["cache_matches"].as_bool().unwrap();
                assert_eq!(c.catalog_matches(), exp_match, "{id}");
            }
        }

        if id == "F1-OP-09" {
            // Token must be preserved when reconnect hello returns auth_required.
            let key = CredentialKey::tcp(
                &client_info.name,
                CredentialType::Session,
                "127.0.0.1",
                25585,
            );
            assert!(
                store.load(&key).unwrap().is_some(),
                "F1-OP-09 must keep token"
            );
        }

        if let Some(c) = client_opt {
            c.close().unwrap();
        }
    }
}

fn assert_call_outcome(case_id: &str, call_name: &str, actual: &CallResult, expected: &Value) {
    let outcome = expected["outcome"].as_str().unwrap();
    match outcome {
        "success" | "queued" => match actual {
            CallResult::Success | CallResult::Flush(_) => {}
            CallResult::Err(e) => {
                panic!("{case_id} call {call_name} expected {outcome}, got err: {e:?}")
            }
        },
        "completion_unknown" => match actual {
            CallResult::Err(err) => {
                assert!(
                    err.is_completion_unknown(),
                    "{case_id} call {call_name} expected CompletionUnknown, got {err:?}"
                );
            }
            _ => panic!("{case_id} call {call_name} expected completion_unknown, got Ok"),
        },
        "not_sent" => match actual {
            CallResult::Err(Error::NotSent { cause }) => {
                match expected["cause"].as_str().unwrap() {
                    "connection_failed" => assert!(
                        matches!(cause, NotSentCause::ConnectionFailed { .. }),
                        "{case_id} got {cause:?}"
                    ),
                    "incompatible_protocol" => assert!(
                        matches!(cause, NotSentCause::IncompatibleProtocol { .. }),
                        "{case_id} got {cause:?}"
                    ),
                    "pairing_required" => assert!(
                        matches!(cause, NotSentCause::PairingRequired),
                        "{case_id} got {cause:?}"
                    ),
                    other => panic!("unexpected not_sent cause {other}"),
                }
            }
            other => panic!(
                "{case_id} call {call_name} expected NotSent, got {}",
                describe(other)
            ),
        },
        "server_error" => match actual {
            CallResult::Err(Error::Server(err)) => {
                let exp_err = &expected["error"];
                assert_eq!(err.code, exp_err["code"].as_i64().unwrap(), "{case_id}");
                assert_eq!(err.data.as_ref(), Some(&exp_err["data"]), "{case_id}");
            }
            other => panic!(
                "{case_id} call {call_name} expected ServerError, got {}",
                describe(other)
            ),
        },
        "pairing_expired" => match actual {
            CallResult::Err(err) => {
                assert!(
                    matches!(err, Error::PairingTimedOutLocally),
                    "{case_id}: {err:?}"
                );
                assert!(err.is_pairing_expired(), "{case_id}");
            }
            _ => panic!("{case_id} call {call_name} expected PairingTimedOutLocally"),
        },
        other => panic!("unhandled expected outcome {other}"),
    }
}

fn describe(res: &CallResult) -> &'static str {
    match res {
        CallResult::Success => "Success",
        CallResult::Flush(_) => "Flush",
        CallResult::Err(_) => "Err",
    }
}

#[test]
fn reconnect_disabled_returns_not_sent_reconnect_disabled() {
    let clock = Arc::new(VirtualClock::new());
    let connector = OpsConnector::new();
    let rt = connector.push_open("c1", false);
    rt.expect_send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "hello",
        "params": {
            "protocol": "24.0.0",
            "client": { "name": "test-client", "version": "0.1.0" }
        }
    }));
    rt.push_peer_json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "protocol": "24.0.0",
            "mc_version": "26.3",
            "supported_mc_versions": ["26.3"],
            "catalogHash": null,
            "dimension": "minecraft:overworld",
            "origin": [0, 0, 0]
        }
    }));

    let cfg = ClientConfig::new("127.0.0.1", 25585)
        .with_client_info(ClientInfo {
            name: "test-client".to_owned(),
            version: "0.1.0".to_owned(),
            locale: None,
        })
        .with_connector(connector)
        .with_clock(clock)
        .with_reconnect_policy(ReconnectPolicy::disabled());

    let client = Client::connect(cfg).unwrap();
    rt.push_eof();
    while client.is_open() {
        thread::yield_now();
    }

    let err = client.get_block(0, 0, 0).expect_err("must not reconnect");
    assert_eq!(
        err,
        Error::NotSent {
            cause: NotSentCause::ReconnectDisabled
        }
    );
}

#[test]
fn concurrent_requests_use_longest_receive_idle_timeout() {
    let clock = Arc::new(VirtualClock::new());
    let connector = OpsConnector::new();
    let rt = connector.push_open("c1", true);
    rt.expect_send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "hello",
        "params": {
            "protocol": "24.0.0",
            "client": { "name": "test-client", "version": "0.1.0" }
        }
    }));
    rt.push_peer_json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "protocol": "24.0.0",
            "mc_version": "26.3",
            "supported_mc_versions": ["26.3"],
            "catalogHash": null,
            "dimension": "minecraft:overworld",
            "origin": [0, 0, 0]
        }
    }));
    rt.expect_send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "world.getBlock",
        "params": [0, 0, 0]
    }));
    rt.expect_send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "world.getBlock",
        "params": [1, 0, 0]
    }));

    let cfg = ClientConfig::new("127.0.0.1", 25585)
        .with_client_info(ClientInfo {
            name: "test-client".to_owned(),
            version: "0.1.0".to_owned(),
            locale: None,
        })
        .with_connector(connector)
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>)
        .with_response_timeout(Duration::from_millis(1_000));

    let client = Client::connect(cfg).unwrap();

    let c1 = client.clone();
    let h1 = thread::spawn(move || {
        c1.send_raw_request_with_timeout(
            "world.getBlock",
            json!([0, 0, 0]),
            Some(Duration::from_millis(1_000)),
        )
    });
    rt.wait_sent_count(2);

    let c2 = client.clone();
    let h2 = thread::spawn(move || {
        c2.send_raw_request_with_timeout(
            "world.getBlock",
            json!([1, 0, 0]),
            Some(Duration::from_millis(5_000)),
        )
    });
    rt.wait_sent_count(3);

    // At +2,000ms (> 1,000ms shorter request, < 5,000ms longer request), neither times out.
    clock.advance(2_000);
    client.check_timers();
    assert!(client.is_open());

    // At +5,000ms, the effective timeout expires and both pending fail with CompletionUnknown.
    clock.advance(3_000);
    client.check_timers();
    assert!(!client.is_open());
    assert!(h1.join().unwrap().unwrap_err().is_completion_unknown());
    assert!(h2.join().unwrap().unwrap_err().is_completion_unknown());
}
