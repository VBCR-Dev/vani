//! Port of `macos/Sources/VaniApplyKit/SecurityScopedBookmarks.swift`.
//!
//! Creates, resolves, and activates macOS app-scoped security-scoped bookmarks
//! so sandboxed Mac App Store builds (and child `vani` processes inheriting the
//! sandbox) can access user-selected config and state paths across launches.
//! No other system has them: there `create` and `resolve` fail and say so.

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::{Mutex, PoisonError};

#[cfg(target_os = "macos")]
use objc2::{rc::Retained, runtime::Bool};
#[cfg(target_os = "macos")]
use objc2_foundation::{
    NSData, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};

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
    #[cfg(target_os = "macos")]
    {
        let scoped = NSURL::from_file_path(url)
            .ok_or_else(|| anyhow::anyhow!("{} is not a file path", url.display()))?;
        scoped
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::WithSecurityScope,
                None,
                None,
            )
            .map(|data| data.to_vec())
            .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        Err(anyhow::anyhow!(UNSUPPORTED))
    }
}

#[cfg(not(target_os = "macos"))]
const UNSUPPORTED: &str = "security-scoped bookmarks exist only on macOS";

/// The URL itself: a grant belongs to it, not to its path, so what starts one must stop the same one.
#[cfg(target_os = "macos")]
fn resolve_url(data: &[u8]) -> anyhow::Result<(Retained<NSURL>, bool)> {
    let mut is_stale = Bool::NO;
    // SAFETY: `is_stale` is a valid pointer for the whole call.
    unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &NSData::with_bytes(data),
            NSURLBookmarkResolutionOptions::WithSecurityScope,
            None,
            &mut is_stale,
        )
    }
    .map(|url| (url, is_stale.as_bool()))
    .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
}

/// Resolves a stored security-scoped bookmark back into a file path.
pub fn resolve(data: &[u8]) -> anyhow::Result<SecurityScopedBookmarksResolved> {
    #[cfg(target_os = "macos")]
    {
        let (url, is_stale) = resolve_url(data)?;
        let path = url
            .to_file_path()
            .ok_or_else(|| anyhow::anyhow!("the bookmark does not name a file"))?;
        Ok(SecurityScopedBookmarksResolved::new(path, is_stale))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = data;
        Err(anyhow::anyhow!(UNSUPPORTED))
    }
}

/// Holds active security-scoped resource grants for the lifetime of an app
/// session or until replaced by updated settings (AppModel.refreshDraftSettings).
/// A `vani` child signed with `com.apple.security.inherit` (Helper-Inherit.entitlements)
/// inherits the grants active when the app spawns it; the login agents, which launchd
/// starts, hold none, so in a Mac App Store build they see only the App Group defaults.
#[derive(Debug, Default)]
pub struct SecurityScopedBookmarksActiveScopes {
    #[cfg(target_os = "macos")]
    urls: Mutex<Vec<Retained<NSURL>>>,
}

impl SecurityScopedBookmarksActiveScopes {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces any active scopes with the bookmarks in `bookmarks`, returning
    /// the paths for which access was successfully started.
    pub fn replace(&self, bookmarks: &[Vec<u8>]) -> Vec<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            let next: Vec<_> = bookmarks
                .iter()
                .filter_map(|data| resolve_url(data).ok())
                // SAFETY: every URL kept here is stopped once, by `swap`.
                .filter(|(url, _)| unsafe { url.startAccessingSecurityScopedResource() })
                .map(|(url, _)| url)
                .collect();
            let paths = next.iter().filter_map(|url| url.to_file_path()).collect();
            self.swap(next);
            paths
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bookmarks;
            Vec::new()
        }
    }

    /// Holds `next` and lets go of what was held.
    #[cfg(target_os = "macos")]
    fn swap(&self, next: Vec<Retained<NSURL>>) {
        let previous = std::mem::replace(
            &mut *self.urls.lock().unwrap_or_else(PoisonError::into_inner),
            next,
        );
        for url in previous {
            // SAFETY: `replace` started this URL's access, and it left the list above.
            unsafe { url.stopAccessingSecurityScopedResource() };
        }
    }

    pub fn stop_all(&self) {
        #[cfg(target_os = "macos")]
        self.swap(Vec::new());
    }
}

impl Drop for SecurityScopedBookmarksActiveScopes {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests;
