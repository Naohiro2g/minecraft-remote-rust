//! Minimal Step 1 example: connect, place a sea lantern, and generate `mc_constants.rs`.
//!
//! Compare with `hello2.rs` to inspect what `sync_constants(&mc)` does under the hood.

use std::error::Error;

use mcremote_starter::{connect, sync_constants, y_sea};

fn main() -> Result<(), Box<dyn Error>> {
    let mc = connect()?;
    let y = y_sea(&mc) + 5;

    mc.post_to_chat("Hello, Minecraft from Rust!")?;
    mc.set_block(5, y, 5, "sea_lantern")?;
    println!("Placed minecraft:sea_lantern at (5, {y}, 5)");

    sync_constants(&mc)?;
    mc.close()?;
    Ok(())
}
