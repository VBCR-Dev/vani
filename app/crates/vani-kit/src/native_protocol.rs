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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::agent::AgentClient;
use crate::bank_store::{ActivityEntry, BankStore, Source};
use crate::contacts::ContactsRunning;
use crate::credential_store::CredentialStoring;
use crate::diagnostic_bundle::DiagnosticBundleBackend;
use crate::drafting::DraftRunner;
use crate::job_applied::JobsBackend;
use crate::resume_store::ResumeStore;
use crate::similar_labels::SimilarBackend;

pub const VERSION: i64 = 1;

/// base64 of `ResumeStore::MAX_BYTES` plus padding slack: a longer string is refused before it is decoded.
#[allow(dead_code)]
const MAX_RESUME_BASE64: usize = (ResumeStore::MAX_BYTES as usize).div_ceil(3) * 4 + 8;

#[allow(dead_code)]
const HOST_CHARS: &str = "abcdefghijklmnopqrstuvwxyz0123456789.-";
#[allow(dead_code)]
const COUNT_NAME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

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
    _request: &Value,
    _store: &BankStore,
    _source: Source,
    _options: &NativeProtocolOptions,
    _can_open_resume: bool,
) -> NativeProtocolHandleOutcome {
    todo!()
}

/// Accept only an event name, a hostname and a few named counts: no free text can reach the log.
pub(crate) fn activity_entry(
    _raw: Option<&Value>,
    _source: Source,
) -> Result<ActivityEntry, crate::bank_validator::BankError> {
    todo!()
}
