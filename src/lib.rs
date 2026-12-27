//! General-purpose Rust client library for the Minecraft Remote Protocol.
//!
//! Provides a sans-IO protocol core (version negotiation, structured block specs/values,
//! two-layer errors, credential SPI, framing, JSON-RPC 2.0 DTOs/correlation) together with
//! a synchronous `Send + Sync` TCP [`Client`].

pub mod auth;
pub mod block;
pub mod catalog;
pub mod client;
pub mod error;
pub mod protocol;
pub mod transport;
pub mod version;

pub use auth::{
    CredentialKey, CredentialStore, CredentialType, MemoryCredentialStore, NoopCredentialStore,
    PairingPrompt, Secret,
};
pub use block::{BlockSpec, BlockStateValue, BlockValue};
pub use catalog::{
    BlockCatalogEntry, CachedCatalog, Catalog, CatalogCache, CatalogSource, ProjectionManifest,
    ProjectionWriteResult, render_rust_constants, write_rust_constants,
};
pub use client::{Client, ClientConfig, ClientEvent, FlushReport, ReconnectPolicy};
pub use error::{Error, NotSentCause, ServerError};
pub use protocol::types::{BuildContext, DimensionConstants, WorldConstants};
pub use transport::{
    Clock, SystemClock, TcpKeepaliveConfig, TcpTransportConnector, TransportConnector,
    TransportReader, TransportSplit, TransportWriter,
};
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
