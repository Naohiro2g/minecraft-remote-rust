//! Credential store SPI, secret wrapper, and pairing prompt formatting.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Opaque secret wrapper whose `Debug` and `Display` implementations redact its contents.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a raw secret value (such as a session token or `pairing_id`).
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the underlying secret string slice.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Credential lifetime type requested during `auth.pairBegin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialType {
    /// Short-lived session token (`mcrs_`), default for public clients.
    Session,
    /// Long-lived credential (`mcrl_`).
    LongLived,
}

/// Logical scope key identifying a stored credential entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialKey {
    /// Client/application identifier (e.g., `"minecraft-remote-client"`).
    pub client_name: String,
    /// Credential lifetime type.
    pub credential_type: CredentialType,
    /// Transport identifier (e.g., `"tcp"`).
    pub transport: String,
    /// Target endpoint identity (e.g., `"127.0.0.1:25585"`).
    pub target: String,
}

impl CredentialKey {
    /// Builds a TCP-scoped [`CredentialKey`] for `host:port`.
    #[must_use]
    pub fn tcp(
        client_name: impl Into<String>,
        credential_type: CredentialType,
        host: &str,
        port: u16,
    ) -> Self {
        Self {
            client_name: client_name.into(),
            credential_type,
            transport: "tcp".to_owned(),
            target: format!("{host}:{port}"),
        }
    }
}

/// Pluggable credential persistence interface (`00-hub/authentication-roadmap_ja.md` §1.1).
///
/// The core client library does not bundle OS keychain integration or implicit plaintext files.
pub trait CredentialStore: Send + Sync {
    /// Loads a stored token for `key`, if any.
    fn load(&self, key: &CredentialKey) -> Result<Option<Secret>, String>;

    /// Saves `token` under `key`.
    fn save(&self, key: &CredentialKey, token: &Secret) -> Result<(), String>;

    /// Deletes only the entry associated with `key`.
    fn delete(&self, key: &CredentialKey) -> Result<(), String>;
}

/// Credential store that never persists tokens.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopCredentialStore;

impl CredentialStore for NoopCredentialStore {
    fn load(&self, _key: &CredentialKey) -> Result<Option<Secret>, String> {
        Ok(None)
    }

    fn save(&self, _key: &CredentialKey, _token: &Secret) -> Result<(), String> {
        Ok(())
    }

    fn delete(&self, _key: &CredentialKey) -> Result<(), String> {
        Ok(())
    }
}

/// Thread-safe in-memory credential store scoped to the current process.
#[derive(Debug, Default)]
pub struct MemoryCredentialStore {
    entries: Mutex<HashMap<CredentialKey, Secret>>,
}

impl MemoryCredentialStore {
    /// Creates an empty [`MemoryCredentialStore`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self, key: &CredentialKey) -> Result<Option<Secret>, String> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| "memory credential store mutex poisoned".to_owned())?;
        Ok(guard.get(key).cloned())
    }

    fn save(&self, key: &CredentialKey, token: &Secret) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "memory credential store mutex poisoned".to_owned())?;
        guard.insert(key.clone(), token.clone());
        Ok(())
    }

    fn delete(&self, key: &CredentialKey) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "memory credential store mutex poisoned".to_owned())?;
        guard.remove(key);
        Ok(())
    }
}

/// Human-facing pairing prompt derived from `auth.pairBegin`.
///
/// Intentionally omits `pairing_id` so the secret poll correlator cannot leak
/// through UI display or logs (`10-protocol/wire-format-design_ja.md` §6.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingPrompt {
    /// Raw 6-digit pair code returned by the server.
    pub pair_code: String,
    /// Lifetime in seconds returned by the server (typically ~120s).
    pub expires_in: u64,
}

impl PairingPrompt {
    /// Formats a 6-digit ASCII code as `NNN-NNN` (`2026-07-07-01`).
    #[must_use]
    pub fn formatted_code(&self) -> String {
        if self.pair_code.len() == 6 && self.pair_code.bytes().all(|b| b.is_ascii_digit()) {
            format!("{}-{}", &self.pair_code[..3], &self.pair_code[3..])
        } else {
            self.pair_code.clone()
        }
    }

    /// Returns the full Minecraft command `/mcremote pair NNN-NNN`.
    #[must_use]
    pub fn command(&self) -> String {
        format!("/mcremote pair {}", self.formatted_code())
    }
}
