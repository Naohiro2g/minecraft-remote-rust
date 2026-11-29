# 最初の縦 slice 設計（protocol `24.0.0`）

> 参照 SSOT: `Naohiro2g/mc-remote-knowledge` @ `e7a800e60e5f1b1eefbae27f33ff7011f00de648`  
> 参照 F1 fixture: `Naohiro2g/minecraft-remote-tooling` tag `v2400.0.0`（commit `1a6bc1a12baff31dd4ac944dad93c8018da763a8`）  
> 対象 protocol: `24.0.0`（配布物系列 `2400.0.0`、`2026-11-26-02`）

本書は、`minecraft-remote-client`（`Naohiro2g/minecraft-remote-rust`）における最初の縦 slice（直接 TCP で `hello` から `world.setBlock` / `world.getBlock` と `close` まで）の設計方針・モジュール分割・検証計画を記録する。プロトコル契約の正本は [`10-protocol`](https://github.com/Naohiro2g/mc-remote-knowledge/tree/main/10-protocol) にあり、本書は Rust クライアント側の設計投影である。

---

## 1. 同期 vs async の選定方針

**選定案: 「sans-IO な純粋プロトコル層 ＋ 同期 TCP コア（`std::net::TcpStream` ＋ 背景 reader スレッド、外部 async ランタイム非依存）」を採用する。**

### 選定理由

1. **Bevy との相性**
   - Bevy の ECS システムはフレーム単位の同期関数として実行され、`tokio` を標準内蔵しない。本 crate が特定 async ランタイムを必須にすると、利用側でランタイムの常駐・橋渡しが必要になる。
   - `Send + Sync` な同期クライアントハンドルであれば、Bevy ゲームからは専用スレッド＋チャネル越しに非ブロッキングでコマンド送信／結果受信でき、ランタイム衝突も起きない（なお Bevy Web アプリの `/ws/sync` 経路は本 crate を使わないため、WASM/WebSocket 制約はこの slice の前提に含めない）。
2. **学習用途（カリキュラム③マイクラ課題）との相性**
   - `#[tokio::main]` や `.await`・ライフタイム/`Send` 境界を初学者のコードへ持ち込まず、`Client::connect(config)?` / `client.set_block(...)?` のように Python 版と並べやすい簡潔な呼び出し面を保てる。
3. **E2 契約（`2026-11-11-01`）と F1 v2（12 case）を最小依存で満たせる**
   - `id` 相関、複数スレッド競合時の単一再接続（`F1-OP-10`）、受信アイドルタイムアウト（`F1-OP-02`）、TCP keepalive 生存確認（`F1-OP-12`）は、`Transport` / `Clock` トレイト抽象＋背景 reader スレッド＋`Mutex`/`Condvar` で決定論的に実装・テストできる。
4. **将来の async / WebSocket 拡張への備え**
   - Framing・JSON-RPC 2.0・版互換判定・認証状態遷移・`BlockSpec`/`BlockValue` codec を I/O 非依存の **sans-IO コア** として分離するため、将来 `async` feature（`tokio` 等）や WebSocket transport を追加する場合もプロトコル層をそのまま再利用できる。

### トレードオフ

- `tokio` 等の非同期アプリケーションから直接 `.await` したい場合は、当面 `spawn_blocking` などで包む必要がある（将来的に optional feature で非同期ラッパを追加可能）。
- 1 接続あたり 1 本の軽量 reader スレッドを使用する（通常のクライアント用途の同時接続数では実害が小さい）。

---

## 2. 最初の縦 slice のスコープと契約整合

- **基準 protocol**: **`24.0.0`**（既定の申告 `protocol` は `"24.0.0"`）。
  - `24.0.0` は `23.3.0` と wire 互換であり、破壊的変更は入らない（`2026-11-19-01`）。
  - `hello.result.server`（`{ "name", "version" }`、`2026-11-14-03`）は任意フィールドとして受理し、F1 fixture の文字列形や省略形とも互換を保つ。
  - 互換判定規則（`versioning-design` §8.2）: `server.major == client.major && server.minor >= client.minor`（patch 不問）。クライアント側が非互換と判定した場合は、次の request を送らずに自発 `close` し、呼び出し元へ失敗を返す（`2026-11-12-01`）。

### 含める範囲

1. **Framing / JSON-RPC 2.0**
   - 直 TCP の改行区切り framing（UTF-8 compact JSON + `\n` 終端、内部生改行なし）。
   - UTF-8 マルチバイト文字のチャンク途中分割の安全な再結合、非 JSON 行の破棄、未知 `id` 応答の破棄、LF 無しのまま EOF となった末尾の破棄（JSON として閉じていても応答にしない）。
   - クライアント採番の連番 `id`（1 始まり・接続単位でリセット）。
2. **Hello / 互換判定**
   - `hello` ペイロードの送受信と SemVer 互換判定。
   - `protocol_mismatch` は JSON-RPC `code`（`-32000` / 移行前 `-32600`）でなく `data.reason` で判定する（`2026-11-10-01`）。
3. **認証・ペアリング・`CredentialStore` SPI**
   - `CredentialStore` トレイトと、永続化しない `NoopCredentialStore` / `MemoryCredentialStore`（コアに OS Keychain、平文ファイル保存、暗黙プロンプトを持たない）。
   - 論理スコープキー `CredentialKey`（client identity / credential type / transport / target）。
   - reason 駆動の統一フロー: 保存 token 付き `hello` → 認証系 reason（`token_expired` / `token_revoked` / `token_not_found` / `token_invalid`）なら当該 target のみ token を破棄して **token なし `hello` へ戻る** → `auth_required` のときだけ 1 接続試行につき最大 1 回 `auth.pairBegin` → `auth.pairPoll` → token 付き `hello`（`2026-11-11-01` ⑦）。
   - `permission_denied` / `protocol_mismatch` / `credential_store_unavailable` / network error では token を破棄しない。
   - pairing 途中の EOF 越し `auth.pairPoll` 継続（`F1-AU-11` / `F1-AU-12`）、client 側 `expires_in` 超過判定（server error 形式を偽造しない、`2026-11-11-01` ⑧）。
   - `pair_code` 表示ヘルパー（`NNN-NNN` と `/mcremote pair NNN-NNN`）および `Secret` ラッパによる `token` / `pairing_id` の `Debug` / `Display` マスク。
4. **ブロック操作（`world.setBlock` / `world.getBlock`）**
   - 構造化 `BlockSpec` / `BlockValue`（`block_id` と `state: BTreeMap<String, BlockStateValue>`、値は JSON scalar `bool`/`i64`/`f64`/`String` 限定、state 無しは必ず `{}`、欠落・`null`・未知フィールドは拒否）。
   - `world.setBlock` の `DEBUG`（`id` 付き、`result: null`）と `FAST`（`id` なし notification）、および `connection.flush`（F1-OP-06 で旧接続 FAST と再接続後 `flush` の分離を検証するため含む）。
   - `hello.build`（`dimension` / `origin`）と、成功確認済み build context の保持・再接続復元（F1-OP-04）。
5. **Close・Timeout・Liveness・自動再接続（`2026-11-11-01` / `2026-11-13-02`）**
   - 切断（EOF / socket error / client close / timeout / liveness 喪失）時、全 pending を local な `CompletionUnknown` で回収（server error の `reason` を作らない）。
   - 受信アイドルタイムアウト（既定 15 分、呼び出し・接続単位で延長可能、並行時は最長に合わせる、`2026-11-13-01`）。
   - TCP keepalive による生存確認（`socket2` で数分目安を設定）。
   - 自動再送禁止（`backpressure`・切断後とも再送しない）。
   - 切断後の次の呼び出しでの自動再接続（既定有効、設定で無効化可能）：条件 A〜G（`NotSent` と `CompletionUnknown` の分離、旧接続 FAST と新接続 `flush` の分離、再 `hello` での互換判定・`catalogHash`・`server`/`session` 変化通知、`auth_required` 時は自動 pairing せず停止、複数スレッド競合時は 1 回に集約、指数バックオフ＋ジッター、epoch 失効通知）。
6. **二層エラーモデル**
   - `ServerError`（`code`, `message`, `data` のうち `reason` ほか opaque な `serde_json::Value` 保持）と client 側 local error（`NotSent`, `CompletionUnknown`, `IncompatibleProtocol`, `PairingTimedOutLocally`, `PairingRequiredOnReconnect`, `ConnectFailed`, `Closed` 等）を型で分離する。

### 含めない範囲（後続 slice）

- `world.setBlocks` / `world.getBlocks` / `chat.post` / `player.*` / `entity.*` / `events.*` / `catalog.get` / `sign` / `sound` / `particle` 等
- WebSocket / Bridge 経路、OS Keychain 実装、crates.io publish / release workflow、PyO3 / Bevy 依存

---

## 3. クレート内部のモジュール構成

```text
src/
├── lib.rs              # 公開 API re-export、PROTOCOL_VERSION = "24.0.0"
├── version.rs          # SemVer 解析・互換判定
├── block.rs            # BlockSpec, BlockValue, BlockStateValue (BTreeMap + JSON scalar)
├── error.rs            # Error / ServerError（opaque data 保持）
├── auth.rs             # CredentialStore SPI, CredentialKey, Noop/Memory store, PairingPrompt, Secret
├── protocol/
│   ├── mod.rs
│   ├── framing.rs      # LineFramer (UTF-8 チャンク分割・LF 終端・非 JSON 破棄・LF なし EOF 破棄)
│   ├── jsonrpc.rs      # Request / Notification / Response / ResponseCorrelator
│   └── types.rs        # HelloParams, HelloResult, BuildSpec, PairBegin/PairPoll DTO
├── transport.rs        # (Slice 2) Transport / TransportFactory / Clock トレイト + TcpTransport (socket2)
└── client.rs           # (Slice 2–3) Client (Send + Sync), ClientConfig, ExecutionMode, ReconnectPolicy
```

### 最小依存クレート

- `serde`（`derive`）: DTO 直列化
- `serde_json`: JSON 符号化・`opaque data` 保持
- `socket2`（Slice 2 以降）: Linux / macOS / Windows 共通の TCP keepalive 設定

---

## 4. 公開 API 素案

```rust
use minecraft_remote_client::{
    BlockSpec, Client, ClientConfig, MemoryCredentialStore, PairingPrompt,
};

let config = ClientConfig::new("127.0.0.1", 25585)
    .with_credential_store(MemoryCredentialStore::new())
    .with_pairing_handler(|prompt: &PairingPrompt| {
        println!("Minecraft 内で実行してください: {}", prompt.command());
    });

let client = Client::connect(config)?;

client.set_block(0, 0, 0, BlockSpec::new("gold_block"))?;
client.set_block(
    1, 0, 0,
    BlockSpec::new("oak_log").with_state("axis", "z"),
)?;

let block = client.get_block(1, 0, 0)?;
println!("{} {:?}", block.block_id, block.state);

client.close()?;
```

- `BlockSpec::new("...").with_state(key, value)` は `Into<BlockStateValue>` で `bool` / `i64` / `f64` / `&str` / `String` を受理する。
- `Client` は内部状態を `Arc` で共有する `Send + Sync` ハンドルとし、複数スレッドから安全に共有可能とする（`F1-OP-10` 準拠）。

---

## 5. 検証設計

### F1 共有 fixture（全 66 case）

- **取得元**: `Naohiro2g/minecraft-remote-tooling` tag `v2400.0.0`（commit `1a6bc1a12baff31dd4ac944dad93c8018da763a8`）の `packages/protocol/test/fixtures/`
- **配置先**: `tests/fixtures/f1/` に MIT `LICENSE` および `SOURCE.md` とともに無改変コピーする。
  - v1（54 case）: `framing` (7), `hello` (12), `pairing` (12), `blocks` (12), `errors` (3), `close` (8)
  - v2（12 case）: `operations` (12)
  - 値参照用: `block-value-v22.json`
- **protocol 版の扱い**: ライブラリ本番既定は `"24.0.0"` とし、テストハーネスでは `TransportFactory`＋仮想 `Clock` を差し替えて fixture の `protocol` 値（`"23.2.1"`）をテスト設定へ注入することで全 66 case を決定論的に CI 実行する。あわせて `"24.0.0"` 専用の互換判定および `hello.result.server` テストを別途実装する。

### 実 McRemote（protocol `24.0.0`）との pulse（F3）

- Slice 4 で `examples/first_block.rs` を用意する（接続先 host/port・座標等は環境変数から受け取り、秘密・接続先をコードに埋め込まない）。
- `hello` (`24.0.0`) → 必要時ペアリング表示 → `set_block` → `get_block` 一致確認 → `close` → `PULSE_PASS` を確認する。

---

## 6. 段階実装計画

1. **Slice 1（sans-IO コア ＋ F1 取り込み）**: `version` / `block` / `error` / `auth` / `protocol` ＋ `tests/fixtures/f1/` 取り込み ＋ F1 framing (7) / blocks (12) / errors (3) 全 22 case および `24.0.0` テスト通過
2. **Slice 2（TCP 接続・hello・pairing・close）**: `transport` / `client` 基本実装 ＋ F1 v1 全 54 case 通過
3. **Slice 3（E2 タイムアウト・自動再接続・並行・`flush`）**: `receive_idle`・TCP keepalive・single-flight 再接続・`FAST`/`flush` 境界 ＋ F1 v2 全 12 case 通過（全 66 case CI PASS）
4. **Slice 4（実 McRemote `24.0.0` pulse ＋ 返却整理）**: `examples/first_block.rs`、実機 pulse 検証、同期採用理由を含む knowledge 側への報告整理
