//! General-purpose Rust client library for the Minecraft Remote Protocol.
//!
//! This crate is currently at the bootstrap stage; protocol transport and
//! commands are not implemented yet.

/// The package name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::CRATE_NAME;

    #[test]
    fn crate_name_matches_contract() {
        assert_eq!(CRATE_NAME, "minecraft-remote-client");
    }
}
