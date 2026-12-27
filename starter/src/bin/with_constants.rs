//! Step 2 binary: build using generated `mc_constants.rs`.
//!
//! Notice how both building functions take only `&Client` and `y_base`:
//! connection details (`HOST`, `PORT`, `BUILD_ORIGIN`) stay isolated in `src/param.rs`,
//! so these builders work unchanged across Paper, `.NET` sandbox, or another origin.
//!
//! Two styles are shown side by side:
//! 1. `build_like_python`: closest 1-to-1 line translation when porting Python code quickly.
//! 2. `build_idiomatic_rust`: slice/pattern tables, structured `BlockSpec`, and FAST batching.

#[path = "../mc_constants.rs"]
mod mc_constants;

use std::error::Error as StdError;

use mc_constants::block;
use mc_constants::world_info::OVERWORLD as ow;
use mcremote_starter::connect;
use minecraft_remote_client::{BlockSpec, Client, Error};

/// Shortest path when porting existing Python building loops.
fn build_like_python(mc: &Client, y_base: i64) -> Result<(), Error> {
    mc.post_to_chat("Building (Python-port style)...")?;

    // Plain block string constants pass directly via `From<&str> for BlockSpec`.
    mc.set_block(6, y_base, 5, block::GOLD_BLOCK)?;

    // Line-by-line equivalent of `for x in range(6, 9): mc.setBlock(x, y_base, 7, block.DIAMOND_BLOCK)`
    for x in 6..9 {
        mc.set_block(x, y_base, 7, block::DIAMOND_BLOCK)?;
    }
    Ok(())
}

/// Rust-idiomatic path: data-driven pattern table + structured state + `FAST` mode + `flush`.
fn build_idiomatic_rust(mc: &Client, y_base: i64) -> Result<(), Error> {
    mc.post_to_chat("Building (idiomatic Rust style)...")?;

    // Reusable structure data decoupled from `Client`: easy to test, reuse, or render elsewhere.
    const PILLAR_OFFSETS: &[(i64, i64, i64, &str)] = &[
        (0, 0, 0, block::STONE),
        (0, 1, 0, block::GLASS),
        (0, 2, 0, block::SEA_LANTERN),
    ];

    for &(dx, dy, dz, block_id) in PILLAR_OFFSETS {
        mc.set_block_fast(10 + dx, y_base + dy, 5 + dz, block_id)?;
    }

    // Wait until all FAST notifications settle on the server before checking or reading back.
    mc.flush()?;

    // Structured block state uses `BlockSpec::new(...).with_state(...)` in DEBUG mode.
    mc.set_block(
        7,
        y_base,
        5,
        BlockSpec::new(block::GRASS_BLOCK).with_state("snowy", true),
    )?;
    Ok(())
}

fn main() -> Result<(), Box<dyn StdError>> {
    let mc = connect()?;
    let y_base = ow::Y_SEA.unwrap_or(62) + 5;

    build_like_python(&mc, y_base)?;
    build_idiomatic_rust(&mc, y_base)?;

    mc.close()?;
    println!("Starter build completed at y_base={y_base}.");
    Ok(())
}
