//! Newline-delimited UTF-8 JSON framing for direct TCP transport.

use serde::Serialize;
use serde_json::Value;

/// Incremental line-delimited JSON framer (`10-protocol/wire-format-design_ja.md` §2).
///
/// Accumulates arbitrary byte chunks, decodes complete `\n`-terminated UTF-8 JSON
/// frames, discards malformed/non-JSON lines, and keeps incomplete trailing bytes
/// until `\n` arrives (or drops them on EOF).
#[derive(Debug, Default)]
pub struct LineFramer {
    buffer: Vec<u8>,
}

impl LineFramer {
    /// Creates an empty [`LineFramer`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends `chunk` and returns all complete valid JSON frames delimited by `\n`.
    ///
    /// Non-UTF-8 or non-JSON lines (as well as blank lines) are discarded without
    /// breaking subsequent lines (`F1-FR-06`).
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        let mut start = 0;

        while let Some(rel_nl) = self.buffer[start..].iter().position(|&b| b == b'\n') {
            let nl = start + rel_nl;
            let raw_line = &self.buffer[start..nl];
            let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            start = nl + 1;

            if line.is_empty() {
                continue;
            }
            if let Ok(text) = std::str::from_utf8(line)
                && let Ok(value) = serde_json::from_str::<Value>(text)
            {
                frames.push(value);
            }
        }

        if start > 0 {
            self.buffer.drain(..start);
        }

        frames
    }

    /// Returns the currently buffered bytes that have not yet seen a `\n` terminator.
    #[must_use]
    pub fn tail(&self) -> &[u8] {
        &self.buffer
    }

    /// Discards any incomplete trailing bytes on EOF.
    ///
    /// Per `F1-CL-07` and `wire-format-design_ja.md` §3.4, a trailing JSON object
    /// without a terminating `\n` is never treated as a completed response.
    pub fn on_eof(&mut self) {
        self.buffer.clear();
    }
}

/// Serializes `value` as compact UTF-8 JSON followed by a single `\n`.
pub fn encode_json_line<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}
