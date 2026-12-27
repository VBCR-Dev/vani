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

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use time::OffsetDateTime;

use crate::notifier_lock::NotifierLock;
use crate::pipeline::PipelineStatusLastRun;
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
        todo!()
    }
}

// MARK: - Announcing once

/// Remembers which runs were announced. Only the latest run is ever in the
/// record, so the latest key is all there is to remember.
pub trait AnnouncedRuns: Send + Sync {
    fn last_announced(&self) -> Option<String>;
    fn set_last_announced(&self, key: Option<&str>);
}

/// `AnnouncedRuns` in a small JSON settings file, `{"lastAnnouncedRun": key}`.
pub struct DefaultsAnnouncedRuns {
    file: PathBuf,
}

impl DefaultsAnnouncedRuns {
    pub(crate) const KEY: &'static str = "lastAnnouncedRun";

    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }
}

impl AnnouncedRuns for DefaultsAnnouncedRuns {
    fn last_announced(&self) -> Option<String> {
        todo!()
    }

    fn set_last_announced(&self, key: Option<&str>) {
        todo!()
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
    lock: Arc<NotifierLock>,
    /// How long before taking the lock a run may have finished and still be
    /// this app's to announce: `GRACE` when the daemon launched the
    /// app to announce it, else 0.
    handoff_grace: Duration,
}

impl RunAnnouncer {
    pub fn new(
        store: Arc<dyn AnnouncedRuns>,
        poster: Arc<dyn NoticePoster>,
        lock: Arc<NotifierLock>,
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
        todo!()
    }

    /// vani could not answer at all: nothing is posted, and the reason is kept.
    pub fn unreadable(&mut self, error: &str) {
        todo!()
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
