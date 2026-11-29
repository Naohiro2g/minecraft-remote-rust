//! F1 Slice 1 conformance tests (framing, blocks, errors) and protocol 24.0.0 checks.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use minecraft_remote_client::protocol::framing::{LineFramer, encode_json_line};
use minecraft_remote_client::protocol::jsonrpc::{
    CorrelateOutcome, ResponseCorrelator, ResponsePayload, parse_response,
};
use minecraft_remote_client::protocol::types::{
    AuthParams, AuthWireParams, HelloResult, PairBeginResult, PairPollParams, PairPollResult,
    ServerIdentity, flush_request, get_block_request, set_block_notification, set_block_request,
};
use minecraft_remote_client::{
    BlockSpec, BlockStateValue, BlockValue, CredentialKey, CredentialStore, CredentialType,
    MemoryCredentialStore, NoopCredentialStore, PROTOCOL_SEMVER, PROTOCOL_VERSION, PairingPrompt,
    ProtocolVersion, Secret,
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

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[test]
fn f1_fixture_bundle_inventory_matches_v2400_snapshot() {
    let license = fs::read_to_string(fixture_dir().join("LICENSE"))
        .expect("MIT LICENSE must be bundled alongside F1 fixtures");
    assert!(license.contains("MIT License"));

    let _catalog = load_fixture("block-value-v22.json");

    let v1_files = [
        ("client-bootstrap-framing-v23.2.1.json", 7),
        ("client-bootstrap-hello-v23.2.1.json", 12),
        ("client-bootstrap-pairing-v23.2.1.json", 12),
        ("client-bootstrap-blocks-v23.2.1.json", 12),
        ("client-bootstrap-errors-v23.2.1.json", 3),
        ("client-bootstrap-close-v23.2.1.json", 8),
    ];

    let mut ids = BTreeSet::new();
    let mut v1_total = 0usize;
    for (file, expected_count) in v1_files {
        let doc = load_fixture(file);
        assert_eq!(doc["schema"], "mcremote.client-bootstrap.v1");
        let cases = doc["cases"].as_array().expect("cases array");
        assert_eq!(cases.len(), expected_count, "case count mismatch in {file}");
        v1_total += cases.len();
        for case in cases {
            let id = case["id"].as_str().expect("case id").to_owned();
            assert!(ids.insert(id.clone()), "duplicate case id: {id}");
        }
    }
    assert_eq!(v1_total, 54);

    let ops = load_fixture("client-bootstrap-operations-v23.2.1.json");
    assert_eq!(ops["schema"], "mcremote.client-bootstrap.v2");
    let ops_cases = ops["cases"].as_array().expect("operations cases");
    assert_eq!(ops_cases.len(), 12);
    for case in ops_cases {
        let id = case["id"].as_str().expect("case id").to_owned();
        assert!(ids.insert(id.clone()), "duplicate case id: {id}");
    }
    assert_eq!(ids.len(), 66);
}

#[test]
fn f1_framing_all_cases_pass() {
    let doc = load_fixture("client-bootstrap-framing-v23.2.1.json");
    let cases = doc["cases"].as_array().expect("framing cases");
    assert_eq!(cases.len(), 7);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        if id == "F1-FR-07" {
            let mut correlator = ResponseCorrelator::new();
            let mut matched_ids = Vec::new();
            let mut ignored_ids = Vec::new();

            for step in steps {
                match step["op"].as_str().unwrap() {
                    "connect" => correlator.reset_for_new_connection(),
                    "client_send" => {
                        let req_id = step["message"]["id"].as_u64().unwrap();
                        correlator.register_id(req_id);
                    }
                    "peer_send" => {
                        let line = encode_json_line(&step["message"]).unwrap();
                        let mut framer = LineFramer::new();
                        let frames = framer.push_bytes(&line);
                        assert_eq!(frames.len(), 1);
                        let parsed = parse_response(&frames[0]).expect("valid response");
                        match correlator.handle_response(parsed) {
                            CorrelateOutcome::Matched(resp) => matched_ids.push(resp.id),
                            CorrelateOutcome::IgnoredUnknownId(unknown) => {
                                ignored_ids.push(unknown);
                            }
                        }
                    }
                    other => panic!("unexpected op in {id}: {other}"),
                }
            }

            let expected_matched: Vec<u64> = expected["matched_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            let expected_ignored: Vec<u64> = expected["ignored_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            let expected_pending: Vec<u64> = expected["pending_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();

            assert_eq!(matched_ids, expected_matched, "{id} matched_ids");
            assert_eq!(ignored_ids, expected_ignored, "{id} ignored_ids");
            assert_eq!(correlator.pending_ids(), expected_pending, "{id} pending");
        } else {
            let mut framer = LineFramer::new();
            let mut actual_frames = Vec::new();

            for step in steps {
                assert_eq!(step["op"].as_str().unwrap(), "peer_bytes");
                let chunk = decode_hex(step["bytes_hex"].as_str().unwrap());
                actual_frames.extend(framer.push_bytes(&chunk));
            }

            let expected_frames = expected["frames"].as_array().unwrap();
            assert_eq!(&actual_frames, expected_frames, "{id} frames");
            assert_eq!(
                encode_hex(framer.tail()),
                expected["tail_hex"].as_str().unwrap(),
                "{id} tail_hex"
            );

            // EOF must discard any incomplete tail even if it looks like closed JSON (F1-FR-05).
            framer.on_eof();
            assert!(framer.tail().is_empty());
        }
    }
}

#[test]
fn f1_blocks_all_cases_pass() {
    let doc = load_fixture("client-bootstrap-blocks-v23.2.1.json");
    let cases = doc["cases"].as_array().expect("blocks cases");
    assert_eq!(cases.len(), 12);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let mut correlator = ResponseCorrelator::new();
        let mut last_set_outcome: Option<Result<(), minecraft_remote_client::ServerError>> = None;
        let mut last_get_block: Option<BlockValue> = None;

        for step in steps {
            match step["op"].as_str().unwrap() {
                "connect" => correlator.reset_for_new_connection(),
                "client_send" => {
                    let msg = &step["message"];
                    let req_id = msg["id"].as_u64().unwrap();
                    correlator.register_id(req_id);

                    match msg["method"].as_str().unwrap() {
                        "world.setBlock" => {
                            let spec_val = &msg["params"][3];
                            let parsed_spec = serde_json::from_value::<BlockSpec>(spec_val.clone());
                            if matches!(id, "F1-BL-09" | "F1-BL-10" | "F1-BL-11") {
                                assert!(
                                    parsed_spec.is_err(),
                                    "{id} must reject malformed BlockSpec at client boundary: {spec_val}"
                                );
                            } else {
                                let spec = parsed_spec.expect("valid BlockSpec");
                                let built = set_block_request(
                                    req_id,
                                    msg["params"][0].as_i64().unwrap(),
                                    msg["params"][1].as_i64().unwrap(),
                                    msg["params"][2].as_i64().unwrap(),
                                    &spec,
                                );
                                let encoded = encode_json_line(&built).unwrap();
                                assert!(encoded.ends_with(b"\n"));
                            }
                        }
                        "world.getBlock" => {
                            let built = get_block_request(
                                req_id,
                                msg["params"][0].as_i64().unwrap(),
                                msg["params"][1].as_i64().unwrap(),
                                msg["params"][2].as_i64().unwrap(),
                            );
                            let encoded = encode_json_line(&built).unwrap();
                            assert!(encoded.ends_with(b"\n"));
                        }
                        "hello" => {}
                        other => panic!("unexpected method in {id}: {other}"),
                    }
                }
                "peer_send" => {
                    let line = encode_json_line(&step["message"]).unwrap();
                    let mut framer = LineFramer::new();
                    let frames = framer.push_bytes(&line);
                    assert_eq!(frames.len(), 1);
                    let parsed = parse_response(&frames[0]).expect("valid response");
                    let CorrelateOutcome::Matched(resp) = correlator.handle_response(parsed) else {
                        panic!("{id} unmatched response id");
                    };

                    if resp.id == 1 {
                        let _hello: HelloResult = match resp.payload {
                            ResponsePayload::Result(val) => serde_json::from_value(val).unwrap(),
                            ResponsePayload::Error(err) => {
                                panic!("{id} unexpected hello error: {err}")
                            }
                        };
                    } else if resp.id == 2 {
                        last_set_outcome = Some(match resp.payload {
                            ResponsePayload::Result(val) => {
                                assert_eq!(val, Value::Null, "{id} setBlock result must be null");
                                Ok(())
                            }
                            ResponsePayload::Error(err) => Err(err),
                        });
                    } else if resp.id == 3 {
                        match resp.payload {
                            ResponsePayload::Result(val) => {
                                let block: BlockValue = serde_json::from_value(val).unwrap();
                                last_get_block = Some(block);
                            }
                            ResponsePayload::Error(err) => {
                                panic!("{id} unexpected getBlock error: {err}")
                            }
                        }
                    }
                }
                other => panic!("unexpected op in {id}: {other}"),
            }
        }

        assert!(correlator.pending_ids().is_empty(), "{id} pending left");

        if let Some(expected_reason) = expected.get("reason").and_then(Value::as_str) {
            let err = last_set_outcome
                .expect("setBlock outcome")
                .expect_err("expected error");
            assert_eq!(err.reason(), Some(expected_reason), "{id} reason");
        } else {
            last_set_outcome
                .expect("setBlock outcome")
                .expect("expected success");
        }

        let expected_block: BlockValue =
            serde_json::from_value(expected["result"].clone()).expect("expected BlockValue");
        assert_eq!(
            last_get_block.expect("getBlock result"),
            expected_block,
            "{id} getBlock result"
        );
    }
}

#[test]
fn f1_errors_all_cases_pass() {
    let doc = load_fixture("client-bootstrap-errors-v23.2.1.json");
    let cases = doc["cases"].as_array().expect("errors cases");
    assert_eq!(cases.len(), 3);

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let steps = case["steps"].as_array().unwrap();
        let expected = &case["expected"];

        let mut correlator = ResponseCorrelator::new();
        let mut matched_after_hello = Vec::new();
        let mut observed_error = None;

        for step in steps {
            match step["op"].as_str().unwrap() {
                "connect" => correlator.reset_for_new_connection(),
                "client_send" => {
                    let req_id = step["message"]["id"].as_u64().unwrap();
                    correlator.register_id(req_id);
                }
                "peer_send" => {
                    let line = encode_json_line(&step["message"]).unwrap();
                    let mut framer = LineFramer::new();
                    let frames = framer.push_bytes(&line);
                    let parsed = parse_response(&frames[0]).expect("valid response");
                    let CorrelateOutcome::Matched(resp) = correlator.handle_response(parsed) else {
                        panic!("{id} unmatched response");
                    };
                    if resp.id != 1 {
                        matched_after_hello.push(resp.id);
                    }
                    if let ResponsePayload::Error(err) = resp.payload {
                        observed_error = Some(err);
                    }
                }
                other => panic!("unexpected op in {id}: {other}"),
            }
        }

        let err = observed_error.expect("expected ServerError");
        let exp_err = &expected["error"];
        assert_eq!(err.code, exp_err["code"].as_i64().unwrap(), "{id} code");
        assert_eq!(
            err.message,
            exp_err["message"].as_str().unwrap(),
            "{id} message"
        );
        assert_eq!(err.data.as_ref(), Some(&exp_err["data"]), "{id} data");

        let expected_matched: Vec<u64> = expected["matched_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(matched_after_hello, expected_matched, "{id} matched_ids");
    }
}

#[test]
fn protocol_24_0_0_negotiation_and_server_identity_forms() {
    assert_eq!(PROTOCOL_VERSION, "24.0.0");
    assert_eq!(PROTOCOL_SEMVER, ProtocolVersion::new(24, 0, 0));

    let client = PROTOCOL_SEMVER;
    assert!(client.is_compatible_with_server("24.0.0".parse().unwrap()));
    assert!(client.is_compatible_with_server("24.0.9".parse().unwrap()));
    assert!(client.is_compatible_with_server("24.1.0".parse().unwrap()));
    assert!(!client.is_compatible_with_server("23.3.0".parse().unwrap()));
    assert!(!client.is_compatible_with_server("25.0.0".parse().unwrap()));

    let client_24_1: ProtocolVersion = "24.1.0".parse().unwrap();
    assert!(!client_24_1.is_compatible_with_server("24.0.9".parse().unwrap()));
    assert!(client_24_1.is_compatible_with_server("24.1.0".parse().unwrap()));

    let detailed: HelloResult = serde_json::from_value(json!({
        "protocol": "24.0.0",
        "mc_version": "26.3",
        "supported_mc_versions": ["1.21.11", "26.3"],
        "catalogHash": null,
        "world_constants": { "y_sea": 62 },
        "session": "s-1",
        "player": "00000000-0000-4000-8000-000000000001",
        "dimension": "minecraft:overworld",
        "origin": [200, 0, 200],
        "permissions": { "online": true, "offline": false, "buildRange": 100 },
        "server": { "name": "McRemote", "version": "2400.0.0" }
    }))
    .unwrap();
    assert_eq!(
        detailed.server,
        Some(ServerIdentity::Detailed {
            name: "McRemote".to_owned(),
            version: "2400.0.0".to_owned(),
        })
    );

    let legacy_str: HelloResult = serde_json::from_value(json!({
        "protocol": "23.2.1",
        "mc_version": "1.21.11",
        "supported_mc_versions": ["1.21.11"],
        "catalogHash": null,
        "dimension": "minecraft:overworld",
        "origin": [0, 0, 0],
        "server": "fixture-server"
    }))
    .unwrap();
    assert_eq!(
        legacy_str.server,
        Some(ServerIdentity::Name("fixture-server".to_owned()))
    );

    let omitted: HelloResult = serde_json::from_value(json!({
        "protocol": "23.2.1",
        "mc_version": "1.21.11",
        "supported_mc_versions": ["1.21.11"],
        "catalogHash": null,
        "dimension": "minecraft:overworld",
        "origin": [0, 0, 0]
    }))
    .unwrap();
    assert_eq!(omitted.server, None);
}

#[test]
fn secrets_are_redacted_and_credential_store_is_scoped() {
    let token = Secret::new("mcrs_super_secret_token");
    assert!(!format!("{token:?}").contains("mcrs_super_secret_token"));
    assert!(!format!("{token}").contains("mcrs_super_secret_token"));

    let auth_params = AuthParams::from_secret(token.clone());
    assert!(!format!("{auth_params:?}").contains("mcrs_super_secret_token"));

    let auth_wire = AuthWireParams::new(token.clone());
    assert!(!format!("{auth_wire:?}").contains("mcrs_super_secret_token"));

    let pair_begin = PairBeginResult {
        pairing_id: "pairing-secret-id".to_owned(),
        pair_code: "827419".to_owned(),
        expires_in: 120,
    };
    assert!(!format!("{pair_begin:?}").contains("pairing-secret-id"));

    let pair_poll_params = PairPollParams {
        pairing_id: "pairing-secret-id".to_owned(),
    };
    assert!(!format!("{pair_poll_params:?}").contains("pairing-secret-id"));

    let pair_poll_res = PairPollResult::Ok {
        token: "mcrs_super_secret_token".to_owned(),
    };
    assert!(!format!("{pair_poll_res:?}").contains("mcrs_super_secret_token"));

    let prompt = PairingPrompt {
        pair_code: "827419".to_owned(),
        expires_in: 120,
    };
    assert_eq!(prompt.formatted_code(), "827-419");
    assert_eq!(prompt.command(), "/mcremote pair 827-419");

    let key_a = CredentialKey::tcp(
        "minecraft-remote-client",
        CredentialType::Session,
        "127.0.0.1",
        25585,
    );
    let key_b = CredentialKey::tcp(
        "minecraft-remote-client",
        CredentialType::Session,
        "127.0.0.1",
        25586,
    );

    let noop = NoopCredentialStore;
    noop.save(&key_a, &token).unwrap();
    assert_eq!(noop.load(&key_a).unwrap(), None);

    let mem = MemoryCredentialStore::new();
    mem.save(&key_a, &token).unwrap();
    assert_eq!(mem.load(&key_a).unwrap(), Some(token));
    assert_eq!(mem.load(&key_b).unwrap(), None);
    mem.delete(&key_a).unwrap();
    assert_eq!(mem.load(&key_a).unwrap(), None);
}

#[test]
fn block_builders_and_request_envelopes_follow_contract() {
    let spec = BlockSpec::new("oak_log")
        .with_state("axis", "z")
        .with_state("waterlogged", false);
    let req = set_block_request(2, 1, 2, 3, &spec);
    let line = String::from_utf8(encode_json_line(&req).unwrap()).unwrap();
    assert!(line.ends_with('\n'));
    let parsed: Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(parsed["id"], 2);
    assert_eq!(parsed["method"], "world.setBlock");
    assert_eq!(parsed["params"][3]["block_id"], "oak_log");
    assert_eq!(parsed["params"][3]["state"]["axis"], "z");
    assert_eq!(parsed["params"][3]["state"]["waterlogged"], false);

    let notif = set_block_notification(0, 64, 0, &BlockSpec::new("gold_block"));
    let notif_val = serde_json::to_value(&notif).unwrap();
    assert!(notif_val.get("id").is_none());
    assert_eq!(notif_val["method"], "world.setBlock");

    let flush = flush_request(3);
    assert_eq!(flush.params, json!([]));

    let bv = BlockValue {
        block_id: "minecraft:stone".to_owned(),
        state: Default::default(),
    };
    assert_eq!(bv.to_spec(), BlockSpec::new("minecraft:stone"));
    assert_eq!(BlockStateValue::from(3_i32), BlockStateValue::Int(3));
}
