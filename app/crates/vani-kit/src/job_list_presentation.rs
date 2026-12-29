//! Pure presentation rules for the Jobs pane: which postings are the same role,
//! a company's monogram, the score a row shows, and the wording of the list's
//! state lines. No UI here, so each rule is tested without a window.

use std::collections::HashMap;
use std::sync::Arc;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use unicode_segmentation::UnicodeSegmentation;

use crate::jobs::{Job, JobSort, JobView, JobsInsight, JobsPage, PendingTriage, formatted};

/// Postings of one role. Boards repost a role (a new requisition, a second
/// location), so the same company and title can appear under several keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PostingGroups {
    /// Job keys by group, in the order each group first appears in the list.
    pub groups: Vec<Vec<String>>,
    /// Only groups with more than one member, stored once in O(N) total space.
    group_members: Vec<Vec<Arc<Job>>>,
    /// Maps a job key to its index in `group_members`.
    group_index_by_key: HashMap<String, usize>,
    /// Maps a normalized company/title role to its index in `group_members`, for a posting that is not on the page.
    group_index_by_role: HashMap<String, usize>,
}

/// Incremental builder shared by `PostingGroups::new` and `JobsPageIndex::new`
/// so indexing runs in a single pass over the page's jobs.
#[derive(Default)]
pub(crate) struct PostingGroupsBuilder {
    out: Vec<Vec<String>>,
    members: Vec<Vec<Arc<Job>>>,
    /// The role's index in `out` and in `members`.
    slot_by_group_key: HashMap<String, (usize, usize)>,
    role_by_member_slot: HashMap<usize, String>,
    normalized_companies: HashMap<String, String>,
    normalized_titles: HashMap<String, String>,
}

impl PostingGroupsBuilder {
    pub(crate) fn new(capacity: usize) -> PostingGroupsBuilder {
        PostingGroupsBuilder {
            out: Vec::with_capacity(capacity),
            ..PostingGroupsBuilder::default()
        }
    }

    pub(crate) fn append(&mut self, job: &Arc<Job>) {
        let c = self
            .normalized_companies
            .entry(job.company.clone())
            .or_insert_with(|| normalized(&job.company));
        let t = self
            .normalized_titles
            .entry(job.title.clone())
            .or_insert_with(|| normalized(&job.title));
        let Some(role) = role_key(c, t) else {
            self.out.push(vec![job.key.clone()]);
            return;
        };
        if let Some(&(out, members)) = self.slot_by_group_key.get(&role) {
            self.out[out].push(job.key.clone());
            self.members[members].push(job.clone());
        } else {
            let slot = (self.out.len(), self.members.len());
            self.role_by_member_slot.insert(slot.1, role.clone());
            self.slot_by_group_key.insert(role, slot);
            self.out.push(vec![job.key.clone()]);
            self.members.push(vec![job.clone()]);
        }
    }

    pub(crate) fn build(self) -> PostingGroups {
        let mut roles = self.role_by_member_slot;
        let mut built = PostingGroups {
            groups: self.out,
            ..PostingGroups::default()
        };
        for (slot, all) in self.members.into_iter().enumerate() {
            if all.len() < 2 {
                continue;
            }
            let index = built.group_members.len();
            if let Some(role) = roles.remove(&slot) {
                built.group_index_by_role.insert(role, index);
            }
            for job in &all {
                built.group_index_by_key.insert(job.key.clone(), index);
            }
            built.group_members.push(all);
        }
        built
    }
}

impl PostingGroups {
    /// Groups by the normalized (company, title). A job with a blank company or
    /// title is its own group: two unnamed postings are not known to be one role.
    pub fn new(jobs: &[Job]) -> PostingGroups {
        let mut builder = PostingGroupsBuilder::new(jobs.len());
        for job in jobs {
            builder.append(&Arc::new(job.clone()));
        }
        builder.build()
    }

    /// A group's jobs without `key`: a repeated key is one posting listed twice, not a sibling.
    fn members_without(&self, index: usize, key: &str) -> Vec<Arc<Job>> {
        self.group_members[index]
            .iter()
            .filter(|job| job.key != key)
            .cloned()
            .collect()
    }

    /// The other postings of the same role, in list order. Empty when this one
    /// stands alone or the key is unknown.
    pub fn others(&self, key: &str) -> Vec<Arc<Job>> {
        self.group_index_by_key
            .get(key)
            .map_or_else(Vec::new, |index| self.members_without(*index, key))
    }

    /// Like `others`, but a posting that is not on the page (an open detail a refresh or an
    /// Insights link left outside the list) is matched by its normalized company and title.
    pub fn others_of_job(&self, job: &Job) -> Vec<Arc<Job>> {
        if self.group_index_by_key.contains_key(&job.key) {
            return self.others(&job.key);
        }
        group_key(&job.company, &job.title)
            .and_then(|role| self.group_index_by_role.get(&role))
            .map_or_else(Vec::new, |index| self.members_without(*index, &job.key))
    }
}

/// Precomputed per-page indexes built in one pass over `JobsPage::jobs` so
/// views and interactive actions avoid repeated O(N) scans and Unicode folding.
/// The indexes share one copy of each job.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobsPageIndex {
    pub posting_groups: PostingGroups,
    pub by_key: HashMap<String, Arc<Job>>,
    pub without_possible_duplicates: Vec<Arc<Job>>,
    pub all_keys: Vec<String>,
    pub without_possible_duplicates_keys: Vec<String>,
    pub scatter_points: Vec<Arc<Job>>,
}

impl JobsPageIndex {
    pub fn new(jobs: &[Job]) -> JobsPageIndex {
        let mut groups = PostingGroupsBuilder::new(jobs.len());
        let mut index = JobsPageIndex::default();
        for job in jobs {
            let job = Arc::new(job.clone());
            groups.append(&job);
            index
                .by_key
                .entry(job.key.clone())
                .or_insert_with(|| job.clone());
            index.all_keys.push(job.key.clone());
            if !job.is_possible_duplicate() {
                index.without_possible_duplicates.push(job.clone());
                index.without_possible_duplicates_keys.push(job.key.clone());
            }
            if job.age_days.is_some() && job.relevance.is_some() {
                index.scatter_points.push(job);
            }
        }
        index.posting_groups = groups.build();
        index
    }
}

/// A company's identity mark: up to two initials and a stable hue.
#[derive(Clone, Debug, PartialEq)]
pub struct CompanyMonogram {
    pub initials: String,
    /// 0..<1, from a hash that is the same on every launch and every computer.
    pub hue: f64,
}

impl CompanyMonogram {
    pub fn new(company: &str) -> CompanyMonogram {
        CompanyMonogram {
            initials: Self::initials(company),
            hue: Self::hue(company),
        }
    }

    /// First letter or digit of the first two words ("Acme Robotics" is "AR",
    /// "OpenAI" is "O"). A name with none (an emoji) uses its first visible
    /// character; a blank name uses "?".
    pub(crate) fn initials(company: &str) -> String {
        let picked: String = company
            .split_whitespace()
            .filter_map(|word| {
                word.graphemes(true)
                    .find(|c| c.starts_with(char::is_alphanumeric))
            })
            .take(2)
            .map(str::to_uppercase)
            .collect();
        if !picked.is_empty() {
            return picked;
        }
        company
            .trim_start()
            .graphemes(true)
            .next()
            .unwrap_or("?")
            .to_owned()
    }

    /// FNV-1a over the folded name's unicode scalars. A seeded hash
    /// would recolour every company on each launch.
    pub(crate) fn hue(company: &str) -> f64 {
        let hash = normalized(company).chars().fold(2_166_136_261_u32, |h, c| {
            (h ^ u32::from(c)).wrapping_mul(16_777_619)
        });
        f64::from(hash % 360) / 360.0
    }
}

/// The score a row shows, and the word for how it grades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobScore {
    /// 0-100, rounded.
    pub value: i64,
    pub basis: JobScoreBasis,
    pub grade: JobScoreGrade,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobScoreBasis {
    Priority,
    Relevance,
}

impl JobScoreBasis {
    pub fn raw_value(self) -> &'static str {
        match self {
            JobScoreBasis::Priority => "priority",
            JobScoreBasis::Relevance => "relevance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobScoreGrade {
    High,
    Medium,
    Low,
}

impl JobScore {
    /// The cut points the score bars use: 60 and up is high, 35 and up medium.
    pub fn grade(v: i64) -> JobScoreGrade {
        match v {
            60.. => JobScoreGrade::High,
            35.. => JobScoreGrade::Medium,
            _ => JobScoreGrade::Low,
        }
    }

    /// A finite score clamped to 0...100; `None` for a missing or NaN/infinite one.
    /// A check that could not run is not drawn as a zero.
    pub fn display(v: Option<f64>) -> Option<i64> {
        v.filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0).round() as i64)
    }

    /// The score the list's sort ranks by: relevance for the Relevance sort,
    /// priority for every other, each falling back to the other when absent.
    pub fn for_row(job: &Job, sort: JobSort) -> Option<JobScore> {
        // An untriaged posting has no score; one a reply carried anyway is not drawn.
        if job.is_untriaged() {
            return None;
        }
        let priority = (JobScoreBasis::Priority, job.priority);
        let relevance = (JobScoreBasis::Relevance, job.relevance);
        let order = if sort == JobSort::Relevance {
            [relevance, priority]
        } else {
            [priority, relevance]
        };
        order.into_iter().find_map(|(basis, score)| {
            Self::display(score).map(|value| JobScore {
                value,
                basis,
                grade: Self::grade(value),
            })
        })
    }

    pub fn help_text(&self) -> String {
        match self.basis {
            JobScoreBasis::Priority => format!(
                "Priority {} of 100: relevance discounted by age",
                self.value
            ),
            JobScoreBasis::Relevance => format!(
                "Relevance {} of 100: overlap with your target summary and the role's rank or fit",
                self.value
            ),
        }
    }
}

/// `s` without case differences, composed one way.
pub(crate) fn fold_case(s: &str) -> String {
    s.nfc()
        .collect::<String>()
        .to_lowercase()
        .replace('ß', "ss")
        .replace('ς', "σ")
}

/// `s` without case and accent differences. As Foundation does, only Latin, Greek and Cyrillic
/// letters lose their marks: in other scripts a mark makes another letter, not an accent.
pub(crate) fn fold(s: &str) -> String {
    let mut accented = false;
    fold_case(s)
        .nfd()
        .filter(|c| {
            if is_combining_mark(*c) {
                return !accented;
            }
            accented = u32::from(*c) < 0x0510;
            true
        })
        .nfc()
        .collect()
}

/// The identity of a role from its normalized company and title.
fn role_key(company: &str, title: &str) -> Option<String> {
    (!company.is_empty() && !title.is_empty()).then(|| format!("{company}\u{1F}{title}"))
}

/// Lower-cased, accents folded, runs of whitespace collapsed.
pub fn normalized(s: &str) -> String {
    fold(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The identity of a role, or `None` when the company or title is blank.
pub fn group_key(company: &str, title: &str) -> Option<String> {
    role_key(&normalized(company), &normalized(title))
}

/// The sort in words, and which score the badge shows.
pub fn sort_caption(sort: JobSort, view: JobView) -> String {
    if !view.is_ranked() {
        return format!(
            "Sorted by {}. Not triaged yet: no fit, relevance or priority until a run reads these.",
            sort.title()
        );
    }
    let badge = if sort == JobSort::Relevance {
        "relevance"
    } else {
        "priority"
    };
    format!("Sorted by {}. Badge: {badge}.", sort.title())
}

/// "Also posted 12d ago" for one other posting, "3 other postings" for more;
/// `None` when the role stands alone.
pub fn also_posted(others: &[Arc<Job>]) -> Option<String> {
    match others {
        [] => None,
        [other] => Some(match other.age_label() {
            None => "Also posted once more".to_owned(),
            Some(age) if age.ends_with("today") => "Also posted today".to_owned(),
            Some(age) => format!("Also posted {age} ago"),
        }),
        _ => Some(format!("{} other postings", others.len())),
    }
}

/// The count a view tab shows, or `None` when the page or its count is unknown.
/// Unknown is not zero.
pub fn count(page: Option<&JobsPage>, view: JobView) -> Option<i64> {
    page?.counts.get(view.raw_value()).copied()
}

/// "1,186 awaiting triage", or `None` when the count is unknown or nothing waits.
pub fn triage_banner(pending: Option<&PendingTriage>) -> Option<String> {
    pending
        .filter(|p| p.total > 0)
        .map(|p| format!("{} awaiting triage", formatted(p.total)))
}

/// Vani's `insight.warning` (a fixed sentence, never posting text) for the
/// banner above the list, trimmed; `None` when it is absent, empty or blank.
pub fn insight_warning(insight: Option<&JobsInsight>) -> Option<String> {
    insight?
        .warning
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
}

/// "Showing 1,000 of 1,682", or `None` when the list is whole or the numbers
/// make no sense.
pub fn cap_notice(shown: i64, total: i64) -> Option<String> {
    (shown >= 0 && total > shown)
        .then(|| format!("Showing {} of {}", formatted(shown), formatted(total)))
}

/// A description as paragraphs: split at blank lines, line breaks inside a
/// paragraph kept (bullets), surrounding whitespace trimmed, empties dropped.
pub fn paragraphs(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    // The blank line at the end closes the last paragraph.
    for line in text.split('\n').chain([""]) {
        if !line.trim().is_empty() {
            current.push(line);
        } else if !current.is_empty() {
            out.push(current.join("\n").trim().to_owned());
            current.clear();
        }
    }
    out
}

#[cfg(test)]
mod tests;
