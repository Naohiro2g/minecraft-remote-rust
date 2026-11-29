//! First vertical-slice pulse example: connect, pair if required, setBlock, getBlock, close.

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
    let port: u16 = env_parse("MCREMOTE_PORT", 25585)?;
    let x: i64 = env_parse("MCREMOTE_X", 0)?;
    let y: i64 = env_parse("MCREMOTE_Y", 64)?;
    let z: i64 = env_parse("MCREMOTE_Z", 0)?;
    let block_id = env_or("MCREMOTE_BLOCK", "gold_block");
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

    let before = client
        .get_block(x, y, z)
        .map_err(|err| format_client_error(&err))?;
    println!(
        "Before at ({x}, {y}, {z}): {} {:?}",
        before.block_id, before.state
    );

    client
        .set_block(x, y, z, BlockSpec::new(&block_id))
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
            .set_block(x, y, z, before.to_spec())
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
