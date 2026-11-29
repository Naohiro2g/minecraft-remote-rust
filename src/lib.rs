//! General-purpose Rust client library for the Minecraft Remote Protocol.
//!
//! Currently implements the sans-IO protocol core (version negotiation,
//! structured block specs/values, two-layer errors, credential SPI, framing,
//! and JSON-RPC 2.0 DTOs/correlation). TCP transport and the high-level
//! [`Client`] handle follow in the next vertical-slice increments.

pub mod auth;
pub mod block;
pub mod error;
pub mod protocol;
pub mod version;

pub use auth::{
    CredentialKey, CredentialStore, CredentialType, MemoryCredentialStore, NoopCredentialStore,
    PairingPrompt, Secret,
};
pub use block::{BlockSpec, BlockStateValue, BlockValue};
pub use error::{Error, ServerError};
pub use version::{PROTOCOL_SEMVER, PROTOCOL_VERSION, ParseVersionError, ProtocolVersion};

/// The package name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::CRATE_NAME;

    #[test]
    fn crate_name_matches_contract() {
        assert_eq!(CRATE_NAME, "minecraft-remote-client");
    }
}
