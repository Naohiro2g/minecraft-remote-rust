# Minecraft Remote for Rust

**🌐 Languages:** **日本語 (SSOT)** | [English](./README_L10N/README.en.md)

> [!NOTE]
> **🌐 言語方針について / Language Policy**
> 本プロジェクトは設計の一次情報（SSOT）と各リポジトリ直下の正本 `README.md` を日本語で維持する一方、公開ホームページ・アプリ・クライアント・各リポジトリの翻訳版 README（`README_L10N/README.<locale>.md`）は英語を基準に多言語展開を順次進めています。方針の詳細や Issue/PR での多言語参加については [言語方針 / Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md) をご覧ください。
> *Japanese remains the Single Source of Truth (SSOT) for system design and the canonical root `README.md`, while public surfaces, Apps, Clients, and localized READMEs (`README_L10N/README.<locale>.md`) are rolling out multi-language editions anchored on reviewed English. Multi-language contributions are welcome — see our [Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md).*

[マイクラリモコン](https://mc-remote.com/)（Minecraft Remote / mc-remote）のための公式 Rust クライアントライブラリ（`minecraft-remote-client`）です。Rust コードを書いて、最新のマインクラフトや箱庭サーバーの世界を自由にプログラミング・自動建築できます。

## 現在地

直接 TCP 接続で `hello`・ペアリング・ブロック操作・チャット送信・カタログ取得（`catalog.get`）・`close` まで動作します。

- 対応 protocol は `24.1.0`（`dimension_constants` 対応）です。接続時の要求版は `24.0.0` のため、`24.0.0` サーバーへ接続した際も `hello.dimension` 階層で `Y_SEA` のみを合成して後方互換で動作します。
- 対応メソッド: `world.setBlock`（`DEBUG` / `FAST`）、`world.getBlock`、`world.setBlocks`（`DEBUG` / `FAST`）、`world.getBlocks`、`chat.post`（`post_to_chat`）、`build.setDimension`、`build.setOrigin`、`connection.flush`、`catalog.get`
- `CatalogCache` で PC グローバルキャッシュ（`$MCREMOTE_CACHE_DIR` → `$XDG_CACHE_HOME/mcremote` → `~/.cache/mcremote`）を Python クライアントと共有し、`write_rust_constants` で `mc_constants.rs`（`block` / `entity` / `particle` / `dimension` と dimension ごとの `world_info::<DIM>::*` 8 定数；直下 `world_info::Y_SEA` なし）を生成できます。`mc_constants.manifest.json` には正規化 `dimensionConstants` を含め、同一 `catalogHash` でもサーバーの世界定数が変われば再生成します。
- E2 の受信アイドルタイムアウト・TCP keepalive 生存確認・自動再接続に対応しています。
- 対象バージョンは `2400.4.0`（`crates.io` 配布名: `minecraft-remote-client`）です。
- イベント購読やプレイヤー・エンティティ・WebSocket / Bridge 経路などは今後の実装です。

## はじめて試す（`starter/` ＋ Jupyter Notebook）

Rust からマイクラリモコンを初めて試す場合は、接続設定（`src/param.rs`）とサーバー由来の定数（`src/mc_constants.rs`）を建築コードから分離して学べる [`starter/`](starter/README.md) から入るのがおすすめです。

### 1. 接続設定を用意する

```sh
cd starter
cp src/param.template.rs src/param.rs   # 既定は手元の Python箱庭 (127.0.0.1:25525・ペアリング不要)
```

主な接続先プリセット（`src/param.rs` でコメント切替）：

- 手元の `Python箱庭`（ペアリング不要・1台完結入門先）: `127.0.0.1:25525`
- 手元の `.NET箱庭 LAN`: `127.0.0.1:25585`
- 手元の `Paper＋McRemote`: `127.0.0.1:25575`
- 公開マイクラ箱庭（最新版）: `sb.mc-remote.com:25575`（仮 LTS: `sb-lts.mc-remote.com:25575`）
- 公開 `.NET箱庭`（最新版）: `dotnet-sb.mc-remote.com:25585`（仮 LTS: `dotnet-sb-lts.mc-remote.com:25586`）

### 2. Jupyter Notebook で 1 セルずつ動かす（おすすめ）

[`starter/notebooks/playground.ipynb`](starter/notebooks/playground.ipynb) を VS Code（Jupyter 拡張）で開き、右上の「カーネルの選択」から **`Jupyter Kernel...` → `Rust`**（`evcxr_jupyter`）を選んで 1 セルずつ実行します。1 度ペアリングした `mc` を保ったままブロック設置やカタログ補完を対話的に試せます（カーネル導入やブラウザ JupyterLab の起動手順は [`starter/README.md`](starter/README.md)）。

### 3. コマンドから実行する

```sh
cargo run --bin hello          # 初回接続 & mc_constants.rs を生成（詳細版は hello2）
cargo run --bin with_constants # 生成された定数補完で建築（Python 移植版 / Rust 流を並記）
```

## ライブラリとして直接使う（最小コード）

別の Rust プロジェクトや Bevy アプリから `crates.io` の `minecraft-remote-client` を直接利用できます（`Cargo.toml`）。Jupyter（`evcxr_jupyter`）では `:dep minecraft-remote-client = "2400.4.0"` の 1 行で読み込めます。

```toml
[dependencies]
minecraft-remote-client = "2400.4.0"
# GitHub から直接参照する場合（rev = "<commit-sha>" で固定も可）
# minecraft-remote-client = { git = "https://github.com/Naohiro2g/minecraft-remote-rust", branch = "main" }
# 手元に clone 済みの場合はローカルパス指定も可能です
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
            println!("チャットで実行してください: {}", prompt.command());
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

## 開発・検証用の作例（`examples/`）

ルート [`examples/`](examples/) の作例は、接続先のホスト・ポート・座標を環境変数で指定できます（`MCREMOTE_RESTORE=1` で実行前のブロックに戻します）。

```sh
# 1ブロック設置・読み戻し
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example first_block

# チャット送信 + 2x1x2 領域設置・読み戻し
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 MCREMOTE_RESTORE=1 \
  cargo run --example blocks_and_chat

# ライブサーバーから catalog.get を取得・キャッシュ（--out で mc_constants.rs 出力）
MCREMOTE_HOST=127.0.0.1 MCREMOTE_PORT=25575 \
  cargo run --example sync_catalog
```

ペアリングが必要なサーバーでは `/mcremote pair NNN-NNN` が表示されるので、Minecraft または箱庭のチャットで実行してください。検証が通ると `PULSE_PASS`（カタログ同期では `CATALOG_SYNC_PASS`）を表示します。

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

- スターター（はじめての方）: [`starter/README.md`](starter/README.md)
- 最初の縦 slice 設計: [`docs/first-vertical-slice-design_ja.md`](docs/first-vertical-slice-design_ja.md)
- SSOT（[`Naohiro2g/mc-remote-knowledge`](https://github.com/Naohiro2g/mc-remote-knowledge)）:
  - [`21-rust-client/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/21-rust-client/README_ja.md)
  - [`10-protocol/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/10-protocol/README_ja.md)
- 公式サイト: [mc-remote.com](https://mc-remote.com/)
