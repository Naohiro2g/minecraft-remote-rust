//! Contract and loopback integration tests for `world.setBlocks`, `world.getBlocks`, and `chat.post`.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use minecraft_remote_client::protocol::framing::encode_json_line;
use minecraft_remote_client::protocol::types::ClientInfo;
use minecraft_remote_client::{
    BlockSpec, BlockStateValue, Client, ClientConfig, Clock, Error, FlushReport, PROTOCOL_SEMVER,
    ReconnectPolicy, TcpKeepaliveConfig, TcpTransportConnector, TransportConnector,
    TransportReader, TransportSplit, TransportWriter,
};
use serde_json::{Value, json};

struct ManualClock(AtomicU64);

impl Clock for ManualClock {
    fn now_millis(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn sleep(&self, _duration: Duration) {
        thread::yield_now();
    }
}

struct MockConn {
    expected_sends: Mutex<VecDeque<(Value, Option<Value>)>>,
    read_chunks: Mutex<VecDeque<Vec<u8>>>,
    eof: Mutex<bool>,
    closed: Mutex<bool>,
    cv: Condvar,
}

impl MockConn {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            expected_sends: Mutex::new(VecDeque::new()),
            read_chunks: Mutex::new(VecDeque::new()),
            eof: Mutex::new(false),
            closed: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    fn expect_and_reply(&self, expected_req: Value, reply: Value) {
        self.expected_sends
            .lock()
            .unwrap()
            .push_back((expected_req, Some(reply)));
    }

    fn expect_notification(&self, expected_notif: Value) {
        self.expected_sends
            .lock()
            .unwrap()
            .push_back((expected_notif, None));
    }

    fn push_eof(&self) {
        *self.eof.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

struct MockReader(Arc<MockConn>);

impl TransportReader for MockReader {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut q = self.0.read_chunks.lock().unwrap();
        loop {
            if let Some(front) = q.front_mut() {
                let n = front.len().min(buf.len());
                buf[..n].copy_from_slice(&front[..n]);
                if n == front.len() {
                    q.pop_front();
                } else {
                    front.drain(..n);
                }
                return Ok(n);
            }
            if *self.0.eof.lock().unwrap() || *self.0.closed.lock().unwrap() {
                return Ok(0);
            }
            q = self.0.cv.wait(q).unwrap();
        }
    }
}

struct MockWriter(Arc<MockConn>);

impl TransportWriter for MockWriter {
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let actual: Value =
            serde_json::from_slice(bytes.strip_suffix(b"\n").expect("LF terminated")).unwrap();
        let (expected, maybe_reply) = self
            .0
            .expected_sends
            .lock()
            .unwrap()
            .pop_front()
            .expect("expected outbound message");
        assert_eq!(actual, expected);
        if let Some(reply) = maybe_reply {
            let encoded = encode_json_line(&reply).unwrap();
            self.0.read_chunks.lock().unwrap().push_back(encoded);
            self.0.cv.notify_all();
        }
        Ok(())
    }

    fn close(&self) -> io::Result<()> {
        *self.0.closed.lock().unwrap() = true;
        self.0.cv.notify_all();
        Ok(())
    }
}

struct MockConnector(Mutex<VecDeque<Arc<MockConn>>>);

impl MockConnector {
    fn new(conns: Vec<Arc<MockConn>>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(VecDeque::from(conns))))
    }
}

impl TransportConnector for MockConnector {
    fn connect(&self, _host: &str, _port: u16) -> io::Result<TransportSplit> {
        let conn = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| io::Error::new(io::ErrorKind::ConnectionRefused, "no conn"))?;
        Ok(TransportSplit {
            reader: Box::new(MockReader(Arc::clone(&conn))),
            writer: Box::new(MockWriter(conn)),
        })
    }
}

fn connect_with_hello(conn: &Arc<MockConn>, extra_conns: Vec<Arc<MockConn>>) -> Client {
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": {
                "protocol": "24.0.0",
                "client": { "name": "test-client", "version": "0.1.0" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocol": "24.0.0",
                "mc_version": "26.3",
                "supported_mc_versions": ["1.21.11", "26.3"],
                "catalogHash": null,
                "dimension": "minecraft:overworld",
                "origin": [200, 0, 200],
                "server": { "name": "McRemote", "version": "2400.0.0" }
            }
        }),
    );

    let mut all = Vec::with_capacity(1 + extra_conns.len());
    all.push(Arc::clone(conn));
    all.extend(extra_conns);

    let cfg = ClientConfig::new("127.0.0.1", 25575)
        .with_client_info(ClientInfo {
            name: "test-client".to_owned(),
            version: "0.1.0".to_owned(),
            locale: None,
        })
        .with_connector(MockConnector::new(all))
        .with_clock(Arc::new(ManualClock(AtomicU64::new(0))))
        .with_reconnect_policy(ReconnectPolicy {
            enabled: true,
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(5),
            max_elapsed: Duration::from_millis(10),
            max_attempts: Some(1),
        });
    Client::connect(cfg).unwrap()
}

#[test]
fn chat_post_accepts_only_null_result_b9_c01_to_c07() {
    let cases = [
        (Value::Null, true),
        (json!("hello"), false),
        (json!(true), false),
        (json!(0), false),
        (json!(""), false),
        (json!({}), false),
        (json!([]), false),
    ];

    for (result_val, accept) in cases {
        let conn = MockConn::new();
        let client = connect_with_hello(&conn, vec![]);
        conn.expect_and_reply(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "chat.post",
                "params": ["hello"]
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": result_val
            }),
        );

        let res = client.post_to_chat("hello");
        if accept {
            res.expect("null result must be accepted (B9-C01)");
        } else {
            let err = res.expect_err("non-null chat.post result must be rejected");
            assert!(
                matches!(err, Error::ProtocolViolation { .. }),
                "expected ProtocolViolation, got {err:?}"
            );
        }
        client.close().unwrap();
    }
}

#[test]
fn set_blocks_and_get_blocks_contract_and_errors() {
    let conn = MockConn::new();
    let client = connect_with_hello(&conn, vec![]);

    // 1. set_blocks success (result: null)
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "world.setBlocks",
            "params": [0, 0, 0, 1, 0, 1, { "block_id": "gold_block", "state": {} }]
        }),
        json!({ "jsonrpc": "2.0", "id": 2, "result": null }),
    );
    client
        .set_blocks(0, 0, 0, 1, 0, 1, BlockSpec::new("gold_block"))
        .unwrap();

    // 2. set_blocks rejects non-null result
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "world.setBlocks",
            "params": [0, 0, 0, 0, 0, 0, { "block_id": "stone", "state": {} }]
        }),
        json!({ "jsonrpc": "2.0", "id": 3, "result": { "applied": 1 } }),
    );
    assert!(matches!(
        client.set_blocks(0, 0, 0, 0, 0, 0, BlockSpec::new("stone")),
        Err(Error::ProtocolViolation { .. })
    ));

    // 3. set_blocks preserves block_count_limit_exceeded server error
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "world.setBlocks",
            "params": [0, 0, 0, 10, 10, 10, { "block_id": "stone", "state": {} }]
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "error": {
                "code": -32000,
                "message": "block count limit exceeded",
                "data": { "reason": "block_count_limit_exceeded", "limit": 1000, "requested": 1331 }
            }
        }),
    );
    let Err(Error::Server(server_err)) =
        client.set_blocks(0, 0, 0, 10, 10, 10, BlockSpec::new("stone"))
    else {
        panic!("expected ServerError");
    };
    assert_eq!(server_err.reason(), Some("block_count_limit_exceeded"));
    assert_eq!(server_err.data_field("requested"), Some(&json!(1331)));

    // 4. get_blocks preserves wire order (x outer, y middle, z inner) and block states
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "world.getBlocks",
            "params": [0, 0, 0, 1, 0, 0]
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "result": [
                { "block_id": "minecraft:gold_block", "state": {} },
                { "block_id": "minecraft:oak_log", "state": { "axis": "z" } }
            ]
        }),
    );
    let blocks = client.get_blocks(0, 0, 0, 1, 0, 0).unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].block_id, "minecraft:gold_block");
    assert!(blocks[0].state.is_empty());
    assert_eq!(blocks[1].block_id, "minecraft:oak_log");
    assert_eq!(
        blocks[1].state.get("axis"),
        Some(&BlockStateValue::String("z".to_owned()))
    );

    // 5. get_blocks preserves work_limit_exceeded
    conn.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "world.getBlocks",
            "params": [0, 0, 0, 20, 0, 0]
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "error": {
                "code": -32000,
                "message": "work limit exceeded",
                "data": { "reason": "work_limit_exceeded" }
            }
        }),
    );
    let Err(Error::Server(limit_err)) = client.get_blocks(0, 0, 0, 20, 0, 0) else {
        panic!("expected work_limit_exceeded ServerError");
    };
    assert_eq!(limit_err.reason(), Some("work_limit_exceeded"));

    client.close().unwrap();
}

#[test]
fn set_blocks_fast_tracks_epoch_for_flush_report() {
    let c1 = MockConn::new();
    let c2 = MockConn::new();
    let client = connect_with_hello(&c1, vec![Arc::clone(&c2)]);

    c1.expect_notification(json!({
        "jsonrpc": "2.0",
        "method": "world.setBlocks",
        "params": [0, 0, 0, 1, 0, 1, { "block_id": "gold_block", "state": {} }]
    }));
    client
        .set_blocks_fast(0, 0, 0, 1, 0, 1, BlockSpec::new("gold_block"))
        .unwrap();

    c1.push_eof();
    while client.is_open() {
        thread::yield_now();
    }

    c2.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": {
                "protocol": "24.0.0",
                "client": { "name": "test-client", "version": "0.1.0" },
                "build": { "dimension": "minecraft:overworld", "origin": [200, 0, 200] }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocol": "24.0.0",
                "mc_version": "26.3",
                "supported_mc_versions": ["1.21.11", "26.3"],
                "catalogHash": null,
                "dimension": "minecraft:overworld",
                "origin": [200, 0, 200],
                "server": { "name": "McRemote", "version": "2400.0.0" }
            }
        }),
    );
    c2.expect_and_reply(
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "connection.flush",
            "params": []
        }),
        json!({ "jsonrpc": "2.0", "id": 2, "result": null }),
    );

    let report: FlushReport = client.flush_with_report().unwrap();
    assert_eq!(report.epoch, 2);
    assert_eq!(report.excluded_epochs, vec![1]);
    client.close().unwrap();
}

#[test]
fn real_tcp_loopback_blocks_and_chat_protocol_24() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server_handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();

        // hello
        reader.read_line(&mut line).unwrap();
        let hello: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(hello["params"]["protocol"], "24.0.0");
        writer
            .write_all(
                &encode_json_line(&json!({
                    "jsonrpc": "2.0",
                    "id": hello["id"],
                    "result": {
                        "protocol": "24.0.0",
                        "mc_version": "26.3",
                        "supported_mc_versions": ["1.21.11", "26.3"],
                        "catalogHash": null,
                        "dimension": "minecraft:overworld",
                        "origin": [200, 0, 200],
                        "server": { "name": "McRemote", "version": "2400.0.0" }
                    }
                }))
                .unwrap(),
            )
            .unwrap();
        writer.flush().unwrap();

        // chat.post
        line.clear();
        reader.read_line(&mut line).unwrap();
        let chat: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(chat["method"], "chat.post");
        assert_eq!(chat["params"], json!(["こんにちは"]));
        writer
            .write_all(
                &encode_json_line(&json!({ "jsonrpc": "2.0", "id": chat["id"], "result": null }))
                    .unwrap(),
            )
            .unwrap();
        writer.flush().unwrap();

        // world.setBlocks
        line.clear();
        reader.read_line(&mut line).unwrap();
        let set_blocks: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(set_blocks["method"], "world.setBlocks");
        assert_eq!(
            set_blocks["params"],
            json!([0, 64, 0, 1, 64, 1, { "block_id": "gold_block", "state": {} }])
        );
        writer
            .write_all(
                &encode_json_line(
                    &json!({ "jsonrpc": "2.0", "id": set_blocks["id"], "result": null }),
                )
                .unwrap(),
            )
            .unwrap();
        writer.flush().unwrap();

        // world.getBlocks
        line.clear();
        reader.read_line(&mut line).unwrap();
        let get_blocks: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(get_blocks["method"], "world.getBlocks");
        assert_eq!(get_blocks["params"], json!([0, 64, 0, 1, 64, 1]));
        let gold = json!({ "block_id": "minecraft:gold_block", "state": {} });
        writer
            .write_all(
                &encode_json_line(&json!({
                    "jsonrpc": "2.0",
                    "id": get_blocks["id"],
                    "result": [gold, gold, gold, gold]
                }))
                .unwrap(),
            )
            .unwrap();
        writer.flush().unwrap();

        // world.setBlocks (FAST) + flush
        line.clear();
        reader.read_line(&mut line).unwrap();
        let fast: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(fast["method"], "world.setBlocks");
        assert!(fast.get("id").is_none());

        line.clear();
        reader.read_line(&mut line).unwrap();
        let flush: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(flush["method"], "connection.flush");
        writer
            .write_all(
                &encode_json_line(&json!({ "jsonrpc": "2.0", "id": flush["id"], "result": null }))
                    .unwrap(),
            )
            .unwrap();
        writer.flush().unwrap();
    });

    let cfg = ClientConfig::new("127.0.0.1", port)
        .with_keepalive(TcpKeepaliveConfig::default())
        .with_connector(Arc::new(TcpTransportConnector::default()));
    let client = Client::connect(cfg).unwrap();
    assert_eq!(client.hello().protocol, PROTOCOL_SEMVER);

    client.post_to_chat("こんにちは").unwrap();
    client
        .set_blocks(0, 64, 0, 1, 64, 1, BlockSpec::new("gold_block"))
        .unwrap();
    let got = client.get_blocks(0, 64, 0, 1, 64, 1).unwrap();
    assert_eq!(got.len(), 4);
    assert!(got.iter().all(|b| b.block_id == "minecraft:gold_block"));

    client
        .set_blocks_fast(0, 64, 0, 1, 64, 1, BlockSpec::new("air"))
        .unwrap();
    client.flush().unwrap();
    client.close().unwrap();

    server_handle.join().unwrap();
}
