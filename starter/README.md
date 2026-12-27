# McRemote Rust Starter

**🌐 Languages:** **日本語 (SSOT)** | [English](./README_L10N/README.en.md)

> [!NOTE]
> **🌐 言語方針について / Language Policy**
> 本プロジェクトは設計の一次情報（SSOT）と正本 `README.md` を日本語で維持する一方、公開ホームページ・アプリ・クライアント・翻訳版 README（`README_L10N/README.<locale>.md`）は英語を基準に多言語展開を順次進めています。方針の詳細や Issue/PR での多言語参加については [言語方針 / Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md) をご覧ください。
> *Japanese remains the Single Source of Truth (SSOT) for system design and the canonical `README.md`, while public surfaces, Apps, Clients, and localized READMEs (`README_L10N/README.<locale>.md`) are rolling out multi-language editions anchored on reviewed English. Multi-language contributions are welcome — see our [Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md).*

Rust を初めて触る方でも、**接続設定・サーバー由来定数（`mc_constants.rs`）・建築コード**を分けながら対話的に試せるスタートガイドです。

- **環境アダプタ（`src/param.rs`）**: 接続先ホスト・ポート・建築原点を持ちます（Git 管理外）。
- **語彙投影（`src/mc_constants.rs`）**: 初回接続でサーバーの `catalog.get` から生成します（Git 管理外）。PC グローバルキャッシュ（`$MCREMOTE_CACHE_DIR` / `$XDG_CACHE_HOME/mcremote` / `~/.cache/mcremote`）は Python クライアントと共有されます。
- **建築コード**: `&Client` だけを受け取る形にしておくことで、Paper・`.NET` 箱庭・別サーバーへそのまま持ち運べます。

---

## 手順 1. 環境設定を用意する（初回のみ）

最初に「どこへ繋ぐか」の設定ファイル `src/param.rs` を作成します（Windows PowerShell でも同じ `cp` が使えます）。

```sh
cd starter
cp src/param.template.rs src/param.rs
```

既定は手元の `Python箱庭`（`127.0.0.1:25525`、ペアリング不要・1台完結入門先）です。`src/param.rs` には代表的な接続先がコメント付きで並んでいるので、使いたい行のコメント（`//`）だけを外して切り替えられます（最新の公開サーバー情報は [mc-remote.com](https://mc-remote.com/) を確認してください。コマンド実行時は `MCREMOTE_HOST` / `MCREMOTE_PORT` 環境変数でも上書きできます）。

```rust
// 1. 手元の Python箱庭（ペアリング不要・1台完結入門先、既定）
pub const HOST: &str = "127.0.0.1";
pub const PORT: u16 = 25525;

// 2. 手元の .NET箱庭 LAN
// pub const HOST: &str = "127.0.0.1";
// pub const PORT: u16 = 25585;

// 3. 手元の Paper＋McRemote
// pub const HOST: &str = "127.0.0.1";
// pub const PORT: u16 = 25575;

// 4. 公開マイクラ箱庭（最新版／仮 LTS: "sb-lts.mc-remote.com", 25575）
// pub const HOST: &str = "sb.mc-remote.com";
// pub const PORT: u16 = 25575;

// 5. 公開 .NET箱庭（最新版／仮 LTS: "dotnet-sb-lts.mc-remote.com", 25586）
// pub const HOST: &str = "dotnet-sb.mc-remote.com";
// pub const PORT: u16 = 25585;
```

---

## 手順 2A. おすすめ入口: Jupyter Notebook で 1 セルずつ試す

VS Code 上の Jupyter（`evcxr_jupyter`）を使うと、Rust にまだ慣れていなくても **1 度ペアリングした `mc` 接続を保ったまま** 1 セルずつブロック設置やカタログ補完を試せます。

### 1. Rust カーネルの初回導入（PC ごとに 1 回だけ）

```sh
cargo install --locked evcxr_jupyter
evcxr_jupyter --install
jupyter kernelspec list   # `rust` が表示されれば OK
```

### 2. VS Code で開く

1. VS Code に「Jupyter」（Microsoft）拡張を入れ、このフォルダ（`starter/` またはリポジトリルート）を開きます。
2. [`notebooks/playground.ipynb`](notebooks/playground.ipynb) を開き、右上の「カーネルの選択」を押します。

#### カーネル選択で `Rust` を選ぶ

Jupyter は「ノートブック UI」と「実行カーネル」が分かれており、多くの環境では既定で Python が候補に出ます。VS Code では先頭の「Python 環境...」ではなく **`Jupyter Kernel...` → `Rust`**（`~/.cargo/bin/evcxr_jupyter`）を選択してください。

#### 上から「すべて実行 (Run All)」はしません

試したいセルだけを上から順に 1 つずつ実行してください。最初の `:dep` セルは依存クレートのコンパイルが走るため、環境や負荷によっては **30 秒〜1 分ほどかかります**（2 回目以降はすぐ終わります）。

### 3. ブラウザの JupyterLab で開く場合（`uv` 経由）

```sh
cd starter
uvx --from jupyterlab jupyter lab notebooks/playground.ipynb
```

> [!NOTE]
> `src/param.rs` や `src/mc_constants.rs` を更新したら、**カーネルを再起動 (Restart)** してから再実行してください（再起動後は `connect()` からやり直します）。

---

## 手順 2B. コマンドラインから `.rs` を実行して試す

### 1. 最初の接続で `mc_constants.rs` を生成する

```sh
cargo run --bin hello
```

> [!TIP]
> [`src/bin/hello.rs`](src/bin/hello.rs) は `y_sea` や `sync_constants` を `starter` ライブラリへ切り出した最短版です。`catalog.get`・PC グローバルキャッシュ・`mc_constants.rs` 生成を 1 ファイル内で展開して読みたい場合は [`src/bin/hello2.rs`](src/bin/hello2.rs)（`cargo run --bin hello2`）を見比べてください。

`Python箱庭`（`127.0.0.1:25525`）ではペアリング不要です。`Paper＋McRemote` や `.NET箱庭` への初回接続時は、表示された `/mcremote pair NNN-NNN` を Minecraft / 箱庭のチャットで実行します。成功するとチャット送信と `sea_lantern` 設置に続き、`src/mc_constants.rs`（`block`・`entity`・`particle`・`dimension`・`world_info::<DIM>` の 8 定数）と `src/mc_constants.manifest.json` が生成されます。

### 2. 定数補完を使って建築する（Python 移植スタイル / Rust 流）

`src/mc_constants.rs` が生成されると、`with_constants.rs` をコンパイル・補完できるようになります（IDE で `rust-analyzer` を再読み込みすると `block::` の補完と state の doc comment が見えます）。

```sh
cargo run --bin with_constants
```

[`src/bin/with_constants.rs`](src/bin/with_constants.rs) には同じ `&Client` を受け取る 2 つの書き方を並べています。

- **`build_like_python`**: Python の `for` ループや `set_block(x, y, z, block::GOLD_BLOCK)` をそのまま写せる最短移植スタイル
- **`build_idiomatic_rust`**: 座標テーブル定数、`BlockSpec::with_state`、`set_block_fast` + `flush()` を使う Rust らしいスタイル

---

## 設置座標

- `hello` / `playground`（最初）: `(5, y_sea + 5, 5)` に `minecraft:sea_lantern`
- `with_constants`: `(6, y_base, 5)` に `gold_block`、`(7, y_base, 5)` に `grass_block[snowy=true]`、`(6..9, y_base, 7)` に `diamond_block`、`(10, y_base..=y_base+2, 5)` に柱
