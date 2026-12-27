//! Port of `macos/Sources/VaniApplyKit/Dedup.swift`.
//!
//! Duplicate unification for the answer bank. Pure: it reads a Bank and returns
//! proposals, or applies a merge plan to a Bank value; the app writes the result
//! through BankStore::update, which validates it and bumps the revision once.
//!
//! Rows are grouped by: the same intent or concept key over a row's key and
//! wordings (classifier::concept_key; these chain), a similar-wording pair supplied
//! by the caller (a row joins only on a direct pair with the cluster's survivor or
//! deterministic group; pairs of tier "possible" form clusters unchecked by
//! default), and, only among rows nothing else groups, an identical
//! answer under different questions (never selected by default). Every merge is
//! guarded: a row whose sensitivity differs, a secret, self-identification while
//! the bank's setting is off, choice mixed with text, and a merge that would
//! reclassify the survivor are all refused with a reason naming the row.

use time::OffsetDateTime;

use crate::bank::{Answer, Bank, Sensitivity, Settings};
use crate::bank_validator::BankError;
use crate::similar_labels::SimilarPair;

/// An answer shorter than this (after normalizing) is too generic to group by ("yes", "no").
pub(crate) const MIN_VALUE_CHARS: usize = 5;
/// Largest counter the validator keeps. A larger sum is read back as 0, and sqlite3_bind_int cannot store it.
pub(crate) const MAX_COUNT: i64 = i32::MAX as i64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupValueChoice {
    /// The row whose value (and draft flag) this choice takes.
    pub from_key: String,
    pub value: Vec<String>,
    pub preselected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupCluster {
    pub keys: Vec<String>,
    pub survivor: String,
    pub value_choices: Vec<DedupValueChoice>,
    pub reasons: Vec<String>,
    /// Why this cluster cannot be merged as proposed, or None.
    pub blocked: Option<String>,
    /// Choice and text answers are mixed; merging needs `allow_cross_kind`.
    pub cross_kind: bool,
    /// False for clusters that rest on an identical answer alone.
    pub default_selected: bool,
}

impl DedupCluster {
    pub fn id(&self) -> String {
        self.keys.join("\u{1F}")
    }

    pub fn preselected_value_key(&self) -> &str {
        self.value_choices.iter().find(|c| c.preselected).map_or(&self.survivor, |c| &c.from_key)
    }

    pub fn plan(&self, allow_cross_kind: bool) -> DedupMergePlan {
        DedupMergePlan {
            survivor: self.survivor.clone(),
            merged: self.keys.iter().filter(|k| **k != self.survivor).cloned().collect(),
            value_from: self.preselected_value_key().to_owned(),
            allow_cross_kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupMergePlan {
    pub survivor: String,
    pub merged: Vec<String>,
    pub value_from: String,
    pub allow_cross_kind: bool,
}

impl DedupMergePlan {
    pub fn new(
        survivor: impl Into<String>,
        merged: Vec<String>,
        value_from: impl Into<String>,
        allow_cross_kind: bool,
    ) -> Self {
        Self { survivor: survivor.into(), merged, value_from: value_from.into(), allow_cross_kind }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DedupMerged {
    pub answer: Answer,
    pub dropped_labels: usize,
    pub dropped_signatures: usize,
}

/// A row the merge may touch at all: not a secret, and self-identification only when the bank opts in.
pub fn offered(a: &Answer, settings: &Settings) -> bool {
    match a.sensitivity {
        Sensitivity::Secret => false,
        Sensitivity::SelfID => settings.capture_self_id,
        Sensitivity::Standard => true,
    }
}

// Finding clusters

pub fn clusters(bank: &Bank, similar: &[SimilarPair]) -> Vec<DedupCluster> {
    todo!()
}

// Guards

/// Why merging `others` into `survivor` is refused, or None. Messages name the row at fault.
pub(crate) fn guard_reason(
    survivor: &Answer,
    others: &[Answer],
    settings: &Settings,
    allow_cross_kind: bool,
) -> Option<String> {
    todo!()
}

/// The survivor's wordings, then each merged row's key, then theirs; over the cap the
/// merged keys are kept first (they are what the form is matched by), then wordings in order.
///
/// Returns the labels and the number dropped.
pub(crate) fn merged_labels(survivor: &Answer, others: &[Answer]) -> (Vec<String>, usize) {
    todo!()
}

// Merging

/// The row a plan would produce, or why it cannot. Reads only.
pub fn merged(bank: &Bank, plan: &DedupMergePlan, now: OffsetDateTime) -> Result<DedupMerged, BankError> {
    todo!()
}

/// Apply plans in order, all or nothing: on any refusal `bank` is left as it was.
pub fn merge(bank: &mut Bank, plans: &[DedupMergePlan], now: OffsetDateTime) -> Result<(), BankError> {
    todo!()
}

// A new wording

/// `key`'s row with `label` added as another wording of the same question.
///
/// Refusals are `EditError` (empty or duplicate wording) or `BankError`.
pub fn adding_wording(label: &str, key: &str, bank: &Bank, now: OffsetDateTime) -> anyhow::Result<Answer> {
    todo!()
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(count: usize) -> Self {
        Self { parent: (0..count).collect() }
    }

    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        let mut cur = x;
        while self.parent[cur] != root {
            let next = self.parent[cur];
            self.parent[cur] = root;
            cur = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[ra.max(rb)] = ra.min(rb);
        }
    }
}
