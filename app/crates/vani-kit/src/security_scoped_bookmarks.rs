//! Port of `macos/Sources/VaniApplyKit/SecurityScopedBookmarks.swift`.
//!
//! Creates, resolves, and activates macOS app-scoped security-scoped bookmarks
//! so sandboxed Mac App Store builds (and child `vani` processes inheriting the
//! sandbox) can access user-selected config and state paths across launches.
//! No other system has them: there `create` and `resolve` fail and say so.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityScopedBookmarksResolved {
    pub url: PathBuf,
    pub is_stale: bool,
}

impl SecurityScopedBookmarksResolved {
    pub fn new(url: PathBuf, is_stale: bool) -> Self {
        Self { url, is_stale }
    }
}

/// Creates an app-scoped security-scoped bookmark for a user-selected file or folder.
pub fn create(url: &Path) -> anyhow::Result<Vec<u8>> {
    let _ = url;
    todo!()
}

/// Resolves a stored security-scoped bookmark back into a file path.
pub fn resolve(data: &[u8]) -> anyhow::Result<SecurityScopedBookmarksResolved> {
    let _ = data;
    todo!()
}

/// Holds active security-scoped resource grants for the lifetime of an app
/// session or until replaced by updated settings (AppModel.refreshDraftSettings).
/// A `vani` child signed with `com.apple.security.inherit` (Helper-Inherit.entitlements)
/// inherits the grants active when the app spawns it; the login agents, which launchd
/// starts, hold none, so in a Mac App Store build they see only the App Group defaults.
#[derive(Debug, Default)]
pub struct SecurityScopedBookmarksActiveScopes {
    urls: Mutex<Vec<PathBuf>>,
}

impl SecurityScopedBookmarksActiveScopes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces any active scopes with the bookmarks in `bookmarks`, returning
    /// the paths for which access was successfully started.
    pub fn replace(&self, bookmarks: &[Vec<u8>]) -> Vec<PathBuf> {
        let _ = bookmarks;
        todo!()
    }

    pub fn stop_all(&self) {
        todo!()
    }
}

impl Drop for SecurityScopedBookmarksActiveScopes {
    fn drop(&mut self) {
        self.stop_all();
    }
}
