//! Example demonstrating `post_to_chat`, `set_blocks`, and `get_blocks`.

mod common;

use std::process::ExitCode;

use common::{connect_from_env, env_flag, env_or, env_parse, format_client_error};

fn run() -> Result<(), String> {
    let x: i64 = env_parse("MCREMOTE_X", 0)?;
    let y: i64 = env_parse("MCREMOTE_Y", 64)?;
    let z: i64 = env_parse("MCREMOTE_Z", 0)?;
    let block_id = env_or("MCREMOTE_BLOCK", "gold_block");
    let message = env_or("MCREMOTE_MESSAGE", "Hello from minecraft-remote-rust!");
    let restore = env_flag("MCREMOTE_RESTORE");

    let client = connect_from_env(25575)?;

    client
        .post_to_chat(&message)
        .map_err(|err| format_client_error(&err))?;
    println!("Posted chat: {message}");

    let (x2, y2, z2) = (x + 1, y, z + 1);
    let before = client
        .get_blocks(x, y, z, x2, y2, z2)
        .map_err(|err| format_client_error(&err))?;
    println!("Captured {} blocks before set_blocks", before.len());

    client
        .set_blocks(x, y, z, x2, y2, z2, block_id.as_str())
        .map_err(|err| format_client_error(&err))?;

    let after = client
        .get_blocks(x, y, z, x2, y2, z2)
        .map_err(|err| format_client_error(&err))?;
    let expected_id = if block_id.contains(':') {
        block_id
    } else {
        format!("minecraft:{block_id}")
    };
    if after.len() != 4 || after.iter().any(|b| b.block_id != expected_id) {
        let _ = client.close();
        return Err(format!(
            "get_blocks verification failed: expected 4x {expected_id}, got {after:?}"
        ));
    }
    println!("Verified 2x1x2 region ({x},{y},{z})..=({x2},{y2},{z2}) is all {expected_id}");

    if restore {
        // get_blocks scans x outer, y middle, z inner in ascending order.
        let mut idx = 0;
        for bx in x..=x2 {
            for by in y..=y2 {
                for bz in z..=z2 {
                    client
                        .set_block(bx, by, bz, &before[idx])
                        .map_err(|err| format_client_error(&err))?;
                    idx += 1;
                }
            }
        }
        println!("Restored original {} blocks", before.len());
    }

    client.close().map_err(|err| format_client_error(&err))?;
    println!("PULSE_PASS");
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
