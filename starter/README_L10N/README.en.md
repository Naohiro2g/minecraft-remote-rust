# McRemote Rust Starter

**🌐 Languages:** [日本語 (SSOT)](../README.md) | **English**

> [!NOTE]
> **🌐 Language Policy**
> This starter maintains its canonical [README.md](../README.md) in Japanese as the Single Source of Truth (SSOT) for system design, while localized README editions (`README_L10N/README.<locale>.md`) are rolling out anchored on reviewed English. Multi-language contributions in Issues and Pull Requests are always welcome — see our [Language Policy](https://github.com/Naohiro2g/mc-remote-knowledge/blob/main/LANGUAGE_POLICY.md) for details.

A standalone starter package designed so even Rust newcomers can interactively explore mc-remote while keeping **connection settings, server-derived constants (`mc_constants.rs`), and building code** cleanly separated.

- **Environment adapter (`src/param.rs`)**: Holds server host, port, and build origin (gitignored).
- **Vocabulary projection (`src/mc_constants.rs`)**: Generated from live server `catalog.get` after your first authenticated connection (gitignored). Shares the PC-global cache (`$MCREMOTE_CACHE_DIR` / `$XDG_CACHE_HOME/mcremote` / `~/.cache/mcremote`) with the Python Client.
- **Building code**: Functions accepting only `&Client` run unchanged across Paper, the `.NET` Sandbox, or another server/origin.

---

## Step 1. Prepare Environment Settings (First Time Only)

Create your local `src/param.rs` (works with `cp` in bash, macOS Terminal, or Windows PowerShell):

```sh
cd starter
cp src/param.template.rs src/param.rs
```

The template defaults to the Local Python Sandbox (`127.0.0.1:25525`, no pairing required, single-machine intro target) and includes commented-out presets in `src/param.rs` so you can switch targets just by commenting/uncommenting with `//` (check [mc-remote.com](https://mc-remote.com/) for the latest public endpoints; CLI runs can also override via `MCREMOTE_HOST` / `MCREMOTE_PORT`).

```rust
// 1. Local Python Sandbox (no pairing required, single-machine intro target, default)
pub const HOST: &str = "127.0.0.1";
pub const PORT: u16 = 25525;

// 2. Local .NET Sandbox LAN
// pub const HOST: &str = "127.0.0.1";
// pub const PORT: u16 = 25585;

// 3. Local Paper + McRemote
// pub const HOST: &str = "127.0.0.1";
// pub const PORT: u16 = 25575;

// 4. Public Minecraft Sandbox (Latest; provisional LTS: "sb-lts.mc-remote.com", 25575)
// pub const HOST: &str = "sb.mc-remote.com";
// pub const PORT: u16 = 25575;

// 5. Public .NET Sandbox (Latest; provisional LTS: "dotnet-sb-lts.mc-remote.com", 25586)
// pub const HOST: &str = "dotnet-sb.mc-remote.com";
// pub const PORT: u16 = 25585;
```

---

## Step 2A. Recommended Path: Explore Cell-by-Cell in Jupyter Notebook

Using Jupyter in VS Code (`evcxr_jupyter`), you can try block placement and catalog completion interactively cell-by-cell **while keeping a single paired `mc` connection alive**.

### 1. One-Time Rust Kernel Installation (Once per Machine)

```sh
cargo install --locked evcxr_jupyter
evcxr_jupyter --install
jupyter kernelspec list   # Confirm `rust` appears
```

### 2. Open in VS Code

1. Install Microsoft's **Jupyter** extension in VS Code and open `starter/` (or the repository root).
2. Open [`notebooks/playground.ipynb`](../notebooks/playground.ipynb) and click "Select Kernel" in the top-right.

#### Choose `Rust` in Select Kernel

Jupyter separates the notebook UI from the execution kernel, so most environments list Python options first. In VS Code, do not select "Python Environments..."; choose **`Jupyter Kernel...` → `Rust`** (`~/.cargo/bin/evcxr_jupyter`).

#### Do NOT Click "Run All" From Top to Bottom

Run only the cells you want one at a time in order. The first `:dep` cell compiles crate dependencies and typically takes **30 seconds to ~1 minute** depending on machine load (subsequent runs are much faster).

### 3. Opening in Browser JupyterLab (via `uv`)

```sh
cd starter
uvx --from jupyterlab jupyter lab notebooks/playground.ipynb
```

> [!NOTE]
> Whenever you edit `src/param.rs` or regenerate `src/mc_constants.rs`, **Restart the kernel** and re-connect before continuing.

---

## Step 2B. Run `.rs` Binaries From the Command Line

### 1. First Connection & Generate `mc_constants.rs`

```sh
cargo run --bin hello
```

> [!TIP]
> [`src/bin/hello.rs`](../src/bin/hello.rs) is the minimal version delegating `y_sea` and `sync_constants` to `starter/src/lib.rs`. See [`src/bin/hello2.rs`](../src/bin/hello2.rs) (`cargo run --bin hello2`) if you want to read the full cache/codegen flow expanded in one file.

No pairing is needed for the Local Python Sandbox (`127.0.0.1:25525`). On first connection to Paper + McRemote or a .NET Sandbox, execute the printed `/mcremote pair NNN-NNN` command in Minecraft or Sandbox chat. Once connected, it posts a chat message, places a `sea_lantern`, and writes `src/mc_constants.rs` (`block`, `entity`, `particle`, `dimension`, and per-dimension `world_info::<DIM>` with 8 constants) + `src/mc_constants.manifest.json`.

### 2. Build With Generated Constant Completion (Python-Port & Idiomatic Rust)

Once `src/mc_constants.rs` exists, `with_constants.rs` compiles and provides full IDE completion and hover docs via `rust-analyzer` (reload window/project if needed):

```sh
cargo run --bin with_constants
```

[`src/bin/with_constants.rs`](../src/bin/with_constants.rs) shows two styles side-by-side over the same `&Client`:

- **`build_like_python`**: Shortest line-by-line port of Python `for` loops and `set_block(..., block::GOLD_BLOCK)`.
- **`build_idiomatic_rust`**: Offset slice tables, structured `BlockSpec::with_state`, and `set_block_fast` + `flush()`.

---

## Placed Block Coordinates

- `hello` / `playground` (initial): `minecraft:sea_lantern` at `(5, y_sea + 5, 5)`
- `with_constants`: `gold_block` at `(6, y_base, 5)`, `grass_block[snowy=true]` at `(7, y_base, 5)`, `diamond_block` at `(6..9, y_base, 7)`, and a pillar at `(10, y_base..=y_base+2, 5)`

---

*NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. Minecraft is a trademark of Mojang Synergies AB.*
