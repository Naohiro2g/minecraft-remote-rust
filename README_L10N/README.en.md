# Minecraft Remote for Rust

**🌐 Languages:** [日本語 (SSOT)](../README.md) | **English**

> [!NOTE]
> **🌐 Language Policy**
> This repository maintains its canonical root [README.md](../README.md) in Japanese as the Single Source of Truth (SSOT) for system design, while localized README editions (`README_L10N/README.<locale>.md`) are rolling out anchored on reviewed English. Multi-language contributions in Issues and Pull Requests are always welcome — see our [Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md) for details.

The official Rust Client Library (`minecraft-remote-client`) for [mc-remote](https://mc-remote.com/) (Minecraft Remote). Write Rust code to programmatically explore, interact with, and build in Minecraft and mc-remote Sandbox worlds.

## Current Status

Direct TCP transport works end-to-end through `hello`, pairing, block operations, chat posting, catalog retrieval (`catalog.get`), and `close`.

- **Target protocol**: `24.0.0`
- **Supported methods**: `world.setBlock` (`DEBUG` / `FAST`), `world.getBlock`, `world.setBlocks` (`DEBUG` / `FAST`), `world.getBlocks`, `chat.post` (`post_to_chat`), `build.setDimension`, `build.setOrigin`, `connection.flush`, `catalog.get`
- **Catalog cache & codegen**: `CatalogCache` shares the PC-global cache (`$MCREMOTE_CACHE_DIR` -> `$XDG_CACHE_HOME/mcremote` -> `~/.cache/mcremote`) with the Python Client, and `write_rust_constants` generates `mc_constants.rs` from the live server registry.
- **Liveness & recovery**: Supports E2 receive-idle timeouts, TCP keepalive checks, and single-flight automatic reconnection.
- **Not yet published on crates.io**: `publish = false`.
- **Upcoming**: Event subscriptions, player/entity APIs, and WebSocket/Bridge transport.

## Getting Started (`starter/` + Jupyter Notebook)

If you are trying mc-remote from Rust for the first time, start with [`starter/`](../starter/README_L10N/README.en.md), which keeps connection settings (`src/param.rs`) and server-derived block constants (`src/mc_constants.rs`) cleanly separated from your building code.

### 1. Prepare Connection Settings

```sh
cd starter
cp src/param.template.rs src/param.rs   # Defaults to Paper (25575); set PORT=25585 for the .NET Sandbox
```

### 2. Run Cell-by-Cell in a Jupyter Notebook (Recommended)

Open [`starter/notebooks/playground.ipynb`](../starter/notebooks/playground.ipynb) in VS Code (with the Jupyter extension) and pick **`Jupyter Kernel...` → `Rust`** (`evcxr_jupyter`)—not `Python Environments...`—from "Select Kernel". You can keep a single paired `mc` connection alive across cells while experimenting with block placement and catalog completion. See [`starter/README_L10N/README.en.md`](../starter/README_L10N/README.en.md) for one-time kernel setup and browser JupyterLab instructions.

### 3. Run From the Command Line

```sh
cargo run --bin hello          # First connect & generate mc_constants.rs (see hello2 for expanded flow)
cargo run --bin with_constants # Build using generated constant completion (Python-port & idiomatic Rust styles)
```

## Direct Library Usage (Minimal Example)

Even before publishing to `crates.io`, you can use this library from any Rust or Bevy project via GitHub in `Cargo.toml` (or in Jupyter `evcxr_jupyter` with `:dep minecraft-remote-client = { git = "https://github.com/Naohiro2g/minecraft-remote-rust" }`).

```toml
[dependencies]
# Before crates.io publication, depend directly on GitHub (or pin with `rev = "<commit-sha>"`)
minecraft-remote-client = { git = "https://github.com/Naohiro2g/minecraft-remote-rust", branch = "main" }
# If you already cloned the repo locally, a path dependency works too:
# minecraft-remote-client = { path = "../minecraft-remote-rust" }
```

```rust
use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, MemoryCredentialStore, PairingPrompt,
};

fn main() -> Result<(), minecraft_remote_client::Error> {
    let config = ClientConfig::new("127.0.0.1", 25575)
        .with_credential_store(MemoryCredentialStore::new())
        .with_pairing_handler(|prompt: &PairingPrompt| {
            println!("Run this command in game chat: {}", prompt.command());
        });

    let client = Client::connect(config)?;
    client.post_to_chat("Hello from Rust!")?;
    client.set_block(0, 65, 0, "diamond_block")?;
    client.set_blocks(0, 64, 0, 1, 64, 1, BlockSpec::new("gold_block"))?;
    let blocks = client.get_blocks(0, 64, 0, 1, 64, 1)?;
    println!("read {} blocks", blocks.len());
    client.close()?;
    Ok(())
}
```

## Development & Verification Examples (`examples/`)

Root [`examples/`](../examples/) let you configure the host, port, and coordinates via environment variables (pass `MCREMOTE_RESTORE=1` to restore original blocks afterward).

```sh
# Set and read back a single block
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example first_block

# Post chat + setBlocks/getBlocks over a 2x1x2 region
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example blocks_and_chat

# Fetch and cache live catalog.get (pass --out <dir> to emit mc_constants.rs)
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 \
  cargo run --example sync_catalog
```

When connecting to a server that requires pairing, `/mcremote pair NNN-NNN` is printed—run it in Minecraft or Sandbox chat. Passing checks print `PULSE_PASS` (or `CATALOG_SYNC_PASS`).

## Connection Recovery

- While requests are pending, connections time out as `CompletionUnknown` after 15 minutes (default) without incoming frames.
- On the next call after disconnection, automatic reconnection re-establishes the connection and restores the last confirmed build context (`dimension` / `origin`) on `hello` (disable with `ReconnectPolicy::disabled()`).
- Failures before transmission (`NotSent`) are separated from post-send uncertainty (`CompletionUnknown`), and already-sent commands are never retried automatically.

## Running Local Checks

The Rust toolchain is pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) (`rustup` installs the pinned version together with `rustfmt` and `clippy`).

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Design & Documentation

- Starter guide: [`starter/README_L10N/README.en.md`](../starter/README_L10N/README.en.md)
- First vertical-slice design (Japanese): [`docs/first-vertical-slice-design_ja.md`](../docs/first-vertical-slice-design_ja.md)
- SSOT ([`Naohiro2g/mc-remote-knowledge`](https://github.com/Naohiro2g/mc-remote-knowledge), Japanese):
  - [`21-rust-client/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/21-rust-client/README_ja.md)
  - [`10-protocol/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/10-protocol/README_ja.md)
- Website: [mc-remote.com](https://mc-remote.com/)

---

*NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. Minecraft is a trademark of Mojang Synergies AB.*
