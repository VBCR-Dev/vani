//! Ports `UserFacingError.swift`: an error as the plain words a banner or alert shows.

use std::error::Error;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

use crate::bank_validator::BankError;
use crate::cover_store::CoverStoreFailure;
use crate::demo_mode::DemoMode;
use crate::draft_settings::DraftSettingsLoadError;
use crate::editing::EditError;
use crate::native_messaging::NativeMessagingReadError;
use crate::resume_preview_file::ResumePreviewFileFailure;
use crate::resume_store::ResumeStoreFailure;
use crate::resume_studio::ResumeFailure;
use crate::schedule_toggle::ScheduleToggleFault;
use crate::sqlite_bank_store::SQLiteBankStoreStoreError;
use crate::vani_process::VaniCallCancelled;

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
        message: &str,
        technical_detail: Option<&str>,
        can_retry: bool,
        recovery_hint: Option<&str>,
    ) -> UserFacingError {
        let shown = |text: &str| match crate::demo_mode::root() {
            Some(demo) => {
                let home = crate::app_group::home_directory();
                DemoMode::shown(text, Some(demo), &home.to_string_lossy())
            }
            None => text.to_owned(),
        };
        let detail = technical_detail.map(shown);
        UserFacingError {
            message: shown(message),
            technical_detail: Self::sanitize_detail(
                detail.as_deref(),
                Self::MAX_TECHNICAL_DETAIL_LENGTH,
            ),
            can_retry,
            recovery_hint: recovery_hint
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned),
        }
    }

    /// Strips control characters, collapses whitespace/newlines to single spaces, and
    /// bounds the result to `max_length` characters so raw CLI stderr or OS errors
    /// cannot break the app's window layouts.
    pub fn sanitize_detail(raw: Option<&str>, max_length: usize) -> Option<String> {
        use GeneralCategory::{Control, Format, LineSeparator, ParagraphSeparator};
        let mut out = String::new();
        for c in raw?.chars() {
            let blank = c == ' '
                || matches!(
                    c.general_category(),
                    Control | Format | LineSeparator | ParagraphSeparator
                );
            if !blank {
                out.push(c);
            } else if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        let cut: String = out.trim().graphemes(true).take(max_length).collect();
        (!cut.is_empty()).then_some(cut)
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
pub fn map(error: &(dyn Error + 'static), fallback: &str) -> UserFacingError {
    let mut next = Some(error);
    while let Some(e) = next {
        if let Some(mapped) = map_known(e, fallback) {
            return mapped;
        }
        next = e.source();
    }
    map_fallback_error(error, fallback)
}

/// Convenience helper returning only the plain-language message.
pub fn message(error: &(dyn Error + 'static), fallback: &str) -> String {
    map(error, fallback).message
}

fn map_known(error: &(dyn Error + 'static), fallback: &str) -> Option<UserFacingError> {
    if let Some(e) = error.downcast_ref::<BankError>() {
        return Some(map_bank_error(e, fallback));
    }
    if let Some(e) = error.downcast_ref::<EditError>() {
        return Some(map_edit_error(e));
    }
    if let Some(e) = error.downcast_ref::<ResumeFailure>() {
        return Some(map_resume_failure(e));
    }
    if let Some(e) = error.downcast_ref::<ResumePreviewFileFailure>() {
        return Some(UserFacingError::new(
            &sentence(&e.message, "The resume preview could not be loaded."),
            Some(&e.message),
            true,
            Some("Render the preview again."),
        ));
    }
    if let Some(e) = error.downcast_ref::<ScheduleToggleFault>() {
        return Some(map_schedule_fault(e));
    }
    if let Some(e) = error.downcast_ref::<NativeMessagingReadError>() {
        return Some(map_native_read_error(*e));
    }
    if let Some(e) = error.downcast_ref::<DraftSettingsLoadError>() {
        return Some(UserFacingError::new(
            &e.to_string(),
            Some(&e.reason),
            false,
            Some("Open Settings and save your draft settings again."),
        ));
    }
    if let Some(e) = error.downcast_ref::<SQLiteBankStoreStoreError>() {
        return Some(map_sqlite_store_error(e));
    }
    if let Some(e) = error.downcast_ref::<ResumeStoreFailure>() {
        return Some(map_store_failure(
            &e.code,
            &e.message,
            "Could not access saved resumes.",
        ));
    }
    if let Some(e) = error.downcast_ref::<CoverStoreFailure>() {
        let fallback = "Could not access saved cover letters.";
        return Some(map_store_failure(&e.code, &e.message, fallback));
    }
    if error.is::<VaniCallCancelled>() {
        return Some(UserFacingError::new(
            "The operation was cancelled.",
            None,
            true,
            None,
        ));
    }
    if let Some(e) = error.downcast_ref::<serde_json::Error>() {
        // serde's message can quote the value it found, which may be a secret: the detail says only
        // what kind of mismatch and where.
        let detail = format!(
            "{:?} at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        );
        return Some(UserFacingError::new(
            "Vani returned data in an unexpected format.",
            Some(&detail),
            true,
            None,
        ));
    }
    error.downcast_ref::<std::io::Error>().map(map_io_error)
}

// MARK: - Specific mappers

fn map_bank_error(error: &BankError, fallback: &str) -> UserFacingError {
    const NON_RETRYABLE_CODES: [&str; 8] = [
        "bad_request",
        "invalid",
        "refused",
        "secret",
        "too_large",
        "unsupported",
        "config",
        "settings",
    ];
    const RETRYABLE_CODES: [&str; 7] = [
        "busy",
        "timeout",
        "stale",
        "no_reply",
        "unreadable_reply",
        "provider",
        "unavailable",
    ];
    // Text that classifies nothing as transient gets no Retry.
    const TRANSIENT_TEXT: [&str; 6] = [
        "no reply",
        "timed out",
        "timeout",
        "busy",
        "locked",
        "temporarily unavailable",
    ];

    let raw = error.description.trim();
    let long = raw.graphemes(true).count() > UserFacingError::MAX_MESSAGE_LENGTH;
    let message =
        match UserFacingError::sanitize_detail(Some(raw), UserFacingError::MAX_MESSAGE_LENGTH) {
            Some(bounded) if long => format!("{bounded}…"),
            Some(bounded) => bounded,
            None => fallback.to_owned(),
        };
    let lower = raw.to_lowercase();
    let code = error.code.as_deref().map(str::to_lowercase);

    let can_retry = match code.as_deref() {
        Some(c) if NON_RETRYABLE_CODES.contains(&c) => false,
        Some(c) if RETRYABLE_CODES.contains(&c) => true,
        _ => TRANSIENT_TEXT.iter().any(|t| lower.contains(t)),
    };

    let hint =
        if lower.contains("busy") || lower.contains("lock") || code.as_deref() == Some("busy") {
            Some("Wait a moment for the other operation to finish, then try again.")
        } else if lower.contains("binary is missing") {
            Some("Check your Vani installation and Settings paths.")
        } else if lower.contains("rebuild the app") {
            Some("Update Vani Apply to match the installed Vani CLI version.")
        } else {
            None
        };

    let detail = match error.code.as_deref() {
        Some(code) if !code.is_empty() => Some(format!("{code}: {raw}")),
        _ => long.then(|| raw.to_owned()),
    };
    UserFacingError::new(&message, detail.as_deref(), can_retry, hint)
}

fn map_edit_error(error: &EditError) -> UserFacingError {
    let hint = match error {
        EditError::EmptyQuestion => "Enter the question text before saving.",
        EditError::EmptyAnswer => "Enter an answer value before saving.",
        EditError::Secret => {
            "Keep passwords, government IDs, and payment details out of the answer bank."
        }
        EditError::TooLong => "Shorten the answer text or reduce the number of choices.",
        EditError::Duplicate(_) => "Find and edit the existing answer in the Answers tab.",
        EditError::Full => "Delete unused answers to make room for new ones.",
    };
    UserFacingError::new(&error.to_string(), None, false, Some(hint))
}

fn map_store_failure(code: &str, message: &str, fallback: &str) -> UserFacingError {
    let retryable = code != "bad_request" && code != "too_large";
    let detail = format!("{code}: {message}");
    UserFacingError::new(&sentence(message, fallback), Some(&detail), retryable, None)
}

fn map_resume_failure(failure: &ResumeFailure) -> UserFacingError {
    let clean = UserFacingError::sanitize_detail(
        Some(&failure.message),
        UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH,
    )
    .unwrap_or_default();
    let clean = clean.as_str();
    // A failure that already cost money never offers Retry, whatever its code.
    let unpaid = failure.cost.is_none();
    let (message, can_retry, hint) = match failure.code.as_str() {
        "cancelled" if unpaid => ("The resume step was cancelled.".to_owned(), true, None),
        "cancelled" => ("Stopped after the model responded.".to_owned(), false, None),
        "bad_request" if clean.is_empty() => (
            "Vani did not accept the resume request.".to_owned(),
            false,
            None,
        ),
        "bad_request" => (
            format!("Vani did not accept the resume request: {clean}"),
            false,
            None,
        ),
        "unknown_key" => (
            "Vani no longer has this posting in its ledger.".to_owned(),
            false,
            Some("Refresh the Jobs list and try again."),
        ),
        "no_llm" | "no_model" => (
            "No language model is configured for Resume Studio.".to_owned(),
            false,
            Some("Check your model settings in Settings."),
        ),
        "no_key" => (
            "No API key is available for this model.".to_owned(),
            false,
            Some("Add the key in Settings, then try again."),
        ),
        "cap_reached" => (
            "Today's spending cap has been reached.".to_owned(),
            false,
            Some("Try again tomorrow or adjust decide.daily_usd.llm in Vani's config."),
        ),
        "provider" => (
            "The model provider could not be reached or did not answer in time.".to_owned(),
            unpaid,
            None,
        ),
        "timeout" => (
            "The resume operation timed out before finishing.".to_owned(),
            unpaid,
            None,
        ),
        "refused" => (
            "The model declined this resume request. Nothing was saved.".to_owned(),
            false,
            None,
        ),
        "busy" => (
            "Another resume operation is already running.".to_owned(),
            unpaid,
            Some("Wait for it to finish, then try again."),
        ),
        "store" => (
            "Vani could not read or save the resume version.".to_owned(),
            unpaid,
            None,
        ),
        "config" => (
            "Vani's configuration cannot be used for this resume step.".to_owned(),
            false,
            Some("Check your Vani config path in Settings."),
        ),
        "account" => (
            "Could not start Vani with the selected Anthropic account.".to_owned(),
            false,
            Some("Check the Anthropic account in Settings or run `anthropic-account doctor`."),
        ),
        "keychain" if clean.is_empty() => (
            "Could not read credentials from the Keychain.".to_owned(),
            unpaid,
            None,
        ),
        "keychain" => (clean.to_owned(), unpaid, None),
        "settings" => (
            "Vani Apply's draft settings could not be read.".to_owned(),
            false,
            Some("Open Settings and save your draft settings again."),
        ),
        "render" => (
            sentence(clean, "Could not render the resume preview."),
            unpaid,
            None,
        ),
        "bind" => (
            sentence(clean, "Could not save the resume copy for your browsers."),
            unpaid,
            None,
        ),
        "too_large" | "no_reply" | "unreadable_reply" => (
            sentence(clean, "Vani's reply could not be read."),
            unpaid,
            None,
        ),
        _ => (sentence(clean, "The resume operation failed."), false, None),
    };
    let detail = if clean.is_empty() {
        failure.code.clone()
    } else {
        format!("{}: {clean}", failure.code)
    };
    UserFacingError::new(&message, Some(&detail), can_retry, hint)
}

fn map_schedule_fault(fault: &ScheduleToggleFault) -> UserFacingError {
    const MAC: bool = cfg!(target_os = "macos");
    match fault {
        ScheduleToggleFault::JobMissing => UserFacingError::new(
            fault.text(),
            None,
            true,
            Some("Toggle the schedule on again to register the login item."),
        ),
        ScheduleToggleFault::AlreadyRegistered => UserFacingError::new(
            fault.text(),
            None,
            false,
            Some(if MAC {
                "Check Login Items in System Settings if the schedule is not running."
            } else {
                "Check your user services if the schedule is not running."
            }),
        ),
        ScheduleToggleFault::Message(text) => UserFacingError::new(
            &sentence(text, "Could not update the background schedule."),
            Some(text),
            true,
            Some(if MAC {
                "Check Login Items in System Settings."
            } else {
                "Check your user services."
            }),
        ),
    }
}

fn map_native_read_error(error: NativeMessagingReadError) -> UserFacingError {
    match error {
        NativeMessagingReadError::Truncated => UserFacingError::new(
            "The browser connection closed before the message finished.",
            Some("NativeMessaging.ReadError.truncated"),
            true,
            Some("Reload the extension and try again."),
        ),
        NativeMessagingReadError::TooLarge(bytes) => UserFacingError::new(
            "The browser sent a message that was too large to process.",
            Some(&format!(
                "NativeMessaging.ReadError.tooLarge({bytes} bytes)"
            )),
            false,
            None,
        ),
    }
}

fn map_sqlite_store_error(error: &SQLiteBankStoreStoreError) -> UserFacingError {
    use SQLiteBankStoreStoreError as E;
    let (message, can_retry, hint) = match error {
        E::OpenFailed(_) => (
            "Could not open the answer bank database.",
            true,
            Some("Make sure Vani Apply has permission to access its data folder."),
        ),
        E::ExecuteFailed(_) => ("Could not update the answer bank database.", true, None),
        E::PrepareFailed(_) => ("Could not query the answer bank database.", true, None),
        E::Busy(_) => (
            "The answer bank is busy in another process. Try again in a moment.",
            true,
            None,
        ),
        E::Conflict(_) => (
            "The answer bank changed in another browser while saving. Try again.",
            true,
            None,
        ),
        E::Corrupt(_) => (
            "The answer bank database could not be read and may be damaged.",
            false,
            Some("Move the unreadable bank aside to start fresh, or restore a backup."),
        ),
    };
    UserFacingError::new(message, Some(&error.to_string()), can_retry, hint)
}

/// Only the classified transient cases (busy, timed out, out of space) offer Retry, so Retry never
/// re-runs an action whose failure nobody understood.
fn map_io_error(error: &std::io::Error) -> UserFacingError {
    use std::io::ErrorKind as K;
    let (message, can_retry, hint) = match error.kind() {
        K::NotFound => (
            "The file could not be found.",
            false,
            Some("Check that the file still exists and try again."),
        ),
        K::PermissionDenied => (
            "Vani Apply does not have permission to access this file.",
            false,
            Some(if cfg!(target_os = "macos") {
                "Check file permissions in Finder or System Settings."
            } else {
                "Check the file's permissions."
            }),
        ),
        K::StorageFull | K::QuotaExceeded => (
            "There is not enough disk space to save the file.",
            true,
            Some("Free up disk space and try again."),
        ),
        K::ReadOnlyFilesystem => (
            "The destination folder is read-only and cannot be modified.",
            false,
            None,
        ),
        K::InvalidData => (
            "The file is damaged or not in the expected format.",
            false,
            None,
        ),
        K::ResourceBusy | K::WouldBlock => (
            "A required resource is temporarily busy. Try again in a moment.",
            true,
            None,
        ),
        K::TimedOut => ("The operation timed out. Try again.", true, None),
        _ => ("A file or system operation failed.", false, None),
    };
    UserFacingError::new(message, Some(&error.to_string()), can_retry, hint)
}

/// Errors no mapper above recognises: their own words when those are plain, and never a Retry.
fn map_fallback_error(error: &dyn Error, fallback: &str) -> UserFacingError {
    let text = error.to_string();
    let max = UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH;
    match UserFacingError::sanitize_detail(Some(&text), max) {
        Some(clean) if !looks_like_raw_dump(&clean) => {
            let long = text.graphemes(true).count() > max;
            UserFacingError::new(&clean, long.then_some(&text), false, None)
        }
        _ => UserFacingError::new(fallback, Some(&text), false, None),
    }
}

fn sentence(raw: &str, fallback: &str) -> String {
    let clean =
        UserFacingError::sanitize_detail(Some(raw), UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH);
    let Some(clean) = clean else {
        return fallback.to_owned();
    };
    let first = clean.graphemes(true).next().unwrap_or_default();
    let mut out = first.to_uppercase() + &clean[first.len()..];
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn looks_like_raw_dump(text: &str) -> bool {
    text.contains("Error Domain=")
        || (text.contains('(') && text.contains(": ") && text.contains(')'))
}

#[cfg(test)]
mod tests;
