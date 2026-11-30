//! Directory-local environment adapter for `mcremote-starter`.
//!
//! Copy this file to `src/param.rs` (which is gitignored) so server host/port
//! and your build origin stay separate from reusable building code.
//! Switch servers by keeping multiple `HOST` / `PORT` pairs and commenting/uncommenting
//! with `//` (check https://mc-remote.com/ for the latest public endpoints).

#![allow(dead_code)]

// 1. ローカルの Paper サーバー (既定)
pub const HOST: &str = "127.0.0.1";
pub const PORT: u16 = 25575;

// 2. ローカルの .NET 箱庭 (McRemote .NET Sandbox)
// pub const HOST: &str = "127.0.0.1";
// pub const PORT: u16 = 25585;

// 3. 公式マイクラ箱庭 (protocol 24.0.0)
// pub const HOST: &str = "sb.mc-remote.com";
// pub const PORT: u16 = 25575;

// 4. 公式 .NET 箱庭 (protocol 24.0.0)
// pub const HOST: &str = "dotnet-sb.mc-remote.com";
// pub const PORT: u16 = 25586;

/// Target build dimension (`"overworld"`, `"nether"`, `"end"`, or `<namespace>:<path>`).
pub const DIMENSION: &str = "overworld";

/// Session build origin `[x, y, z]`.
pub const BUILD_ORIGIN: [i64; 3] = [0, 0, 0];
