//! Ports `NativeMessaging.swift`: how a message is framed on the browser's pipe.

// Chrome native messaging framing: each message is a 32-bit length in native
// byte order (little-endian on Apple silicon and Intel) followed by that many
// bytes of UTF-8 JSON. Chrome refuses a host-to-extension message over 1 MB.

use std::fmt;
use std::io::Read;
use std::ops::Range;

use serde_json::{Map, Value};

/// Chrome's limit for one message from the host.
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// Our limit for one message from the extension.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;
/// When reply body exceeds this, chunking is used to stay safely under Chrome's 1 MB limit.
pub const CHUNK_THRESHOLD: usize = 750_000;
pub const CHUNK_SIZE: usize = 500_000;

/// Room kept for the reply envelope (rev, indexes, totals) around a chunk's JSON string.
pub(crate) const CHUNK_ENVELOPE_HEADROOM: usize = 4096;

/// The one owner of chunk boundaries: `get` reports `chunk_ranges().len()` and `getChunk` i
/// slices `chunk_ranges()[i]`, so the two cannot disagree. A chunk never splits a UTF-8
/// scalar (each decodes to exactly its bytes), holds at most `CHUNK_SIZE` raw bytes, and its
/// JSON-string form fits `MAX_REPLY_BYTES` with `CHUNK_ENVELOPE_HEADROOM` to spare, even when every
/// byte is one that escapes. Always at least one range; the ranges tile `0..data.len()`.
pub fn chunk_ranges(_data: &[u8]) -> Vec<Range<usize>> {
    todo!()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeMessagingReadError {
    Truncated,
    TooLarge(usize),
}

impl fmt::Display for NativeMessagingReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => {
                f.write_str("The browser connection closed before the message finished.")
            }
            Self::TooLarge(bytes) => write!(
                f,
                "The browser sent a message larger than the limit ({bytes} bytes)."
            ),
        }
    }
}

impl std::error::Error for NativeMessagingReadError {}

/// Read one framed message; `None` at a clean end of input.
/// A read that fails is the `std::io::Error`; everything else is a `NativeMessagingReadError`.
pub fn read_message(_h: &mut impl Read) -> anyhow::Result<Option<Vec<u8>>> {
    todo!()
}

pub fn frame(_payload: &[u8]) -> Vec<u8> {
    todo!()
}

/// Encode a reply, replacing one that would exceed Chrome's limit with an error. `op` is the
/// request's op, when the caller knows it: the error names it and gives advice that fits it.
/// The error carries only the op (when it is a plain identifier) and byte counts, never any of
/// the reply's content.
pub fn encode_reply(_reply: &Map<String, Value>, _op: Option<&str>) -> Vec<u8> {
    todo!()
}

/// The one path from a framed request to its framed reply, shared by the host loop and its tests:
/// the request's op is read here so an oversized reply is worded for it. `handle` receives the
/// parsed JSON and is not called for a request that is not JSON.
/// A bare top-level number, string, boolean or null is not JSON here: `JSONSerialization` refuses it.
pub fn reply_frame(_request: &[u8], _handle: impl FnOnce(&Value) -> Map<String, Value>) -> Vec<u8> {
    todo!()
}
