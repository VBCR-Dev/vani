//! `vani jobs gaps --json` (cmd/vani/jobsgaps.go, internal/jobinsight/gaps.go):
//! "what should I learn next", over the roles a jobs selection shows. It is
//! display-only, like the charts: nothing here filters or reorders the list.
//! Vani has already ranked it (skills DevPrism found missing first, by the
//! priority of the roles they block, then keyword-only gaps), so the order is
//! kept as received. Terms and role labels are board content: shown verbatim.

use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use unicode_segmentation::UnicodeSegmentation;

use crate::bank_validator::BankError;
use crate::jobs::{JobFilter, JobView, JobsClient, JobsInsight};
use crate::vani_process::CancelFlag;

// `remote = "Self"` makes the derived code inherent functions, which the trait impls below wrap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct JobsGaps {
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Distinct roles considered, and of those the ones carrying a DevPrism gap analysis.
    pub roles: i64,
    pub with_missing: i64,
    /// false: the target summary was not read, so keyword gaps were not judged
    /// and only DevPrism-found gaps were counted.
    pub target_known: bool,
    /// Gaps found before Vani cut the list to its limit.
    pub total_gaps: i64,
    /// Go writes an empty list as [], never null; a null or absent list is a different reply.
    pub gaps: Vec<JobsGapsGap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insight: Option<JobsInsight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torn: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<i64>,
}

/// One role that asks for a gap; `key` selects it in the Jobs list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobsGapsExample {
    pub key: String,
    pub company: String,
    pub title: String,
}

impl JobsGapsExample {
    pub fn new(
        key: impl Into<String>,
        company: impl Into<String>,
        title: impl Into<String>,
    ) -> JobsGapsExample {
        JobsGapsExample {
            key: key.into(),
            company: company.into(),
            title: title.into(),
        }
    }

    pub fn id(&self) -> &str {
        &self.key
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsGapsGap {
    pub term: String,
    #[serde(rename = "cat")]
    pub category: String,
    /// Roles where it is a gap, and of those the ones DevPrism found it missing in.
    pub roles: i64,
    pub missing: i64,
    /// The summed priority of those roles, and of the ones DevPrism flagged.
    pub weight: f64,
    pub missing_weight: f64,
    pub companies: i64,
    pub examples: Vec<JobsGapsExample>,
}

impl JobsGapsGap {
    /// A gap in `roles` roles of one company, with no category, weight or examples; set those fields for
    /// one that has them.
    pub fn new(term: impl Into<String>, roles: i64) -> JobsGapsGap {
        JobsGapsGap {
            term: term.into(),
            category: String::new(),
            roles,
            missing: 0,
            weight: 0.0,
            missing_weight: 0.0,
            companies: 1,
            examples: Vec::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.term
    }

    /// Why it is a gap: DevPrism's finding, else the target summary not naming it.
    pub fn basis_label(&self) -> String {
        todo!()
    }

    /// "3 roles · 2 companies".
    pub fn reach_label(&self) -> String {
        format!(
            "{} · {}",
            JobsGaps::count(self.roles, "role"),
            JobsGaps::count(self.companies, "company")
        )
    }

    /// The tooltip: what the weights add up.
    pub fn weight_help(&self) -> String {
        todo!()
    }

    pub(crate) fn one(v: f64) -> String {
        format!("{v:.1}")
    }
}

/// The one thing the panel leads with. An unjudged set never reads as "no gaps".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobsGapsStatus {
    /// The selection holds no roles.
    NoRoles,
    /// Roles, but none has a DevPrism analysis and the target summary was not
    /// read: nothing could be judged.
    Unjudged,
    /// Judged, nothing found. `keywords_judged` false: DevPrism gaps only.
    None {
        keywords_judged: bool,
    },
    Listed,
}

impl JobsGaps {
    /// Vani returns at most 200 gaps with 10 examples each, label text cut to
    /// 120 characters: well under 1 MB. A reply past this is not Vani's.
    pub const MAX_REPLY_BYTES: usize = 4 << 20;
    pub const MAX_GAPS: usize = 200;
    pub const MAX_EXAMPLES: usize = 10;

    /// Gaps of the New view with the target summary read and no role analysed; set the other fields for
    /// one that differs.
    pub fn new(roles: i64, gaps: Vec<JobsGapsGap>) -> JobsGaps {
        JobsGaps {
            view: "new".to_owned(),
            query: None,
            roles,
            with_missing: 0,
            target_known: true,
            total_gaps: gaps.len() as i64,
            gaps,
            insight: None,
            torn: None,
            ledger: None,
            records: None,
        }
    }

    /// Decodes one reply, refusing one that is too large, malformed, or that
    /// contradicts itself (a count that cannot add up is never displayed).
    pub fn decode(data: &[u8]) -> Result<JobsGaps, BankError> {
        let _ = data;
        todo!()
    }

    /// Why the reply contradicts itself, or nothing when it adds up.
    fn check(&self) -> Result<(), String> {
        if self.roles < 0 || self.with_missing < 0 || self.with_missing > self.roles {
            return Err("role counts do not add up".to_owned());
        }
        if self.gaps.len() > Self::MAX_GAPS {
            return Err(format!("more than {} gaps", Self::MAX_GAPS));
        }
        if self.total_gaps < self.gaps.len() as i64 {
            return Err("fewer gaps found than listed".to_owned());
        }
        if !self.gaps.is_empty() && self.roles <= 0 {
            return Err("gaps without roles".to_owned());
        }
        let mut seen = HashSet::new();
        for g in &self.gaps {
            if g.term.is_empty() || !seen.insert(g.term.as_str()) {
                return Err("empty or repeated term".to_owned());
            }
            let term = || g.term.graphemes(true).take(40).collect::<String>();
            if g.roles < 1
                || g.roles > self.roles
                || !(0..=g.roles).contains(&g.missing)
                || !(0..=g.roles).contains(&g.companies)
            {
                return Err(format!("counts for “{}” do not add up", term()));
            }
            if ![g.weight, g.missing_weight]
                .iter()
                .all(|w| w.is_finite() && *w >= 0.0)
            {
                return Err(format!("weight of “{}” is not a number", term()));
            }
            if g.examples.len() > Self::MAX_EXAMPLES {
                return Err(format!("too many examples for “{}”", term()));
            }
        }
        Ok(())
    }

    pub fn status(&self) -> JobsGapsStatus {
        todo!()
    }

    pub fn status_text(&self) -> Option<&'static str> {
        todo!()
    }

    /// Shown whenever the target summary was not read and roles were counted.
    pub fn target_note(&self) -> Option<&'static str> {
        todo!()
    }

    /// "Showing 25 of 61", when Vani cut the list.
    pub fn shown_note(&self) -> Option<String> {
        todo!()
    }

    /// "12 roles, 4 with a DevPrism gap analysis".
    pub fn summary_line(&self) -> String {
        format!(
            "{}, {} with a DevPrism gap analysis",
            Self::count(self.roles, "role"),
            self.with_missing
        )
    }

    pub(crate) fn count(n: i64, noun: &str) -> String {
        let _ = (n, noun);
        todo!()
    }
}

impl<'de> Deserialize<'de> for JobsGaps {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let gaps = JobsGaps::deserialize(deserializer)?;
        gaps.check().map_err(de::Error::custom)?;
        Ok(gaps)
    }
}

impl Serialize for JobsGaps {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        JobsGaps::serialize(self, serializer)
    }
}

impl JobsClient {
    pub(crate) fn gaps_arguments(view: JobView, query: &str, filter: &JobFilter) -> Vec<String> {
        let _ = (view, query, filter);
        todo!()
    }

    /// The skills the roles a list with the same arguments shows ask for that
    /// you lack. Display-only. `cancellation` stops it as it does `list`.
    pub fn gaps(
        &self,
        view: JobView,
        query: &str,
        filter: &JobFilter,
        cancellation: Option<&CancelFlag>,
    ) -> anyhow::Result<JobsGaps> {
        let _ = (view, query, filter, cancellation);
        todo!()
    }
}
