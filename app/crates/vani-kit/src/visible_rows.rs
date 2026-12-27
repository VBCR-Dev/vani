//! Port of `macos/Sources/VaniApplyKit/VisibleRows.swift`.

/// The rows of a lazily loaded list that are on screen, kept from the rows'
/// appear and disappear callbacks, so a view can tell whether the list is
/// scrolled past its first row (macOS 14 has no scroll-offset API for a List).
///
/// It keeps the set of rows on screen rather than one "first row visible"
/// flag: when a tab or filter swaps the rows, SwiftUI may report the new
/// first row appearing before the old one disappears, and a flag left by the
/// last callback would then be wrong. The first row is named when asked, so
/// the answer follows the list as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VisibleRows {
    /// On-screen keys, oldest report first.
    keys: Vec<String>,
}

impl VisibleRows {
    /// Rows report only while on screen, so this is never reached in use; it
    /// bounds the set if a list drops its disappear callbacks.
    pub const MAX_TRACKED: usize = 512;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn count(&self) -> usize {
        self.keys.len()
    }

    pub fn appeared(&mut self, key: &str) {
        self.disappeared(key);
        self.keys.push(key.to_owned());
        let extra = self.keys.len().saturating_sub(Self::MAX_TRACKED);
        self.keys.drain(..extra);
    }

    pub fn disappeared(&mut self, key: &str) {
        self.keys.retain(|k| k != key);
    }

    /// True when rows are on screen and `first` is not one of them. Before any
    /// row reports, or once the list is gone, it is false: nothing to scroll.
    pub fn scrolled_past(&self, first: Option<&str>) -> bool {
        first.is_some_and(|first| !self.keys.is_empty() && !self.keys.iter().any(|k| k == first))
    }
}

#[cfg(test)]
mod tests;
