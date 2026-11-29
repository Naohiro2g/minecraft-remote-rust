> [!NOTE]
> このリポジトリの公開ドキュメントは日本語を正本としています。詳しくは[言語方針](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md)をご覧ください。

# Minecraft Remote for Rust

[マイクラリモコン](https://mc-remote.com/)（Minecraft Remote Protocol）を Rust から使うための一般用途 Client Library（`minecraft-remote-client`）です。

## 現在地

**最初の縦 slice（直接 TCP 接続で `hello`・ペアリング・`world.setBlock` / `world.getBlock`・`close` まで）が動作する段階です。**

- 対象 protocol は `24.0.0` です。
- `build.setDimension` / `build.setOrigin` / `connection.flush`、E2 受信アイドルタイムアウト・TCP keepalive 生存確認・自動再接続に対応しています。
- crates.io にはまだ公開していません（`publish = false`）。
- 複数のブロック操作やイベント購読、WebSocket / Bridge 経路は今後の実装です。

## 使い方（最短例）

```rust
use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, MemoryCredentialStore, PairingPrompt,
};

fn main() -> Result<(), minecraft_remote_client::Error> {
    let config = ClientConfig::new("127.0.0.1", 25585)
        .with_credential_store(MemoryCredentialStore::new())
        .with_pairing_handler(|prompt: &PairingPrompt| {
            println!("チャットで実行してください: {}", prompt.command());
        });

    let client = Client::connect(config)?;
    client.set_block(0, 64, 0, BlockSpec::new("gold_block"))?;
    let block = client.get_block(0, 64, 0)?;
    println!("{} {:?}", block.block_id, block.state);
    client.close()?;
    Ok(())
}
```

## 作例で試す

接続先のホスト・ポート・座標は環境変数で指定できます。

```sh
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25585 MCREMOTE_X=0 MCREMOTE_Y=64 MCREMOTE_Z=0 \
  cargo run --example first_block
```

ペアリングが必要なサーバーでは `/mcremote pair NNN-NNN` が表示されるので、Minecraft または箱庭のチャットで実行してください。ブロックの設置と読み戻しが一致すると `PULSE_PASS` を表示します（`MCREMOTE_RESTORE=1` を付けると実行前のブロックに戻します）。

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
