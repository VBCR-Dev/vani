//! The agent's keyed resume job (`JobKind::ResumeJob`): the resume for a posting Vani tracks, built by the
//! one builder (`vani jobs resume build`, Opus, saved as the next version of that job's resume) and bound for
//! applying (`vani jobs resume use`, which checks the version afresh and refuses a stale or unchecked one).
//!
//! ```text
//! Request  {"key": "<posting key>"}  and nothing else.
//! Reply    the stateless `vani resume` shape (pdf base64, name, bytes, pages, selection, reason, notes, ...) plus
//!          `key` and `version`, so the extension attaches and binds it exactly as it does a stateless build; or
//!          {"error", "code"} (vani's own refusal passed through, or one of this file's), which names `version`
//!          when a version was saved and then not used, so the owner learns that the money bought something.
//! ```
//!
//! The PDF is read from the `pdf_path` vani names, not carried in vani's reply. The agent is the owner's own
//! process (Support/Group.entitlements holds only the App Group, no sandbox) and already spawns the `vani`
//! that wrote that file, so it can read it. The path is still checked before it is opened: it must be the
//! store's own `<state>/resumes/<sha256(key)>/vN.pdf` for this version, a regular file (not a link), at most
//! `resume_store::MAX_BYTES`, and its SHA-256 must be the one `use` reported. Anything else is refused, never sent on.
//! Nothing here logs a name, a path or a byte of the PDF.

use std::fmt;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::drafting::DraftRunner;

impl DraftRunner {
    /// `vani jobs resume build` is bounded by vani at 360 s (rkbresume.DefaultDeadline); the agent allows 375, as for `resume`.
    pub const RESUME_BUILD_TIMEOUT: Duration = Duration::from_secs(375);
    /// `vani jobs resume use` is bounded by vani at 10 s; the agent allows 25.
    pub const RESUME_USE_TIMEOUT: Duration = Duration::from_secs(25);

    /// Run the keyed job. Never fails: every failure is a reply with a code.
    pub(crate) fn run_resume_job(&self, input: &[u8]) -> Vec<u8> {
        todo!()
    }

    /// Why a build's reply is not a version to use (its code and message), or none when it is: the fit passed or
    /// soft-passed, the eligibility is current, and there is a PDF. (The store refuses the same for `use`; this is
    /// the early read of the reply the build already gave.)
    pub(crate) fn not_usable(built: &Map<String, Value>) -> Option<(&'static str, String)> {
        todo!()
    }

    /// The stored PDF of one version, read within the cap and checked against the hash `use` reported.
    pub(crate) fn read_resume_pdf(path: &str, version: i64, sha256: &str, state_dir: Option<&str>) -> Result<Vec<u8>, ResumeJobRefusal> {
        todo!()
    }

    pub(crate) fn refusal(code: &str, message: &str, version: Option<i64>) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("error".into(), message.into());
        out.insert("code".into(), code.into());
        if let Some(v) = version {
            out.insert("version".into(), v.into());
        }
        out
    }

    /// vani's refusal with the version it concerns, unless it already names one.
    pub(crate) fn tagged(mut reply: Map<String, Value>, version: i64) -> Map<String, Value> {
        reply.entry("version").or_insert_with(|| version.into());
        reply
    }
}

/// Why a stored PDF was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResumeJobRefusal {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl fmt::Display for ResumeJobRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResumeJobRefusal {}
