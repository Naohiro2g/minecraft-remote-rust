//! Fetch/cache the live server catalog via `catalog.get` and optionally write `mc_constants.rs`.
//!
//! Examples:
//!   cargo run --example sync_catalog
//!   cargo run --example sync_catalog -- --out starter/src
//!   cargo run --example sync_catalog -- --force --out starter/src

mod common;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use common::{connect_from_env, env_flag, format_client_error};
use minecraft_remote_client::{CatalogCache, CatalogSource, write_rust_constants};

fn parse_args() -> Result<(bool, Option<PathBuf>), String> {
    let mut force = env_flag("MCREMOTE_FORCE_CATALOG");
    let mut out_dir = env::var("MCREMOTE_OUT_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--force" => force = true,
            "--out" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--out requires a directory path".to_owned())?;
                out_dir = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                println!(
                    "Usage: sync_catalog [--force] [--out <dir>]\n\
                     Environment: MCREMOTE_HOST, MCREMOTE_PORT, MCREMOTE_PROTOCOL, \
                     MCREMOTE_FORCE_CATALOG, MCREMOTE_OUT_DIR"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok((force, out_dir))
}

fn run() -> Result<(), String> {
    let (force, out_dir) = parse_args()?;
    let client = connect_from_env(25575)?;
    let hello = client.hello();

    println!("protocol={}", hello.protocol);
    println!("mc_version={}", hello.mc_version);
    match &hello.catalog_hash {
        Some(hash) => println!("catalogHash={hash}"),
        None => {
            println!("Server did not advertise catalogHash; nothing to sync.");
            client.close().map_err(|err| format_client_error(&err))?;
            return Ok(());
        }
    }

    let cache = CatalogCache::default_location().map_err(|err| format_client_error(&err))?;
    println!("cache_root={}", cache.root().display());

    let cached = client
        .get_catalog_cached(&cache, force)
        .map_err(|err| format_client_error(&err))?;
    let source_label = match cached.source {
        CatalogSource::Cache => "cache",
        CatalogSource::Network if force => "network (--force)",
        CatalogSource::Network => "network",
    };
    println!("catalog_source={source_label}");
    println!(
        "counts: block={}, entity={}, particle={}",
        cached.catalog.blocks.len(),
        cached.catalog.entities.len(),
        cached.catalog.particles.len()
    );

    if let Some(dir) = out_dir {
        let dim_constants = hello.effective_dimension_constants();
        let written = write_rust_constants(
            &dir,
            &cached.catalog,
            Some(&hello.mc_version),
            &dim_constants,
        )
        .map_err(|err| format_client_error(&err))?;
        let action = if written.written {
            "wrote"
        } else {
            "up-to-date"
        };
        println!("{action}: {}", written.constants_path.display());
        println!("manifest: {}", written.manifest_path.display());
    }

    client.close().map_err(|err| format_client_error(&err))?;
    println!("CATALOG_SYNC_PASS");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("Error: {msg}");
            ExitCode::FAILURE
        }
    }
}
