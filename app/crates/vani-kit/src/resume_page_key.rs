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

use std::collections::HashMap;

pub const MAX_BYTES: usize = 2048;

const ID_PARAMS: &[&str] = &[
    "gh_jid",
    "jid",
    "job_id",
    "jobid",
    "req_id",
    "career_job_req_id",
    "jobId",
    "currentJobId",
];
/// ID_PARAMS before LinkedIn's currentJobId joined them (#621). The historical builders (legacy_posting_key,
/// old_swift_posting_key) use it, so a resume bound under a LinkedIn search page's bare key is still read as the
/// shared legacy key it is (ambiguous_legacy_matches), never mistaken for this page's own key.
const HISTORICAL_ID_PARAMS: &[&str] = &[
    "gh_jid",
    "jid",
    "job_id",
    "jobid",
    "req_id",
    "career_job_req_id",
    "jobId",
];

const WORKDAY_GEO_POSTAL_PREFIXES: &[&str] = &[
    "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "DC", "FL", "GA", "HI", "ID", "IL", "IN", "IA",
    "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH", "NJ", "NM",
    "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT", "VT", "VA", "WA",
    "WV", "WI", "WY", "PR", "US", "FR", "IT", "ES", "SE", "FI", "PL", "MX", "BR", "KR", "TH", "MY",
    "PK", "UA", "TR", "GR", "HR", "EE", "LT", "SK", "CZ", "TW",
];

/// Scheme, host, path and the job-naming parameters, or None. A Greenhouse embedded
/// form is the posting it embeds.
pub fn page_key(raw: &str) -> Option<String> {
    page_key_as(raw, false, ID_PARAMS)
}

/// One escaped path segment with its percent-encoded unreserved characters (RFC 3986
/// 2.3: ALPHA, DIGIT, "-", ".", "_", "~") decoded and the hex of every escape it keeps
/// upper-cased, so JR%2D1001 and JR-1001 are one segment to the ID check and to the
/// key, while an encoded "/", "," or "%" stays encoded. Mirrors
/// internal/joburl.canonicalSegment and applied.ts canonicalSegment.
pub(crate) fn canonical_segment(seg: &str) -> String {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(c) = escaped_byte(bytes, i) {
            if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
                out.push(c);
            } else {
                out.extend(format!("%{c:02X}").bytes());
            }
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One key per posting. The page_key string itself when the page is not a Workday
/// or LinkedIn posting, so a caller can compare it without a second serialisation.
pub fn posting_key(raw: &str) -> Option<String> {
    let page = page_key(raw)?;
    if let Some(p) = workday_posting(&page, true, false) {
        let (_, ahead) = p.posting.split_last()?;
        let mut kept: Vec<&str> = ahead
            .iter()
            .map(String::as_str)
            .filter(|s| workday_segment_is_id(s))
            .collect();
        kept.push(&p.slug);
        return Some(format!("{}/{}{}", p.base, kept.join("/"), p.query));
    }
    Some(linkedin_posting(&page).unwrap_or(page))
}

/// The posting key main computed before Workday ID segments and job-naming queries were kept
/// (5e6e8e0e): scheme://host/site/job/Title_ID, nothing else. Twin of applied.ts legacyPostingKey;
/// vectors: legacy_posting_cases in extension/test/vectors/joburl.json. Resumes saved before then
/// are bound under it, so it is read as a fallback and never written: same-title requisitions shared it.
pub fn legacy_posting_key(raw: &str) -> Option<String> {
    let page = page_key_as(raw, false, HISTORICAL_ID_PARAMS)?;
    Some(match workday_posting(&page, false, false) {
        Some(p) => format!("{}/{}", p.base, p.slug),
        None => page,
    })
}

/// The posting key the Mac app itself wrote before 44a2e9fb, whose normalizer percent-decoded every path
/// escape: .../JR-1001/Engineer%2DII was bound under .../job/Engineer-II, and /a%2Db under /a-b. Neither
/// posting_key nor legacy_posting_key (main's extension key, which kept %2D) reads those bindings, so
/// ResumeStore::match_urls tries this only when unambiguous, and ambiguous_legacy_matches surfaces it separately.
/// Read only, never written: the extension never computes it.
pub fn old_swift_posting_key(raw: &str) -> Option<String> {
    let page = page_key_as(raw, true, HISTORICAL_ID_PARAMS)?;
    Some(match workday_posting(&page, false, true) {
        Some(p) => format!("{}/{}", p.base, p.slug),
        None => page,
    })
}

/// `key` with each path segment canonical (`canonical_segment`), the rest as written: how a legacy key,
/// which kept the escapes its page used (`legacy_posting_key`) or decoded them (`old_swift_posting_key`),
/// compares with a current `posting_key`. Mirrors `applied.ts canonicalKeyPath`.
pub fn canonical_key_path(key: &str) -> String {
    if !key.contains('%') {
        return key.to_owned();
    }
    let Some(parts) = split(key) else {
        return key.to_owned();
    };
    let path = parts
        .path
        .split('/')
        .map(canonical_segment)
        .collect::<Vec<_>>()
        .join("/");
    format!(
        "{}://{}{path}{}",
        parts.scheme,
        parts.host_port(),
        parts.question()
    )
}

/// Whether `legacy` is an unambiguous spelling of `current`: no Workday requisition ID segments or
/// job-naming query parameters were stripped and only percent-encoding differs, or it is a LinkedIn key from
/// before the routes folded that names this posting's ID itself (`/jobs/view/<slug>-<id>` folds to `current`;
/// a shared search key names none). Mirrors `resume.ts sameIdentityMainEraKey`.
pub fn is_unambiguous_legacy_key(legacy: &str, current: &str) -> bool {
    legacy == current
        || canonical_key_path(legacy) == canonical_key_path(current)
        || linkedin_posting(legacy).as_deref() == Some(current)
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

impl Parts {
    fn host_port(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// The query with its "?", or "".
    fn question(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else {
            format!("?{}", self.query)
        }
    }
}

/// page_key, with `decoding` reproducing the normalizer the Mac app had before 44a2e9fb (normalize_path) and
/// `params` the job-naming parameters kept (HISTORICAL_ID_PARAMS for the historical keys).
fn page_key_as(raw: &str, decoding: bool, params: &[&str]) -> Option<String> {
    if raw.len() > MAX_BYTES {
        return None;
    }
    let s = trim(raw);
    if refused(s) || !has_http_host(s) {
        return None;
    }
    let mut parts = split(s)?;
    if parts.host == "job-boards.greenhouse.io" {
        parts.host = "boards.greenhouse.io".to_owned();
    } else if parts.host == "job-boards.eu.greenhouse.io" {
        parts.host = "boards.eu.greenhouse.io".to_owned();
    }
    let path = normalize_path(&parts.path, decoding);
    let host_port = parts.host_port();
    let q = form_map(&parts.query);
    let param = |name: &str| q.get(name).map_or("", String::as_str);
    if matches!(
        host_port.as_str(),
        "boards.greenhouse.io" | "boards.eu.greenhouse.io"
    ) && path == "/embed/job_app"
    {
        let (board, token) = (param("for"), param("token"));
        if is_id_value(board, 100) && is_digits(token, 1, 20) {
            return Some(format!(
                "{}://{host_port}/{board}/jobs/{token}",
                parts.scheme
            ));
        }
    }
    let kept: Vec<String> = params
        .iter()
        .filter(|name| is_id_value(param(name), 64))
        .map(|name| format!("{name}={}", param(name)))
        .collect();
    let query = if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    };
    Some(format!("{}://{host_port}{path}{query}", parts.scheme))
}

/// `[A-Za-z0-9_-]`, 1 to `max` of them.
fn is_id_value(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// Whether an intermediate Workday path segment (between /job or /details and
/// the final slug) carries a requisition or posting identifier, excluding
/// location tokens (city names, state/country codes, postal codes). Mirrors
/// internal/joburl.WorkdaySegmentIsID and applied.ts workdaySegmentIsID.
fn workday_segment_is_id(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    if !(4..=64).contains(&bytes.len()) {
        return false;
    }
    if is_uuid_with_a_digit(bytes) {
        return true;
    }
    if bytes.iter().all(u8::is_ascii_digit) {
        return bytes.len() >= 6;
    }
    let is_separator = |b: u8| b == b'-' || b == b'_';
    let run = |rest: &[u8], of: fn(&u8) -> bool| rest.iter().take_while(|b| of(b)).count();

    let letters = run(bytes, u8::is_ascii_uppercase);
    let (prefix, mut rest) = seg.split_at(letters);
    if !(1..=4).contains(&letters) || rest.is_empty() {
        return false;
    }
    let mut sep = None;
    if let Some(b) = rest.bytes().next().filter(|b| is_separator(*b)) {
        sep = Some(b);
        rest = &rest[1..];
    }
    let digits = run(rest.as_bytes(), u8::is_ascii_digit);
    if digits < if sep.is_some() { 2 } else { 3 } {
        return false;
    }
    rest = &rest[digits..];
    let mut second = None;
    if let Some(b) = rest.bytes().next() {
        if !is_separator(b) {
            return false;
        }
        let tail = &rest.as_bytes()[1..];
        if !(1..=6).contains(&tail.len())
            || !tail
                .iter()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        {
            return false;
        }
        second = Some((b, tail));
    }
    let postal = prefix.len() == 2
        && sep == Some(b'-')
        && digits == 5
        && second.is_none_or(|(b, tail)| {
            b == b'-' && tail.len() == 4 && tail.iter().all(u8::is_ascii_digit)
        })
        && WORKDAY_GEO_POSTAL_PREFIXES.contains(&prefix);
    !postal
}

fn is_uuid_with_a_digit(bytes: &[u8]) -> bool {
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
        && bytes.iter().any(u8::is_ascii_digit)
}

/// The byte a `%HH` at `i` stands for.
fn escaped_byte(bytes: &[u8], i: usize) -> Option<u8> {
    let hex = |b: &u8| {
        char::from(*b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    match bytes.get(i..i + 3)? {
        [b'%', hi, lo] => Some(hex(hi)? << 4 | hex(lo)?),
        _ => None,
    }
}

/// A Workday posting page's parts, or None for any other page.
/// `canonical` applies canonical_segment to each segment (posting_key); legacy_posting_key passes
/// false so it reproduces main's key, which kept a segment's escapes as the page wrote them.
fn workday_posting(page: &str, canonical: bool, decoding: bool) -> Option<WorkdayPosting> {
    let parts = split(page)?;
    let shared = parts
        .host
        .strip_prefix("wd")
        .and_then(|h| h.strip_suffix(".myworkdaysite.com"))
        .is_some_and(|n| is_digits(n, 1, 3));
    if !shared && !parts.host.ends_with(".myworkdayjobs.com") {
        return None;
    }
    // Main's legacy key took the segments as the page spelled them; the current key canonicalizes their escapes.
    let path = normalize_path(&parts.path, decoding);
    let segs: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            if canonical {
                canonical_segment(s)
            } else {
                s.to_owned()
            }
        })
        .collect();
    let mut segs = segs.as_slice();
    if segs.first().is_some_and(|first| is_locale(first)) {
        segs = &segs[1..];
    }
    let site_segments = if shared { 3 } else { 1 };
    if segs.len() < site_segments || (shared && segs[0] != "recruiting") {
        return None;
    }
    let (site, rest) = segs.split_at(site_segments);
    let (kind, rest) = rest.split_first()?;
    if kind != "job" && kind != "details" {
        return None;
    }
    let cut = rest
        .iter()
        .position(|s| s.eq_ignore_ascii_case("apply"))
        .unwrap_or(rest.len());
    let posting = rest[..cut].to_vec();
    let slug = posting.last()?.clone();
    Some(WorkdayPosting {
        base: format!(
            "{}://{}/{}/job",
            parts.scheme,
            parts.host_port(),
            site.join("/")
        ),
        posting,
        slug,
        query: parts.question(),
    })
}

/// `en-US`.
fn is_locale(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b, b'-', c, d]
        if a.is_ascii_lowercase() && b.is_ascii_lowercase() && c.is_ascii_uppercase() && d.is_ascii_uppercase())
}

/// Fold a normalised LinkedIn posting URL to `scheme://www.linkedin.com[:port]/jobs/view/<id>`.
/// Mirrors `internal/joburl.LinkedInPosting` and `applied.ts linkedInPosting`.
fn linkedin_posting(page: &str) -> Option<String> {
    let mut parts = split(page)?;
    if !is_linkedin_host(&parts.host) {
        return None;
    }
    let is_job_id = |s: &str| is_digits(s, 5, 20);
    let segs: Vec<&str> = parts.path.split('/').filter(|s| !s.is_empty()).collect();
    let viewed = match segs.as_slice() {
        [jobs, view, slug, ..]
            if jobs.eq_ignore_ascii_case("jobs") && view.eq_ignore_ascii_case("view") =>
        {
            slug.rsplit('-')
                .next()
                .filter(|id| is_job_id(id))
                .map(str::to_owned)
        }
        _ => None,
    };
    let id = viewed.or_else(|| {
        form_map(&parts.query)
            .remove("currentJobId")
            .filter(|id| is_job_id(id))
    })?;
    parts.host = "www.linkedin.com".to_owned();
    Some(format!(
        "{}://{}/jobs/view/{id}",
        parts.scheme,
        parts.host_port()
    ))
}

fn is_linkedin_host(host: &str) -> bool {
    host == "linkedin.com"
        || host
            .strip_suffix(".linkedin.com")
            .is_some_and(|sub| !sub.is_empty() && !sub.starts_with('.'))
}

// Parsing

/// JS `String.prototype.trim`: WhiteSpace, line terminators and U+FEFF.
fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

/// The characters applied.ts refuses before it parses: whitespace, controls, `<`, `>` and `\`.
fn refused(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '<' | '>' | '\\' | '\u{FEFF}') || c.is_control() || c.is_whitespace())
}

/// `https?://` plus one character that can start a host.
fn has_http_host(s: &str) -> bool {
    let after = |scheme: &str| {
        let head = s.get(..scheme.len())?;
        head.eq_ignore_ascii_case(scheme)
            .then(|| &s[scheme.len()..])
    };
    after("https://")
        .or_else(|| after("http://"))
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| !matches!(c, '/' | '?' | '#'))
}

fn split(s: &str) -> Option<Parts> {
    let (scheme, rest) = s.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let standard = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let auth = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if auth.starts_with('[') {
        let (host, after) = auth.split_at(auth.find(']')? + 1);
        match after.strip_prefix(':') {
            Some(port) => (host, Some(port_number(port)?)),
            None if after.is_empty() => (host, None),
            None => return None,
        }
    } else if let Some((host, port)) = auth.rsplit_once(':') {
        (host, Some(port_number(port)?))
    } else {
        (auth, None)
    };
    // One character at a time: str::to_lowercase gives a final sigma its own form, and Swift does not.
    let host: String = host.chars().flat_map(char::to_lowercase).collect();
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    Some(Parts {
        scheme,
        host: host.to_owned(),
        port: port.filter(|p| *p != standard),
        path: path.to_owned(),
        query: query.to_owned(),
    })
}

fn port_number(s: &str) -> Option<i64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|n| *n <= 65535)
}

/// WHATWG path serialisation, then the extension's own slash collapse and trailing-slash strip.
/// `decoding` is the normalizer before 44a2e9fb, kept for old_swift_posting_key only: it percent-decoded each
/// segment and re-encoded only what the serializer escapes, so a%2Db read a-b and a%2Fb two segments.
fn normalize_path(raw: &str, decoding: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in raw.strip_prefix('/').unwrap_or(raw).split('/') {
        let decoded = decoding.then(|| percent_decode(part));
        // WHATWG keeps the escapes a page used (a%2Db stays a%2Db, a%2Fb stays one
        // segment); only "." and ".." in any spelling are dot segments.
        let dots = decoded
            .clone()
            .unwrap_or_else(|| part.to_ascii_lowercase().replace("%2e", "."));
        match dots.as_str() {
            "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(path_encode(decoded.as_deref().unwrap_or(part))),
        }
    }
    let joined = out.join("/");
    let kept: Vec<&str> = joined.split('/').filter(|s| !s.is_empty()).collect();
    format!("/{}", kept.join("/"))
}

/// `application/x-www-form-urlencoded`, first value wins, the way `URLSearchParams.get` does.
fn form_map(query: &str) -> HashMap<String, String> {
    let decode = |s: &str| percent_decode(&s.replace('+', " "));
    let mut out = HashMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.entry(decode(name)).or_insert_with(|| decode(value));
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = escaped_byte(bytes, i);
        out.push(escaped.unwrap_or(bytes[i]));
        i += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Bytes the URL path serializer leaves as themselves. Everything else is `%HH`.
fn path_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic()
            && !matches!(b, b'"' | b'#' | b'<' | b'>' | b'?' | b'`' | b'{' | b'}')
        {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests;
