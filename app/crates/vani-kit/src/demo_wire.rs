//! Port of `macos/Sources/VaniApplyKit/DemoWire.swift`.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Value, json};

use crate::bank_validator::prefix_characters;
use crate::wire::whole_numbers;

/// A JSON value as the control protocol carries it.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum DemoValue {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<DemoValue>),
    Object(BTreeMap<String, DemoValue>),
}

impl DemoValue {
    /// None when a number in it is not finite.
    pub fn new(raw: &Value) -> Option<Self> {
        Some(match raw {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(n.as_f64().filter(|n| n.is_finite())?),
            Value::String(s) => Self::String(s.clone()),
            Value::Array(a) => Self::Array(a.iter().map(Self::new).collect::<Option<_>>()?),
            Value::Object(o) => Self::Object(
                o.iter()
                    .map(|(k, v)| Some((k.clone(), Self::new(v)?)))
                    .collect::<Option<_>>()?,
            ),
        })
    }

    /// The value as JSON; a whole number that fits an integer is written as one.
    pub fn json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => (*b).into(),
            Self::Number(n) => whole_numbers(&(*n).into()).into_owned(),
            Self::String(s) => s.as_str().into(),
            Self::Array(a) => a.iter().map(Self::json).collect(),
            Self::Object(o) => o.iter().map(|(k, v)| (k.clone(), v.json())).collect(),
        }
    }

    pub fn string(&self) -> Option<&str> {
        if let Self::String(s) = self {
            Some(s)
        } else {
            None
        }
    }

    pub fn bool(&self) -> Option<bool> {
        if let Self::Bool(b) = self {
            Some(*b)
        } else {
            None
        }
    }

    pub fn number(&self) -> Option<f64> {
        if let Self::Number(n) = self {
            Some(*n)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DemoCode {
    BadRequest,
    UnknownOp,
    UnknownSurface,
    UnknownControl,
    BadValue,
    NotAvailable,
    Timeout,
    Busy,
    Io,
    Recorder,
    Internal,
}

impl DemoCode {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::UnknownOp => "unknown_op",
            Self::UnknownSurface => "unknown_surface",
            Self::UnknownControl => "unknown_control",
            Self::BadValue => "bad_value",
            Self::NotAvailable => "not_available",
            Self::Timeout => "timeout",
            Self::Busy => "busy",
            Self::Io => "io",
            Self::Recorder => "recorder",
            Self::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoFailure {
    pub code: DemoCode,
    pub message: String,
}

impl DemoFailure {
    pub fn new(code: DemoCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for DemoFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.raw_value(), self.message)
    }
}

impl std::error::Error for DemoFailure {}

#[derive(Debug, Clone, PartialEq)]
pub struct DemoRequest {
    /// Echoed as sent: a number or a string; null when the line had none that could be read.
    pub id: DemoValue,
    pub op: String,
    pub args: BTreeMap<String, DemoValue>,
}

impl DemoRequest {
    pub const MAX_LINE_BYTES: usize = 64 * 1024;

    pub fn new(id: DemoValue, op: impl Into<String>, args: BTreeMap<String, DemoValue>) -> Self {
        Self {
            id,
            op: op.into(),
            args,
        }
    }

    /// One request line. The id is kept in a failure when it could be read, so the caller can match the error.
    pub fn parse(line: &[u8]) -> Result<DemoRequest, DemoBadLine> {
        let bad = |message: &str, id: DemoValue| Err(DemoBadLine::new(message, id));
        if line.len() > Self::MAX_LINE_BYTES {
            return Err(DemoBadLine::new(too_long(), DemoValue::Null));
        }
        let raw = serde_json::from_slice(line).ok();
        let Some(DemoValue::Object(mut o)) = raw.as_ref().and_then(DemoValue::new) else {
            return bad("the line is not a JSON object", DemoValue::Null);
        };
        let id = match o.remove("id").unwrap_or_default() {
            DemoValue::String(s) if s.len() > 128 => None,
            id @ (DemoValue::Null | DemoValue::Number(_) | DemoValue::String(_)) => Some(id),
            _ => None,
        };
        let Some(id) = id else {
            return bad("id must be a number or a short string", DemoValue::Null);
        };
        if let Some(extra) = o.keys().find(|k| !matches!(k.as_str(), "op" | "args")) {
            return bad(
                &format!("unknown field {}", prefix_characters(extra, 40)),
                id,
            );
        }
        let Some(DemoValue::String(op)) = o
            .remove("op")
            .filter(|op| op.string().is_some_and(|s| (1..=64).contains(&s.len())))
        else {
            return bad("op is missing", id);
        };
        match o.remove("args").unwrap_or_default() {
            DemoValue::Null => Ok(DemoRequest::new(id, op, BTreeMap::new())),
            DemoValue::Object(args) => Ok(DemoRequest::new(id, op, args)),
            _ => bad("args must be an object", id),
        }
    }
}

/// Why a line past the limit is refused, by the parser and by the reader that never kept it.
pub(crate) fn too_long() -> String {
    format!(
        "the line is longer than {} bytes",
        DemoRequest::MAX_LINE_BYTES
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct DemoBadLine {
    pub message: String,
    pub id: DemoValue,
}

impl DemoBadLine {
    pub(crate) fn new(message: impl Into<String>, id: DemoValue) -> Self {
        Self {
            message: message.into(),
            id,
        }
    }
}

impl fmt::Display for DemoBadLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DemoBadLine {}

/// One reply line, newline included, its keys sorted (Swift's `DemoReply.line`).
pub fn line(id: &DemoValue, result: &Result<DemoValue, DemoFailure>) -> Vec<u8> {
    // Written in key order.
    let reply = match result {
        Ok(v) => json!({ "id": id.json(), "ok": true, "result": v.json() }),
        Err(f) => {
            json!({ "code": f.code.raw_value(), "error": f.message, "id": id.json(), "ok": false })
        }
    };
    let mut line = reply.to_string().into_bytes();
    line.push(b'\n');
    line
}

/// Splits a byte stream into lines without ever holding more than one line's limit.
#[derive(Debug)]
pub(crate) struct DemoLineReader {
    pub(crate) limit: usize,
    buffer: Vec<u8>,
    skipping: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DemoLineReaderItem {
    Line(Vec<u8>),
    TooLong,
}

impl DemoLineReader {
    /// `limit` is `DemoRequest::MAX_LINE_BYTES` for the socket.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            buffer: Vec::new(),
            skipping: false,
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<DemoLineReaderItem> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while let Some(nl) = rest.iter().position(|&b| b == b'\n') {
            self.take(&rest[..nl], &mut out);
            let mut line = std::mem::take(&mut self.buffer);
            if !std::mem::take(&mut self.skipping) {
                line.pop_if(|b| *b == b'\r');
                if !line.is_empty() {
                    out.push(DemoLineReaderItem::Line(line));
                }
            }
            rest = &rest[nl + 1..];
        }
        self.take(rest, &mut out);
        out
    }

    fn take(&mut self, part: &[u8], out: &mut Vec<DemoLineReaderItem>) {
        if self.skipping {
            return;
        }
        if self.buffer.len() + part.len() > self.limit {
            out.push(DemoLineReaderItem::TooLong);
            self.skipping = true;
            self.buffer = Vec::new();
        } else {
            self.buffer.extend_from_slice(part);
        }
    }
}

#[cfg(test)]
mod tests;
