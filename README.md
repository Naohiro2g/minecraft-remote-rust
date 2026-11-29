> [!NOTE]
> このリポジトリの公開ドキュメントは日本語を正本としています。詳しくは[言語方針](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md)をご覧ください。

# Minecraft Remote for Rust

[マイクラリモコン](https://mc-remote.com/)（Minecraft Remote Protocol）を Rust から使うための一般用途 Client Library リポジトリです。

## 現在地

現在は **bootstrap 段階**（build の骨組みと CI の整備まで）です。

- crate 名: `minecraft-remote-client`（コード上は `minecraft_remote_client`、`publish = false`）
- transport・`hello`・認証・各種コマンドなどの protocol 実装はまだありません。
- crates.io への公開や release workflow もまだありません。

## 開発の確かめ方

Rust toolchain は [`rust-toolchain.toml`](rust-toolchain.toml) で固定しています（`rustup` が自動で該当版と `rustfmt` / `clippy` を導入します）。

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## 設計・ドキュメント（SSOT）

設計判断やプロトコル契約の正本は [`Naohiro2g/mc-remote-knowledge`](https://github.com/Naohiro2g/mc-remote-knowledge) にあります。

- Rust クライアントの設計スポーク: [`21-rust-client/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/21-rust-client/README_ja.md)
- プロトコル契約: [`10-protocol/README_ja.md`](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/10-protocol/README_ja.md)
- 公式サイト: [mc-remote.com](https://mc-remote.com/)
