//! Live server catalog retrieval (`catalog.get`), integrity verification,
//! PC-global disk caching, and readable Rust constant projection.
//!
//! Contracts:
//! - Wire schema and `catalogHash` calculation: `10-protocol/wire-format-design_ja.md` §7.2.1
//! - PC-global cache directory resolution: `$MCREMOTE_CACHE_DIR` ->
//!   `$XDG_CACHE_HOME/mcremote` -> `~/.cache/mcremote`

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::block::BlockStateValue;
use crate::error::Error;
use crate::protocol::types::DimensionConstants;

/// Generated Rust constants file name.
pub const CONSTANTS_FILE_NAME: &str = "mc_constants.rs";
/// Manifest file name recording provenance and SHA-256 of generated constants.
pub const MANIFEST_FILE_NAME: &str = "mc_constants.manifest.json";
/// Generator implementation version folded into `projectionKey`.
pub const GENERATOR_VERSION: &str = "2";
/// Projection output schema version folded into `projectionKey`.
pub const PROJECTION_SCHEMA_VERSION: u32 = 2;

const CATALOG_CATEGORIES: [&str; 3] = ["block", "entity", "particle"];

/// Catalog entry for a single block (`states` schema and `default_state`).
#[derive(Debug, Clone, PartialEq)]
pub struct BlockCatalogEntry {
    /// Allowed scalar values per state property name.
    pub states: BTreeMap<String, Vec<BlockStateValue>>,
    /// Default scalar value per state property name.
    pub default_state: BTreeMap<String, BlockStateValue>,
}

/// Validated response payload from `catalog.get`.
#[derive(Debug, Clone, PartialEq)]
pub struct Catalog {
    /// Server-declared and locally verified SHA-256 hex digest of `{block, entity, particle}`.
    pub catalog_hash: String,
    /// Block entries keyed by canonical `<namespace>:<path>` ID.
    pub blocks: BTreeMap<String, BlockCatalogEntry>,
    /// Entity entries keyed by canonical `<namespace>:<path>` ID.
    pub entities: BTreeMap<String, Value>,
    /// Particle entries keyed by canonical `<namespace>:<path>` ID.
    pub particles: BTreeMap<String, Value>,
    raw_json: Value,
}

impl Catalog {
    /// Validates and constructs a [`Catalog`] from a raw `catalog.get` JSON response.
    ///
    /// When `expected_hash` is provided (from `hello.result.catalogHash`), verifies that
    /// the payload's `catalogHash` matches it in addition to recomputing the SHA-256 digest
    /// from `{block, entity, particle}`.
    pub fn from_wire_value(value: Value, expected_hash: Option<&str>) -> Result<Self, Error> {
        let obj = value.as_object().ok_or_else(|| Error::Catalog {
            message: format!(
                "catalog.get result must be a JSON object, got {}",
                json_type_name(&value)
            ),
        })?;

        let declared_hash = obj
            .get("catalogHash")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Catalog {
                message: "catalog.get result is missing a non-empty string catalogHash".to_owned(),
            })?
            .to_owned();

        if let Some(expected) = expected_hash
            && declared_hash != expected
        {
            return Err(Error::Catalog {
                message: format!(
                    "catalogHash differs from authenticated hello: expected {expected:?}, got {declared_hash:?}"
                ),
            });
        }

        let mut body_map = Map::new();
        for key in CATALOG_CATEGORIES {
            let category = obj.get(key).ok_or_else(|| Error::Catalog {
                message: format!("catalog.get result.{key} is missing"),
            })?;
            if !category.is_object() {
                return Err(Error::Catalog {
                    message: format!("catalog.get result.{key} must be an object"),
                });
            }
            body_map.insert(key.to_owned(), category.clone());
        }

        let blocks = parse_blocks(body_map.get("block").and_then(Value::as_object))?;
        let entities =
            parse_simple_registry("entity", body_map.get("entity").and_then(Value::as_object))?;
        let particles = parse_simple_registry(
            "particle",
            body_map.get("particle").and_then(Value::as_object),
        )?;

        let body_value = Value::Object(body_map);
        let recomputed = compute_catalog_hash(&body_value)?;
        if recomputed != declared_hash {
            return Err(Error::Catalog {
                message: format!(
                    "catalogHash mismatch: server declared {declared_hash:?}, recomputed {recomputed:?}"
                ),
            });
        }

        Ok(Self {
            catalog_hash: declared_hash,
            blocks,
            entities,
            particles,
            raw_json: value,
        })
    }

    /// Returns the original validated JSON object (used for cache persistence).
    #[must_use]
    pub fn raw_json(&self) -> &Value {
        &self.raw_json
    }
}

/// Source from which a cached catalog lookup was satisfied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogSource {
    /// Loaded and verified from the local PC-global disk cache.
    Cache,
    /// Fetched live via `catalog.get` over the active connection.
    Network,
}

/// Result of [`crate::Client::get_catalog_cached`].
#[derive(Debug, Clone, PartialEq)]
pub struct CachedCatalog {
    /// Validated catalog payload.
    pub catalog: Catalog,
    /// Whether this result came from cache or live network.
    pub source: CatalogSource,
}

/// PC-global disk cache for raw `catalog.get` JSON payloads keyed by `catalogHash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCache {
    root: PathBuf,
}

impl CatalogCache {
    /// Resolves the PC-global cache directory (`$MCREMOTE_CACHE_DIR` ->
    /// `$XDG_CACHE_HOME/mcremote` -> `~/.cache/mcremote`).
    pub fn default_location() -> Result<Self, Error> {
        if let Some(dir) = non_empty_env("MCREMOTE_CACHE_DIR") {
            return Ok(Self::new(dir));
        }
        if let Some(xdg) = non_empty_env("XDG_CACHE_HOME") {
            return Ok(Self::new(PathBuf::from(xdg).join("mcremote")));
        }
        let home = non_empty_env("HOME")
            .or_else(|| non_empty_env("USERPROFILE"))
            .ok_or_else(|| Error::Catalog {
                message: "cannot resolve catalog cache directory: HOME/USERPROFILE is unset"
                    .to_owned(),
            })?;
        Ok(Self::new(
            PathBuf::from(home).join(".cache").join("mcremote"),
        ))
    }

    /// Creates a [`CatalogCache`] rooted at `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Returns the cache root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the path where `catalog_hash` is stored if `catalog_hash` is a safe hex string.
    pub fn entry_path(&self, catalog_hash: &str) -> Result<PathBuf, Error> {
        if !is_safe_hex_hash(catalog_hash) {
            return Err(Error::Catalog {
                message: format!("invalid catalogHash for cache file path: {catalog_hash:?}"),
            });
        }
        Ok(self
            .root
            .join("catalogs")
            .join(format!("{catalog_hash}.json")))
    }

    /// Loads and verifies a cached catalog for `catalog_hash`.
    ///
    /// Missing, unreadable, or corrupt entries return `None` so the caller can re-fetch.
    #[must_use]
    pub fn load(&self, catalog_hash: &str) -> Option<Catalog> {
        let path = self.entry_path(catalog_hash).ok()?;
        let bytes = fs::read(path).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        Catalog::from_wire_value(value, Some(catalog_hash)).ok()
    }

    /// Atomically persists a validated [`Catalog`] under `<root>/catalogs/<catalogHash>.json`.
    pub fn save(&self, catalog: &Catalog) -> Result<PathBuf, Error> {
        let path = self.entry_path(&catalog.catalog_hash)?;
        let parent = path.parent().ok_or_else(|| Error::Catalog {
            message: format!("cache path has no parent directory: {}", path.display()),
        })?;
        fs::create_dir_all(parent).map_err(|err| Error::Catalog {
            message: format!(
                "failed to create cache directory {}: {err}",
                parent.display()
            ),
        })?;

        let canonical = canonical_json_bytes(catalog.raw_json())?;
        let tmp_path = unique_temp_path(parent, &format!(".{}.json", catalog.catalog_hash));
        write_staged_file(&tmp_path, &canonical)?;
        if let Err(err) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(Error::Catalog {
                message: format!("failed to publish catalog cache {}: {err}", path.display()),
            });
        }
        Ok(path)
    }
}

/// Artifact hash entry inside [`ProjectionManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactDigest {
    /// Lowercase SHA-256 hex digest of the generated file contents.
    pub sha256: String,
}

/// Provenance manifest stored alongside generated `mc_constants.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionManifest {
    /// Server `catalogHash` used to generate the projection.
    #[serde(rename = "catalogHash")]
    pub catalog_hash: String,
    /// Composite hash of `(catalogHash, dimensionConstants, generatorVersion, projectionSchemaVersion)`.
    #[serde(rename = "projectionKey")]
    pub projection_key: String,
    /// Normalized per-dimension world constants folded into this projection (`2026-12-09-04` ⑥).
    #[serde(rename = "dimensionConstants", default)]
    pub dimension_constants: BTreeMap<String, DimensionConstants>,
    /// Generator version string.
    #[serde(rename = "generatorVersion")]
    pub generator_version: String,
    /// Projection schema version number.
    #[serde(rename = "projectionSchemaVersion")]
    pub projection_schema_version: u32,
    /// Artifact filename to SHA-256 digest map.
    pub artifacts: BTreeMap<String, ArtifactDigest>,
}

/// Outcome of [`write_rust_constants`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionWriteResult {
    /// Path to generated `mc_constants.rs`.
    pub constants_path: PathBuf,
    /// Path to generated `mc_constants.manifest.json`.
    pub manifest_path: PathBuf,
    /// `false` if existing files already matched the manifest and SHA-256 digests.
    pub written: bool,
}

/// Computes `catalogHash` as the lowercase SHA-256 hex digest of the compact,
/// recursively key-sorted UTF-8 JSON of `{block, entity, particle}`.
pub fn compute_catalog_hash(body: &Value) -> Result<String, Error> {
    let obj = body.as_object().ok_or_else(|| Error::Catalog {
        message: "catalog body for hashing must be a JSON object".to_owned(),
    })?;
    let mut normalized = Map::new();
    for key in CATALOG_CATEGORIES {
        let value = obj.get(key).ok_or_else(|| Error::Catalog {
            message: format!("catalog body for hashing is missing {key:?}"),
        })?;
        normalized.insert(key.to_owned(), value.clone());
    }
    let bytes = canonical_json_bytes(&Value::Object(normalized))?;
    Ok(sha256_hex(&bytes))
}

fn normalize_dimension_constants(
    dimension_constants: &BTreeMap<String, DimensionConstants>,
) -> BTreeMap<String, DimensionConstants> {
    dimension_constants
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Computes the composite `projectionKey` from `catalogHash`, normalized
/// `dimensionConstants`, `GENERATOR_VERSION`, and `PROJECTION_SCHEMA_VERSION`.
pub fn compute_projection_key(
    catalog_hash: &str,
    dimension_constants: &BTreeMap<String, DimensionConstants>,
) -> Result<String, Error> {
    let normalized_dims = normalize_dimension_constants(dimension_constants);
    let payload = serde_json::json!({
        "catalogHash": catalog_hash,
        "dimensionConstants": normalized_dims,
        "generatorVersion": GENERATOR_VERSION,
        "projectionSchemaVersion": PROJECTION_SCHEMA_VERSION,
    });
    let bytes = canonical_json_bytes(&payload)?;
    Ok(sha256_hex(&bytes))
}

/// Renders a readable Rust constants file (`mc_constants.rs`) from a validated [`Catalog`]
/// and normalized per-dimension world constants.
///
/// The generated module intentionally exposes plain `&'static str` constants paired with
/// `///` doc comments showing canonical IDs and allowed block states so learners can inspect
/// server-provided vocabulary directly and rely on `rust-analyzer` completion.
/// Per `2026-12-09-04` ④, dimension constants are emitted under `dimension::*` and
/// `world_info::<DIM>::*` without a top-level `world_info::Y_SEA`.
#[must_use]
pub fn render_rust_constants(
    catalog: &Catalog,
    mc_version: Option<&str>,
    dimension_constants: &BTreeMap<String, DimensionConstants>,
) -> String {
    let version_label = mc_version.unwrap_or("unknown");
    let normalized_dims = normalize_dimension_constants(dimension_constants);
    let named_blocks = build_named_entries(catalog.blocks.keys());
    let named_entities = build_named_entries(catalog.entities.keys());
    let named_particles = build_named_entries(catalog.particles.keys());
    let named_dimensions = build_named_entries(normalized_dims.keys());

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("// ==========================================================================\n");
    out.push_str("// Auto-generated from live McRemote `catalog.get` server vocabulary.\n");
    out.push_str("// Do not commit this file; regenerate when switching servers or versions.\n");
    let _ = writeln!(out, "//   mc_version   = {version_label:?}");
    let _ = writeln!(out, "//   catalogHash  = {:?}", catalog.catalog_hash);
    let _ = writeln!(
        out,
        "//   counts       = {}/{}/{}/{} (block/entity/particle/dimension)",
        named_blocks.len(),
        named_entities.len(),
        named_particles.len(),
        named_dimensions.len()
    );
    out.push_str(
        "// ==========================================================================\n\n",
    );
    out.push_str("#![allow(dead_code)]\n\n");
    let _ = writeln!(out, "pub const MC_VERSION: &str = {version_label:?};");
    let _ = writeln!(
        out,
        "pub const CATALOG_HASH: &str = {:?};\n",
        catalog.catalog_hash
    );

    out.push_str("pub mod block {\n");
    for (ident, full_id) in &named_blocks {
        if let Some(entry) = catalog.blocks.get(full_id) {
            write_block_doc_comment(&mut out, full_id, entry);
        }
        let _ = writeln!(out, "    pub const {ident}: &str = {full_id:?};");
    }
    out.push_str("}\n\n");

    write_simple_module(&mut out, "entity", &named_entities);
    out.push('\n');
    write_simple_module(&mut out, "particle", &named_particles);
    out.push('\n');
    write_simple_module(&mut out, "dimension", &named_dimensions);
    out.push('\n');

    if named_dimensions.is_empty() {
        out.push_str("pub mod world_info {}\n");
    } else {
        out.push_str("#[allow(non_snake_case)]\n");
        out.push_str("pub mod world_info {\n");
        for (idx, (dim_ident, full_id)) in named_dimensions.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            let dc = normalized_dims.get(full_id).cloned().unwrap_or_default();
            let _ = writeln!(out, "    /// World constants for `{full_id}`.");
            let _ = writeln!(out, "    pub mod {dim_ident} {{");
            write_opt_i64_const(&mut out, "Y_MIN", dc.y_min);
            write_opt_i64_const(&mut out, "Y_MAX", dc.y_max);
            write_opt_i64_const(&mut out, "Y_STEVE_MIN", dc.y_steve_min);
            write_opt_i64_const(&mut out, "Y_STEVE_MAX", dc.y_steve_max);
            write_opt_i64_const(&mut out, "Y_GROUND", dc.y_ground);
            write_opt_i64_const(&mut out, "Y_SEA", dc.y_sea);
            write_opt_i64_const(&mut out, "Y_LAVA", dc.y_lava);
            write_opt_i64_const(&mut out, "Y_CLOUD", dc.y_cloud);
            out.push_str("    }\n");
        }
        out.push_str("}\n");
    }

    out
}

fn write_opt_i64_const(out: &mut String, name: &str, value: Option<i64>) {
    match value {
        Some(v) => {
            let _ = writeln!(out, "        pub const {name}: Option<i64> = Some({v});");
        }
        None => {
            let _ = writeln!(out, "        pub const {name}: Option<i64> = None;");
        }
    }
}

/// Generates `mc_constants.rs` and `mc_constants.manifest.json` in `target_dir` atomically,
/// skipping writes when an existing projection matches the manifest and SHA-256 digests.
pub fn write_rust_constants(
    target_dir: &Path,
    catalog: &Catalog,
    mc_version: Option<&str>,
    dimension_constants: &BTreeMap<String, DimensionConstants>,
) -> Result<ProjectionWriteResult, Error> {
    fs::create_dir_all(target_dir).map_err(|err| Error::Catalog {
        message: format!(
            "failed to create projection directory {}: {err}",
            target_dir.display()
        ),
    })?;

    let constants_path = target_dir.join(CONSTANTS_FILE_NAME);
    let manifest_path = target_dir.join(MANIFEST_FILE_NAME);

    let normalized_dims = normalize_dimension_constants(dimension_constants);
    let source = render_rust_constants(catalog, mc_version, &normalized_dims);
    let source_bytes = source.as_bytes();
    let source_sha = sha256_hex(source_bytes);

    let mut artifacts = BTreeMap::new();
    artifacts.insert(
        CONSTANTS_FILE_NAME.to_owned(),
        ArtifactDigest { sha256: source_sha },
    );

    let expected_manifest = ProjectionManifest {
        catalog_hash: catalog.catalog_hash.clone(),
        projection_key: compute_projection_key(&catalog.catalog_hash, &normalized_dims)?,
        dimension_constants: normalized_dims,
        generator_version: GENERATOR_VERSION.to_owned(),
        projection_schema_version: PROJECTION_SCHEMA_VERSION,
        artifacts,
    };

    if is_projection_current(&constants_path, &manifest_path, &expected_manifest) {
        return Ok(ProjectionWriteResult {
            constants_path,
            manifest_path,
            written: false,
        });
    }

    let mut manifest_bytes =
        serde_json::to_vec_pretty(&expected_manifest).map_err(|err| Error::Catalog {
            message: format!("failed to serialize projection manifest: {err}"),
        })?;
    manifest_bytes.push(b'\n');

    let tmp_constants = unique_temp_path(target_dir, ".mc_constants.rs");
    let tmp_manifest = unique_temp_path(target_dir, ".mc_constants.manifest.json");

    write_staged_file(&tmp_constants, source_bytes)?;
    if let Err(err) = write_staged_file(&tmp_manifest, &manifest_bytes) {
        let _ = fs::remove_file(&tmp_constants);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_constants, &constants_path) {
        let _ = fs::remove_file(&tmp_constants);
        let _ = fs::remove_file(&tmp_manifest);
        return Err(Error::Catalog {
            message: format!("failed to publish {}: {err}", constants_path.display()),
        });
    }

    if let Err(err) = fs::rename(&tmp_manifest, &manifest_path) {
        let _ = fs::remove_file(&tmp_manifest);
        return Err(Error::Catalog {
            message: format!("failed to publish {}: {err}", manifest_path.display()),
        });
    }

    Ok(ProjectionWriteResult {
        constants_path,
        manifest_path,
        written: true,
    })
}

fn non_empty_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.is_empty())
}

fn is_safe_hex_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarKind {
    Boolean,
    Number,
    String,
}

fn value_to_block_state_scalar(
    value: &Value,
    context: &str,
) -> Result<(ScalarKind, BlockStateValue), Error> {
    match value {
        Value::Bool(b) => Ok((ScalarKind::Boolean, BlockStateValue::Bool(*b))),
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                Ok((ScalarKind::Number, BlockStateValue::Int(i)))
            } else if let Some(u) = num.as_u64() {
                let i = i64::try_from(u).map_err(|_| Error::Catalog {
                    message: format!("{context}: integer value {u} exceeds i64 range"),
                })?;
                Ok((ScalarKind::Number, BlockStateValue::Int(i)))
            } else if let Some(f) = num.as_f64()
                && f.is_finite()
            {
                Ok((ScalarKind::Number, BlockStateValue::Float(f)))
            } else {
                Err(Error::Catalog {
                    message: format!("{context}: number must be finite"),
                })
            }
        }
        Value::String(s) => Ok((ScalarKind::String, BlockStateValue::String(s.clone()))),
        _ => Err(Error::Catalog {
            message: format!(
                "{context}: values must be finite JSON scalars (boolean, number, or string), got {}",
                json_type_name(value)
            ),
        }),
    }
}

fn scalar_values_equal(a: &BlockStateValue, b: &BlockStateValue) -> bool {
    match (a, b) {
        (BlockStateValue::Bool(x), BlockStateValue::Bool(y)) => x == y,
        (BlockStateValue::String(x), BlockStateValue::String(y)) => x == y,
        (BlockStateValue::Int(x), BlockStateValue::Int(y)) => x == y,
        (BlockStateValue::Float(x), BlockStateValue::Float(y)) => x == y,
        (BlockStateValue::Int(x), BlockStateValue::Float(y)) => (*x as f64) == *y,
        (BlockStateValue::Float(x), BlockStateValue::Int(y)) => *x == (*y as f64),
        _ => false,
    }
}

fn is_valid_resource_id(id: &str) -> bool {
    let Some((namespace, path)) = id.split_once(':') else {
        return false;
    };
    if namespace.is_empty() || path.is_empty() {
        return false;
    }
    let valid_ns = namespace
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'));
    let valid_path = path
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'/' | b'.' | b'_' | b'-'));
    valid_ns && valid_path
}

fn parse_blocks(
    map: Option<&Map<String, Value>>,
) -> Result<BTreeMap<String, BlockCatalogEntry>, Error> {
    let map = map.ok_or_else(|| Error::Catalog {
        message: "catalog.get result.block must be an object".to_owned(),
    })?;
    let mut blocks = BTreeMap::new();
    for (block_id, entry_val) in map {
        if !is_valid_resource_id(block_id) {
            return Err(Error::Catalog {
                message: format!(
                    "catalog.get result.block[{block_id:?}] key must be a fully-qualified namespace:path id"
                ),
            });
        }
        let where_prefix = format!("catalog.get result.block[{block_id:?}]");
        let entry_obj = entry_val.as_object().ok_or_else(|| Error::Catalog {
            message: format!("{where_prefix} must be an object"),
        })?;
        let states_obj = entry_obj
            .get("states")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Catalog {
                message: format!("{where_prefix}.states must be an object"),
            })?;
        let default_obj = entry_obj
            .get("default_state")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Catalog {
                message: format!("{where_prefix}.default_state must be an object"),
            })?;

        if states_obj.keys().any(String::is_empty) || default_obj.keys().any(String::is_empty) {
            return Err(Error::Catalog {
                message: format!("{where_prefix} state property names must be non-empty strings"),
            });
        }

        if states_obj.len() != default_obj.len()
            || !states_obj.keys().all(|k| default_obj.contains_key(k))
        {
            return Err(Error::Catalog {
                message: format!(
                    "{where_prefix}.states and .default_state must have identical property sets"
                ),
            });
        }

        let mut states = BTreeMap::new();
        let mut default_state = BTreeMap::new();

        for (prop, allowed_val) in states_obj {
            let prop_ctx = format!("{where_prefix}.states[{prop:?}]");
            let allowed_arr = allowed_val
                .as_array()
                .filter(|arr| !arr.is_empty())
                .ok_or_else(|| Error::Catalog {
                    message: format!("{prop_ctx} must be a non-empty array"),
                })?;

            let mut expected_kind: Option<ScalarKind> = None;
            let mut parsed_allowed = Vec::with_capacity(allowed_arr.len());
            for raw in allowed_arr {
                let (kind, scalar) = value_to_block_state_scalar(raw, &prop_ctx)?;
                match expected_kind {
                    None => expected_kind = Some(kind),
                    Some(first_kind) if first_kind != kind => {
                        return Err(Error::Catalog {
                            message: format!(
                                "{prop_ctx} values must all have the same JSON type; boolean and number are distinct"
                            ),
                        });
                    }
                    Some(_) => {}
                }
                if parsed_allowed
                    .iter()
                    .any(|prev| scalar_values_equal(prev, &scalar))
                {
                    return Err(Error::Catalog {
                        message: format!("{prop_ctx} must not contain duplicate values"),
                    });
                }
                parsed_allowed.push(scalar);
            }

            let def_ctx = format!("{where_prefix}.default_state[{prop:?}]");
            let raw_default = default_obj.get(prop).ok_or_else(|| Error::Catalog {
                message: format!("{def_ctx} is missing"),
            })?;
            let (def_kind, def_scalar) = value_to_block_state_scalar(raw_default, &def_ctx)?;
            if Some(def_kind) != expected_kind {
                return Err(Error::Catalog {
                    message: format!("{def_ctx} must have the same JSON type as {prop_ctx}"),
                });
            }
            if !parsed_allowed
                .iter()
                .any(|allowed| scalar_values_equal(allowed, &def_scalar))
            {
                return Err(Error::Catalog {
                    message: format!("{def_ctx} must be one of the allowed values in {prop_ctx}"),
                });
            }

            states.insert(prop.clone(), parsed_allowed);
            default_state.insert(prop.clone(), def_scalar);
        }

        blocks.insert(
            block_id.clone(),
            BlockCatalogEntry {
                states,
                default_state,
            },
        );
    }
    Ok(blocks)
}

fn parse_simple_registry(
    category: &str,
    map: Option<&Map<String, Value>>,
) -> Result<BTreeMap<String, Value>, Error> {
    let map = map.ok_or_else(|| Error::Catalog {
        message: format!("catalog.get result.{category} must be an object"),
    })?;
    let mut parsed = BTreeMap::new();
    for (id, entry) in map {
        if !is_valid_resource_id(id) {
            return Err(Error::Catalog {
                message: format!(
                    "catalog.get result.{category}[{id:?}] key must be a fully-qualified namespace:path id"
                ),
            });
        }
        if !entry.is_object() {
            return Err(Error::Catalog {
                message: format!("catalog.get result.{category}[{id:?}] must be an object"),
            });
        }
        parsed.insert(id.clone(), entry.clone());
    }
    Ok(parsed)
}

fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    write_canonical_json(value, &mut out).map_err(|err| Error::Catalog {
        message: format!("failed to encode canonical JSON: {err}"),
    })?;
    Ok(out)
}

fn write_canonical_json(value: &Value, out: &mut Vec<u8>) -> Result<(), serde_json::Error> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            serde_json::to_writer(&mut *out, value)
        }
        Value::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out)?;
            }
            out.push(b']');
            Ok(())
        }
        Value::Object(map) => {
            // Sort explicitly so canonicalization remains deterministic even if a caller
            // enables serde_json's `preserve_order` feature elsewhere in the dependency graph.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            out.push(b'{');
            for (idx, (k, v)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, k)?;
                out.push(b':');
                write_canonical_json(v, out)?;
            }
            out.push(b'}');
            Ok(())
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn unique_temp_path(dir: &Path, prefix: &str) -> PathBuf {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    dir.join(format!("{prefix}.{pid}.{nanos}.{seq}.tmp"))
}

fn write_staged_file(path: &Path, data: &[u8]) -> Result<(), Error> {
    let mut file = File::create(path).map_err(|err| Error::Catalog {
        message: format!("failed to create staged file {}: {err}", path.display()),
    })?;
    if let Err(err) = file.write_all(data).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(path);
        return Err(Error::Catalog {
            message: format!("failed to write staged file {}: {err}", path.display()),
        });
    }
    Ok(())
}

fn is_projection_current(
    constants_path: &Path,
    manifest_path: &Path,
    expected: &ProjectionManifest,
) -> bool {
    let Ok(manifest_bytes) = fs::read(manifest_path) else {
        return false;
    };
    let Ok(existing_manifest) = serde_json::from_slice::<ProjectionManifest>(&manifest_bytes)
    else {
        return false;
    };
    if existing_manifest != *expected {
        return false;
    }
    let Ok(constants_bytes) = fs::read(constants_path) else {
        return false;
    };
    let Some(expected_digest) = expected.artifacts.get(CONSTANTS_FILE_NAME) else {
        return false;
    };
    sha256_hex(&constants_bytes) == expected_digest.sha256
}

fn build_named_entries<'a>(ids: impl Iterator<Item = &'a String>) -> Vec<(String, String)> {
    let mut sorted: Vec<&String> = ids.collect();
    sorted.sort_by(|a, b| {
        (!a.starts_with("minecraft:"), *a).cmp(&(!b.starts_with("minecraft:"), *b))
    });
    let mut seen = BTreeMap::new();
    sorted
        .into_iter()
        .map(|full_id| (to_rust_const_ident(full_id, &mut seen), full_id.clone()))
        .collect()
}

fn to_rust_const_ident(full_id: &str, seen: &mut BTreeMap<String, usize>) -> String {
    let local = full_id.split_once(':').map_or(full_id, |(_, path)| path);

    let mut ident = String::with_capacity(local.len());
    for ch in local.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            ident.push(ch.to_ascii_uppercase());
        } else {
            ident.push('_');
        }
    }

    if ident.is_empty() || ident.as_bytes()[0].is_ascii_digit() {
        ident.insert(0, '_');
    }

    if ident == "_" || matches!(ident.as_str(), "SELF" | "SUPER" | "CRATE") {
        ident.push('_');
    }

    if let Some(count) = seen.get_mut(&ident) {
        *count += 1;
        format!("{ident}_{count}")
    } else {
        seen.insert(ident.clone(), 0);
        ident
    }
}

fn format_state_value(value: &BlockStateValue) -> String {
    match value {
        BlockStateValue::Bool(b) => b.to_string(),
        BlockStateValue::Int(i) => i.to_string(),
        BlockStateValue::Float(f) => f.to_string(),
        BlockStateValue::String(s) => format!("{s:?}"),
    }
}

fn write_block_doc_comment(out: &mut String, full_id: &str, entry: &BlockCatalogEntry) {
    if entry.states.is_empty() {
        let _ = writeln!(out, "    /// `{full_id}` (stateless)");
        return;
    }
    let _ = writeln!(out, "    /// `{full_id}` states:");
    for (prop, allowed) in &entry.states {
        let joined: Vec<String> = allowed.iter().map(format_state_value).collect();
        let default_str = entry
            .default_state
            .get(prop)
            .map_or_else(|| "?".to_owned(), format_state_value);
        let _ = writeln!(
            out,
            "    /// - `{prop}`: `{}` (default: `{default_str}`)",
            joined.join(" | ")
        );
    }
}

fn write_simple_module(out: &mut String, mod_name: &str, entries: &[(String, String)]) {
    if entries.is_empty() {
        let _ = writeln!(out, "pub mod {mod_name} {{}}");
        return;
    }
    let _ = writeln!(out, "pub mod {mod_name} {{");
    for (ident, full_id) in entries {
        let _ = writeln!(out, "    /// `{full_id}`");
        let _ = writeln!(out, "    pub const {ident}: &str = {full_id:?};");
    }
    out.push_str("}\n");
}
