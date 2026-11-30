//! Wire DTOs and request builders for `hello`, `auth.*`, `world.*`, and `connection.flush`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::{CredentialType, Secret};
use crate::block::BlockSpec;
use crate::protocol::jsonrpc::{JsonRpcNotification, JsonRpcRequest};
use crate::version::ProtocolVersion;

/// Client metadata sent inside `hello` and `auth.pairBegin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Client library or application name.
    pub name: String,
    /// Client package version string.
    pub version: String,
    /// Optional client locale (e.g., `"ja"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// Token carrier inside `hello.params.auth`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthParams {
    /// Bearer token (`mcrs_...` or `mcrl_...`).
    pub token: Secret,
}

impl std::fmt::Debug for AuthParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthParams")
            .field("token", &self.token)
            .finish()
    }
}

impl AuthParams {
    /// Serializes `Secret` cleanly for wire transmission; handled via custom wrapper below.
    #[must_use]
    pub fn from_secret(token: Secret) -> Self {
        Self { token }
    }
}

/// Optional build context requested on `hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSpec {
    /// Target dimension reference (e.g., `"minecraft:overworld"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimension: Option<String>,
    /// Origin coordinates `[x, y, z]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<[i64; 3]>,
}

/// `hello` request `params` object (`wire-format-design_ja.md` §6.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HelloParams {
    /// Requested protocol SemVer (e.g., `"24.0.0"`).
    pub protocol: ProtocolVersion,
    /// Client identification metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientInfo>,
    /// Authentication token when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthWireParams>,
    /// Desired initial build context.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildSpec>,
}

/// Wire serialization form of `hello.params.auth` that keeps `Secret` redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthWireParams {
    token: Secret,
}

impl AuthWireParams {
    /// Wraps a [`Secret`] token for `hello.params.auth`.
    #[must_use]
    pub fn new(token: Secret) -> Self {
        Self { token }
    }

    /// Returns the underlying [`Secret`].
    #[must_use]
    pub fn token(&self) -> &Secret {
        &self.token
    }
}

impl std::fmt::Debug for AuthWireParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthWireParams")
            .field("token", &self.token)
            .finish()
    }
}

impl Serialize for AuthWireParams {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            token: &'a str,
        }
        Wire {
            token: self.token.expose(),
        }
        .serialize(serializer)
    }
}

/// Server identity returned in `hello.result.server` (`2026-11-14-03`).
///
/// Accepts both the `2400` object form (`{ "name", "version" }`) and the string form
/// used by earlier fixtures (`"fixture-server"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerIdentity {
    /// Structured `{ name, version }` form introduced for `2400` McRemote and `.NET` sandbox.
    Detailed {
        /// Server product name (e.g., `"McRemote"`, `"mc-remote-unity-sandbox"`).
        name: String,
        /// Server version string.
        version: String,
    },
    /// Legacy/fixture string form.
    Name(String),
}

/// Effective permission snapshot returned in `hello.result.permissions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// Whether online-mode construction is permitted.
    pub online: bool,
    /// Whether offline-mode construction is permitted.
    pub offline: bool,
    /// Maximum build range around the build origin.
    #[serde(rename = "buildRange")]
    pub build_range: i64,
}

/// World informational constants returned in `hello.result.world_constants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldConstants {
    /// Sea level block Y coordinate (`world.getSeaLevel() - 1`), if known.
    #[serde(default)]
    pub y_sea: Option<i64>,
}

/// `hello` response `result` object (`wire-format-design_ja.md` §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    /// Server protocol SemVer.
    pub protocol: ProtocolVersion,
    /// Running Minecraft version (or compatible world model version).
    pub mc_version: String,
    /// Supported Minecraft versions ("landing list").
    pub supported_mc_versions: Vec<String>,
    /// Registry fingerprint hash for catalog caching (`null` when omitted/unauthenticated).
    #[serde(rename = "catalogHash")]
    pub catalog_hash: Option<String>,
    /// World informational constants bucket.
    #[serde(default)]
    pub world_constants: Option<WorldConstants>,
    /// Server-assigned connection session identifier.
    #[serde(default)]
    pub session: Option<String>,
    /// Paired player UUID string.
    #[serde(default)]
    pub player: Option<String>,
    /// Canonical server-resolved build dimension key.
    pub dimension: String,
    /// Canonical server-resolved build origin `[x, y, z]`.
    pub origin: [i64; 3],
    /// Effective permission snapshot.
    #[serde(default)]
    pub permissions: Option<Permissions>,
    /// Optional server identity (omitted by pre-2400 McRemote servers).
    #[serde(default)]
    pub server: Option<ServerIdentity>,
}

/// `auth.pairBegin` request `params`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PairBeginParams {
    /// Requested credential type (`"session"` or `"long_lived"`).
    pub token_type: CredentialType,
    /// Client identification metadata.
    pub client: ClientInfo,
    /// Optional human-readable device label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// `auth.pairBegin` response `result`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct PairBeginResult {
    /// Secret correlation ID used only for `auth.pairPoll`.
    pub pairing_id: String,
    /// Six-digit pair code shown to the human operator.
    pub pair_code: String,
    /// Pair code TTL in seconds.
    pub expires_in: u64,
}

impl std::fmt::Debug for PairBeginResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairBeginResult")
            .field("pairing_id", &"[REDACTED]")
            .field("pair_code", &self.pair_code)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// `auth.pairPoll` request `params`.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct PairPollParams {
    /// Secret correlation ID from `auth.pairBegin`.
    pub pairing_id: String,
}

impl std::fmt::Debug for PairPollParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairPollParams")
            .field("pairing_id", &"[REDACTED]")
            .finish()
    }
}

/// `auth.pairPoll` response `result` (`"pending"` or `"ok"` with token).
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PairPollResult {
    /// Waiting for `/mcremote pair <code>` approval inside Minecraft.
    Pending,
    /// Pairing approved; carries the issued bearer token.
    Ok {
        /// Issued bearer token (`mcrs_...` or `mcrl_...`).
        token: String,
    },
}

impl std::fmt::Debug for PairPollResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => f.write_str("PairPollResult::Pending"),
            Self::Ok { .. } => f.debug_struct("Ok").field("token", &"[REDACTED]").finish(),
        }
    }
}

/// Builds a `world.setBlock` JSON-RPC request (`DEBUG` / `TRACE` mode).
#[must_use]
pub fn set_block_request(
    id: u64,
    x: i64,
    y: i64,
    z: i64,
    spec: &BlockSpec,
) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "world.setBlock", json!([x, y, z, spec]))
}

/// Builds a `world.setBlock` JSON-RPC notification (`FAST` mode).
#[must_use]
pub fn set_block_notification(
    x: i64,
    y: i64,
    z: i64,
    spec: &BlockSpec,
) -> JsonRpcNotification<Value> {
    JsonRpcNotification::new("world.setBlock", json!([x, y, z, spec]))
}

/// Builds a `world.getBlock` JSON-RPC request.
#[must_use]
pub fn get_block_request(id: u64, x: i64, y: i64, z: i64) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "world.getBlock", json!([x, y, z]))
}

/// Builds a `world.setBlocks` JSON-RPC request (`DEBUG` / `TRACE` mode).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn set_blocks_request(
    id: u64,
    x1: i64,
    y1: i64,
    z1: i64,
    x2: i64,
    y2: i64,
    z2: i64,
    spec: &BlockSpec,
) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "world.setBlocks", json!([x1, y1, z1, x2, y2, z2, spec]))
}

/// Builds a `world.setBlocks` JSON-RPC notification (`FAST` mode).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn set_blocks_notification(
    x1: i64,
    y1: i64,
    z1: i64,
    x2: i64,
    y2: i64,
    z2: i64,
    spec: &BlockSpec,
) -> JsonRpcNotification<Value> {
    JsonRpcNotification::new("world.setBlocks", json!([x1, y1, z1, x2, y2, z2, spec]))
}

/// Builds a `world.getBlocks` JSON-RPC request.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn get_blocks_request(
    id: u64,
    x1: i64,
    y1: i64,
    z1: i64,
    x2: i64,
    y2: i64,
    z2: i64,
) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "world.getBlocks", json!([x1, y1, z1, x2, y2, z2]))
}

/// Builds a `chat.post` JSON-RPC request.
#[must_use]
pub fn post_to_chat_request(id: u64, message: &str) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "chat.post", json!([message]))
}

/// Canonical build context returned by `build.setDimension` and `build.setOrigin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildContext {
    /// Canonical fully qualified dimension key.
    pub dimension: String,
    /// Canonical build origin `[x, y, z]`.
    pub origin: [i64; 3],
}

/// Builds a `build.setDimension` JSON-RPC request.
#[must_use]
pub fn set_dimension_request(id: u64, dimension: &str) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "build.setDimension", json!([dimension]))
}

/// Builds a `build.setOrigin` JSON-RPC request.
#[must_use]
pub fn set_origin_request(id: u64, x: i64, y: i64, z: i64) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "build.setOrigin", json!([x, y, z]))
}

/// Builds a `connection.flush` JSON-RPC request (`wire` §3.5).
#[must_use]
pub fn flush_request(id: u64) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "connection.flush", json!([]))
}

/// Builds a `catalog.get` JSON-RPC request (`wire` §7.2.1).
#[must_use]
pub fn catalog_get_request(id: u64) -> JsonRpcRequest<Value> {
    JsonRpcRequest::new(id, "catalog.get", json!([]))
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.expose())
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Secret::new)
    }
}
