//! Directory-local environment adapter for `mcremote-starter`.
//!
//! Copy this file to `src/param.rs` (which is gitignored) so server host/port
//! and your build origin stay separate from reusable building code.

#![allow(dead_code)]

/// McRemote server host (e.g., `"127.0.0.1"`, `"sb.mc-remote.com"`).
pub const HOST: &str = "127.0.0.1";

/// McRemote TCP port (Paper default: `25575`, `.NET` sandbox default: `25585`).
pub const PORT: u16 = 25575;

/// Target build dimension (`"overworld"`, `"nether"`, `"end"`, or `<namespace>:<path>`).
pub const DIMENSION: &str = "overworld";

/// Session build origin `[x, y, z]`.
pub const BUILD_ORIGIN: [i64; 3] = [0, 0, 0];
