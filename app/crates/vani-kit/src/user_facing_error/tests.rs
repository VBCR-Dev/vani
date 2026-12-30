// UserFacingErrorTests. The NSError cases (a custom domain, NSURLErrorDomain, "The operation couldn’t be
// completed.") are left out: Rust has no such error. `UserFacingError::new` asks demo_mode for the
// running demo, so every test that builds one needs that module.

use std::fmt;

use anyhow::Context;

use super::*;
use crate::resume_studio::ResumeCost;

fn sanitize(s: &str) -> Option<String> {
    UserFacingError::sanitize_detail(Some(s), UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH)
}

fn mapped(e: impl Error + 'static) -> UserFacingError {
    map(&e, DEFAULT_FALLBACK)
}

fn bank(description: &str, code: Option<&str>) -> UserFacingError {
    mapped(BankError::new(description, code.map(str::to_owned)))
}

fn resume(code: &str, message: &str, cost: Option<ResumeCost>) -> ResumeFailure {
    ResumeFailure::new(code, message, cost, false, None)
}

fn count(s: &str) -> usize {
    s.graphemes(true).count()
}

#[derive(Debug)]
struct Words(String);
impl fmt::Display for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for Words {}

#[test]
fn sanitize_detail_bounds_and_strips_control_characters() {
    let noisy = "line1\n\tline2\u{0007}\u{001B}[31mred\u{0000}text";
    assert_eq!(sanitize(noisy).as_deref(), Some("line1 line2 [31mred text"));
    assert_eq!(
        sanitize("a\u{2028}b\u{202E}c\u{2029}").as_deref(),
        Some("a b c")
    );
    assert_eq!(count(&sanitize(&"x".repeat(500)).unwrap()), 300);
    assert_eq!(
        count(&sanitize(&"👨‍👩‍👧é".repeat(500)).unwrap()),
        300,
        "cut between characters"
    );
    assert_eq!(sanitize("  \n\t\r  "), None);
    assert_eq!(sanitize(""), None);
    assert_eq!(UserFacingError::sanitize_detail(None, 300), None);
    assert_eq!(UserFacingError::sanitize_detail(Some("x"), 0), None);
}

#[test]
fn errors_say_plain_words() {
    assert_eq!(
        resume("timeout", "timed out", None).to_string(),
        "timed out"
    );
    assert_eq!(
        resume("timeout", "", None).to_string(),
        "Resume operation failed (timeout)."
    );
    assert_eq!(
        ResumePreviewFileFailure::new("no page").to_string(),
        "no page"
    );
    assert_eq!(
        ScheduleToggleFault::JobMissing.to_string(),
        "The schedule agent is not registered."
    );
    assert_eq!(
        ScheduleToggleFault::Message("Approval required.".into()).to_string(),
        "Approval required."
    );
    assert_eq!(
        NativeMessagingReadError::Truncated.to_string(),
        "The browser connection closed before the message finished."
    );
    assert!(
        NativeMessagingReadError::TooLarge(9999)
            .to_string()
            .contains("9999")
    );
}

#[test]
fn sentences_start_upper_case_and_end() {
    assert_eq!(sentence("the page is empty", "x"), "The page is empty.");
    assert_eq!(sentence("Done!", "x"), "Done!");
    assert_eq!(sentence("éa?", "x"), "Éa?");
    assert_eq!(sentence(" \n", "x"), "x");
}

#[test]
fn new_bounds_the_detail_and_drops_a_blank_hint() {
    let e = UserFacingError::new("Failed.", Some(&"x".repeat(500)), true, Some("  \n"));
    assert_eq!(e.technical_detail.unwrap().len(), 300);
    assert_eq!(e.recovery_hint, None);
    assert_eq!(
        UserFacingError::new("Failed.", Some("  \n\t\r  "), false, None).technical_detail,
        None
    );
}

#[test]
fn map_bank_error_preserves_plain_message_and_classifies_retryability() {
    let transient = bank("fake vani: no reply for jobs mark", None);
    assert_eq!(transient.message, "fake vani: no reply for jobs mark");
    assert!(transient.can_retry);

    let busy = bank("store busy", Some("busy"));
    assert_eq!(busy.message, "store busy");
    assert!(busy.can_retry && busy.recovery_hint.is_some());
    assert_eq!(busy.technical_detail.as_deref(), Some("busy: store busy"));

    let oversized = bank("bank file is larger than 50000000 bytes", None);
    assert_eq!(oversized.message, "bank file is larger than 50000000 bytes");
    assert!(!oversized.can_retry);
    // The code decides before the words do.
    assert!(!bank("the config is locked", Some("CONFIG")).can_retry);
    assert!(!bank("the bank could not be frobbed", None).can_retry);
}

#[test]
fn map_long_bank_error_bounds_displayed_message() {
    let m = bank(&"stderr line\n\u{0007}".repeat(40), None);
    assert!(count(&m.message) <= UserFacingError::MAX_MESSAGE_LENGTH + 1);
    assert!(m.message.ends_with('…'));
    assert!(!m.message.contains(['\n', '\u{0007}']));
    assert!(count(&m.technical_detail.unwrap()) <= UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH);
    assert_eq!(bank(" \n", None).message, DEFAULT_FALLBACK);
}

#[test]
fn map_edit_error_is_non_retryable_with_plain_message() {
    let m = mapped(EditError::Duplicate("city".into()));
    assert_eq!(m.message, EditError::Duplicate("city".into()).to_string());
    assert!(!m.can_retry && m.recovery_hint.is_some());
}

#[test]
fn map_resume_failure_respects_paid_guardrail() {
    let unpaid = mapped(resume("timeout", "timed out", None));
    assert!(unpaid.can_retry && unpaid.message.contains("timed out"));
    assert_eq!(
        unpaid.technical_detail.as_deref(),
        Some("timeout: timed out")
    );
    let cap = mapped(resume("cap_reached", "cap hit", None));
    assert!(!cap.can_retry && cap.recovery_hint.is_some());

    // A failure that already cost money never offers Retry, whatever its code.
    for code in [
        "cancelled",
        "provider",
        "timeout",
        "busy",
        "store",
        "keychain",
        "render",
        "bind",
        "too_large",
        "no_reply",
        "unreadable_reply",
        "made_up_code",
        "",
    ] {
        let paid = ResumeCost::new(Some(0.01), true, 1);
        assert!(!mapped(resume(code, "m", Some(paid))).can_retry, "{code}");
    }
}

#[test]
fn map_resume_preview_file_failure() {
    let m = mapped(ResumePreviewFileFailure::new(
        "the preview page is empty or too large",
    ));
    assert_eq!(m.message, "The preview page is empty or too large.");
    assert!(m.can_retry);
    assert_eq!(
        m.technical_detail.as_deref(),
        Some("the preview page is empty or too large")
    );
}

#[test]
fn map_schedule_toggle_fault() {
    let missing = mapped(ScheduleToggleFault::JobMissing);
    assert_eq!(missing.message, "The schedule agent is not registered.");
    assert!(missing.can_retry && missing.recovery_hint.is_some());
    let already = mapped(ScheduleToggleFault::AlreadyRegistered);
    assert_eq!(already.message, "The schedule agent is already registered.");
    assert!(!already.can_retry);
}

#[test]
fn map_native_messaging_read_error() {
    let truncated = mapped(NativeMessagingReadError::Truncated);
    assert_eq!(
        truncated.message,
        "The browser connection closed before the message finished."
    );
    assert!(truncated.can_retry && truncated.recovery_hint.is_some());
    let large = mapped(NativeMessagingReadError::TooLarge(2_000_000));
    assert_eq!(
        large.message,
        "The browser sent a message that was too large to process."
    );
    assert!(!large.can_retry && large.technical_detail.unwrap().contains("2000000"));
}

#[test]
fn map_draft_settings_load_error() {
    let m = mapped(DraftSettingsLoadError {
        reason: "not valid settings JSON".into(),
    });
    assert!(m.message.contains("not valid settings JSON"));
    assert!(!m.can_retry && m.recovery_hint.is_some());
    assert_eq!(
        m.technical_detail.as_deref(),
        Some("not valid settings JSON")
    );
}

#[test]
fn map_sqlite_bank_store_error() {
    let busy = mapped(SQLiteBankStoreStoreError::Busy("database is locked".into()));
    assert_eq!(
        busy.message,
        "The answer bank is busy in another process. Try again in a moment."
    );
    assert!(busy.can_retry);
    assert_eq!(
        busy.technical_detail.as_deref(),
        Some("SQLite busy: database is locked")
    );
    let corrupt = mapped(SQLiteBankStoreStoreError::Corrupt("malformed page".into()));
    assert!(!corrupt.can_retry && corrupt.recovery_hint.is_some());
    assert_eq!(
        corrupt.technical_detail.as_deref(),
        Some("SQLite corrupt: malformed page")
    );
}

#[test]
fn map_store_failures() {
    let m = mapped(ResumeStoreFailure::new("busy", "the store is busy"));
    assert_eq!(m.message, "The store is busy.");
    assert!(m.can_retry);
    assert!(!mapped(CoverStoreFailure::new("too_large", "too big")).can_retry);
}

#[test]
fn map_io_errors() {
    use std::io::{Error as Io, ErrorKind as K};
    for (kind, message, retry) in [
        (K::NotFound, "The file could not be found.", false),
        (
            K::PermissionDenied,
            "Vani Apply does not have permission to access this file.",
            false,
        ),
        (
            K::StorageFull,
            "There is not enough disk space to save the file.",
            true,
        ),
        (
            K::ReadOnlyFilesystem,
            "The destination folder is read-only and cannot be modified.",
            false,
        ),
        (
            K::ResourceBusy,
            "A required resource is temporarily busy. Try again in a moment.",
            true,
        ),
        (K::TimedOut, "The operation timed out. Try again.", true),
        (K::InvalidInput, "A file or system operation failed.", false),
    ] {
        let m = mapped(Io::from(kind));
        assert_eq!((m.message.as_str(), m.can_retry), (message, retry));
        assert!(m.technical_detail.is_some());
    }
}

#[test]
fn a_reply_that_did_not_decode_never_quotes_its_value() {
    let e = serde_json::from_str::<i64>(r#""sk-secret""#).unwrap_err();
    assert!(e.to_string().contains("sk-secret"), "serde quotes it");
    let m = mapped(e);
    assert_eq!(m.message, "Vani returned data in an unexpected format.");
    assert!(m.can_retry && !m.technical_detail.unwrap().contains("sk-secret"));
}

#[test]
fn a_context_does_not_hide_the_error_under_it() {
    let e = Err::<(), _>(BankError::new("store busy", Some("busy".into())))
        .context("saving")
        .unwrap_err();
    assert_eq!(message(e.as_ref(), "x"), "store busy");
}

/// Only errors classified as transient offer Retry, so a Retry button never re-runs an action whose failure
/// nobody understood.
#[test]
fn unclassified_errors_default_to_not_retryable() {
    let custom = mapped(Words("the widget could not be frobbed".into()));
    assert_eq!(custom.message, "the widget could not be frobbed");
    assert!(!custom.can_retry && custom.technical_detail.is_none());

    for raw in ["Error Domain=x Code=1", "Failure(code: 7)", "  "] {
        let m = mapped(Words(raw.into()));
        assert_eq!(m.message, DEFAULT_FALLBACK, "{raw:?}");
        assert!(!m.can_retry);
    }
    let long = mapped(Words("stderr ".repeat(100) + "\n\u{0007}end"));
    let detail = long.technical_detail.unwrap();
    assert!(count(&detail) <= 300 && !detail.contains(['\n', '\u{0007}']));
}
