//! Shared environment and connection helpers for root `examples/`.

use std::env;
use std::io::Write;

use minecraft_remote_client::{
    Client, ClientConfig, Error, MemoryCredentialStore, PairingPrompt, ProtocolVersion,
};

#[allow(dead_code)]
pub fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_owned())
}

#[allow(dead_code)]
pub fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> Result<T, String> {
    match env::var(key) {
        Ok(raw) => raw
            .parse::<T>()
            .map_err(|_| format!("invalid {key}={raw:?}")),
        Err(_) => Ok(default),
    }
}

#[allow(dead_code)]
pub fn env_flag(key: &str) -> bool {
    matches!(
        env_or(key, "").to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

pub fn connect_from_env(default_port: u16) -> Result<Client, String> {
    let host = env_or("MCREMOTE_HOST", "127.0.0.1");
    let port: u16 = env_parse("MCREMOTE_PORT", default_port)?;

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
    Ok(client)
}

pub fn format_client_error(err: &Error) -> String {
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
