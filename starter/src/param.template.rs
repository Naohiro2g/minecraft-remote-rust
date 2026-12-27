//! Directory-local environment adapter for `mcremote-starter`.
//!
//! Copy this file to `src/param.rs` (which is gitignored) so server host/port
//! and your build origin stay separate from reusable building code.
//! Switch servers by keeping multiple `HOST` / `PORT` pairs and commenting/uncommenting
//! with `//` (check https://mc-remote.com/ for the latest public endpoints).

#![allow(dead_code)]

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

/// Target build dimension (`"overworld"`, `"nether"`, `"end"`, or `<namespace>:<path>`).
pub const DIMENSION: &str = "overworld";

/// Session build origin `[x, y, z]` (`[200, 0, 200]` works across Python Sandbox, .NET Sandbox, and Paper + McRemote).
pub const BUILD_ORIGIN: [i64; 3] = [200, 0, 200];
