//! Contract, cache, codegen, and loopback TCP tests for `catalog.get` and `Into<BlockSpec>`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use minecraft_remote_client::catalog::{
    CONSTANTS_FILE_NAME, GENERATOR_VERSION, MANIFEST_FILE_NAME, PROJECTION_SCHEMA_VERSION,
    compute_catalog_hash,
};
use minecraft_remote_client::protocol::framing::encode_json_line;
use minecraft_remote_client::{
    BlockSpec, BlockStateValue, BlockValue, Catalog, CatalogCache, CatalogSource, Client,
    ClientConfig, Error, PROTOCOL_SEMVER, ProjectionManifest, WorldConstants,
    render_rust_constants, write_rust_constants,
};
use serde_json::{Value, json};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "mcremote-rs-test-{label}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_catalog_body() -> Value {
    json!({
        "block": {
            "minecraft:oak_log": {
                "states": { "axis": ["x", "y", "z"] },
                "default_state": { "axis": "y" },
                "future_field": { "keep_in_hash": true }
            },
            "minecraft:gold_block": {
                "states": {},
                "default_state": {}
            },
            "minecraft:oak_slab": {
                "states": {
                    "type": ["bottom", "double", "top"],
                    "waterlogged": [false, true]
                },
                "default_state": {
                    "type": "bottom",
                    "waterlogged": false
                }
            },
            "mod_a:custom_gate": {
                "states": { "level": [0, 1, 2] },
                "default_state": { "level": 0 }
            },
            "mod_b:custom_gate": {
                "states": {},
                "default_state": {}
            },
            "mod_c:1block": {
                "states": {},
                "default_state": {}
            },
            "mod_d:self": {
                "states": {},
                "default_state": {}
            }
        },
        "entity": {
            "minecraft:zombie": {},
            "minecraft:armor_stand": {}
        },
        "particle": {
            "minecraft:flame": {},
            "minecraft:happy_villager": {}
        }
    })
}

fn sample_catalog_payload() -> (Value, String) {
    let body = sample_catalog_body();
    let hash = compute_catalog_hash(&body).expect("compute catalog hash");
    let mut obj = body.as_object().expect("body object").clone();
    obj.insert("catalogHash".to_owned(), Value::String(hash.clone()));
    (Value::Object(obj), hash)
}

fn hello_result_with_hash(catalog_hash: Option<&str>) -> Value {
    json!({
        "protocol": PROTOCOL_SEMVER.to_string(),
        "mc_version": "26.3",
        "supported_mc_versions": ["26.3"],
        "catalogHash": catalog_hash,
        "world_constants": { "y_sea": 62 },
        "session": "sess-1",
        "player": "00000000-0000-0000-0000-000000000001",
        "dimension": "minecraft:overworld",
        "origin": [0, 0, 0],
        "permissions": {
            "online": true,
            "offline": false,
            "buildRange": 256
        },
        "server": { "name": "McRemote", "version": "2400.0.0" }
    })
}

#[test]
fn catalog_hash_is_order_independent_and_preserves_unknown_fields() {
    let body_a = json!({
        "particle": { "minecraft:flame": {} },
        "entity": { "minecraft:zombie": {} },
        "block": {
            "minecraft:oak_log": {
                "default_state": { "axis": "y" },
                "states": { "axis": ["x", "y", "z"] },
                "extra": { "b": 2, "a": 1 }
            }
        }
    });
    let body_b = json!({
        "block": {
            "minecraft:oak_log": {
                "extra": { "a": 1, "b": 2 },
                "states": { "axis": ["x", "y", "z"] },
                "default_state": { "axis": "y" }
            }
        },
        "entity": { "minecraft:zombie": {} },
        "particle": { "minecraft:flame": {} }
    });

    let hash_a = compute_catalog_hash(&body_a).unwrap();
    let hash_b = compute_catalog_hash(&body_b).unwrap();
    assert_eq!(hash_a.len(), 64);
    assert_eq!(hash_a, hash_b);

    let mut mutated = body_b.clone();
    mutated["block"]["minecraft:oak_log"]["extra"]["a"] = json!(99);
    assert_ne!(hash_a, compute_catalog_hash(&mutated).unwrap());
}

#[test]
fn catalog_validation_rejects_malformed_entries_and_mismatches() {
    let (mut payload, hash) = sample_catalog_payload();

    // Unknown/different expected hash from hello
    let err = Catalog::from_wire_value(payload.clone(), Some("deadbeef")).unwrap_err();
    assert!(matches!(err, Error::Catalog { .. }));

    // Tampered declared hash
    payload["catalogHash"] = json!("0".repeat(64));
    assert!(matches!(
        Catalog::from_wire_value(payload, None).unwrap_err(),
        Error::Catalog { .. }
    ));

    // Helper to build a body + self-consistent hash so schema checks trigger rather than hash checks.
    let validate_body = |body: Value| -> Result<Catalog, Error> {
        let h = compute_catalog_hash(&body).unwrap();
        let mut obj = body.as_object().unwrap().clone();
        obj.insert("catalogHash".to_owned(), Value::String(h));
        Catalog::from_wire_value(Value::Object(obj), None)
    };

    // Invalid block id (missing namespace)
    assert!(
        validate_body(json!({
            "block": { "gold_block": { "states": {}, "default_state": {} } },
            "entity": {},
            "particle": {}
        }))
        .is_err()
    );

    // Mismatched states vs default_state keys
    assert!(
        validate_body(json!({
            "block": {
                "minecraft:oak_log": {
                    "states": { "axis": ["x", "y", "z"] },
                    "default_state": {}
                }
            },
            "entity": {},
            "particle": {}
        }))
        .is_err()
    );

    // Mixed JSON types (bool vs int)
    assert!(
        validate_body(json!({
            "block": {
                "minecraft:bad": {
                    "states": { "flag": [false, 1] },
                    "default_state": { "flag": false }
                }
            },
            "entity": {},
            "particle": {}
        }))
        .is_err()
    );

    // Duplicate numeric values (1 and 1.0)
    assert!(
        validate_body(json!({
            "block": {
                "minecraft:bad_dup": {
                    "states": { "level": [1, 1.0] },
                    "default_state": { "level": 1 }
                }
            },
            "entity": {},
            "particle": {}
        }))
        .is_err()
    );

    // default_state value not in allowed list
    assert!(
        validate_body(json!({
            "block": {
                "minecraft:oak_log": {
                    "states": { "axis": ["x", "y"] },
                    "default_state": { "axis": "z" }
                }
            },
            "entity": {},
            "particle": {}
        }))
        .is_err()
    );

    // Valid baseline succeeds
    let (valid_payload, _) = sample_catalog_payload();
    let parsed = Catalog::from_wire_value(valid_payload, Some(&hash)).unwrap();
    assert_eq!(parsed.blocks.len(), 7);
    assert_eq!(parsed.entities.len(), 2);
    assert_eq!(parsed.particles.len(), 2);
}

#[test]
fn cache_round_trip_corruption_miss_and_path_safety() {
    let tmp = TempDir::new("cache");
    let cache = CatalogCache::new(tmp.path());

    // Reject path traversal hashes
    assert!(cache.entry_path("../evil").is_err());
    assert!(cache.entry_path("").is_err());
    assert!(cache.entry_path("ABCD").is_err());

    let (payload, hash) = sample_catalog_payload();
    let catalog = Catalog::from_wire_value(payload, Some(&hash)).unwrap();

    let saved_path = cache.save(&catalog).unwrap();
    assert_eq!(
        saved_path,
        tmp.path().join("catalogs").join(format!("{hash}.json"))
    );

    let loaded = cache.load(&hash).expect("cache hit");
    assert_eq!(loaded, catalog);

    // Corrupt cache file becomes a cache miss, not an error.
    fs::write(&saved_path, b"{not valid json").unwrap();
    assert!(cache.load(&hash).is_none());
}

#[test]
fn loopback_tcp_catalog_get_cache_hit_and_force_refresh() {
    let (payload, hash) = sample_catalog_payload();
    let catalog_calls = Arc::new(AtomicU64::new(0));
    let calls_srv = Arc::clone(&catalog_calls);
    let payload_srv = payload.clone();
    let hash_srv = hash.clone();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    // Serve two sequential client connections to verify cross-connection cache reuse + force refresh.
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let reader_stream = stream.try_clone().unwrap();
            let mut reader = BufReader::new(reader_stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let req: Value = serde_json::from_str(line.trim_end()).unwrap();
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap();
                let reply = match method {
                    "hello" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": hello_result_with_hash(Some(&hash_srv)),
                    }),
                    "catalog.get" => {
                        calls_srv.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(req["params"], json!([]));
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": payload_srv,
                        })
                    }
                    other => panic!("unexpected method {other}"),
                };
                stream
                    .write_all(&encode_json_line(&reply).unwrap())
                    .unwrap();
                stream.flush().unwrap();
                line.clear();
            }
        }
    });

    let tmp = TempDir::new("tcp-cache");
    let cache = CatalogCache::new(tmp.path());

    // First connection: cache miss -> calls catalog.get once and saves to cache.
    let client1 = Client::connect(ClientConfig::new("127.0.0.1", port)).expect("connect1");

    let first = client1.get_catalog_cached(&cache, false).unwrap();
    assert_eq!(first.source, CatalogSource::Network);
    assert_eq!(first.catalog.catalog_hash, hash);
    assert_eq!(catalog_calls.load(Ordering::SeqCst), 1);

    // Same connection cache hit -> no second RPC.
    let second = client1.get_catalog_cached(&cache, false).unwrap();
    assert_eq!(second.source, CatalogSource::Cache);
    assert_eq!(catalog_calls.load(Ordering::SeqCst), 1);
    client1.close().unwrap();

    // Second connection: starts with cache hit, then force=true refreshes over wire.
    let client2 = Client::connect(ClientConfig::new("127.0.0.1", port)).expect("connect2");

    let third = client2.get_catalog_cached(&cache, false).unwrap();
    assert_eq!(third.source, CatalogSource::Cache);
    assert_eq!(catalog_calls.load(Ordering::SeqCst), 1);

    let fourth = client2.get_catalog_cached(&cache, true).unwrap();
    assert_eq!(fourth.source, CatalogSource::Network);
    assert_eq!(catalog_calls.load(Ordering::SeqCst), 2);
    client2.close().unwrap();

    server.join().unwrap();
}

#[test]
fn loopback_tcp_catalog_auth_required_propagates_server_error() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let reader_stream = stream.try_clone().unwrap();
        let mut reader = BufReader::new(reader_stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            let req: Value = serde_json::from_str(line.trim_end()).unwrap();
            let id = req["id"].clone();
            let reply = match req["method"].as_str().unwrap() {
                "hello" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": hello_result_with_hash(None),
                }),
                "catalog.get" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32001,
                        "message": "Authentication required",
                        "data": { "reason": "auth_required" }
                    }
                }),
                other => panic!("unexpected method {other}"),
            };
            stream
                .write_all(&encode_json_line(&reply).unwrap())
                .unwrap();
            stream.flush().unwrap();
            line.clear();
        }
    });

    let client = Client::connect(ClientConfig::new("127.0.0.1", port)).expect("connect");

    let err = client.get_catalog().unwrap_err();
    match err {
        Error::Server(s) => assert!(s.is_auth_required()),
        other => panic!("expected auth_required ServerError, got {other:?}"),
    }

    let tmp = TempDir::new("no-hash");
    let cache_err = client
        .get_catalog_cached(&CatalogCache::new(tmp.path()), false)
        .unwrap_err();
    assert!(matches!(cache_err, Error::Catalog { .. }));

    client.close().unwrap();
    server.join().unwrap();
}

#[test]
fn render_and_write_rust_constants_identifiers_docs_and_idempotency() {
    let (payload, hash) = sample_catalog_payload();
    let catalog = Catalog::from_wire_value(payload, Some(&hash)).unwrap();
    let world_constants = WorldConstants { y_sea: Some(62) };

    let source = render_rust_constants(&catalog, Some("26.3"), Some(&world_constants));
    assert!(source.contains("#![allow(dead_code)]"));
    assert!(source.contains("pub const MC_VERSION: &str = \"26.3\";"));
    assert!(source.contains(&format!("pub const CATALOG_HASH: &str = \"{hash}\";")));
    assert!(source.contains("pub const GOLD_BLOCK: &str = \"minecraft:gold_block\";"));
    assert!(source.contains("pub const CUSTOM_GATE: &str = \"mod_a:custom_gate\";"));
    assert!(source.contains("pub const CUSTOM_GATE_1: &str = \"mod_b:custom_gate\";"));
    assert!(source.contains("pub const _1BLOCK: &str = \"mod_c:1block\";"));
    assert!(source.contains("pub const SELF_: &str = \"mod_d:self\";"));
    assert!(source.contains("- `axis`: `\"x\" | \"y\" | \"z\"` (default: `\"y\"`)"));
    assert!(source.contains("pub const Y_SEA: Option<i64> = Some(62);"));

    let tmp = TempDir::new("codegen");
    let first =
        write_rust_constants(tmp.path(), &catalog, Some("26.3"), Some(&world_constants)).unwrap();
    assert!(first.written);
    assert_eq!(first.constants_path, tmp.path().join(CONSTANTS_FILE_NAME));
    assert_eq!(first.manifest_path, tmp.path().join(MANIFEST_FILE_NAME));

    let manifest_raw = fs::read_to_string(&first.manifest_path).unwrap();
    let manifest: ProjectionManifest = serde_json::from_str(&manifest_raw).unwrap();
    assert_eq!(manifest.catalog_hash, hash);
    assert_eq!(manifest.generator_version, GENERATOR_VERSION);
    assert_eq!(
        manifest.projection_schema_version,
        PROJECTION_SCHEMA_VERSION
    );
    assert!(manifest.artifacts.contains_key(CONSTANTS_FILE_NAME));

    // Second write with identical inputs is a no-op (`written == false`).
    let second =
        write_rust_constants(tmp.path(), &catalog, Some("26.3"), Some(&world_constants)).unwrap();
    assert!(!second.written);

    // External modification to mc_constants.rs invalidates checksum and triggers rewrite.
    fs::write(&first.constants_path, b"// tampered\n").unwrap();
    let third =
        write_rust_constants(tmp.path(), &catalog, Some("26.3"), Some(&world_constants)).unwrap();
    assert!(third.written);
    assert_eq!(fs::read_to_string(&first.constants_path).unwrap(), source);
}

#[test]
fn block_spec_from_ergonomics() {
    let from_str: BlockSpec = "minecraft:gold_block".into();
    assert_eq!(from_str, BlockSpec::new("minecraft:gold_block"));

    let from_string: BlockSpec = String::from("diamond_block").into();
    assert_eq!(from_string, BlockSpec::new("diamond_block"));

    let value = BlockValue {
        block_id: "minecraft:oak_log".to_owned(),
        state: [("axis".to_owned(), BlockStateValue::from("z"))]
            .into_iter()
            .collect(),
    };
    let from_ref: BlockSpec = (&value).into();
    let from_owned: BlockSpec = value.clone().into();
    assert_eq!(from_ref, value.to_spec());
    assert_eq!(from_owned, value.to_spec());
}
