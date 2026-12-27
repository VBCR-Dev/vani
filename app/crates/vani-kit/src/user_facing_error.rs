//! Ports `UserFacingError.swift`: an error as the plain words a banner or alert shows.

use std::error::Error;

/// A plain-language error ready for user-facing banners and alerts, with an optional
/// bounded technical detail string for expandable diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserFacingError {
    pub message: String,
    pub technical_detail: Option<String>,
    pub can_retry: bool,
    pub recovery_hint: Option<String>,
}

impl UserFacingError {
    pub const MAX_MESSAGE_LENGTH: usize = 240;
    pub const MAX_TECHNICAL_DETAIL_LENGTH: usize = 300;

    /// The message and detail go through `DemoMode::shown`, the detail through `sanitize_detail`, and a
    /// blank hint is none.
    pub fn new(
        _message: &str,
        _technical_detail: Option<&str>,
        _can_retry: bool,
        _recovery_hint: Option<&str>,
    ) -> UserFacingError {
        todo!()
    }

    /// Strips control characters, collapses whitespace/newlines to single spaces, and
    /// bounds the result to `max_length` characters so raw CLI stderr or OS errors
    /// cannot break macOS window layouts.
    pub fn sanitize_detail(_raw: Option<&str>, _max_length: usize) -> Option<String> {
        todo!()
    }
}

// UserFacingErrorMapper: its members are this module's free functions and constants.

pub const DEFAULT_FALLBACK: &str = "Something went wrong. Try again.";

/// Centralized mapper converting VaniApplyKit and Foundation/Cocoa errors into
/// plain-language `UserFacingError` values with bounded technical details.
///
/// An `anyhow::Error` is passed as `error.as_ref()`. A wrapped error is looked for along `source()`, so a
/// context added on the way does not hide a type the mapper knows. `std::io::Error` stands for Swift's
/// `CocoaError` and POSIX errors, `serde_json::Error` for its `DecodingError`.
pub fn map(_error: &(dyn Error + 'static), _fallback: &str) -> UserFacingError {
    todo!()
}

/// Convenience helper returning only the plain-language message.
pub fn message(error: &(dyn Error + 'static), fallback: &str) -> String {
    map(error, fallback).message
}
