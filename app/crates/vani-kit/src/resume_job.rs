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
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value};

use crate::bank_validator::strict_int;
use crate::draft_settings::base64_encode;
use crate::drafting::{
    self, DraftRunner, DraftRunnerInvocation, DraftRunnerInvokeOptions, DraftRunnerKeySource,
};
use crate::job_applied::checked_key;
use crate::resume_store::ResumeStore;
use crate::resume_studio_words::prefix;
use crate::vani_process;

impl DraftRunner {
    /// `vani jobs resume build` is bounded by vani at 360 s (rkbresume.DefaultDeadline); the agent allows 375, as for `resume`.
    pub const RESUME_BUILD_TIMEOUT: Duration = Duration::from_secs(375);
    /// `vani jobs resume use` is bounded by vani at 10 s; the agent allows 25.
    pub const RESUME_USE_TIMEOUT: Duration = Duration::from_secs(25);

    /// Run the keyed job. Never fails: every failure is a reply with a code.
    pub(crate) fn run_resume_job(&self, input: &[u8]) -> Vec<u8> {
        let reply = self
            .resume_job_reply(input)
            .unwrap_or_else(|refused| refused);
        serde_json::to_vec(&reply)
            .unwrap_or_else(|_| br#"{"error":"encoding failed","code":"provider"}"#.to_vec())
    }

    /// The job's reply, or the refusal that ends it early.
    fn resume_job_reply(&self, input: &[u8]) -> Result<Map<String, Value>, Map<String, Value>> {
        let request: Option<Map<String, Value>> = serde_json::from_slice(input).ok();
        let Some(key) = request
            .as_ref()
            .filter(|r| r.len() == 1)
            .and_then(|r| checked_key(r.get("key")))
        else {
            return Err(Self::refusal(
                "bad_request",
                "a keyed resume job needs a posting key and nothing else",
                None,
            ));
        };

        // 1. Build and save a version. A refusal (busy, no_model, kb_changed, timeout, ...) is vani's own, passed on.
        let built = self.step(
            &["jobs", "resume", "build", "--json", key],
            "jobs resume build",
            Self::RESUME_BUILD_TIMEOUT,
            true,
        )?;
        if built.get("error").is_some_and(Value::is_string) {
            return Err(built);
        }
        let Some(version) = strict_int(built.get("version")).filter(|v| *v > 0) else {
            return Err(Self::refusal(
                "bad_reply",
                "vani built a resume but named no version",
                None,
            ));
        };

        // 2. Use it only if the build says it is usable. `use` checks again; this keeps a version that plainly is not from being asked for.
        if let Some((code, message)) = Self::not_usable(&built) {
            return Err(Self::refusal(
                code,
                &format!("the built version v{version} was not used: {message}"),
                Some(version),
            ));
        }

        // 3. Bind it for applying. No model, so no key is read for it.
        let used = self
            .step(
                &[
                    "jobs",
                    "resume",
                    "use",
                    "--json",
                    key,
                    &format!("v{version}"),
                ],
                "jobs resume use",
                Self::RESUME_USE_TIMEOUT,
                false,
            )
            .map_err(|refused| Self::tagged(refused, version))?;
        if used.get("error").is_some_and(Value::is_string) {
            return Err(Self::tagged(used, version));
        }
        let text = |field: &str| used.get(field).and_then(Value::as_str);
        let (true, Some(name), Some(path), Some(sha)) = (
            strict_int(used.get("version")) == Some(version),
            text("name").and_then(ResumeStore::checked_name),
            text("pdf_path"),
            text("pdf_sha256").filter(|s| is_hex(s, 64)),
        ) else {
            let message =
                format!("vani's reply for v{version} was not understood, so it was not used");
            return Err(Self::refusal("bad_reply", &message, Some(version)));
        };

        // 4. Read the PDF vani wrote, and check it is the one `use` vouched for.
        let pdf = Self::read_resume_pdf(path, version, sha, self.state_dir.as_deref())
            .map_err(|f| Self::refusal(&f.code, &f.message, Some(version)))?;

        let mut reply = Map::new();
        reply.insert("pdf".into(), base64_encode(&pdf).into());
        reply.insert("name".into(), name.into());
        reply.insert("bytes".into(), pdf.len().into());
        reply.insert("key".into(), key.into());
        reply.insert("version".into(), version.into());
        if let Some(pages) = strict_int(built.get("pages")).filter(|n| *n >= 0) {
            reply.insert("pages".into(), pages.into());
        }
        if let Some(source) = built.get("source").and_then(Value::as_str) {
            reply.insert("selection".into(), prefix(source, 40).into());
        }
        if let Some(reason) = built
            .get("reason")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
        {
            reply.insert("reason".into(), prefix(reason, 400).into());
        }
        for field in ["notes", "unverified_dropped"] {
            // A list with anything but text in it is not one this reply passes on.
            let list: Option<Vec<&str>> = built
                .get(field)
                .and_then(Value::as_array)
                .and_then(|l| l.iter().map(Value::as_str).collect());
            if let Some(list) = list.filter(|l| !l.is_empty()) {
                reply.insert(
                    field.into(),
                    list.iter().take(40).map(|s| prefix(s, 300)).collect(),
                );
            }
        }
        Ok(reply)
    }

    /// One vani call: its own JSON object (it may hold "error"), or, as the error, what this runner says when
    /// vani could not run or spoke no JSON.
    fn step(
        &self,
        arguments: &[&str],
        name: &str,
        timeout: Duration,
        uses_model: bool,
    ) -> Result<Map<String, Value>, Map<String, Value>> {
        let arguments: Vec<String> = arguments.iter().map(|a| (*a).to_owned()).collect();
        let options = DraftRunnerInvokeOptions {
            timeout: Some(timeout),
            uses_model,
            ..Default::default()
        };
        let out = match self.invoke(&arguments, options) {
            DraftRunnerInvocation::Failure(f) => return Err(f.as_json_object()),
            DraftRunnerInvocation::Output(out) => out,
        };
        if let Ok(object) = serde_json::from_slice(&out.stdout) {
            return Ok(object);
        }
        if uses_model
            && self.keys != DraftRunnerKeySource::NoKey
            && let Some(refusal) = drafting::refusal(&out.stderr)
        {
            return Err(Self::refusal("account", &refusal, None));
        }
        Err(Self::refusal(
            "provider",
            &vani_process::no_reply(&format!("vani {name}"), &out, "without a reply", None),
            None,
        ))
    }

    /// Why a build's reply is not a version to use (its code and message), or none when it is: the fit passed or
    /// soft-passed, the eligibility is current, and there is a PDF. (The store refuses the same for `use`; this is
    /// the early read of the reply the build already gave.)
    pub(crate) fn not_usable(built: &Map<String, Value>) -> Option<(&'static str, String)> {
        let check = |name: &str| {
            built
                .get("checks")
                .and_then(|c| c.get(name))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        };
        let fit = check("fit");
        if fit != "passed" && fit != "soft" {
            return Some((
                "fit",
                format!("its page fit did not pass ({})", prefix(fit, 40)),
            ));
        }
        let eligibility = check("eligibility");
        if eligibility != "current" {
            let code = if eligibility == "stale" {
                "stale"
            } else {
                "unchecked"
            };
            return Some((
                code,
                format!(
                    "its eligibility is {}, not current",
                    prefix(eligibility, 40)
                ),
            ));
        }
        match built.get("pdf_path").and_then(Value::as_str) {
            None | Some("") => Some(("not_usable", "it has no PDF".into())),
            Some(_) => None,
        }
    }

    /// The stored PDF of one version, read within the cap and checked against the hash `use` reported.
    pub(crate) fn read_resume_pdf(
        path: &str,
        version: i64,
        sha256: &str,
        state_dir: Option<&str>,
    ) -> Result<Vec<u8>, ResumeJobRefusal> {
        let refuse = |code: &str, message: &str| {
            Err(ResumeJobRefusal {
                code: code.into(),
                message: message.into(),
            })
        };
        // Split as text: `Path::components` drops a "." before it could be refused.
        let parts: Vec<&str> = path.split(std::path::is_separator).collect();
        let ours = match parts.as_slice() {
            [_, .., resumes, folder, file] => {
                *resumes == "resumes" && is_hex(folder, 64) && *file == format!("v{version}.pdf")
            }
            _ => false,
        };
        if !ours
            || !Path::new(path).is_absolute()
            || path.contains('\0')
            || parts.iter().any(|p| *p == ".." || *p == ".")
        {
            return refuse(
                "bad_reply",
                "vani named a PDF outside its resume store, so it was not read",
            );
        }
        let path = Path::new(path);
        if let Some(state_dir) = state_dir.filter(|d| !d.is_empty()) {
            let resolved = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
            let want = resolved(&Path::new(state_dir).join("resumes"));
            let store = path.parent().and_then(Path::parent);
            if store.map(resolved) != Some(want) {
                return refuse(
                    "bad_reply",
                    "vani named a PDF outside its state folder, so it was not read",
                );
            }
        }
        // `symlink_metadata` does not follow a link: a symlink reads as one, and is refused.
        let too_large = format!("the resume is over {} KB", ResumeStore::MAX_BYTES / 1024);
        match path.symlink_metadata() {
            Ok(m) if m.is_file() => {
                if m.len() > ResumeStore::MAX_BYTES as u64 {
                    return refuse("too_large", &too_large);
                }
            }
            _ => return refuse("not_found", "the version's PDF is not a readable file"),
        }
        let mut data = Vec::new();
        // One byte past the cap: a file that grew since the size was read is still refused, never read whole.
        let read = open_no_follow(path).and_then(|f| {
            f.take(ResumeStore::MAX_BYTES as u64 + 1)
                .read_to_end(&mut data)
        });
        if read.is_err() {
            return refuse("not_found", "the version's PDF could not be read");
        }
        if data.len() > ResumeStore::MAX_BYTES {
            return refuse("too_large", &too_large);
        }
        if !ResumeStore::is_pdf(&data) {
            return refuse(
                "damaged",
                "the version's file is not a PDF, so it was not used",
            );
        }
        if ResumeStore::hex(&data) != sha256.to_ascii_lowercase() {
            return refuse(
                "damaged",
                "the version's PDF does not match its recorded hash, so it was not used",
            );
        }
        Ok(data)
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

fn is_hex(s: &str, length: usize) -> bool {
    s.len() == length && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Opened without following a link: one put there after the file was checked is refused too.
fn open_no_follow(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    options.open(path)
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

#[cfg(test)]
mod tests;
