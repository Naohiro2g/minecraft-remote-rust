//! JSON-RPC 2.0 envelope types and per-connection request ID correlation.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ServerError;

/// JSON-RPC protocol version string carried by every wire message.
pub const JSONRPC_VERSION: &str = "2.0";

/// Outbound JSON-RPC 2.0 request expecting a response correlated by `id`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JsonRpcRequest<P> {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Client-assigned per-connection sequential request ID (1-based).
    pub id: u64,
    /// Protocol method name (e.g., `"hello"`, `"world.setBlock"`).
    pub method: String,
    /// Method parameters (object for `hello`/`auth.*`, positional array otherwise).
    pub params: P,
}

impl<P> JsonRpcRequest<P> {
    /// Constructs a JSON-RPC 2.0 request envelope.
    #[must_use]
    pub fn new(id: u64, method: impl Into<String>, params: P) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            method: method.into(),
            params,
        }
    }
}

/// Outbound JSON-RPC 2.0 notification (no `id`, no server response expected).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JsonRpcNotification<P> {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Protocol method name (e.g., `"world.setBlock"` in `FAST` mode).
    pub method: String,
    /// Method parameters.
    pub params: P,
}

impl<P> JsonRpcNotification<P> {
    /// Constructs a JSON-RPC 2.0 notification envelope.
    #[must_use]
    pub fn new(method: impl Into<String>, params: P) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            method: method.into(),
            params,
        }
    }
}

/// Wire JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcErrorObject {
    /// Numeric error code.
    pub code: i64,
    /// Short English summary message.
    pub message: String,
    /// Optional structured error data.
    #[serde(default)]
    pub data: Option<Value>,
}

impl From<JsonRpcErrorObject> for ServerError {
    fn from(value: JsonRpcErrorObject) -> Self {
        Self {
            code: value.code,
            message: value.message,
            data: value.data,
        }
    }
}

/// Decoded payload of a JSON-RPC 2.0 response.
#[derive(Debug, Clone, PartialEq)]
pub enum ResponsePayload {
    /// Successful response value (including explicit JSON `null`).
    Result(Value),
    /// Server-returned JSON-RPC error object.
    Error(ServerError),
}

/// Parsed JSON-RPC 2.0 response correlated by `id`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedResponse {
    /// Request ID echoed by the server.
    pub id: u64,
    /// Result or error payload.
    pub payload: ResponsePayload,
}

/// Parses a decoded JSON value as a JSON-RPC 2.0 response.
///
/// Uses key presence (`"result"` vs `"error"`) on the JSON object so explicit
/// `"result": null` (e.g. `world.setBlock`) is preserved as [`ResponsePayload::Result(Value::Null)`].
/// Returns `None` for non-response frames or malformed envelopes.
#[must_use]
pub fn parse_response(frame: &Value) -> Option<ParsedResponse> {
    let obj = frame.as_object()?;
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return None;
    }
    let id = obj.get("id").and_then(Value::as_u64)?;

    let has_result = obj.contains_key("result");
    let has_error = obj.contains_key("error");
    match (has_result, has_error) {
        (true, false) => Some(ParsedResponse {
            id,
            payload: ResponsePayload::Result(obj["result"].clone()),
        }),
        (false, true) => {
            let err: JsonRpcErrorObject = serde_json::from_value(obj["error"].clone()).ok()?;
            Some(ParsedResponse {
                id,
                payload: ResponsePayload::Error(err.into()),
            })
        }
        _ => None,
    }
}

/// Outcome of correlating a parsed response with pending outbound requests.
#[derive(Debug, Clone, PartialEq)]
pub enum CorrelateOutcome {
    /// Response matched a pending request ID and removed it from the pending table.
    Matched(ParsedResponse),
    /// Response had an unknown or already-resolved ID and was discarded (`F1-FR-07`).
    IgnoredUnknownId(u64),
}

/// Per-connection request ID allocator and pending request correlation table (`wire` §3.4).
#[derive(Debug)]
pub struct ResponseCorrelator {
    next_id: u64,
    pending: BTreeSet<u64>,
}

impl Default for ResponseCorrelator {
    fn default() -> Self {
        Self::new()
    }
}

impl ResponseCorrelator {
    /// Creates a new correlator starting at ID `1`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_id: 1,
            pending: BTreeSet::new(),
        }
    }

    /// Allocates the next 1-based ID for the current connection and registers it as pending.
    pub fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id);
        id
    }

    /// Registers a caller-supplied request ID as pending (useful for deterministic fixture harnesses).
    pub fn register_id(&mut self, id: u64) -> bool {
        if id >= self.next_id {
            self.next_id = id + 1;
        }
        self.pending.insert(id)
    }

    /// Correlates an inbound [`ParsedResponse`] against the pending request set.
    pub fn handle_response(&mut self, response: ParsedResponse) -> CorrelateOutcome {
        if self.pending.remove(&response.id) {
            CorrelateOutcome::Matched(response)
        } else {
            CorrelateOutcome::IgnoredUnknownId(response.id)
        }
    }

    /// Returns currently pending request IDs in ascending order.
    #[must_use]
    pub fn pending_ids(&self) -> Vec<u64> {
        self.pending.iter().copied().collect()
    }

    /// Drains all pending request IDs when the connection closes, so callers mark them
    /// as local `CompletionUnknown` failures (`2026-11-11-01` ②).
    pub fn drain_pending_as_unknown(&mut self) -> Vec<u64> {
        let ids = self.pending_ids();
        self.pending.clear();
        ids
    }

    /// Resets the ID sequence to `1` and clears pending entries for a fresh connection (`F1-CL-06`).
    pub fn reset_for_new_connection(&mut self) {
        self.next_id = 1;
        self.pending.clear();
    }
}
