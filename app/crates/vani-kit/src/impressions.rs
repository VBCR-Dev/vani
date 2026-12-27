//! A screen reports the rows it shows to `vani impressions log`
//! (cmd/vani/impressions.go), so an unmarked posting can count as seen-and-passed
//! when the ranking is measured. The request holds keys and 1-based positions
//! and nothing else: never a title, company or description. Go keeps a key once
//! per slate, so reporting the same slate again on a refresh costs nothing.

use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, UtcOffset};

use crate::jobs::{JobView, JobsClient};

/// Where a reported row was shown; the values `--surface` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImpressionSurface {
    Jobs,
    Audit,
}

impl ImpressionSurface {
    pub fn raw_value(self) -> &'static str {
        match self {
            ImpressionSurface::Jobs => "jobs",
            ImpressionSurface::Audit => "audit",
        }
    }
}

/// One row on screen: its key, 1-based position, and (for sampled rows such
/// as audit cards) its stratum and inclusion probability.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImpressionRow {
    pub key: String,
    pub position: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p_select: Option<f64>,
}

impl ImpressionRow {
    pub fn new(
        key: impl Into<String>,
        position: usize,
        source: Option<String>,
        p_select: Option<f64>,
    ) -> ImpressionRow {
        ImpressionRow {
            key: key.into(),
            position,
            source,
            p_select,
        }
    }
}

/// `vani impressions log --json`'s reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct JobsClientImpressionsLogged {
    pub(crate) logged: i64,
}

/// `JobsClient::log_impressions`'s defaulted arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct ImpressionsOptions {
    pub section: String,
    /// The position of the first key.
    pub first_position: i64,
    pub source: Option<String>,
    pub p_select: Option<f64>,
}

impl Default for ImpressionsOptions {
    fn default() -> ImpressionsOptions {
        ImpressionsOptions {
            section: String::new(),
            first_position: 1,
            source: None,
            p_select: None,
        }
    }
}

impl JobsClient {
    /// How many of the top rows a refresh reports: a screenful, not the list.
    pub const IMPRESSION_ROWS: usize = 20;
    /// vani's own bound on one request; a larger list is cut here, not sent.
    pub(crate) const MAX_IMPRESSION_ROWS: usize = 200;

    /// The slate of a Jobs refresh: one per view per local day, so refreshing
    /// the same view again the same day reports nothing new and a new day is a
    /// new slate. `offset` is the local one at `day`.
    pub fn jobs_slate(view: JobView, day: OffsetDateTime, offset: UtcOffset) -> String {
        let _ = (view, day, offset);
        todo!()
    }

    /// `s` as the token Go's feedback log takes: lower case, anything outside
    /// letters, digits and `_:-.` becomes `-`, at most 64 characters.
    pub fn slate_token(s: &str) -> String {
        let _ = s;
        todo!()
    }

    pub(crate) fn impressions_arguments(
        surface: ImpressionSurface,
        slate: &str,
        section: &str,
    ) -> Vec<String> {
        let _ = (surface, slate, section);
        todo!()
    }

    /// The request body: `keys` in display order from `first_position`, at most `MAX_IMPRESSION_ROWS`.
    ///
    /// vani takes source and p_select together or not at all (and refuses the whole request otherwise), so a
    /// sampled row with no stratum or no usable probability is logged as a plain row.
    pub(crate) fn impressions_request(
        keys: &[String],
        first_position: i64,
        source: Option<&str>,
        p_select: Option<f64>,
    ) -> anyhow::Result<Vec<u8>> {
        let _ = (keys, first_position, source, p_select);
        todo!()
    }

    /// Reports `keys` (in display order, the first at `options.first_position`) as shown on
    /// `surface` in `slate`, and returns how many rows vani had not already
    /// logged for that slate. Nothing is sent for an empty list.
    pub fn log_impressions(
        &self,
        surface: ImpressionSurface,
        slate: &str,
        keys: &[String],
        options: &ImpressionsOptions,
    ) -> anyhow::Result<i64> {
        let _ = (surface, slate, keys, options);
        todo!()
    }
}
