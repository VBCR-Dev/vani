//! Port of `macos/Sources/VaniApplyKit/CoverLetter.swift`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::drafting::{DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions, json_object};
use crate::wire::WireObject;

/// Runs `vani cover`'s tracked commands. Build saves a version. Use is what the
/// extension may fetch. The reply paths are under the state directory's letters
/// folder. Letter text and letterhead are not logged.
#[derive(Clone)]
pub struct CoverLetterClient {
    pub runner: DraftRunner,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverLetterClientSaved {
    pub version: i64,
    pub pdf: bool,
    pub code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverLetterClientUsed {
    pub version: i64,
    pub pdf: bool,
    pub text_path: String,
    pub pdf_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverLetterClientOutcome<Value> {
    Success(Value),
    Failure { code: String, message: String },
}

impl CoverLetterClient {
    /// The default of `new`'s `timeout`.
    pub const TIMEOUT: Duration = Duration::from_secs(120);

    pub fn new(runner: DraftRunner, timeout: Duration) -> Self {
        Self { runner, timeout }
    }

    pub fn build(&self, key: &str) -> CoverLetterClientOutcome<CoverLetterClientSaved> {
        self.run("build", key, true, |reply| {
            let version = reply
                .lenient::<i64>("version")
                .filter(|v| *v >= 1)
                .ok_or("the cover letter was not saved")?;
            Ok(CoverLetterClientSaved {
                version,
                pdf: reply.lenient("pdf").unwrap_or(false),
                code: reply.lenient("code"),
            })
        })
    }

    pub fn r#use(&self, key: &str) -> CoverLetterClientOutcome<CoverLetterClientUsed> {
        self.run("use", key, false, |reply| {
            let unusable = "the cover letter could not be used";
            Ok(CoverLetterClientUsed {
                version: reply
                    .lenient::<i64>("version")
                    .filter(|v| *v >= 1)
                    .ok_or(unusable)?,
                pdf: reply.lenient("pdf").unwrap_or(false),
                text_path: reply.lenient_text("text_path").ok_or(unusable)?,
                pdf_path: reply.lenient_text("pdf_path"),
            })
        })
    }

    /// A file under `<state>/letters` that is a version's text or PDF. Symlinks are refused.
    pub fn read_allowed(&self, path: &str, max: usize) -> Option<Vec<u8>> {
        let state = self.runner.state_dir.as_deref().filter(|s| !s.is_empty())?;
        let root = standardized(&Path::new(state).join("letters"))?;
        let file = standardized(Path::new(path))?;
        if file == root || !file.starts_with(&root) {
            return None;
        }
        // Looked at before it is opened, so a FIFO never blocks; then the opened file is what is measured,
        // so nothing swapped in between is read.
        if !std::fs::symlink_metadata(&file).ok()?.is_file() {
            return None;
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        let opened = options.open(&file).ok()?;
        let about = opened.metadata().ok()?;
        if !about.is_file() || about.len() == 0 || about.len() > max as u64 {
            return None;
        }
        let mut data = Vec::new();
        opened.take(max as u64 + 1).read_to_end(&mut data).ok()?;
        (data.len() <= max).then_some(data)
    }

    /// `vani jobs cover <verb>` on the posting `key`. `decode` reads a reply that says the command
    /// worked, or gives what to say of one that does not.
    fn run<T>(
        &self,
        verb: &str,
        key: &str,
        uses_model: bool,
        decode: impl FnOnce(&WireObject) -> Result<T, &'static str>,
    ) -> CoverLetterClientOutcome<T> {
        let failure = |code: &str, message: &str| CoverLetterClientOutcome::Failure {
            code: code.into(),
            message: message.into(),
        };
        if key.is_empty() || key.len() > 512 || key.starts_with('-') || key.contains(|c| c < ' ') {
            return failure("bad_request", "this posting's key is not one Vani issued");
        }
        let arguments = ["jobs", "cover", verb, "--json", key].map(str::to_owned);
        let options = DraftRunnerInvokeOptions {
            timeout: Some(self.timeout),
            uses_model,
            max_output_bytes: 256 * 1024,
            extra_environment: BTreeMap::from([("VANI_NO_KEYCHAIN".to_owned(), "1".to_owned())]),
            ..Default::default()
        };
        let out = match self.runner.invoke(&arguments, options) {
            DraftRunnerInvocation::Output(out) => out,
            DraftRunnerInvocation::Failure(reply) => {
                return failure(
                    reply.code.as_deref().unwrap_or("provider"),
                    reply
                        .error
                        .as_deref()
                        .unwrap_or("vani could not be started"),
                );
            }
        };
        let Some(reply) = json_object(&out.stdout).map(WireObject::new) else {
            return failure(
                "unreadable_reply",
                "vani jobs cover did not reply with JSON",
            );
        };
        decode(&reply).map_or_else(
            |why| {
                let text = |key: &str, absent: &str| {
                    reply.lenient(key).unwrap_or_else(|| absent.to_owned())
                };
                failure(&text("code", "failed"), &text("error", why))
            },
            CoverLetterClientOutcome::Success,
        )
    }
}

/// `path` made absolute, with `.` and `..` taken out by their spelling alone: no link is followed.
fn standardized(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in std::path::absolute(path).ok()?.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
