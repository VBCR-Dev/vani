//! Port of `macos/Sources/VaniApplyKit/NotifierLock.swift`.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use time::OffsetDateTime;

use crate::app_group::make_private_directory;
use crate::demo_mode::DemoMode;
use crate::vani_process::{open_private, os_error_text};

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
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// When the lock was taken: runs that finished before it were the daemon's to announce.
    pub fn held_since(&self) -> Option<OffsetDateTime> {
        self.held_since
    }

    /// Holds the lock for `state_dir` (the state_dir `vani status` reports),
    /// moving it if the state dir changed. None when held; otherwise why not.
    pub fn hold(&mut self, state_dir: &str, now: OffsetDateTime) -> Option<String> {
        if state_dir.is_empty() {
            return Some("vani reported no state folder".into());
        }
        if DemoMode::root().is_some() {
            return Some("a demo announces no runs".into());
        }
        let target = Path::new(state_dir).join(Self::RELATIVE_PATH);
        if self.file.is_some() && self.path.as_ref() == Some(&target) {
            return None;
        }
        self.release();
        if let Some(dir) = target.parent()
            && let Err(e) = make_private_directory(dir)
        {
            return Some(format!(
                "could not create {}: {}",
                dir.display(),
                os_error_text(&e)
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        let file = match open_private(&mut options, &target) {
            Ok(file) => file,
            Err(e) => {
                return Some(format!(
                    "could not open {}: {}",
                    target.display(),
                    os_error_text(&e)
                ));
            }
        };
        match file.try_lock() {
            Ok(()) => {
                self.file = Some(file);
                self.path = Some(target);
                self.held_since = Some(now);
                None
            }
            Err(TryLockError::WouldBlock) => {
                Some("another copy of Vani Apply announces runs".into())
            }
            Err(TryLockError::Error(e)) => Some(os_error_text(&e)),
        }
    }

    /// Lets go: from now on the daemon announces runs. Dropping the lock does the same.
    pub fn release(&mut self) {
        self.file = None;
        self.path = None;
        self.held_since = None;
    }
}

#[cfg(test)]
mod tests;
