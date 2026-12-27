//! The extension's `jobsIngest` op (docs/EXTENSION_INGEST.md): jobs scraped from a
//! listing page, sent to `vani jobs ingest --json` with the request on stdin.
//! The page URL, title and every job are untrusted text from the browser. They
//! are checked against the contract's bounds here, before `vani` starts, and the
//! request vani receives is rebuilt from the known fields only. Nothing about
//! them is ever logged: the log gets the event and counts.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use anyhow::bail;
use serde_json::{Map, Value};
use url::Url;

use crate::bank_validator::BankError;
use crate::contacts::JarvisLocationState;
use crate::job_applied::{MAX_URL_BYTES, checked_url};
use crate::jobs::JobsClient;
use crate::vani_process;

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
    let save_search = match present(req.get("save_search")) {
        None => false,
        Some(Value::Bool(on)) => *on,
        Some(_) => return Err(JobIngestRefusal::new("save_search must be true or false")),
    };

    let Some(Value::Object(page)) = req.get("page") else {
        return Err(JobIngestRefusal::new("jobsIngest needs a page object"));
    };
    let Some((page_url, page_host)) = url_and_host(page.get("url")) else {
        return Err(JobIngestRefusal::new(format!(
            "page.url must be an http(s) URL of at most {MAX_URL_BYTES} bytes"
        )));
    };
    if save_search && !page_url.to_ascii_lowercase().starts_with("https://") {
        return Err(JobIngestRefusal::new(
            "a saved search needs an https page.url",
        ));
    }
    // Each object below is filled in key order.
    let mut out_page = Map::new();
    if let Some(title) = string(page, "title", MAX_PAGE_TITLE_BYTES, "page")? {
        out_page.insert("title".to_owned(), title.into());
    }
    out_page.insert("url".to_owned(), page_url.into());

    let Some(Value::Array(jobs)) = req.get("jobs") else {
        return Err(JobIngestRefusal::new("jobsIngest needs a jobs array"));
    };
    if !(1..=MAX_JOBS).contains(&jobs.len()) {
        return Err(JobIngestRefusal::new(format!(
            "jobs must hold 1..{MAX_JOBS} jobs"
        )));
    }
    let mut out_jobs = Vec::with_capacity(jobs.len());
    for (i, raw) in jobs.iter().enumerate() {
        let Value::Object(job) = raw else {
            return Err(JobIngestRefusal::new(format!("jobs[{i}] is not an object")));
        };
        out_jobs.push(Value::Object(checked(job, i, &page_host)?));
    }

    let mut body = Map::new();
    body.insert("jobs".to_owned(), out_jobs.into());
    body.insert("page".to_owned(), out_page.into());
    body.insert("save_search".to_owned(), save_search.into());
    let data = serde_json::to_vec(&body)
        .map_err(|_| JobIngestRefusal::new("jobsIngest request is not JSON"))?;
    if data.len() > MAX_PAYLOAD_BYTES {
        return Err(JobIngestRefusal::new(format!(
            "jobsIngest request is over {} MiB",
            MAX_PAYLOAD_BYTES >> 20
        )));
    }
    Ok(data)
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

const TWO_PART_CC_SLDS: [&str; 13] = [
    "co", "com", "org", "net", "edu", "gov", "ac", "mil", "ne", "or", "gob", "gv", "go",
];

pub fn is_recognized_ats_host(host: &str) -> bool {
    let host = normalized_host(host);
    !host.is_empty()
        && RECOGNIZED_ATS_DOMAINS.iter().any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

pub fn is_same_site_host(a: &str, b: &str) -> bool {
    let (a, b) = (normalized_host(a), normalized_host(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || registrable_domain(&a).is_some_and(|site| registrable_domain(&b) == Some(site))
}

pub fn is_allowed_job_host(job_host: &str, page_host: &str) -> bool {
    is_same_site_host(job_host, page_host) || is_recognized_ats_host(job_host)
}

/// One job rebuilt from the contract's fields, filled in key order.
fn checked(
    job: &Map<String, Value>,
    i: usize,
    page_host: &str,
) -> Result<Map<String, Value>, JobIngestRefusal> {
    let what = format!("jobs[{i}]");
    let title = string(job, "title", MAX_TITLE_BYTES, &what)?
        .filter(|t| !t.is_empty())
        .ok_or_else(|| JobIngestRefusal::new(format!("{what}.title is required")))?;
    let Some((url, host)) = url_and_host(job.get("url")) else {
        return Err(JobIngestRefusal::new(format!(
            "{what}.url must be an http(s) URL of at most {MAX_URL_BYTES} bytes"
        )));
    };
    if !is_allowed_job_host(&host, page_host) {
        return Err(JobIngestRefusal::new(format!(
            "{what}.url host is not allowed for page"
        )));
    }
    let mut out = Map::new();
    for (key, max) in [
        ("company", MAX_COMPANY_BYTES),
        ("location", MAX_LOCATION_BYTES),
        ("posted", MAX_POSTED_BYTES),
        ("snippet", MAX_SNIPPET_BYTES),
    ] {
        if let Some(text) = string(job, key, max, &what)? {
            out.insert(key.to_owned(), text.into());
        }
    }
    out.insert("title".to_owned(), title.into());
    out.insert("url".to_owned(), url.into());
    Ok(out)
}

fn present(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

/// An optional string field of at most `max` bytes: `None` when absent or null, refused when it is not a
/// string or too long.
fn string<'a>(
    d: &'a Map<String, Value>,
    key: &str,
    max: usize,
    what: &str,
) -> Result<Option<&'a str>, JobIngestRefusal> {
    match present(d.get(key)) {
        None => Ok(None),
        Some(Value::String(s)) if s.len() <= max => Ok(Some(s)),
        Some(_) => Err(JobIngestRefusal::new(format!(
            "{what}.{key} must be a string of at most {max} bytes"
        ))),
    }
}

fn url_and_host(raw: Option<&Value>) -> Option<(&str, String)> {
    let url = checked_url(raw)?;
    let host = Url::parse(url).ok()?.host_str()?.to_owned();
    (!host.is_empty()).then_some((url, host))
}

fn normalized_host(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(address) => address.to_owned(),
        None => host,
    }
}

fn is_ipv4_host(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `host` is already normalized.
fn registrable_domain(host: &str) -> Option<&str> {
    if host.contains(':') || is_ipv4_host(host) {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let [.., sld, tld] = labels[..] else {
        return None;
    };
    if labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let kept = if tld.chars().count() == 2 && TWO_PART_CC_SLDS.contains(&sld) {
        3
    } else {
        2
    };
    let dropped = labels.len().checked_sub(kept)?;
    let start: usize = labels[..dropped].iter().map(|l| l.len() + 1).sum();
    Some(&host[start..])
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
        let mut extra = BTreeMap::new();
        match &self.jarvis {
            JarvisLocationState::Absent => {}
            JarvisLocationState::Configured(at) => {
                extra.insert("VANI_JARVIS_BINARY".to_owned(), at.binary.clone());
                extra.insert("VANI_JARVIS_ROOT".to_owned(), at.root.clone());
                if !at.bank.is_empty() {
                    extra.insert("VANI_JARVIS_BANK".to_owned(), at.bank.clone());
                }
            }
            JarvisLocationState::Broken(reason) => bail!(BankError::new(
                format!(
                    "Jarvis is configured but unusable ({reason}); refusing to ingest jobs without PII protection"
                ),
                Some("unavailable".to_owned())
            )),
        }
        let reply = vani_process::call_raw(
            &self.vani_binary,
            &["jobs", "ingest", "--json"],
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            Some(payload),
            timeout,
            Self::MAX_INGEST_REPLY_BYTES,
            "this vani is too old to ingest jobs, or no job in the batch was valid",
            &extra,
        );
        if let Some(serve) = &self.serve {
            serve.ledger_written();
        }
        Ok(reply?)
    }
}

#[cfg(test)]
mod tests;
