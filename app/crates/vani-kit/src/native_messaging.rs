//! Ports `NativeMessaging.swift`: how a message is framed on the browser's pipe.

// Chrome native messaging framing: each message is a 32-bit length in native
// byte order (little-endian on Apple silicon and Intel) followed by that many
// bytes of UTF-8 JSON. Chrome refuses a host-to-extension message over 1 MB.

use std::fmt;
use std::io::Read;
use std::ops::Range;

use serde_json::{Map, Value};

use crate::wire::without_byte_order_mark;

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
pub fn chunk_ranges(data: &[u8]) -> Vec<Range<usize>> {
    let budget = MAX_REPLY_BYTES - CHUNK_ENVELOPE_HEADROOM;
    let mut ranges = Vec::new();
    let (mut start, mut cost, mut i) = (0, 0, 0);
    while i < data.len() {
        // One scalar: a lead byte plus its continuation bytes (0b10xxxxxx).
        let mut end = i + 1;
        while end < data.len() && data[end] & 0xC0 == 0x80 {
            end += 1;
        }
        let scalar_cost = if end - i == 1 {
            escaped_cost(data[i])
        } else {
            end - i
        };
        if i > start && (end - start > CHUNK_SIZE || cost + scalar_cost > budget) {
            ranges.push(start..i);
            start = i;
            cost = 0;
        }
        cost += scalar_cost;
        i = end;
    }
    ranges.push(start..data.len());
    ranges
}

/// Bytes a UTF-8 byte costs once its chunk is written as a JSON string: quote, backslash and
/// slash become two, control characters at most six; everything else is itself.
fn escaped_cost(b: u8) -> usize {
    match b {
        b'"' | b'\\' | b'/' => 2,
        0..=0x1F => 6,
        _ => 1,
    }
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
pub fn read_message(h: &mut impl Read) -> anyhow::Result<Option<Vec<u8>>> {
    let Some(head) = read_exactly(h, 4, true)? else {
        return Ok(None);
    };
    // `read_exactly` returned 4 bytes.
    let n = head
        .iter()
        .rev()
        .fold(0usize, |n, b| n << 8 | usize::from(*b));
    if n > MAX_REQUEST_BYTES {
        // Drain it so the stream stays in step, then refuse.
        let mut buf = vec![0; 64 * 1024];
        let mut left = n;
        while left > 0 {
            let want = left.min(buf.len());
            let got = read_some(h, &mut buf[..want])?;
            if got == 0 {
                return Err(NativeMessagingReadError::Truncated.into());
            }
            left -= got;
        }
        return Err(NativeMessagingReadError::TooLarge(n).into());
    }
    read_exactly(h, n, false)
}

/// One read, tried again when a signal cut it short; 0 at the end of the input.
fn read_some(h: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match h.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

fn read_exactly(h: &mut impl Read, n: usize, allow_eof: bool) -> anyhow::Result<Option<Vec<u8>>> {
    let mut out = vec![0; n];
    let mut have = 0;
    while have < n {
        let got = read_some(h, &mut out[have..])?;
        if got == 0 {
            if have == 0 && allow_eof {
                return Ok(None);
            }
            return Err(NativeMessagingReadError::Truncated.into());
        }
        have += got;
    }
    Ok(Some(out))
}

/// Every caller's payload is a reply under `MAX_REPLY_BYTES` or a request, far below 4 GiB.
pub fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Encode a reply, replacing one that would exceed Chrome's limit with an error. `op` is the
/// request's op, when the caller knows it: the error names it and gives advice that fits it.
/// The error carries only the op (when it is a plain identifier) and byte counts, never any of
/// the reply's content.
pub fn encode_reply(reply: &Map<String, Value>, op: Option<&str>) -> Vec<u8> {
    let body = match serde_json::to_vec(reply) {
        Ok(d) if d.len() <= MAX_REPLY_BYTES => d,
        Ok(d) => error_body(&oversized(op, d.len())),
        Err(_) => error_body("reply encoding failed"),
    };
    frame(&body)
}

/// The one path from a framed request to its framed reply, shared by the host loop and its tests:
/// the request's op is read here so an oversized reply is worded for it. `handle` receives the
/// parsed JSON and is not called for a request that is not JSON.
/// A bare top-level number, string, boolean or null is not JSON here: `JSONSerialization` refuses it.
pub fn reply_frame(request: &[u8], handle: impl FnOnce(&Value) -> Map<String, Value>) -> Vec<u8> {
    match serde_json::from_slice::<Value>(without_byte_order_mark(request)) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => {
            encode_reply(&handle(&v), v.get("op").and_then(Value::as_str))
        }
        _ => frame(&error_body("request is not JSON")),
    }
}

fn error_body(message: &str) -> Vec<u8> {
    serde_json::json!({ "error": message })
        .to_string()
        .into_bytes()
}

/// An op is echoed only when it is a short plain identifier: it comes from the request.
fn plain_op(op: Option<&str>) -> Option<&str> {
    op.filter(|o| (1..=32).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn oversized(op: Option<&str>, bytes: usize) -> String {
    let (what, advice) = match plain_op(op) {
        Some("get") => ("the saved answers", "delete some answers"),
        Some("resumeGet" | "resumeInfo" | "resumePut" | "resumeOpenData" | "resumeUseRecent") => {
            ("the stored resume", "use a smaller resume file")
        }
        Some("coverGet" | "coverInfo") => {
            ("the stored cover letter", "use a smaller cover letter file")
        }
        Some(known) if known.starts_with("job") => {
            ("the job data", "narrow the request to fewer jobs")
        }
        Some("draft") => ("the drafted answer", "ask for a shorter draft"),
        Some(other) => (&*format!("the {other} reply"), "narrow the request"),
        None => ("the reply", "narrow the request"),
    };
    format!(
        "{what} is {bytes} bytes, over Chrome's {MAX_REPLY_BYTES}-byte limit for one message; {advice}"
    )
}

#[cfg(test)]
mod tests;
