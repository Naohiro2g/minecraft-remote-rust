> [!NOTE]
> このリポジトリの公開ドキュメントは日本語を正本としています。詳しくは[言語方針](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md)をご覧ください。

# Minecraft Remote for Rust

[マイクラリモコン](https://mc-remote.com/)（Minecraft Remote Protocol）を Rust から使うための一般用途 Client Library（`minecraft-remote-client`）です。

## 現在地

直接 TCP 接続で `hello`・ペアリング・ブロック操作・チャット送信・`close` まで動作します。

- 対象 protocol は `24.0.0` です。
- 対応メソッド: `world.setBlock`（`DEBUG` / `FAST`）、`world.getBlock`、`world.setBlocks`（`DEBUG` / `FAST`）、`world.getBlocks`、`chat.post`（`post_to_chat`）、`build.setDimension`、`build.setOrigin`、`connection.flush`
- E2 の受信アイドルタイムアウト・TCP keepalive 生存確認・自動再接続に対応しています。
- crates.io にはまだ公開していません（`publish = false`）。
- イベント購読やプレイヤー・エンティティ・WebSocket / Bridge 経路などは今後の実装です。

## 使い方（最短例）

```rust
use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, MemoryCredentialStore, PairingPrompt,
};

fn main() -> Result<(), minecraft_remote_client::Error> {
    let config = ClientConfig::new("127.0.0.1", 25575)
        .with_credential_store(MemoryCredentialStore::new())
        .with_pairing_handler(|prompt: &PairingPrompt| {
            println!("チャットで実行してください: {}", prompt.command());
        });

    let client = Client::connect(config)?;
    client.post_to_chat("Hello from Rust!")?;
    client.set_blocks(0, 64, 0, 1, 64, 1, BlockSpec::new("gold_block"))?;
    let blocks = client.get_blocks(0, 64, 0, 1, 64, 1)?;
    println!("read {} blocks", blocks.len());
    client.close()?;
    Ok(())
}
```

## 作例で試す

接続先のホスト・ポート・座標は環境変数で指定できます（`MCREMOTE_RESTORE=1` で実行前のブロックに戻します）。

```sh
# 1ブロック設置・読み戻し
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example first_block

# チャット送信 + 2x1x2 領域設置・読み戻し
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example blocks_and_chat
```

ペアリングが必要なサーバーでは `/mcremote pair NNN-NNN` が表示されるので、Minecraft または箱庭のチャットで実行してください。検証が通ると `PULSE_PASS` を表示します。

## 接続が切れたとき

- 応答待ちがある間、最後の受信から既定 15 分で `CompletionUnknown` として接続を回収します。
- 切断後の次の呼び出しでは、既定で自動再接続し、最後に確認された build context（dimension / origin）を `hello` で戻します（`ReconnectPolicy::disabled()` で無効化可能）。
- 送信済みの失敗（`CompletionUnknown`）と再接続不能による未送信（`NotSent`）を分けて返し、送信済みコマンドは自動で再送しません。

## 開発の確かめ方

Rust toolchain は [`rust-toolchain.toml`](rust-toolchain.toml) で固定しています（`rustup` が自動で該当版と `rustfmt` / `clippy` を導入します）。

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## 設計・ドキュメント

- 最初の縦 slice 設計: [`docs/first-vertical-slice-design_ja.md`](docs/first-vertical-slice-design_ja.md)
- SSOT（[`Naohiro2g/mc-remote-knowledge`](https://github.com/Naohiro2g/mc-remote-knowledge)）:
  - [`21-rust-client/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/21-rust-client/README_ja.md)
  - [`10-protocol/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/10-protocol/README_ja.md)
- 公式サイト: [mc-remote.com](https://mc-remote.com/)
