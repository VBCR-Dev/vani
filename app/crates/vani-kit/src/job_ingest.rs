//! The extension's `jobsIngest` op (docs/EXTENSION_INGEST.md): jobs scraped from a
//! listing page, sent to `vani jobs ingest --json` with the request on stdin.
//! The page URL, title and every job are untrusted text from the browser. They
//! are checked against the contract's bounds here, before `vani` starts, and the
//! request vani receives is rebuilt from the known fields only. Nothing about
//! them is ever logged: the log gets the event and counts.

use std::fmt;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::jobs::JobsClient;

/// The contract's bounds (EXTENSION_INGEST.md "Bounds"). Over a bound is refused, never cut.
pub const MAX_PAYLOAD_BYTES: usize = 1 << 20;
pub const MAX_JOBS: usize = 200;
pub const MAX_TITLE_BYTES: usize = 300;
pub const MAX_COMPANY_BYTES: usize = 200;
pub const MAX_LOCATION_BYTES: usize = 200;
pub const MAX_SNIPPET_BYTES: usize = 4000;
pub const MAX_POSTED_BYTES: usize = 64;
pub const MAX_PAGE_TITLE_BYTES: usize = 300;

/// A request that breaks the contract. The message names the rule, never the text that broke it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobIngestRefusal {
    pub description: String,
}

impl JobIngestRefusal {
    pub(crate) fn new(description: impl Into<String>) -> JobIngestRefusal {
        JobIngestRefusal {
            description: description.into(),
        }
    }
}

impl fmt::Display for JobIngestRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.description)
    }
}

impl std::error::Error for JobIngestRefusal {}

/// The JSON `vani jobs ingest --json` reads on stdin: the native request minus `op`,
/// with only the contract's fields. A JSON null reads as absent. Keys are written sorted.
pub fn payload(req: &Map<String, Value>) -> Result<Vec<u8>, JobIngestRefusal> {
    let _ = req;
    todo!()
}

/// Recognized hosted ATS domains permitted as cross-origin job URL targets from a listing page.
/// Kept aligned with `extension/src/jobsites.ts` and `internal/inbox/hostscope.go`.
pub const RECOGNIZED_ATS_DOMAINS: [&str; 18] = [
    "myworkdayjobs.com",
    "workday.com",
    "myworkday.com",
    "myworkdaysite.com",
    "greenhouse.io",
    "lever.co",
    "ashbyhq.com",
    "smartrecruiters.com",
    "taleo.net",
    "oraclecloud.com",
    "icims.com",
    "bamboohr.com",
    "rippling-ats.com",
    "rippling.com",
    "successfactors.com",
    "successfactors.eu",
    "sapsf.com",
    "sapsf.eu",
];

#[allow(dead_code, reason = "is_same_site_host's body is not written yet")]
const TWO_PART_CC_SLDS: [&str; 13] = [
    "co", "com", "org", "net", "edu", "gov", "ac", "mil", "ne", "or", "gob", "gv", "go",
];

pub fn is_recognized_ats_host(host: &str) -> bool {
    let _ = host;
    todo!()
}

pub fn is_same_site_host(a: &str, b: &str) -> bool {
    let _ = (a, b);
    todo!()
}

pub fn is_allowed_job_host(job_host: &str, page_host: &str) -> bool {
    is_same_site_host(job_host, page_host) || is_recognized_ats_host(job_host)
}

impl JobsClient {
    /// The most `vani jobs ingest` may write: counts and at most 200 short reasons.
    pub(crate) const MAX_INGEST_REPLY_BYTES: usize = 512 * 1024;

    /// Queueing a batch can drain the inbox into the ledger when no daemon holds it, which
    /// outlasts the short ceiling the Chrome host puts on `jobs find`.
    pub const INGEST_TIMEOUT: Duration = Duration::from_secs(30);

    /// `vani jobs ingest --json` with `payload` on stdin; vani's JSON reply, unchanged. It always
    /// runs the command. It may have written the ledger whatever it answered (a timeout or a failure
    /// can follow a drain), so a resident serve is told after every run, and its next find reads the
    /// ledger first (`JobsServeClient::ledger_written`). `JobsBackend::ingest` is this with
    /// `INGEST_TIMEOUT`.
    pub(crate) fn ingest_within(
        &self,
        payload: &[u8],
        timeout: Duration,
    ) -> anyhow::Result<Vec<u8>> {
        let _ = (payload, timeout);
        todo!()
    }
}
