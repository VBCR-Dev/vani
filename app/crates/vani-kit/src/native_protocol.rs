//! Ports `NativeProtocol.swift`: the browsers' request/reply protocol.

// The request/reply protocol the browser extensions speak, identical for the
// Chrome native host (length-prefixed JSON on stdio) and the Safari native
// extension (Foundation objects through SFExtensionMessageKey):
//
//   {"op":"ping"}                         -> {"ok":true,"protocol":1,"rev":N}
//   {"op":"get"}                          -> {"rev":N,"bank":{...}}
//   {"op":"put","baseRev":N,"bank":{...}} -> {"rev":N+1,"droppedSecret":K}
//                                          | {"conflict":true,"rev":M,"bank":{...}}
//   {"op":"log","entry":{"event":...,"host"?:...,"counts"?:{...}}} -> {"ok":true}
//   {"op":"draft","request":{"question":...,"job":{...},"max_words"?:N,"attempt"?:N}}
//                                         -> {"draft","model","evidence_items"} | {"error","code"}
//   {"op":"contacts","request":{"op":"put","key","text"}}
//                                         -> {"stored":true} | {"error","code":"E_JARVIS"|"E_BAD_REQUEST"|"unavailable"}
//   {"op":"contacts","request":{"op":"list"}}
//                                         -> {"keys":[...]} | {"error","code"}
//                                            a missing bank executable is an error, never {"keys":[]}
//   {"op":"contacts","request":{"op":"get","key"}}
//                                         -> {"key","text"} | {"error","code"}
//   {"op":"contacts","request":{"op":"choose","label","kind"}}
//                                         -> {"status":"filled","key","text","review":true}
//                                          | {"status":"none"|"refused"|"empty"|"skipped"|"missing","detail"?}
//                                          | {"status":"not_run","note":"the check did not run",...}
//   {"op":"contacts","request":{"op":"import","items":[{"key","text"}]}}
//                                         -> {"stored":[...],"failed"?}
//                                            the reply names keys, never the values
//   {"op":"jobStart","kind":"draft"|"suggest","request":{...}}
//                                         -> {"job":id} | {"error","code"}
//   {"op":"jobResult","job":id}           -> {"pending":true} | {"done":true,"reply":{...}} | {"error","code"}
//   {"op":"jobFind","url":"https://..."}  -> {"found":bool,"url","matches":N,"ambiguous"?,"job"?:{key,company,title,status,mark?,closed?,matchedOn,row?,repeatApply?,applyFormNote?}}
//                                          | {"error","code"}
//   {"op":"jobMark","key":"gh:acme:123"}  -> {"ok":true,"key","mark":"applied"} | {"error","code"}
//   {"op":"jobsIngest","page":{"url","title"?},"save_search"?:bool,"jobs":[{title,url,company?,location?,snippet?,posted?}]}
//                                         -> `vani jobs ingest --json` output unchanged: {queued,duplicates,rejected,search,analysis}
//                                          | {"error","code"}   (code: bad_request | unsupported | jobs;
//                                            bounds in JobIngest, contract in docs/EXTENSION_INGEST.md)
//   {"op":"resumePut","key":pageKey,"name":"x.pdf","pdf":base64}
//                                         -> {"ok":true,"key","name","bytes","sha256","pickedAt"} | {"error","code"}
//   {"op":"resumeGet","key":pageKey}      -> {"found":false} | {"found":true,"name","bytes","sha256","pickedAt","pdf":base64}
//                                          | {"error","code"}
//   {"op":"resumeInfo","key":pageKey}     -> resumeGet without "pdf"
//   {"op":"resumeRecent"}                 -> {"found":false} | {"found":true,"name","pickedAt"}   the newest binding for any job, by name and date only:
//                                          no key, no bytes, no hash (the one-click offer on a job with no resume)
//   {"op":"resumeUseRecent","key":pageKey} -> resumeGet's reply, after binding the newest binding's PDF to this job (ResumeBinding.bind, as resumePut)
//                                          | {"found":false} when nothing is bound anywhere | {"error","code"}
//   {"op":"resumeDelete","key":pageKey}   -> {"ok":true,"removed":bool} | {"error","code"}
//   {"op":"resumeOpen","key":pageKey}     -> {"ok":true,"name","bytes"} | {"found":false} | {"error","code"}
//                                          the PDF is opened in Preview; the reply has no "pdf" and nothing is logged
//   {"op":"resumeOpenData","name","pdf"}  -> {"ok":true,"name","bytes"} | {"error","code"}
//                                          a PDF the page already holds (just built); not stored, not logged
//   {"op":"similar","texts":[...],"split":k,"private":bool,"min_cos":x}   (2..600 texts of 1..300 characters)
//                                         -> {"available":true,"split":k,"private":bool,"pairs":[{"a","b","cos","tier"}]}
//                                          | {"available":false,"reason":"..."}  (never "no pairs")
//                                          | {"error","code":"bad_request"}   (SimilarLabels.swift; Tessl embeddings via
//                                            `vani answers similar`, pairs across the split only, ≤ 9 s, nothing logged;
//                                            Safari reaches it through the agent, Chrome starts vani itself; either
//                                            reply carries "timing":{"ms","via"[,"warm"]}, SimilarOp.Timing)
//   {"op":"credPut","origin":"https://...","username":"...","password":"..."}
//                                         -> {"ok":true,"origin":"...","updatedAt":"..."} | {"error","code"}
//   {"op":"credGet","origin":"https://..."}
//                                         -> {"found":false} | {"found":true,"origin","username","password","updatedAt"}
//                                          | {"error","code"}
//   {"op":"credListOrigins"}              -> {"origins":[...]} | {"error","code"}
//   {"op":"credDelete","origin":"https://..."}
//                                         -> {"ok":true,"removed":bool} | {"error","code"}
//                                            Keychain-backed origin-scoped credentials (CredentialStore.swift);
//                                            never written to bank.json, fill-reports.jsonl, or activity.jsonl.
//   anything refused                      -> {"error":"..."}
//   any op its lane has no room for       -> {"error":"...","code":"busy"}   (Safari, NativeLanes.swift: the
//                                            request never ran; the Chrome host answers in order and has no lanes)
//
// Merging stays in the extension (one implementation); this side is a
// validated compare-and-swap store. The synchronous "draft" op runs
// `vani draft` and is offered only where a DraftRunner is passed (the Chrome
// host). Jobs run in the Vani Apply agent (Agent.swift), which both browsers
// reach over XPC: that is how the sandboxed Safari extension gets drafts and
// suggestions, since it cannot start `vani` itself.
//
// "jobFind" and "jobMark" (JobApplied.swift) connect the extension to the Jobs
// tab: find reads which tracked posting a page is, mark records Applied after
// the user's click. They run `vani jobs` through the explicit JobsBackend
// passed by the caller: the Chrome host passes its direct client, and Safari
// (whose appex cannot start `vani`) passes XPCAgentClient explicitly. When
// `jobs` is `None` they answer code "unsupported".
//
// The resume ops (ResumeStore.swift) bind one PDF to a job page (its posting key,
// the same reduced URL the extension stores under) and hand it to the tab being
// filled. resumeOpen and resumeOpenData also write a temporary copy and hand that
// URL to `open_resume`, which the host and the Safari appex implement with
// NSWorkspace; the kit itself stays free of AppKit. With no opener those two ops
// answer "unsupported" and write nothing. The log gets an event and a count for a
// put or a delete, never for a read or an open, and never the file name or the page.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use unicode_segmentation::UnicodeSegmentation;

use self::NativeProtocolHandleOutcome::Reply;
use crate::agent::{AgentClient, JobKind};
use crate::bank::{Answer, FieldKind, iso_now};
use crate::bank_store::{ActivityEntry, ActivityEntryEvent, BankStore, PutResult, Source};
use crate::bank_validator::{BankError, strict_int};
use crate::classifier::classify;
use crate::contacts::{self, ContactsRunning, JarvisLocation};
use crate::cover_store::{CoverStore, CoverStoreFailure};
use crate::credential_store::{self, CredentialStoreError, CredentialStoring};
use crate::demo_mode;
use crate::diagnostic_bundle::{self, DiagnosticBundleBackend};
use crate::draft_settings::{base64_decode, base64_encode};
use crate::drafting::DraftRunner;
use crate::fill_reports;
use crate::job_applied::{JobsBackend, MAX_URL_BYTES, checked_key, checked_url};
use crate::job_ingest;
use crate::jobs::JobMark;
use crate::native_messaging;
use crate::resume_binding::{self, ResumeBoundCenter};
use crate::resume_store::{ResumeStore, ResumeStoreEntry, ResumeStoreFailure};
use crate::similar_labels::{self, SimilarBackend};
use crate::sqlite_bank_store::SQLiteBankStoreStoreError;
use crate::vani_process::process_environment;

pub const VERSION: i64 = 1;

/// base64 of `ResumeStore::MAX_BYTES` plus padding slack: a longer string is refused before it is decoded.
const MAX_RESUME_BASE64: usize = ResumeStore::MAX_BYTES.div_ceil(3) * 4 + 8;

const HOST_CHARS: &str = "abcdefghijklmnopqrstuvwxyz0123456789.-";

/// A prepared Preview open: file lookup and temp-copy creation have already completed on the
/// store lane, leaving only the external Preview launch and reply construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeProtocolPreparedOpen {
    pub url: PathBuf,
    pub name: String,
    pub bytes: usize,
    pub failure_message: String,
}

impl NativeProtocolPreparedOpen {
    pub fn new(url: PathBuf, name: String, bytes: usize, failure_message: String) -> Self {
        Self {
            url,
            name,
            bytes,
            failure_message,
        }
    }

    pub fn success_reply(&self) -> Map<String, Value> {
        Map::from_iter([
            ("ok".to_owned(), Value::from(true)),
            ("name".to_owned(), Value::from(self.name.as_str())),
            ("bytes".to_owned(), Value::from(self.bytes)),
        ])
    }

    pub fn failure_reply(&self) -> Map<String, Value> {
        Map::from_iter([
            (
                "error".to_owned(),
                Value::from(self.failure_message.as_str()),
            ),
            ("code".to_owned(), Value::from("io")),
        ])
    }

    pub fn reply(&self, opened: bool) -> Map<String, Value> {
        if opened {
            self.success_reply()
        } else {
            self.failure_reply()
        }
    }
}

/// Outcome of preparing a request when Preview launches may run asynchronously off the store lane.
///
/// No `Debug`: a reply can hold a password (`credGet`) or a contact value.
#[derive(Clone, PartialEq)]
pub enum NativeProtocolHandleOutcome {
    /// Request completed synchronously; send this reply immediately.
    Reply(Map<String, Value>),
    /// Store lookup and temp-copy creation succeeded; launch Preview asynchronously for `url`.
    DeferredOpen(NativeProtocolPreparedOpen),
}

/// Opens a temporary PDF copy in the system's viewer; false when it did not open.
pub type OpenResume = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// What a caller of `handle` or `prepare` can offer beside the bank. An op whose field is `None`
/// answers code "unsupported" (`similar`: a check that did not run).
#[derive(Clone, Default)]
pub struct NativeProtocolOptions {
    pub drafter: Option<DraftRunner>,
    pub agent: Option<Arc<dyn AgentClient>>,
    pub jobs: Option<Arc<dyn JobsBackend>>,
    pub similar: Option<Arc<dyn SimilarBackend>>,
    pub contacts: Option<Arc<dyn ContactsRunning>>,
    pub credentials: Option<Arc<dyn CredentialStoring>>,
    pub diagnostic_bundle: Option<Arc<dyn DiagnosticBundleBackend>>,
}

pub fn handle(
    request: &Value,
    store: &BankStore,
    source: Source,
    options: &NativeProtocolOptions,
    open_resume: Option<&OpenResume>,
) -> Map<String, Value> {
    match prepare(request, store, source, options, open_resume.is_some()) {
        NativeProtocolHandleOutcome::Reply(reply) => reply,
        NativeProtocolHandleOutcome::DeferredOpen(prepared) => match open_resume {
            Some(open) => prepared.reply(open(&prepared.url)),
            None => prepared.failure_reply(),
        },
    }
}

/// Like `handle`, but separates file lookup and temp-copy creation from Preview launch for
/// `resumeOpen`, `resumeOpenData`, and `coverOpen`. Callers such as Safari run `prepare` on the
/// store lane to preserve ordering with `resumePut`/`resumeDelete`, then launch Preview
/// asynchronously without blocking the store lane.
pub fn prepare(
    request: &Value,
    store: &BankStore,
    source: Source,
    options: &NativeProtocolOptions,
    can_open_resume: bool,
) -> NativeProtocolHandleOutcome {
    let Some((req, op)) = request
        .as_object()
        .and_then(|r| Some((r, r.get("op")?.as_str()?)))
    else {
        return Reply(uncoded("request is not an object with an op"));
    };
    let opened = match op {
        "coverOpen" => prepare_cover_open(req, store, can_open_resume),
        "resumeOpen" => prepare_resume_open(req, store, can_open_resume),
        "resumeOpenData" => prepare_resume_open_data(req, can_open_resume),
        _ => {
            return Reply(dispatch(op, req, store, source, options).unwrap_or_else(uncoded));
        }
    };
    opened.unwrap_or_else(Reply)
}

fn object(reply: Value) -> Map<String, Value> {
    match reply {
        Value::Object(reply) => reply,
        _ => Map::new(),
    }
}

fn uncoded(error: impl Display) -> Map<String, Value> {
    object(json!({ "error": error.to_string() }))
}

fn refused(error: impl Display, code: &str) -> Map<String, Value> {
    object(json!({ "error": error.to_string(), "code": code }))
}

fn not_found() -> Map<String, Value> {
    object(json!({ "found": false }))
}

fn no_jobs() -> Map<String, Value> {
    refused("jobs are not available here", "unsupported")
}

fn no_bundle() -> Map<String, Value> {
    refused(
        "diagnostic bundle export is not available here",
        "unsupported",
    )
}

/// The code a `BankError` carries, or `otherwise`.
fn refused_as(error: &anyhow::Error, otherwise: &str) -> Map<String, Value> {
    let code = error
        .downcast_ref::<BankError>()
        .and_then(|e| e.code.as_deref());
    refused(error, code.unwrap_or(otherwise))
}

fn bad(description: impl Into<String>) -> BankError {
    BankError::new(description, None)
}

/// One event and one named count, the only thing an op says about itself in the log. A log that cannot be
/// written does not fail the op it is about.
fn log_count(store: &BankStore, source: Source, event: ActivityEntryEvent, count: &str) {
    let counts = BTreeMap::from([(count.to_owned(), 1)]);
    let _ = store.log(&ActivityEntry::new(
        now(),
        source,
        event,
        None,
        Some(counts),
    ));
}

fn first(text: &str, characters: usize) -> String {
    text.graphemes(true).take(characters).collect()
}

fn now() -> String {
    iso_now(OffsetDateTime::now_utc())
}

/// An error here is answered as `{"error": ...}` with no code.
fn dispatch(
    op: &str,
    req: &Map<String, Value>,
    store: &BankStore,
    source: Source,
    options: &NativeProtocolOptions,
) -> anyhow::Result<Map<String, Value>> {
    let reply = match op {
        "ping" => object(json!({ "ok": true, "protocol": VERSION, "rev": store.read()?.rev })),
        "get" => {
            let snap = store.read()?;
            let raw = snap.bank.encoded()?;
            if raw.len() > native_messaging::CHUNK_THRESHOLD {
                let ranges = native_messaging::chunk_ranges(&raw);
                object(json!({
                    "rev": snap.rev,
                    "chunked": true,
                    "totalBytes": raw.len(),
                    "chunkIndex": 0,
                    "chunkCount": ranges.len(),
                    "chunk": String::from_utf8_lossy(&raw[ranges[0].clone()]),
                }))
            } else {
                // Reuse the bytes already encoded for the size check.
                object(json!({ "rev": snap.rev, "bank": serde_json::from_slice::<Value>(&raw)? }))
            }
        }
        "getChunk" => {
            let asked = strict_int(req.get("rev")).zip(strict_int(req.get("chunkIndex")));
            let Some((rev, index)) =
                asked.and_then(|(rev, i)| Some((rev, usize::try_from(i).ok()?)))
            else {
                return Err(bad("getChunk needs rev and chunkIndex").into());
            };
            let snap = store.read()?;
            if snap.rev != rev {
                return Ok(object(json!({ "conflict": true, "rev": snap.rev })));
            }
            let raw = snap.bank.encoded()?;
            let ranges = native_messaging::chunk_ranges(&raw);
            let Some(range) = ranges.get(index) else {
                return Err(bad("chunkIndex out of range").into());
            };
            object(json!({
                "rev": snap.rev,
                "chunkIndex": index,
                "chunkCount": ranges.len(),
                "chunk": String::from_utf8_lossy(&raw[range.clone()]),
            }))
        }
        "put" => {
            let Some(base) = strict_int(req.get("baseRev")).filter(|b| *b >= 0) else {
                return Err(bad("put needs a non-negative baseRev").into());
            };
            let bank = req.get("bank").ok_or_else(|| bad("put needs a bank"))?;
            match store.put(base, bank)? {
                PutResult::Stored {
                    rev,
                    dropped_secret,
                } => object(json!({ "rev": rev, "droppedSecret": dropped_secret })),
                PutResult::Conflict(snap) => {
                    if snap.bank.encoded()?.len() > native_messaging::CHUNK_THRESHOLD {
                        object(json!({ "conflict": true, "rev": snap.rev, "chunked": true }))
                    } else {
                        object(
                            json!({ "conflict": true, "rev": snap.rev, "bank": snap.bank.json_object()? }),
                        )
                    }
                }
            }
        }
        "patch" => {
            // Validate every row and the delete list before anything is applied: one bad row
            // refuses the whole patch (nothing applied, rev unchanged), never a silent skip.
            let (upsert, delete_keys, base_rev) = match patch_request(req) {
                Ok(checked) => checked,
                Err(e) => return Ok(refused(e, "bad_request")),
            };
            match store.patch(&upsert, &delete_keys, base_rev) {
                Ok(done) => object(
                    json!({ "ok": true, "rev": done.rev, "droppedSecret": done.dropped_secret }),
                ),
                Err(e) => match e.downcast_ref() {
                    Some(SQLiteBankStoreStoreError::Conflict(rev)) => {
                        object(json!({ "conflict": true, "rev": rev }))
                    }
                    _ => return Err(e),
                },
            }
        }
        "log" => {
            store.log(&activity_entry(req.get("entry"), source)?)?;
            object(json!({ "ok": true }))
        }
        "fillReport" => {
            let checked = fill_reports::validate(req.get("report"))
                .zip(fill_reports::validate_meta(req.get("meta")));
            let Some((report, meta)) = checked else {
                let error = "fillReport needs a report and meta the fill report contract accepts";
                return Ok(refused(error, "bad_request"));
            };
            let most = BankStore::DEFAULT_MAX_FILL_REPORT_BYTES;
            store.log_fill_report(&report, &meta, source, OffsetDateTime::now_utc(), most)?;
            object(json!({ "ok": true }))
        }
        "jobStart" => job_start(req, store, source, options),
        "jobResult" => match (&options.agent, req.get("job").and_then(Value::as_str)) {
            (None, _) => no_jobs(),
            (Some(agent), Some(job)) if !job.is_empty() && job.len() <= 64 => agent.result(job),
            _ => refused("jobResult needs a job id", "bad_request"),
        },
        "jobFind" => {
            let Some(jobs) = &options.jobs else {
                return Ok(no_jobs());
            };
            let Some(url) = checked_url(req.get("url")) else {
                let error =
                    format!("jobFind needs an http(s) url of at most {MAX_URL_BYTES} bytes");
                return Ok(refused(error, "bad_request"));
            };
            // Nothing about the page reaches the log: not its URL, not what it matched.
            jobs.find(url)
                .map_or_else(|e| refused(e, "jobs"), |found| found.as_json_object())
        }
        "jobMark" => {
            let Some(jobs) = &options.jobs else {
                return Ok(no_jobs());
            };
            let Some(key) = checked_key(req.get("key")) else {
                return Ok(refused("jobMark needs a posting key", "bad_request"));
            };
            // Applied is the only mark a browser can set. Clearing or hiding a job stays in the app.
            match jobs.mark_applied(key) {
                Ok(()) => {
                    object(json!({ "ok": true, "key": key, "mark": JobMark::Applied.raw_value() }))
                }
                Err(e) => refused(e, "jobs"),
            }
        }
        "jobsIngest" => {
            let Some(jobs) = &options.jobs else {
                return Ok(no_jobs());
            };
            let payload = match job_ingest::payload(req) {
                Ok(payload) => payload,
                Err(e) => return Ok(refused(e, "bad_request")),
            };
            // Nothing about the page or the jobs reaches the log, and errors name rules, not text.
            match jobs
                .ingest(&payload)
                .and_then(|reply| Ok(serde_json::from_slice(&reply)?))
            {
                Ok(Value::Object(reply)) => reply,
                Ok(_) => refused("vani's ingest reply was not an object", "jobs"),
                Err(e) => refused_as(&e, "jobs"),
            }
        }
        "similar" => match (similar_labels::request(req), &options.similar) {
            (None, _) => refused(
                format!(
                    "similar needs 2 to {} texts of 1 to {} characters, a split inside them, private and min_cos",
                    similar_labels::MAX_TEXTS,
                    similar_labels::MAX_TEXT_SCALARS
                ),
                "bad_request",
            ),
            // No backend is a reading, not an error: the extension keeps its own matching. Nothing is logged: not
            // the texts, and not a count per request, which would churn the activity log on every Fill.
            (Some(_), None) => similar_labels::unavailable("unsupported"),
            (Some(request), Some(backend)) => backend.similar(&request),
        },
        "coverGet" | "coverInfo" => {
            cover_op(op, req, store).unwrap_or_else(|e| refused(&e, &e.code))
        }
        "resumePut" | "resumeGet" | "resumeInfo" | "resumeDelete" | "resumeRecent"
        | "resumeUseRecent" => {
            resume_op(op, req, store, source).unwrap_or_else(|e| refused(&e, &e.code))
        }
        // Credentials are isolated in the system's keychain: never log to activity.jsonl, fill-reports.jsonl, or
        // bank.json.
        "credPut" | "credGet" | "credListOrigins" | "credDelete" => match &options.credentials {
            None => refused("credential storage is not available here", "unsupported"),
            Some(held) => {
                credential_op(op, req, held.as_ref()).unwrap_or_else(|e| refused(&e, &e.code))
            }
        },
        "contacts" => contacts_op(req, store, options),
        "draft" => {
            let Some(drafter) = &options.drafter else {
                let error = "drafting is not available here; use Draft in the Vani Apply app";
                return Ok(refused(error, "unsupported"));
            };
            let asked = match DraftRunner::request(req.get("request")) {
                Ok(asked) => asked,
                Err(e) => return Ok(refused(e, "bad_request")),
            };
            let reply = drafter.run(&asked);
            // Only an event and a count reach the log: never the question or the draft.
            let count = if reply.error.is_none() {
                "drafted"
            } else {
                "failed"
            };
            log_count(store, source, ActivityEntryEvent::Draft, count);
            reply.as_json_object()
        }
        "diagnosticBundleChunk" => {
            if options.diagnostic_bundle.is_none() {
                return Ok(no_bundle());
            }
            let (Some(upload), Some(index), Some(count), Some(chunk)) = (
                diagnostic_bundle::checked_upload_id(req.get("uploadId")),
                strict_int(req.get("chunkIndex")),
                strict_int(req.get("chunkCount")),
                req.get("chunk").and_then(Value::as_str),
            ) else {
                let error =
                    "diagnosticBundleChunk needs uploadId, chunkIndex, chunkCount, and chunk";
                return Ok(refused(error, "bad_request"));
            };
            diagnostic_bundle::stage_chunk(&store.directory, &upload, index, count, chunk)
                .unwrap_or_else(|e| refused_as(&e, "io"))
        }
        "diagnosticBundleFinish" => {
            let Some(backend) = &options.diagnostic_bundle else {
                return Ok(no_bundle());
            };
            let upload = diagnostic_bundle::checked_upload_id(req.get("uploadId"));
            let Some((upload, count)) = upload.zip(strict_int(req.get("chunkCount"))) else {
                return Ok(refused(
                    "diagnosticBundleFinish needs uploadId and chunkCount",
                    "bad_request",
                ));
            };
            let export = || -> anyhow::Result<Value> {
                let bank = store.read()?.bank;
                let payload =
                    diagnostic_bundle::assemble_and_clean(&store.directory, &upload, count, &bank)?;
                Ok(serde_json::from_slice(
                    &backend.export_diagnostic_bundle(&payload)?,
                )?)
            };
            match export() {
                Ok(Value::Object(reply)) => reply,
                Ok(_) => refused(
                    "vani's diagnostic bundle reply was not an object",
                    "diagnostic",
                ),
                Err(e) => refused_as(&e, "diagnostic"),
            }
        }
        _ => return Err(bad(format!("unknown op {}", first(op, 40))).into()),
    };
    Ok(reply)
}

fn job_start(
    req: &Map<String, Value>,
    store: &BankStore,
    source: Source,
    options: &NativeProtocolOptions,
) -> Map<String, Value> {
    let Some(agent) = &options.agent else {
        return no_jobs();
    };
    let Some(kind) = req
        .get("kind")
        .and_then(Value::as_str)
        .and_then(JobKind::from_raw_value)
    else {
        return refused("jobStart needs a known kind", "bad_request");
    };
    let Some(body) = req.get("request").filter(|b| b.is_object() || b.is_array()) else {
        return refused("jobStart needs a request object", "bad_request");
    };
    let reply = agent.start(kind.raw_value(), body.to_string().as_bytes());
    // Only an event and a count reach the log: never a label, a posting or a draft.
    if reply.contains_key("job") {
        let (event, count) = if kind.builds_resume() {
            (ActivityEntryEvent::Resume, "building")
        } else {
            (ActivityEntryEvent::Draft, "started")
        };
        log_count(store, source, event, count);
    }
    reply
}

fn contacts_op(
    req: &Map<String, Value>,
    store: &BankStore,
    options: &NativeProtocolOptions,
) -> Map<String, Value> {
    let body = req.get("request").and_then(Value::as_object);
    let op = body
        .and_then(|b| b.get("op")?.as_str())
        .filter(|op| !op.is_empty());
    let Some((body, op)) = body.zip(op) else {
        return refused("contacts needs a request", "E_BAD_REQUEST");
    };
    let mut reply = match &options.contacts {
        Some(contacts) => {
            let reply = contacts.run(body);
            let failed = reply
                .get("failed")
                .and_then(Value::as_array)
                .is_some_and(|f| !f.is_empty());
            let stored = reply.get("stored").is_some_and(Value::is_array);
            if op == "import" && stored && !failed && !reply.contains_key("error") {
                contacts::write(&store.directory);
            }
            reply
        }
        None => contacts::unsupported_reply(),
    };
    // When Jarvis could not be asked, say whether it holds the contacts (set up, or given them by an import):
    // only then may the answer bank's copy be older, and the extension fills it for a look.
    if reply.get("status").and_then(Value::as_str) == Some("not_run") {
        // A jarvis.json whose binary moved is a Jarvis that is set up and broken, not one that is absent.
        let jarvis =
            JarvisLocation::load(&store.directory, &process_environment(), demo_mode::root());
        reply.insert(
            contacts::JARVIS_OWNS_CONTACTS_KEY.to_owned(),
            jarvis.owns_contacts().into(),
        );
    }
    reply
}

/// What a patch asks for: the rows to write, the keys to delete and the revision it was made against.
type PatchRequest = (Vec<Answer>, Vec<String>, Option<i64>);

fn patch_request(req: &Map<String, Value>) -> Result<PatchRequest, BankError> {
    let upsert = match req.get("upsert") {
        None => vec![],
        Some(Value::Array(rows)) => rows
            .iter()
            .enumerate()
            .map(patch_row)
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(bad("patch upsert must be an array")),
    };
    let delete_keys = match req.get("delete") {
        None => vec![],
        Some(raw) => strings(raw).ok_or_else(|| bad("patch delete must be an array of strings"))?,
    };
    let base_rev = match req.get("baseRev") {
        None => None,
        raw => Some(
            strict_int(raw)
                .filter(|n| *n >= 0)
                .ok_or_else(|| bad("patch baseRev must be a non-negative integer"))?,
        ),
    };
    Ok((upsert, delete_keys, base_rev))
}

fn strings(raw: &Value) -> Option<Vec<String>> {
    raw.as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn patch_row((i, element): (usize, &Value)) -> Result<Answer, BankError> {
    let row = element
        .as_object()
        .ok_or_else(|| bad(format!("upsert row {i} is not an object")))?;
    let text = |name: &str| row.get(name).and_then(Value::as_str);
    let key = text("key")
        .ok_or_else(|| bad(format!("upsert row {i} needs a string key")))?
        .to_owned();
    let kind = text("kind")
        .and_then(FieldKind::from_raw_value)
        .ok_or_else(|| bad(format!("upsert row {i} has an unknown kind")))?;
    let value = row
        .get("value")
        .and_then(strings)
        .ok_or_else(|| bad(format!("upsert row {i} needs a value array of strings")))?;
    let labels = optional(row, "labels", i, strings)?.unwrap_or_default();
    let signatures = optional(row, "signatures", i, strings)?.unwrap_or_default();
    let count = |name: &str| match row.get(name) {
        None => Ok(0),
        raw => {
            strict_int(raw).ok_or_else(|| bad(format!("upsert row {i}: {name} is not an integer")))
        }
    };
    let (uses, fills) = (count("uses")?, count("fills")?);
    let string = |v: &Value| v.as_str().map(str::to_owned);
    let updated_at = optional(row, "updatedAt", i, string)?.unwrap_or_else(now);
    let review = optional(row, "review", i, Value::as_bool)?.unwrap_or(false);
    let posting_key = optional(row, "postingKey", i, string)?
        .filter(|k| !k.is_empty())
        .map(|k| first(&k, 2048));
    let described: Vec<&str> = std::iter::once(&key)
        .chain(&labels)
        .map(String::as_str)
        .collect();
    let sensitivity = classify(kind, &described.join(" "), "", "");
    Ok(Answer {
        key,
        labels,
        kind,
        value,
        sensitivity,
        signatures,
        uses,
        fills,
        updated_at,
        review,
        posting_key,
    })
}

/// An absent field is fine; a present one of the wrong type is not.
fn optional<T>(
    row: &Map<String, Value>,
    name: &str,
    i: usize,
    typed: impl Fn(&Value) -> Option<T>,
) -> Result<Option<T>, BankError> {
    let Some(raw) = row.get(name) else {
        return Ok(None);
    };
    typed(raw)
        .map(Some)
        .ok_or_else(|| bad(format!("upsert row {i}: {name} has the wrong type")))
}

fn credential_op(
    op: &str,
    req: &Map<String, Value>,
    credentials: &dyn CredentialStoring,
) -> Result<Map<String, Value>, CredentialStoreError> {
    let text = |name: &str| req.get(name).and_then(Value::as_str);
    if op == "credListOrigins" {
        let held = credentials.list_summaries()?;
        let origins: Vec<&str> = held.iter().map(|s| s.origin.as_str()).collect();
        let items: Vec<Value> = held
            .iter()
            .map(|s| json!({ "origin": s.origin, "username": s.username, "updatedAt": s.updated_at }))
            .collect();
        return Ok(object(json!({ "origins": origins, "items": items })));
    }
    let origin = credential_store::origin(text("origin"))?.canonical;
    Ok(match op {
        "credGet" => match credentials.get(&origin)? {
            None => not_found(),
            Some(cred) => object(json!({
                "found": true,
                "origin": cred.origin,
                "username": cred.username,
                "password": cred.password,
                "updatedAt": cred.updated_at,
            })),
        },
        "credPut" => {
            let username = credential_store::username(text("username"))?;
            let password = credential_store::password(text("password"))?;
            let saved = credentials.put(&origin, &username, &password)?;
            object(json!({ "ok": true, "origin": saved.origin, "updatedAt": saved.updated_at }))
        }
        // credDelete
        _ => object(json!({ "ok": true, "removed": credentials.delete(&origin)? })),
    })
}

fn letters(store: &BankStore) -> CoverStore {
    CoverStore::new(
        store.directory.join("letters"),
        CoverStore::DEFAULT_LOCK_WAIT,
    )
}

fn resumes(store: &BankStore) -> ResumeStore {
    ResumeStore::new(
        store.directory.join("resumes"),
        ResumeStore::DEFAULT_LOCK_WAIT,
    )
}

/// The job page a request names, or the refusal that answers it.
fn page_key<'a>(op: &str, req: &'a Map<String, Value>) -> Result<&'a str, Map<String, Value>> {
    checked_url(req.get("key")).ok_or_else(|| {
        refused(
            format!("{op} needs the job page's http(s) key"),
            "bad_request",
        )
    })
}

fn cover_op(
    op: &str,
    req: &Map<String, Value>,
    store: &BankStore,
) -> Result<Map<String, Value>, CoverStoreFailure> {
    let letters = letters(store);
    let key = match page_key(op, req) {
        Ok(key) => key,
        Err(reply) => return Ok(reply),
    };
    if op == "coverInfo" {
        return Ok(letters.info(key)?.map_or_else(not_found, |e| {
            object(json!({
                "found": true, "name": e.name, "bytes": e.bytes, "textBytes": e.text_bytes, "pickedAt": e.picked_at,
            }))
        }));
    }
    let Some((entry, pdf, body)) = letters.get(key)? else {
        return Ok(not_found());
    };
    let mut out = object(json!({
        "found": true, "name": entry.name, "bytes": entry.bytes, "textBytes": entry.text_bytes,
        "sha256": entry.text_sha256, "pickedAt": entry.picked_at, "body": body,
    }));
    if let Some(pdf) = pdf {
        out.insert("pdf".into(), base64_encode(&pdf).into());
        out.insert("bytes".into(), pdf.len().into());
    }
    Ok(out)
}

fn resume_op(
    op: &str,
    req: &Map<String, Value>,
    store: &BankStore,
    source: Source,
) -> Result<Map<String, Value>, ResumeStoreFailure> {
    let resumes = resumes(store);
    if op == "resumeRecent" {
        // Names the newest binding and nothing else: not its key (another job's address), not its bytes or hash.
        return Ok(resumes.catalog()?.first().map_or_else(not_found, |newest| {
            object(json!({ "found": true, "name": newest.name, "pickedAt": newest.picked_at }))
        }));
    }
    let key = match page_key(op, req) {
        Ok(key) => key,
        Err(reply) => return Ok(reply),
    };
    let described = |e: &ResumeStoreEntry| {
        object(json!({
            "found": true, "name": e.name, "bytes": e.bytes, "sha256": e.sha256, "pickedAt": e.picked_at,
        }))
    };
    let with_pdf = |e: &ResumeStoreEntry, data: &[u8]| {
        let mut out = described(e);
        out.insert("pdf".into(), base64_encode(data).into());
        out
    };
    // The one bind-and-log (also Resume Studio's "Use for this job"): a single key here, so any
    // failure is returned exactly as a failed put was.
    let bind = |data: &[u8], name: &str| {
        let center = ResumeBoundCenter::default_center();
        let bound = resume_binding::bind(
            data,
            name,
            &[key.to_owned()],
            &resumes,
            Some(store),
            source,
            center,
        )?
        .bound;
        let first = bound.into_iter().next().map(|b| b.entry);
        first.ok_or_else(|| ResumeStoreFailure::new("io", "the resume was not bound"))
    };
    Ok(match op {
        "resumePut" => {
            let Some(name) = file_name(req) else {
                return Ok(refused(name_rule("resumePut"), "bad_request"));
            };
            let Some(text) = req.get("pdf").and_then(Value::as_str) else {
                return Ok(refused("resumePut needs the PDF", "bad_request"));
            };
            if text.len() > MAX_RESUME_BASE64 {
                return Ok(resume_too_large());
            }
            let Some(data) = base64_decode(text) else {
                return Ok(refused("the resume arrived damaged", "bad_request"));
            };
            let e = bind(&data, &name)?;
            object(json!({
                "ok": true, "key": key, "name": e.name, "bytes": e.bytes, "sha256": e.sha256, "pickedAt": e.picked_at,
            }))
        }
        "resumeGet" => resumes
            .get(key)?
            .map_or_else(not_found, |(e, data)| with_pdf(&e, &data)),
        "resumeInfo" => resumes.info(key)?.map_or_else(not_found, |e| described(&e)),
        "resumeUseRecent" => {
            // The extension offered "the resume you chose for another job"; the owner clicked it. Bind that PDF to
            // this job through the one bind-and-log, then answer as resumeGet does so the page can attach it.
            let Some(newest) = resumes.catalog()?.into_iter().next() else {
                return Ok(not_found());
            };
            let Some((e, data)) = resumes.get(&newest.key)? else {
                return Ok(not_found());
            };
            let entry = if newest.key == key {
                e
            } else {
                bind(&data, &e.name)?
            };
            with_pdf(&entry, &data)
        }
        // resumeDelete
        _ => {
            let removed = resumes.delete(key)?;
            if removed {
                log_count(store, source, ActivityEntryEvent::Resume, "removed");
            }
            object(json!({ "ok": true, "removed": removed }))
        }
    })
}

fn file_name(req: &Map<String, Value>) -> Option<String> {
    ResumeStore::checked_name(req.get("name")?.as_str()?)
}

fn name_rule(op: &str) -> String {
    format!(
        "{op} needs a file name ending in .pdf, at most {} characters",
        ResumeStore::MAX_NAME_CHARS
    )
}

fn resume_too_large() -> Map<String, Value> {
    refused(
        format!("the resume is over {} KB", ResumeStore::MAX_BYTES / 1024),
        "too_large",
    )
}

/// What opens a PDF here, as the start of a sentence.
const VIEWER: &str = if cfg!(target_os = "macos") {
    "Preview"
} else {
    "The PDF viewer"
};

/// Writes the temporary copy without launching the viewer yet.
fn deferred_open(name: String, data: &[u8], bytes: usize, what: &str) -> Prepared {
    let url = ResumeStore::preview_copy(&name, data, None, demo_mode::root())
        .map_err(|e| refused(&e, &e.code))?;
    let failure = format!("{VIEWER} did not open the {what}");
    Ok(NativeProtocolHandleOutcome::DeferredOpen(
        NativeProtocolPreparedOpen::new(url, name, bytes, failure),
    ))
}

/// An open that is ready for the viewer, or the reply that answers the request instead.
type Prepared = Result<NativeProtocolHandleOutcome, Map<String, Value>>;

fn prepare_cover_open(
    req: &Map<String, Value>,
    store: &BankStore,
    can_open_resume: bool,
) -> Prepared {
    let key = page_key("coverOpen", req)?;
    if !can_open_resume {
        return Err(refused(
            "opening a cover letter is not available here",
            "unsupported",
        ));
    }
    let got = letters(store).get(key).map_err(|e| refused(&e, &e.code))?;
    let (entry, pdf, _) = got.ok_or_else(not_found)?;
    let pdf = pdf.ok_or_else(|| refused("this letter has no PDF", "render"))?;
    deferred_open(entry.name, &pdf, pdf.len(), "cover letter")
}

fn no_opener() -> Map<String, Value> {
    refused("opening a resume is not available here", "unsupported")
}

/// Look up the bound resume and write its temporary copy without launching the viewer yet.
fn prepare_resume_open(
    req: &Map<String, Value>,
    store: &BankStore,
    can_open_resume: bool,
) -> Prepared {
    let key = page_key("resumeOpen", req)?;
    // No opener: refuse before a copy is written. A read is not logged, and the reply has no PDF.
    if !can_open_resume {
        return Err(no_opener());
    }
    let got = resumes(store).get(key).map_err(|e| refused(&e, &e.code))?;
    let (entry, data) = got.ok_or_else(not_found)?;
    deferred_open(
        entry.name,
        &data,
        usize::try_from(entry.bytes).unwrap_or(data.len()),
        "resume",
    )
}

/// Validate a PDF the page already holds and write its temporary copy without launching the viewer yet.
/// It is not stored, and the reply names the file and its size without echoing the PDF.
fn prepare_resume_open_data(req: &Map<String, Value>, can_open_resume: bool) -> Prepared {
    if !can_open_resume {
        return Err(no_opener());
    }
    let name = file_name(req).ok_or_else(|| refused(name_rule("resumeOpenData"), "bad_request"))?;
    let text = req.get("pdf").and_then(Value::as_str);
    let text = text.ok_or_else(|| refused("resumeOpenData needs the PDF", "bad_request"))?;
    if text.len() > MAX_RESUME_BASE64 {
        return Err(resume_too_large());
    }
    let data = base64_decode(text).unwrap_or_default();
    if data.len() > ResumeStore::MAX_BYTES {
        return Err(resume_too_large());
    }
    if data.is_empty() || !ResumeStore::is_pdf(&data) {
        return Err(refused("the resume is not a PDF", "bad_request"));
    }
    deferred_open(name, &data, data.len(), "resume")
}

/// Accept only an event name, a hostname and a few named counts: no free text can reach the log.
pub(crate) fn activity_entry(
    raw: Option<&Value>,
    source: Source,
) -> Result<ActivityEntry, BankError> {
    let entry = raw.and_then(Value::as_object);
    let event = entry.and_then(|e| ActivityEntryEvent::from_raw_value(e.get("event")?.as_str()?));
    let Some((entry, event)) = entry.zip(event) else {
        return Err(bad("log entry needs a known event"));
    };
    let host = match entry.get("host") {
        None => None,
        Some(raw) => {
            let host = raw
                .as_str()
                .filter(|h| !h.is_empty() && h.len() <= 253)
                .map(str::to_lowercase);
            let host = host.filter(|h| h.chars().all(|c| HOST_CHARS.contains(c)));
            Some(host.ok_or_else(|| bad("log entry host is not a hostname"))?)
        }
    };
    let counts = match entry.get("counts") {
        None => None,
        Some(raw) => Some(checked_counts(raw).ok_or_else(|| bad("log entry counts malformed"))?),
    };
    Ok(ActivityEntry::new(now(), source, event, host, counts))
}

fn checked_counts(raw: &Value) -> Option<BTreeMap<String, i64>> {
    let counts = raw.as_object().filter(|c| c.len() <= 10)?;
    let checked = counts.iter().map(|(name, n)| {
        let letters =
            !name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphabetic());
        let n = strict_int(Some(n)).filter(|n| (0..=1_000_000).contains(n))?;
        letters.then(|| (name.clone(), n))
    });
    checked.collect()
}

#[cfg(test)]
pub(crate) mod tests;
