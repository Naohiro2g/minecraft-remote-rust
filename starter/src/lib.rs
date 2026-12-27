//! Shared connection and catalog-sync helpers for `mcremote-starter`.
//!
//! Note: `mc_constants` is intentionally NOT declared here so `cargo run --bin hello`
//! can compile and generate `src/mc_constants.rs` on your first live connection.

pub mod param;

#[cfg(feature = "constants")]
pub mod mc_constants;

pub use minecraft_remote_client;

use std::env;
use std::error::Error as StdError;
use std::io::Write;
use std::path::Path;

use minecraft_remote_client::{
    CatalogCache, CatalogSource, Client, ClientConfig, Error, MemoryCredentialStore, PairingPrompt,
    ProtocolVersion, write_rust_constants,
};

/// Connects using `param.rs` (overridable via `MCREMOTE_HOST` / `MCREMOTE_PORT` /
/// `MCREMOTE_PROTOCOL`) and applies `param::DIMENSION` and `param::BUILD_ORIGIN`.
pub fn connect() -> Result<Client, Box<dyn StdError>> {
    let host = env::var("MCREMOTE_HOST")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| param::HOST.to_owned());
    let port: u16 = match env::var("MCREMOTE_PORT") {
        Ok(raw) if !raw.is_empty() => raw
            .parse()
            .map_err(|_| format!("invalid MCREMOTE_PORT={raw:?}"))?,
        _ => param::PORT,
    };

    let mut config = ClientConfig::new(&host, port)
        .with_credential_store(MemoryCredentialStore::new())
        .with_pairing_handler(|prompt: &PairingPrompt| {
            println!(
                "ペアリングが必要です（有効期限 {} 秒）。Minecraft / 箱庭のチャットで実行してください:",
                prompt.expires_in
            );
            println!("  {}", prompt.command());
            let _ = std::io::stdout().flush();
        });

    if let Ok(raw_proto) = env::var("MCREMOTE_PROTOCOL")
        && !raw_proto.is_empty()
    {
        let proto: ProtocolVersion = raw_proto
            .parse()
            .map_err(|e| format!("invalid MCREMOTE_PROTOCOL={raw_proto:?}: {e}"))?;
        config = config.with_protocol_version(proto);
    }

    println!(
        "Connecting to {host}:{port} (protocol {})...",
        config.protocol_version
    );
    let client = Client::connect(config).map_err(|err| format_error(&err))?;

    let [ox, oy, oz] = param::BUILD_ORIGIN;
    client
        .set_dimension(param::DIMENSION)
        .map_err(|err| format_error(&err))?;
    let ctx = client
        .set_origin(ox, oy, oz)
        .map_err(|err| format_error(&err))?;
    println!(
        "Connected: dimension={}, build_origin={:?}",
        ctx.dimension, ctx.origin
    );

    Ok(client)
}

/// Returns sea level block Y for `hello.dimension` from `dimension_constants`
/// (falling back to `world_constants.y_sea`, then `62`).
#[must_use]
pub fn y_sea(mc: &Client) -> i64 {
    let hello = mc.hello();
    hello
        .effective_dimension_constants()
        .get(&hello.dimension)
        .and_then(|dc| dc.y_sea)
        .or_else(|| hello.world_constants.as_ref().and_then(|wc| wc.y_sea))
        .unwrap_or(62)
}

/// Returns the standing ground air Y coordinate for `hello.dimension` from
/// `dimension_constants` (falling back to `y_sea(mc) + 1`).
#[must_use]
pub fn y_ground(mc: &Client) -> i64 {
    let hello = mc.hello();
    hello
        .effective_dimension_constants()
        .get(&hello.dimension)
        .and_then(|dc| dc.y_ground)
        .unwrap_or_else(|| y_sea(mc) + 1)
}

/// Fetches or loads the server catalog from PC-global cache and generates `starter/src/mc_constants.rs`.
pub fn sync_constants(mc: &Client) -> Result<(), Box<dyn StdError>> {
    let hello = mc.hello();
    let Some(hash) = &hello.catalog_hash else {
        println!("Server did not advertise catalogHash; skipped mc_constants.rs generation.");
        return Ok(());
    };

    let cache = CatalogCache::default_location()?;
    let cached = mc.get_catalog_cached(&cache, false)?;
    let source = match cached.source {
        CatalogSource::Cache => "cache",
        CatalogSource::Network => "network",
    };
    println!(
        "Synced catalog {hash} from {source} (blocks={}, entities={}, particles={})",
        cached.catalog.blocks.len(),
        cached.catalog.entities.len(),
        cached.catalog.particles.len()
    );

    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let dim_constants = hello.effective_dimension_constants();
    let res = write_rust_constants(
        &src_dir,
        &cached.catalog,
        Some(&hello.mc_version),
        &dim_constants,
    )?;
    println!(
        "{}: {}",
        if res.written { "Wrote" } else { "Up-to-date" },
        res.constants_path.display()
    );
    Ok(())
}

/// Formats client errors with actionable protocol-mismatch guidance.
#[must_use]
pub fn format_error(err: &Error) -> String {
    if let Error::Server(server_err) = err
        && server_err.is_protocol_mismatch()
        && let Some((server, client_requires)) = server_err.protocol_mismatch_versions()
    {
        return format!(
            "{err} (server={server}, client_requires={client_requires}; try MCREMOTE_PROTOCOL={server})"
        );
    }
    err.to_string()
}
