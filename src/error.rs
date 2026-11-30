//! Two-layer error model separating server JSON-RPC errors and client-local failures.

use std::fmt;

use serde_json::Value;

use crate::version::ProtocolVersion;

/// Structured JSON-RPC error returned by the McRemote server.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerError {
    /// JSON-RPC numeric error code (standard `-32700..-32600` or server-defined `-32000..-32099`).
    pub code: i64,
    /// Short English summary message provided by the server.
    pub message: String,
    /// Optional opaque structured payload carrying `reason` and auxiliary fields.
    pub data: Option<Value>,
}

impl ServerError {
    /// Returns the stable snake_case `data.reason` string if present.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.data_field("reason").and_then(Value::as_str)
    }

    /// Returns a named field inside `data` if `data` is a JSON object containing `key`.
    #[must_use]
    pub fn data_field(&self, key: &str) -> Option<&Value> {
        self.data.as_ref().and_then(|d| d.get(key))
    }

    /// Returns `true` when `data.reason == "protocol_mismatch"`.
    ///
    /// Per `2026-11-10-01`, clients inspect `data.reason` regardless of numeric `code`.
    #[must_use]
    pub fn is_protocol_mismatch(&self) -> bool {
        self.reason() == Some("protocol_mismatch")
    }

    /// Returns `true` when `data.reason == "auth_required"`.
    #[must_use]
    pub fn is_auth_required(&self) -> bool {
        self.reason() == Some("auth_required")
    }

    /// Returns `true` when `data.reason` requires discarding the saved token for the target.
    ///
    /// `permission_denied`, `protocol_mismatch`, and `credential_store_unavailable`
    /// do not discard the saved token.
    #[must_use]
    pub fn is_token_discard_reason(&self) -> bool {
        matches!(
            self.reason(),
            Some("token_expired" | "token_revoked" | "token_not_found" | "token_invalid")
        )
    }

    /// Extracts `(server_version, client_requires)` from `data` when both are strings.
    #[must_use]
    pub fn protocol_mismatch_versions(&self) -> Option<(&str, &str)> {
        let server = self.data_field("server").and_then(Value::as_str)?;
        let client_requires = self.data_field("client_requires").and_then(Value::as_str)?;
        Some((server, client_requires))
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.reason() {
            Some(reason) => write!(
                f,
                "server error ({reason}, code {}): {}",
                self.code, self.message
            ),
            None => write!(f, "server error (code {}): {}", self.code, self.message),
        }
    }
}

/// Reason why a request could not be sent (`2026-11-11-01` ⑤A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotSentCause {
    /// Reconnection transport dial failed.
    ConnectionFailed {
        /// Underlying connection error description.
        detail: String,
    },
    /// Reconnection `hello` was rejected due to protocol incompatibility.
    IncompatibleProtocol {
        /// Protocol version required by the client.
        client_requires: ProtocolVersion,
        /// Protocol version reported by the server.
        server: ProtocolVersion,
    },
    /// Reconnection `hello` returned `auth_required` (automatic pairing is forbidden).
    PairingRequired,
    /// Automatic reconnection is disabled and the connection is already closed.
    ReconnectDisabled,
    /// Underlying transport write failed before transmission completed.
    WriteFailed {
        /// Underlying write error description.
        detail: String,
    },
}

impl fmt::Display for NotSentCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectionFailed { detail } => write!(f, "connection failed: {detail}"),
            Self::IncompatibleProtocol {
                client_requires,
                server,
            } => write!(
                f,
                "incompatible protocol on reconnect: server {server}, client requires {client_requires}"
            ),
            Self::PairingRequired => f.write_str("pairing required during automatic reconnection"),
            Self::ReconnectDisabled => f.write_str("automatic reconnection is disabled"),
            Self::WriteFailed { detail } => write!(f, "write failed: {detail}"),
        }
    }
}

/// Top-level error type for the Rust McRemote client.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Error returned by the server in a JSON-RPC error response.
    Server(ServerError),
    /// Server protocol version in `hello` result is incompatible with client requirements.
    IncompatibleProtocol {
        /// Version required by the client.
        client_requires: ProtocolVersion,
        /// Version advertised by the server.
        server: ProtocolVersion,
    },
    /// Request had already been sent (or timed out locally) and the connection closed
    /// before a response arrived, so execution outcome is unknown.
    CompletionUnknown {
        /// Request ID if correlated.
        id: Option<u64>,
        /// Local cause description.
        cause: String,
    },
    /// Request was not sent because connection/reconnection failed before transmission.
    NotSent {
        /// Structured cause distinguishing not-sent failures from `CompletionUnknown`.
        cause: NotSentCause,
    },
    /// Client determined locally that the pairing TTL (`expires_in`) elapsed.
    PairingTimedOutLocally,
    /// Reconnection succeeded at the transport layer, but `hello` returned `auth_required`.
    PairingRequiredOnReconnect,
    /// Initial connection attempt failed.
    ConnectFailed {
        /// Local cause description.
        cause: String,
    },
    /// Client was explicitly closed.
    Closed,
    /// Credential store read/write/delete failed.
    CredentialStore {
        /// Store error description (must not contain secrets).
        cause: String,
    },
    /// Server response violated the expected wire payload structure.
    ProtocolViolation {
        /// Violation description.
        message: String,
    },
    /// Client configuration is invalid.
    InvalidConfig {
        /// Configuration validation message.
        message: String,
    },
    /// Catalog validation, cache, or projection failed.
    Catalog {
        /// Human-readable catalog failure detail.
        message: String,
    },
}

impl Error {
    /// Returns `true` for either a server-reported `pair_expired` error or a
    /// client-detected [`Error::PairingTimedOutLocally`] (`2026-11-11-01` ⑧).
    #[must_use]
    pub fn is_pairing_expired(&self) -> bool {
        match self {
            Self::PairingTimedOutLocally => true,
            Self::Server(err) => err.reason() == Some("pair_expired"),
            _ => false,
        }
    }

    /// Returns `true` when this error represents a local `CompletionUnknown` failure.
    #[must_use]
    pub const fn is_completion_unknown(&self) -> bool {
        matches!(self, Self::CompletionUnknown { .. })
    }

    /// Returns `true` when this error represents a local `NotSent` failure.
    #[must_use]
    pub const fn is_not_sent(&self) -> bool {
        matches!(self, Self::NotSent { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server(err) => err.fmt(f),
            Self::IncompatibleProtocol {
                client_requires,
                server,
            } => write!(
                f,
                "incompatible protocol version: server {server}, client requires {client_requires}"
            ),
            Self::CompletionUnknown {
                id: Some(id),
                cause,
            } => {
                write!(f, "completion unknown for request {id}: {cause}")
            }
            Self::CompletionUnknown { id: None, cause } => {
                write!(f, "completion unknown: {cause}")
            }
            Self::NotSent { cause } => write!(f, "request not sent: {cause}"),
            Self::PairingTimedOutLocally => {
                f.write_str("pairing was not approved before the local expiration window elapsed")
            }
            Self::PairingRequiredOnReconnect => {
                f.write_str("automatic reconnection halted because pairing is required")
            }
            Self::ConnectFailed { cause } => write!(f, "failed to connect: {cause}"),
            Self::Closed => f.write_str("client is closed"),
            Self::CredentialStore { cause } => write!(f, "credential store error: {cause}"),
            Self::ProtocolViolation { message } => write!(f, "protocol violation: {message}"),
            Self::InvalidConfig { message } => write!(f, "invalid configuration: {message}"),
            Self::Catalog { message } => write!(f, "catalog error: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ServerError> for Error {
    fn from(value: ServerError) -> Self {
        Self::Server(value)
    }
}
