//! Expanded Step 1 example (`hello2.rs`): shows the full catalog fetch,
//! PC-global cache lookup, and `mc_constants.rs` generation flow explicitly.
//!
//! Compare this with `hello.rs` (minimal version calling `sync_constants`).

use std::error::Error as StdError;
use std::path::Path;

use mcremote_starter::{connect, format_error};
use minecraft_remote_client::{CatalogCache, CatalogSource, write_rust_constants};

fn main() -> Result<(), Box<dyn StdError>> {
    let mc = connect()?;
    let hello = mc.hello();
    let dim_constants = hello.effective_dimension_constants();
    let y_sea = dim_constants
        .get(&hello.dimension)
        .and_then(|dc| dc.y_sea)
        .or_else(|| hello.world_constants.as_ref().and_then(|wc| wc.y_sea))
        .unwrap_or(62);

    mc.post_to_chat("Hello, Minecraft from Rust!")
        .map_err(|err| format_error(&err))?;
    mc.set_block(5, y_sea + 5, 5, "sea_lantern")
        .map_err(|err| format_error(&err))?;
    println!("Placed minecraft:sea_lantern at (5, {}, 5)", y_sea + 5);

    if let Some(hash) = &hello.catalog_hash {
        let cache = CatalogCache::default_location().map_err(|err| format_error(&err))?;
        let cached = mc
            .get_catalog_cached(&cache, false)
            .map_err(|err| format_error(&err))?;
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
        let res = write_rust_constants(
            &src_dir,
            &cached.catalog,
            Some(&hello.mc_version),
            &dim_constants,
        )
        .map_err(|err| format_error(&err))?;
        println!(
            "{}: {}",
            if res.written { "Wrote" } else { "Up-to-date" },
            res.constants_path.display()
        );
    } else {
        println!("Server did not advertise catalogHash; skipped mc_constants.rs generation.");
    }

    mc.close().map_err(|err| format_error(&err))?;
    Ok(())
}
