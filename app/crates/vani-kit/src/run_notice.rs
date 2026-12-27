//! The app announces each finished daily run once, as a native notification
//! whose click opens the Jobs tab. It reads the run from `vani status --json`
//! (`PipelineStatus::last_run`), the same read the Pipeline tab polls, and never the
//! state folder itself.
//!
//! vani owns the notice: whether to announce, the title and body, the key and
//! the thread (cmd/vani/runnotice.go: decideNotice). The app posts what vani
//! says and keeps only what needs this process: the notifier lock, and the
//! record of which key it already posted. A notice of a version this app does
//! not read is refused loudly, never guessed at.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::notifier_lock::NotifierLock;
use crate::pipeline::{PipelineStatus, PipelineStatusLastRun};
use crate::wire::{WireError, WireObject, WireStruct, wire_struct};

/// The `notice` object in `last_run` (cmd/vani/runnotice.go: noticeFacet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeWire {
    Post {
        title: String,
        body: String,
        thread_id: String,
        key: String,
    },
    /// Nothing to announce, and why.
    Skip(String),
    /// A notice this app cannot read: the reason says so, and the app announces nothing.
    Unsupported(String),
}

impl NoticeWire {
    /// The notice version this app reads (runNoticeVersion in vani).
    pub const SUPPORTED_VERSION: i64 = 1;
}

impl WireStruct for NoticeWire {
    fn from_wire(c: &WireObject) -> Result<Self, WireError> {
        let version: Option<i64> = c.optional("v")?;
        if version != Some(Self::SUPPORTED_VERSION) {
            let seen = version.map_or_else(|| "missing".to_owned(), |v| v.to_string());
            return Ok(Self::Unsupported(format!(
                "vani's run notice is version {seen}; this app reads version {}. Rebuild the app.",
                Self::SUPPORTED_VERSION
            )));
        }
        if !c.required::<bool>("announce")? {
            return Ok(Self::Skip(
                c.optional("reason")?
                    .unwrap_or_else(|| "vani gave no reason".to_owned()),
            ));
        }
        // One at a time: the first part that is missing or empty decides, before a later one is read.
        let unsupported = || {
            Self::Unsupported(
                "vani's run notice says to announce but has no title, body, thread or key"
                    .to_owned(),
            )
        };
        let Some(title) = c.optional::<String>("title")?.filter(|s| !s.is_empty()) else {
            return Ok(unsupported());
        };
        let Some(body) = c.optional::<String>("body")?.filter(|s| !s.is_empty()) else {
            return Ok(unsupported());
        };
        let Some(thread_id) = c.optional::<String>("thread_id")? else {
            return Ok(unsupported());
        };
        let Some(key) = c.optional::<String>("key")?.filter(|s| !s.is_empty()) else {
            return Ok(unsupported());
        };
        Ok(Self::Post {
            title,
            body,
            thread_id,
            key,
        })
    }
}
wire_struct!(NoticeWire);

/// One notification for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunNotice {
    pub title: String,
    pub body: String,
    /// Groups a day's notices together (UNNotificationContent.threadIdentifier).
    pub thread_id: String,
    /// Names the run; a run whose key was announced is never announced again.
    pub key: String,
    /// When the run ended: a run that ended before the app held the notifier
    /// lock was the daemon's to announce.
    pub finished_at: OffsetDateTime,
}

/// What the announcer decided for one read of the run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunNoticeDecision {
    Post(RunNotice),
    /// Nothing to post, and why: a check that could not run says so here
    /// rather than looking like a quiet day.
    Skip(String),
}

impl RunNotice {
    /// vani's notice for the last run, or why there is none. Pure: the caller
    /// checks the lock and the key against what was already announced.
    pub fn read(run: &PipelineStatusLastRun) -> RunNoticeDecision {
        match &run.notice {
            None => RunNoticeDecision::Skip(
                "this vani sends no run notice, so none is announced; rebuild vani".to_owned(),
            ),
            Some(NoticeWire::Unsupported(why) | NoticeWire::Skip(why)) => {
                RunNoticeDecision::Skip(why.clone())
            }
            Some(NoticeWire::Post {
                title,
                body,
                thread_id,
                key,
            }) => match run.finished_at {
                None => RunNoticeDecision::Skip(
                    "vani's run notice has no end time to check against the notifier lock"
                        .to_owned(),
                ),
                Some(finished_at) => RunNoticeDecision::Post(RunNotice {
                    title: title.clone(),
                    body: body.clone(),
                    thread_id: thread_id.clone(),
                    key: key.clone(),
                    finished_at,
                }),
            },
        }
    }
}

// MARK: - Announcing once

/// Remembers which runs were announced. Only the latest run is ever in the
/// record, so the latest key is all there is to remember.
pub trait AnnouncedRuns: Send + Sync {
    fn last_announced(&self) -> Option<String>;
    fn set_last_announced(&self, key: Option<&str>);
}

/// `AnnouncedRuns` in the preferences file: a JSON object whose `lastAnnouncedRun` is the key. The
/// other settings in it are kept.
pub struct DefaultsAnnouncedRuns {
    file: PathBuf,
    /// What was set but could not be saved, so a full disk announces a run once and not at every read.
    unsaved: Mutex<Option<Option<String>>>,
}

impl DefaultsAnnouncedRuns {
    pub(crate) const KEY: &'static str = "lastAnnouncedRun";

    /// A larger file is no settings file.
    const MAX_BYTES: u64 = 1 << 20;

    pub fn new(file: PathBuf) -> Self {
        Self {
            file,
            unsaved: Mutex::new(None),
        }
    }

    /// The settings; an absent or unreadable file has none.
    fn load(&self) -> Map<String, Value> {
        // Never a link, nor a pipe, whose open would wait for a writer.
        if !fs::symlink_metadata(&self.file).is_ok_and(|m| m.is_file()) {
            return Map::new();
        }
        let mut json = Vec::new();
        let read =
            File::open(&self.file).and_then(|f| f.take(Self::MAX_BYTES + 1).read_to_end(&mut json));
        if read.is_err() || json.len() as u64 > Self::MAX_BYTES {
            return Map::new();
        }
        serde_json::from_slice(&json).unwrap_or_default()
    }

    /// Replaces the file by rename, owner-only from the start.
    fn save(&self, settings: &Map<String, Value>) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut name = self.file.file_name().unwrap_or_default().to_owned();
        name.push(format!(
            ".{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = self.file.with_file_name(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options
            .open(&temp)
            .and_then(|mut f| {
                f.write_all(&serde_json::to_vec(settings)?)?;
                f.sync_all()
            })
            .and_then(|()| fs::rename(&temp, &self.file));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }
}

impl AnnouncedRuns for DefaultsAnnouncedRuns {
    fn last_announced(&self) -> Option<String> {
        let unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = unsaved.as_ref() {
            return key.clone();
        }
        self.load()
            .get(Self::KEY)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn set_last_announced(&self, key: Option<&str>) {
        let mut unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
        let mut settings = self.load();
        match key {
            Some(key) => settings.insert(Self::KEY.to_owned(), key.into()),
            None => settings.shift_remove(Self::KEY),
        };
        *unsaved = match self.save(&settings) {
            Ok(()) => None,
            Err(_) => Some(key.map(str::to_owned)),
        };
    }
}

/// Delivers a notice (the system's notification centre in the app, a recorder in tests).
pub trait NoticePoster: Send + Sync {
    fn post(&self, notice: &RunNotice);
}

/// Takes vani's notice, dedupes and posts.
pub struct RunAnnouncer {
    store: Arc<dyn AnnouncedRuns>,
    poster: Arc<dyn NoticePoster>,
    /// Why the last read posted nothing, or `None` after a post.
    last_skip: Option<String>,
    lock: Arc<Mutex<NotifierLock>>,
    /// How long before taking the lock a run may have finished and still be
    /// this app's to announce: `GRACE` when the daemon launched the
    /// app to announce it, else 0.
    handoff_grace: Duration,
}

impl RunAnnouncer {
    pub fn new(
        store: Arc<dyn AnnouncedRuns>,
        poster: Arc<dyn NoticePoster>,
        lock: Arc<Mutex<NotifierLock>>,
        handoff_grace: Duration,
    ) -> Self {
        Self {
            store,
            poster,
            last_skip: None,
            lock,
            handoff_grace,
        }
    }

    /// Why the last read posted nothing, or `None` after a post.
    pub fn last_skip(&self) -> Option<&str> {
        self.last_skip.as_deref()
    }

    /// Announces the run if vani's notice says to and it was never posted.
    ///
    /// Every read first takes (or keeps) the notifier lock in `state_dir`, so the
    /// daemon stops posting as soon as the app is up. A run is the app's only
    /// if it finished after the lock was taken; one that finished before it was
    /// the daemon's, and the app stays quiet rather than announce it twice.
    ///
    /// The key is stored before posting: a crash in between loses one notice
    /// rather than posting it twice.
    pub fn consider(
        &mut self,
        run: &PipelineStatusLastRun,
        state_dir: &str,
        now: OffsetDateTime,
    ) -> RunNoticeDecision {
        let (held, since) = {
            let mut lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            (lock.hold(state_dir, now), lock.held_since())
        };
        let notice = match RunNotice::read(run) {
            RunNoticeDecision::Skip(why) => return self.skip(why),
            RunNoticeDecision::Post(notice) => notice,
        };
        if let Some(held) = held {
            return self.skip(format!(
                "the daemon announces runs, because this app does not hold the notifier lock: {held}"
            ));
        }
        if since.is_some_and(|since| notice.finished_at < since - self.handoff_grace) {
            return self.skip(
                "the run finished before this app took over notices, so the daemon announced it"
                    .to_owned(),
            );
        }
        if self.store.last_announced().as_ref() == Some(&notice.key) {
            return self.skip("this run was already announced".to_owned());
        }
        self.store.set_last_announced(Some(&notice.key));
        self.last_skip = None;
        self.poster.post(&notice);
        RunNoticeDecision::Post(notice)
    }

    fn skip(&mut self, why: String) -> RunNoticeDecision {
        self.last_skip = Some(why.clone());
        RunNoticeDecision::Skip(why)
    }

    /// vani could not answer at all: nothing is posted, and the reason is kept.
    pub fn unreadable(&mut self, error: &str) {
        self.last_skip = Some(format!(
            "vani status could not be read: {}",
            PipelineStatus::bounded(error, 120)
        ));
    }
}

// MARK: - The daemon's handoff (internal/notify ViaApp)
//
// When the app is not running,
// the daemon launches it in the background with `-VaniApplyAnnounce YES`
// instead of posting through osascript, which macOS attributes to Script
// Editor. The run that prompted the launch has often just finished, before the
// app could take the notifier lock, so such a launch announces runs that
// finished up to `GRACE` before it. The daemon passes exactly YES; anything
// else is an ordinary launch, which leaves earlier runs to the daemon.

pub const ARGUMENT: &str = "-VaniApplyAnnounce";
/// Longer than the daemon's wait for the lock (20 s) plus a slow first
/// status read, and short enough that an old run is not news.
pub const GRACE: Duration = Duration::from_secs(10 * 60);

/// The handoff grace for this launch: `GRACE` when `arguments`
/// (the process's, executable first) end the switch with YES, else 0.
pub fn handoff_grace(arguments: &[String]) -> Duration {
    let args = arguments.get(1..).unwrap_or_default();
    match args
        .iter()
        .rposition(|a| a == ARGUMENT)
        .and_then(|i| args.get(i + 1))
    {
        Some(value) if value == "YES" => GRACE,
        _ => Duration::ZERO,
    }
}

#[cfg(test)]
mod tests;
