//! Port of `macos/Sources/VaniApplyKit/NotifierLock.swift`.

use std::fs::File;
use std::path::PathBuf;

use time::OffsetDateTime;

/// The app's claim on run notices. While the app holds an exclusive flock on
/// `<state dir>/app/notifier.lock`, the daemon posts none of its own
/// (internal/notify UnlessHeld, AppLockFile): the daemon is the fallback for
/// when the app is not running. A flock belongs to the open file, so it goes
/// when the app quits or crashes and can never silence the daemon for good.
#[derive(Debug, Default)]
pub struct NotifierLock {
    path: Option<PathBuf>,
    held_since: Option<OffsetDateTime>,
    /// Holds the lock while open: closing the file lets it go.
    file: Option<File>,
}

impl NotifierLock {
    /// AppLockFile in internal/notify/held.go.
    pub const RELATIVE_PATH: &'static str = "app/notifier.lock";

    pub fn new() -> Self {
        Self::default()
    }

    /// The lock file held, or None.
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    /// When the lock was taken: runs that finished before it were the daemon's to announce.
    pub fn held_since(&self) -> Option<OffsetDateTime> {
        self.held_since
    }

    /// Holds the lock for `state_dir` (the state_dir `vani status` reports),
    /// moving it if the state dir changed. None when held; otherwise why not.
    pub fn hold(&mut self, state_dir: &str, now: OffsetDateTime) -> Option<String> {
        let _ = (state_dir, now);
        todo!()
    }

    /// Lets go: from now on the daemon announces runs. Dropping the lock does the same.
    pub fn release(&mut self) {
        self.file = None;
        self.path = None;
        self.held_since = None;
    }
}
