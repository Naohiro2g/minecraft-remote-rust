//! Protocol SemVer parsing and compatibility checks.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Default protocol version string targeted by this client library.
pub const PROTOCOL_VERSION: &str = "24.0.0";

/// Parsed default protocol version targeted by this client library.
pub const PROTOCOL_SEMVER: ProtocolVersion = ProtocolVersion::new(24, 0, 0);

/// Error returned when parsing a protocol SemVer string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseVersionError {
    input: String,
}

impl ParseVersionError {
    fn new(input: impl Into<String>) -> Self {
        Self {
            input: input.into(),
        }
    }
}

impl fmt::Display for ParseVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid protocol version {:?}: expected major.minor.patch",
            self.input
        )
    }
}

impl std::error::Error for ParseVersionError {}

/// Three-part protocol semantic version (`major.minor.patch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolVersion {
    /// Major protocol version (breaking changes).
    pub major: u64,
    /// Minor protocol version (backward-compatible additions).
    pub minor: u64,
    /// Patch protocol version (fixes).
    pub patch: u64,
}

impl ProtocolVersion {
    /// Creates a new [`ProtocolVersion`].
    #[must_use]
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Returns `true` when `server` satisfies the client's required version.
    ///
    /// Per `10-protocol/versioning-design_ja.md` §8.2:
    /// - `server.major == self.major`
    /// - `server.minor >= self.minor`
    /// - `patch` is ignored.
    #[must_use]
    pub const fn is_compatible_with_server(&self, server: Self) -> bool {
        server.major == self.major && server.minor >= self.minor
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for ProtocolVersion {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split('.');
        let (Some(maj), Some(min), Some(pat), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ParseVersionError::new(s));
        };

        let major = parse_numeric_part(maj).ok_or_else(|| ParseVersionError::new(s))?;
        let minor = parse_numeric_part(min).ok_or_else(|| ParseVersionError::new(s))?;
        let patch = parse_numeric_part(pat).ok_or_else(|| ParseVersionError::new(s))?;
        Ok(Self::new(major, minor, patch))
    }
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u64>().ok()
}

impl Serialize for ProtocolVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ProtocolVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}
