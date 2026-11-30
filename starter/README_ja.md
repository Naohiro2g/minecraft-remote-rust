> [!NOTE]
> このディレクトリの公開ドキュメントは日本語を正本としています。詳しくは[言語方針](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md)をご覧ください。

# McRemote Rust starter

`starter/` は、**接続環境と建築コードの分離**と、**接続後にサーバーから語彙（`mc_constants.rs`）を獲得する流れ**を体験するための独立クレートです。

- **環境アダプタ（`src/param.rs`）**: 接続先ホスト・ポート・建築原点を持ちます（Git 管理外）。
- **語彙投影（`src/mc_constants.rs`）**: 初回接続でサーバーの `catalog.get` から生成します（Git 管理外）。PC グローバルキャッシュ（`$MCREMOTE_CACHE_DIR` / `$XDG_CACHE_HOME/mcremote` / `~/.cache/mcremote`）は Python クライアントと共有されます。
- **建築コード（`src/bin/with_constants.rs`）**: `&Client` だけを受け取る関数として書くことで、Paper・`.NET` 箱庭・別サーバーへそのまま持ち運べます。

## 1. 環境設定を用意する

```sh
cd starter
cp src/param.template.rs src/param.rs
```

既定では `127.0.0.1:25575`（Paper）へ繋ぎます。`.NET` 箱庭（`25585`）や別サーバーを使う場合は `src/param.rs` を編集するか、実行時に `MCREMOTE_HOST` / `MCREMOTE_PORT` で上書きしてください。

## 2. 最初の接続で `mc_constants.rs` を生成する

```sh
cargo run --bin hello
```

> [!TIP]
> [`src/bin/hello.rs`](src/bin/hello.rs) は `y_sea` や `sync_constants` を `starter` ライブラリへ切り出した最短版です。`catalog.get`・PC グローバルキャッシュ・`mc_constants.rs` 生成を 1 ファイル内で展開して読みたい場合は [`src/bin/hello2.rs`](src/bin/hello2.rs)（`cargo run --bin hello2`）を見比べてください。

初回は表示された `/mcremote pair NNN-NNN` を Minecraft / 箱庭のチャットで実行します。成功すると以下が行われます。

1. チャット送信と `(5, y_sea + 5, 5)` への `sea_lantern` 設置
2. `catalog.get` 取得（または PC グローバルキャッシュからの読み込み）
3. `src/mc_constants.rs` と `src/mc_constants.manifest.json` の生成

## 3. 定数補完を使って建築する（Python 移植版 / Rust 流の両方）

`src/mc_constants.rs` が生成されると、`with_constants.rs` をコンパイル・補完できるようになります（IDE で `rust-analyzer` を再読み込みすると `block::` の補完と state の doc comment が見えます）。

```sh
cargo run --bin with_constants
```

`src/bin/with_constants.rs` には同じ `&Client` を受け取る 2 つの書き方を並べてあります。

- **`build_like_python`**: Python の `for` ループや `set_block(x, y, z, block::GOLD_BLOCK)` をそのまま写せる最短移植スタイル
- **`build_idiomatic_rust`**: 座標テーブル定数、`BlockSpec::with_state`、`set_block_fast` + `flush()` を使う Rust らしいスタイル

## 設置座標と後片付け

- `hello`: `(5, y_sea + 5, 5)` に `minecraft:sea_lantern`
- `with_constants`: `(6, y_base, 5)` に `gold_block`、`(7, y_base, 5)` に `grass_block[snowy=true]`、`(6..9, y_base, 7)` に `diamond_block`、`(10, y_base..=y_base+2, 5)` に柱
- 試用後に元のブロックへ戻したい場合は、対象座標を `"air"` 等へ置き換えるかテストワールドのバックアップを使ってください。

## Jupyter Notebook で 1 セルずつ試す

VS Code の Jupyter 拡張やブラウザの JupyterLab 上で `evcxr_jupyter`（Rust カーネル）を使うと、1 度ペアリングした `mc` 接続を保ったまま 1 セルずつブロック設置を試行錯誤できます。

### 初回セットアップ（1 回だけ）

```sh
cargo install --locked evcxr_jupyter
evcxr_jupyter --install
jupyter kernelspec list   # `rust` が表示されれば OK
```

### VS Code で開く

1. VS Code に「Jupyter」（Microsoft）拡張を入れ、このディレクトリ（`starter/` またはリポジトリルート）を開きます。
2. [`notebooks/playground.ipynb`](notebooks/playground.ipynb) を開き、右上のカーネル選択で **Rust** を選びます。Jupyter は「ノートブック UI」と「実行カーネル」が分かれているため、VS Code 上では先頭に **Python 環境** が表示されますが、Rust では **Jupyter カーネル（Another Kernel → Jupyter Kernel）→ Rust** を選択してください。
3. **上から「すべて実行」はせず**、試したいセルだけを上から順に 1 つずつ実行します。

### ブラウザの JupyterLab で開く（`uv` 経由）

```sh
cd starter
uvx --from jupyterlab jupyter lab notebooks/playground.ipynb
```

> [!NOTE]
> `src/param.rs` や `src/mc_constants.rs` を更新したら、**カーネルを再起動 (Restart)** してから再実行してください（再起動後は `connect()` からやり直します）。

