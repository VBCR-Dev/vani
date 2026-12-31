//! Ports `DiagnosticBundle.swift`: exporting a diagnostic capture through `vani support bundle`.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::XPCAgentClient;
use crate::bank::{Answer, Bank, FieldKind};
use crate::bank_validator::BankError;
use crate::chrome_connector::replace_file;
use crate::contacts::JarvisLocationState;
use crate::vani_process;

/// Runs `vani support bundle --diagnostic-stdin --json` on an assembled diagnostic
/// capture payload. Direct in the Chrome native host; routed over XPC to the
/// login agent from Safari's sandboxed app extension.
pub trait DiagnosticBundleBackend: Send + Sync {
    fn export_diagnostic_bundle(&self, payload: &[u8]) -> Result<Vec<u8>, BankError>;
}

/// Always refuses diagnostic export with `error` (used when `draft-settings.json`
/// is unreadable so nothing silently falls back to default config/state).
#[derive(Clone)]
pub struct RefusingDiagnosticBundleBackend {
    pub error: BankError,
}

impl RefusingDiagnosticBundleBackend {
    pub fn new(error: BankError) -> Self {
        Self { error }
    }
}

impl DiagnosticBundleBackend for RefusingDiagnosticBundleBackend {
    fn export_diagnostic_bundle(&self, _payload: &[u8]) -> Result<Vec<u8>, BankError> {
        Err(self.error.clone())
    }
}

/// Direct `vani support bundle --diagnostic-stdin --json` client.
#[derive(Clone)]
pub struct DiagnosticBundleClient {
    pub vani_binary: PathBuf,
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub timeout: Duration,
    pub jarvis: JarvisLocationState,
}

/// `DiagnosticBundleClient::new`'s defaulted arguments.
#[derive(Clone)]
pub struct DiagnosticBundleClientOptions {
    pub config_path: Option<String>,
    pub state_dir: Option<String>,
    pub timeout: Duration,
    pub jarvis: JarvisLocationState,
}

impl Default for DiagnosticBundleClientOptions {
    fn default() -> Self {
        Self {
            config_path: None,
            state_dir: None,
            timeout: DiagnosticBundleClient::TIMEOUT,
            jarvis: JarvisLocationState::Absent,
        }
    }
}

impl DiagnosticBundleClient {
    pub const TIMEOUT: Duration = Duration::from_secs(30);
    pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

    pub fn new(vani_binary: PathBuf, options: DiagnosticBundleClientOptions) -> Self {
        let DiagnosticBundleClientOptions {
            config_path,
            state_dir,
            timeout,
            jarvis,
        } = options;
        Self {
            vani_binary,
            config_path,
            state_dir,
            timeout,
            jarvis,
        }
    }
}

impl DiagnosticBundleBackend for DiagnosticBundleClient {
    fn export_diagnostic_bundle(&self, payload: &[u8]) -> Result<Vec<u8>, BankError> {
        if payload.is_empty() || payload.len() > MAX_ASSEMBLED_PAYLOAD_BYTES {
            return Err(refusal(
                "diagnostic payload size out of bounds",
                "bad_request",
            ));
        }
        let mut env = vani_process::environment(
            self.config_path.as_deref(),
            self.state_dir.as_deref(),
            None,
            crate::demo_mode::root(),
        );
        match &self.jarvis {
            JarvisLocationState::Absent => {}
            JarvisLocationState::Configured(loc) => {
                env.insert("VANI_JARVIS_BINARY".into(), loc.binary.clone());
                env.insert("VANI_JARVIS_ROOT".into(), loc.root.clone());
                if !loc.bank.is_empty() {
                    env.insert("VANI_JARVIS_BANK".into(), loc.bank.clone());
                }
            }
            JarvisLocationState::Broken(reason) => {
                let why = format!("Jarvis is configured but unusable: {reason}");
                return Err(refusal(&why, "E_DIAGNOSTIC_SCREEN"));
            }
        }
        let outcome = vani_process::run(
            &self.vani_binary,
            &["support", "bundle", "--diagnostic-stdin", "--json"],
            &env,
            Some(payload),
            self.timeout,
            Self::MAX_OUTPUT_BYTES,
            None,
            None,
        );
        if let Some(why) = &outcome.launch_error {
            return Err(refusal(why, "diagnostic"));
        }
        if outcome.timed_out {
            let why = format!(
                "vani support bundle timed out after {} s",
                self.timeout.as_secs()
            );
            return Err(refusal(&why, "timeout"));
        }
        if outcome.truncated {
            let why = format!(
                "vani support bundle reply exceeded {} bytes",
                Self::MAX_OUTPUT_BYTES
            );
            return Err(refusal(&why, "diagnostic"));
        }
        if outcome.status == Some(0) {
            return Ok(outcome.stdout);
        }
        let reply = serde_json::from_slice::<Value>(&outcome.stdout).unwrap_or_default();
        if let Some(why) = reply["error"].as_str().filter(|w| !w.is_empty()) {
            return Err(refusal(why, reply["code"].as_str().unwrap_or("diagnostic")));
        }
        let status = outcome
            .status
            .map_or_else(|| "unknown".to_owned(), |s| s.to_string());
        let why = format!("vani support bundle exited with status {status}");
        Err(refusal(&why, "diagnostic"))
    }
}

fn refusal(why: &str, code: &str) -> BankError {
    BankError::new(why, Some(code.to_owned()))
}

// DiagnosticBundleStaging: its members are this module's free functions and constants.
//
// Disk-backed chunk staging for `diagnosticBundleChunk` / `diagnosticBundleFinish`.
// Necessary because per-message transports (Safari appex, Chrome one-shot fallback)
// do not share in-process memory across chunks. Staging directories live under
// `<store_dir>/diag-staging/<upload_id>` with 0700/0600 permissions, are bounded in
// size and chunk count, and are always deleted on finish or stale sweep.

pub const MAX_UPLOAD_ID_LENGTH: usize = 64;
pub const MAX_CHUNK_BYTES: usize = 512 * 1024;
pub const MAX_CHUNK_COUNT: i64 = 16;
pub const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
/// Room for the assembled capture JSON plus bank identifying words injected on finish.
pub const MAX_ASSEMBLED_PAYLOAD_BYTES: usize = MAX_TOTAL_BYTES + 256 * 1024;
pub const STALE_AGE_SECONDS: Duration = Duration::from_secs(600);
pub const STAGING_DIR_NAME: &str = "diag-staging";

const UPLOAD_ID_ALLOWED: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";

const IDENTIFYING_KEY_TOKENS: [&str; 18] = [
    "name",
    "email",
    "mail",
    "phone",
    "mobile",
    "tel",
    "address",
    "street",
    "linkedin",
    "github",
    "gitlab",
    "website",
    "portfolio",
    "twitter",
    "handle",
    "username",
    "referral",
    "emergency",
];

/// The upload id off the wire: 1 to `MAX_UPLOAD_ID_LENGTH` of `UPLOAD_ID_ALLOWED`, so it is safe as a folder name.
pub fn checked_upload_id(raw: Option<&Value>) -> Option<String> {
    let id = raw?.as_str()?;
    is_upload_id(id).then(|| id.to_owned())
}

fn is_upload_id(id: &str) -> bool {
    (1..=MAX_UPLOAD_ID_LENGTH).contains(&id.len())
        && id.chars().all(|c| UPLOAD_ID_ALLOWED.contains(c))
}

fn check_upload(op: &str, upload_id: &str, chunk_count: i64) -> Result<(), BankError> {
    if !is_upload_id(upload_id) {
        return Err(refusal(
            &format!("{op} needs a valid uploadId"),
            "bad_request",
        ));
    }
    if !(1..=MAX_CHUNK_COUNT).contains(&chunk_count) {
        let why = format!("chunkCount must be between 1 and {MAX_CHUNK_COUNT}");
        return Err(refusal(&why, "bad_request"));
    }
    Ok(())
}

fn capture_too_large() -> BankError {
    refusal(
        &format!("diagnostic capture exceeds {MAX_TOTAL_BYTES} bytes"),
        "too_large",
    )
}

/// Refusals are `BankError`; a file that could not be written is its `std::io::Error`.
pub fn stage_chunk(
    store_dir: &Path,
    upload_id: &str,
    chunk_index: i64,
    chunk_count: i64,
    chunk: &str,
) -> anyhow::Result<Map<String, Value>> {
    check_upload("diagnosticBundleChunk", upload_id, chunk_count)?;
    if !(0..chunk_count).contains(&chunk_index) {
        return Err(refusal("chunkIndex out of range", "bad_request").into());
    }
    if chunk.len() > MAX_CHUNK_BYTES {
        let why = format!("chunk exceeds {MAX_CHUNK_BYTES} bytes");
        return Err(refusal(&why, "too_large").into());
    }

    let root = store_dir.join(STAGING_DIR_NAME);
    sweep_stale(&root);
    let upload_dir = root.join(upload_id);
    fs::create_dir_all(&upload_dir)?;
    for dir in [&root, &upload_dir] {
        make_private(dir)?;
    }

    let part = format!("{chunk_index}.part");
    if staged_bytes(&upload_dir, &part).saturating_add(chunk.len() as u64) > MAX_TOTAL_BYTES as u64
    {
        return Err(capture_too_large().into());
    }
    replace_file(&upload_dir.join(part), chunk.as_bytes())?;

    let mut reply = Map::new();
    reply.insert("ok".into(), true.into());
    reply.insert("uploadId".into(), upload_id.into());
    reply.insert("chunkIndex".into(), chunk_index.into());
    reply.insert("chunkCount".into(), chunk_count.into());
    Ok(reply)
}

/// Reassembles all chunks for `upload_id`, injects identifying words from the local
/// answer bank (in-memory only), and deletes the staging directory before returning.
pub fn assemble_and_clean(
    store_dir: &Path,
    upload_id: &str,
    chunk_count: i64,
    bank: &Bank,
) -> anyhow::Result<Vec<u8>> {
    check_upload("diagnosticBundleFinish", upload_id, chunk_count)?;
    let root = store_dir.join(STAGING_DIR_NAME);
    let upload_dir = root.join(upload_id);
    let assembled = assemble(&upload_dir, chunk_count, bank);
    let _ = fs::remove_dir_all(&upload_dir);
    sweep_stale(&root);
    assembled
}

fn assemble(upload_dir: &Path, chunk_count: i64, bank: &Bank) -> anyhow::Result<Vec<u8>> {
    let mut combined = Vec::new();
    for i in 0..chunk_count {
        let part = match fs::File::open(upload_dir.join(format!("{i}.part"))) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let why = format!("missing diagnostic chunk {i} of {chunk_count}");
                return Err(refusal(&why, "bad_request").into());
            }
            part => part?,
        };
        let room = (MAX_TOTAL_BYTES - combined.len()) as u64;
        part.take(room + 1).read_to_end(&mut combined)?;
        if combined.len() > MAX_TOTAL_BYTES {
            return Err(capture_too_large().into());
        }
    }
    let Ok(Value::Object(mut capture)) = serde_json::from_slice(&combined) else {
        return Err(refusal("diagnostic payload is not a JSON object", "bad_request").into());
    };
    let words = bank_identifying_words(bank);
    if !words.is_empty() {
        capture.insert("bank_identifying_words".into(), words.into());
    }
    Ok(serde_json::to_vec(&capture)?)
}

/// Extracts personal/identifying values from the local answer bank for fail-closed
/// screening inside `vani support bundle --diagnostic-stdin`. Never persisted or logged.
pub fn bank_identifying_words(bank: &Bank) -> Vec<String> {
    let mut seen = HashSet::new();
    bank.answers
        .values()
        .filter(|a| is_identifying_answer(a))
        .flat_map(|a| &a.value)
        .map(|v| v.trim())
        .filter(|v| v.graphemes(true).count() >= 3 && seen.insert(v.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

fn is_identifying_answer(answer: &Answer) -> bool {
    if matches!(
        answer.kind,
        FieldKind::Email | FieldKind::Tel | FieldKind::Url
    ) {
        return true;
    }
    let mut haystack = answer.key.clone();
    for label in &answer.labels {
        haystack.push(' ');
        haystack.push_str(label);
    }
    let haystack = haystack.to_lowercase();
    IDENTIFYING_KEY_TOKENS.iter().any(|t| haystack.contains(t))
}

fn make_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// The bytes staged in `upload_dir`, without the part about to be replaced.
fn staged_bytes(upload_dir: &Path, except: &str) -> u64 {
    let entries = fs::read_dir(upload_dir).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_name() != except)
        .filter_map(|e| e.metadata().ok())
        .fold(0, |total, m| total.saturating_add(m.len()))
}

fn sweep_stale(root: &Path) {
    let now = SystemTime::now();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let meta = entry.metadata();
        let modified = meta.as_ref().ok().and_then(|m| m.modified().ok());
        // One whose age cannot be read is stale; one from the future is not.
        let stale = modified.is_none_or(|m| {
            now.duration_since(m)
                .is_ok_and(|age| age > STALE_AGE_SECONDS)
        });
        if stale {
            let path = entry.path();
            let _ = if meta.is_ok_and(|m| m.is_dir()) {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
        }
    }
}

/// Safari's route: diagnostic export runs in the login agent over XPC.
impl DiagnosticBundleBackend for XPCAgentClient {
    fn export_diagnostic_bundle(&self, payload: &[u8]) -> Result<Vec<u8>, BankError> {
        let answer =
            self.call::<Result<Vec<u8>, String>>(Self::INGEST_CALL_TIMEOUT, |agent, done| {
                agent.export_diagnostic_bundle(
                    payload,
                    Box::new(move |data, error| {
                        done.set(data.ok_or_else(|| {
                            error.unwrap_or_else(|| "the agent sent no result".to_owned())
                        }));
                    }),
                );
            });
        match answer {
            Some(reply) => reply.map_err(|why| refusal(&why, "diagnostic")),
            None => {
                let reply = Value::Object(Self::unreachable());
                let why = reply["error"]
                    .as_str()
                    .unwrap_or("the agent sent no result");
                Err(refusal(why, reply["code"].as_str().unwrap_or("diagnostic")))
            }
        }
    }
}

#[cfg(test)]
mod tests;
