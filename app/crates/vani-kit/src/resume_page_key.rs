//! Port of `macos/Sources/VaniApplyKit/ResumePageKey.swift`.
//!
//! The per-job resume key. `page_key` is the twin of extension/src/applied.ts
//! pageKey (and of internal/joburl.Normalize): scheme, host, path and the job-naming
//! query parameters. `posting_key` is the twin of applied.ts postingKey, which is the
//! key a resume is stored under. On Workday one posting has several routes, so they
//! fold to one key; everywhere else posting_key is page_key unchanged.
//!
//! A URL library normalises paths, ports and hosts its own way (Foundation's did, and the
//! `url` crate punycodes a host the Swift parser kept), and a changed key loses a saved
//! resume, so this is a small parser of its own. The shared cases are
//! extension/test/vectors/joburl.json.

pub const MAX_BYTES: usize = 2048;

const ID_PARAMS: &[&str] =
    &["gh_jid", "jid", "job_id", "jobid", "req_id", "career_job_req_id", "jobId", "currentJobId"];
/// ID_PARAMS before LinkedIn's currentJobId joined them (#621). The historical builders (legacy_posting_key,
/// old_swift_posting_key) use it, so a resume bound under a LinkedIn search page's bare key is still read as the
/// shared legacy key it is (ambiguous_legacy_matches), never mistaken for this page's own key.
const HISTORICAL_ID_PARAMS: &[&str] =
    &["gh_jid", "jid", "job_id", "jobid", "req_id", "career_job_req_id", "jobId"];

const WORKDAY_GEO_POSTAL_PREFIXES: &[&str] = &[
    "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "DC", "FL", "GA", "HI", "ID", "IL", "IN", "IA", "KS", "KY", "LA",
    "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH", "NJ", "NM", "NY", "NC", "ND", "OH", "OK", "OR",
    "PA", "RI", "SC", "SD", "TN", "TX", "UT", "VT", "VA", "WA", "WV", "WI", "WY", "PR", "US", "FR", "IT", "ES", "SE",
    "FI", "PL", "MX", "BR", "KR", "TH", "MY", "PK", "UA", "TR", "GR", "HR", "EE", "LT", "SK", "CZ", "TW",
];

/// Scheme, host, path and the job-naming parameters, or None. A Greenhouse embedded
/// form is the posting it embeds.
pub fn page_key(raw: &str) -> Option<String> {
    todo!()
}

/// One escaped path segment with its percent-encoded unreserved characters (RFC 3986
/// 2.3: ALPHA, DIGIT, "-", ".", "_", "~") decoded and the hex of every escape it keeps
/// upper-cased, so JR%2D1001 and JR-1001 are one segment to the ID check and to the
/// key, while an encoded "/", "," or "%" stays encoded. Mirrors
/// internal/joburl.canonicalSegment and applied.ts canonicalSegment.
pub(crate) fn canonical_segment(seg: &str) -> String {
    todo!()
}

/// One key per posting. The page_key string itself when the page is not a Workday
/// or LinkedIn posting, so a caller can compare it without a second serialisation.
pub fn posting_key(raw: &str) -> Option<String> {
    todo!()
}

/// The posting key main computed before Workday ID segments and job-naming queries were kept
/// (5e6e8e0e): scheme://host/site/job/Title_ID, nothing else. Twin of applied.ts legacyPostingKey;
/// vectors: legacy_posting_cases in extension/test/vectors/joburl.json. Resumes saved before then
/// are bound under it, so it is read as a fallback and never written: same-title requisitions shared it.
pub fn legacy_posting_key(raw: &str) -> Option<String> {
    todo!()
}

/// The posting key the Mac app itself wrote before 44a2e9fb, whose normalizer percent-decoded every path
/// escape: .../JR-1001/Engineer%2DII was bound under .../job/Engineer-II, and /a%2Db under /a-b. Neither
/// posting_key nor legacy_posting_key (main's extension key, which kept %2D) reads those bindings, so
/// ResumeStore::match_urls tries this only when unambiguous, and ambiguous_legacy_matches surfaces it separately.
/// Read only, never written: the extension never computes it.
pub fn old_swift_posting_key(raw: &str) -> Option<String> {
    todo!()
}

/// `key` with each path segment canonical (`canonical_segment`), the rest as written: how a legacy key,
/// which kept the escapes its page used (`legacy_posting_key`) or decoded them (`old_swift_posting_key`),
/// compares with a current `posting_key`. Mirrors `applied.ts canonicalKeyPath`.
pub fn canonical_key_path(key: &str) -> String {
    todo!()
}

/// Whether `legacy` is an unambiguous spelling of `current`: no Workday requisition ID segments or
/// job-naming query parameters were stripped and only percent-encoding differs, or it is a LinkedIn key from
/// before the routes folded that names this posting's ID itself (`/jobs/view/<slug>-<id>` folds to `current`;
/// a shared search key names none). Mirrors `resume.ts sameIdentityMainEraKey`.
pub fn is_unambiguous_legacy_key(legacy: &str, current: &str) -> bool {
    todo!()
}

/// A Workday posting page's parts (`base` is scheme://host/site/job).
struct WorkdayPosting {
    base: String,
    posting: Vec<String>,
    slug: String,
    query: String,
}

struct Parts {
    scheme: String,
    host: String,
    port: Option<i64>,
    path: String,
    query: String,
}
