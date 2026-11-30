//! First vertical-slice pulse example: connect, pair if required, setBlock, getBlock, close.

mod common;

use std::process::ExitCode;

use common::{connect_from_env, env_flag, env_or, env_parse, format_client_error};

fn run() -> Result<(), String> {
    let x: i64 = env_parse("MCREMOTE_X", 0)?;
    let y: i64 = env_parse("MCREMOTE_Y", 64)?;
    let z: i64 = env_parse("MCREMOTE_Z", 0)?;
    let block_id = env_or("MCREMOTE_BLOCK", "gold_block");
    let restore = env_flag("MCREMOTE_RESTORE");

    let client = connect_from_env(25585)?;

    let before = client
        .get_block(x, y, z)
        .map_err(|err| format_client_error(&err))?;
    println!(
        "Before at ({x}, {y}, {z}): {} {:?}",
        before.block_id, before.state
    );

    client
        .set_block(x, y, z, block_id.as_str())
        .map_err(|err| format_client_error(&err))?;

    let after = client
        .get_block(x, y, z)
        .map_err(|err| format_client_error(&err))?;
    println!(
        "After  at ({x}, {y}, {z}): {} {:?}",
        after.block_id, after.state
    );

    let expected_id = if block_id.contains(':') {
        block_id
    } else {
        format!("minecraft:{block_id}")
    };
    if after.block_id != expected_id {
        let _ = client.close();
        return Err(format!(
            "block verification mismatch: expected {expected_id}, got {}",
            after.block_id
        ));
    }

    if restore {
        client
            .set_block(x, y, z, &before)
            .map_err(|err| format_client_error(&err))?;
        println!(
            "Restored original block at ({x}, {y}, {z}): {}",
            before.block_id
        );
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
