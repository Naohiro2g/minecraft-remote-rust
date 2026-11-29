//! Example demonstrating `post_to_chat`, `set_blocks`, and `get_blocks`.

use std::env;
use std::io::Write;
use std::process::ExitCode;

use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, Error, MemoryCredentialStore, PairingPrompt, ProtocolVersion,
};

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_owned())
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> Result<T, String> {
    match env::var(key) {
        Ok(raw) => raw
            .parse::<T>()
            .map_err(|_| format!("invalid {key}={raw:?}")),
        Err(_) => Ok(default),
    }
}

fn run() -> Result<(), String> {
    let host = env_or("MCREMOTE_HOST", "127.0.0.1");
    let port: u16 = env_parse("MCREMOTE_PORT", 25575)?;
    let x: i64 = env_parse("MCREMOTE_X", 0)?;
    let y: i64 = env_parse("MCREMOTE_Y", 64)?;
    let z: i64 = env_parse("MCREMOTE_Z", 0)?;
    let block_id = env_or("MCREMOTE_BLOCK", "gold_block");
    let message = env_or("MCREMOTE_MESSAGE", "Hello from minecraft-remote-rust!");
    let restore = matches!(
        env_or("MCREMOTE_RESTORE", "").to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    );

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

    if let Ok(raw_proto) = env::var("MCREMOTE_PROTOCOL") {
        let proto: ProtocolVersion = raw_proto
            .parse()
            .map_err(|e| format!("invalid MCREMOTE_PROTOCOL={raw_proto:?}: {e}"))?;
        config = config.with_protocol_version(proto);
    }

    println!(
        "Connecting to {host}:{port} (protocol {})...",
        config.protocol_version
    );
    let _ = std::io::stdout().flush();

    let client = Client::connect(config).map_err(|err| format_client_error(&err))?;
    let hello = client.hello();
    println!(
        "Connected: protocol={}, mc_version={}, dimension={}, origin={:?}, server={:?}",
        hello.protocol, hello.mc_version, hello.dimension, hello.origin, hello.server
    );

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
        .set_blocks(x, y, z, x2, y2, z2, BlockSpec::new(&block_id))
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
                        .set_block(bx, by, bz, before[idx].to_spec())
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

fn format_client_error(err: &Error) -> String {
    if let Error::Server(server_err) = err
        && server_err.is_protocol_mismatch()
        && let Some((server, client_requires)) = server_err.protocol_mismatch_versions()
    {
        return format!(
            "{err} (server={server}, client_requires={client_requires}; try setting MCREMOTE_PROTOCOL={server})"
        );
    }
    err.to_string()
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
