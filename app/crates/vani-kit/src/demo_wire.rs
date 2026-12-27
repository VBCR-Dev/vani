//! Port of `macos/Sources/VaniApplyKit/DemoWire.swift`.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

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
        let _ = raw;
        todo!()
    }

    /// The value as JSON; a whole number that fits an integer is written as one.
    pub fn json(&self) -> Value {
        todo!()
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
        let _ = line;
        todo!()
    }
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
    let _ = (id, result);
    todo!()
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
        let _ = bytes;
        todo!()
    }
}
