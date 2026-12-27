//! Port of `macos/Sources/VaniApplyKit/DemoCatalog.swift`.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// Every surface, control, action and anchor of the app a demo can drive. `cmd/vani-demo/catalog.json` is the
/// one copy, embedded here as the Go tool embeds it. An id here is not a promise that it is wired: the live
/// `catalog` op says what is mounted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoCatalog {
    pub version: i64,
    pub surfaces: Vec<DemoCatalogSurface>,
    pub controls: Vec<DemoCatalogControl>,
    pub actions: Vec<DemoCatalogAction>,
    pub anchors: Vec<DemoCatalogAnchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoCatalogSurface {
    pub id: String,
    pub title: String,
    pub group: String,
    pub kind: DemoCatalogSurfaceKind,
    /// Opt-in, off by default or experimental in the code today.
    pub labs: bool,
    pub summary: String,
    /// Opened first by `show`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DemoCatalogSurfaceKind {
    Pane,
    View,
    Sheet,
    Popover,
    Window,
    Section,
}

impl DemoCatalogSurfaceKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Pane => "pane",
            Self::View => "view",
            Self::Sheet => "sheet",
            Self::Popover => "popover",
            Self::Window => "window",
            Self::Section => "section",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoCatalogControl {
    pub id: String,
    pub surface: String,
    pub r#type: DemoCatalogControlKind,
    /// None for a choice whose options depend on the data; those are checked while the control is mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    pub labs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DemoCatalogControlKind {
    Choice,
    Toggle,
    Text,
    Number,
}

impl DemoCatalogControlKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Toggle => "toggle",
            Self::Text => "text",
            Self::Number => "number",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoCatalogAction {
    pub id: String,
    pub surface: String,
    pub summary: String,
    pub labs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoCatalogAnchor {
    pub id: String,
    pub surface: String,
    pub kind: DemoCatalogAnchorKind,
}

/// A region is an anchor `scroll` can also move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DemoCatalogAnchorKind {
    Anchor,
    Region,
}

impl DemoCatalogAnchorKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Region => "region",
        }
    }
}

impl DemoCatalog {
    pub fn current() -> &'static DemoCatalog {
        static CURRENT: LazyLock<DemoCatalog> = LazyLock::new(|| {
            serde_json::from_str(include_str!("../../../../cmd/vani-demo/catalog.json"))
                .expect("the embedded demo catalog matches these types")
        });
        &CURRENT
    }

    pub fn surface(&self, id: &str) -> Option<&DemoCatalogSurface> {
        self.surfaces.iter().find(|s| s.id == id)
    }

    pub fn control(&self, id: &str) -> Option<&DemoCatalogControl> {
        self.controls.iter().find(|c| c.id == id)
    }

    pub fn action(&self, id: &str) -> Option<&DemoCatalogAction> {
        self.actions.iter().find(|a| a.id == id)
    }

    pub fn anchor(&self, id: &str) -> Option<&DemoCatalogAnchor> {
        self.anchors.iter().find(|a| a.id == id)
    }

    /// The surface and its parents, outermost first. Bounded by the catalog's size, so a cycle cannot hang it.
    pub fn path(&self, to: &str) -> Vec<&DemoCatalogSurface> {
        let mut out: Vec<&DemoCatalogSurface> = Vec::new();
        let mut next = self.surface(to);
        while let Some(s) = next.filter(|s| !out.iter().any(|seen| seen.id == s.id)) {
            out.insert(0, s);
            next = s.parent.as_deref().and_then(|p| self.surface(p));
        }
        out
    }
}

#[cfg(test)]
mod tests;
