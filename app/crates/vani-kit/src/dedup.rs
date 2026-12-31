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

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use time::OffsetDateTime;

use crate::bank::{Answer, Bank, MAX_LABELS, MAX_SIGNATURES, Sensitivity, Settings, iso_now};
use crate::bank_validator::BankError;
use crate::classifier;
use crate::editing::{EditError, wordings};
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
        self.value_choices
            .iter()
            .find(|c| c.preselected)
            .map_or(&self.survivor, |c| &c.from_key)
    }

    pub fn plan(&self, allow_cross_kind: bool) -> DedupMergePlan {
        DedupMergePlan {
            survivor: self.survivor.clone(),
            merged: self
                .keys
                .iter()
                .filter(|k| **k != self.survivor)
                .cloned()
                .collect(),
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
        Self {
            survivor: survivor.into(),
            merged,
            value_from: value_from.into(),
            allow_cross_kind,
        }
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
    let settings = &bank.settings;
    // In key order, as the bank holds them.
    let rows: Vec<&Answer> = bank
        .answers
        .values()
        .filter(|a| offered(a, settings))
        .collect();
    if rows.len() < 2 {
        return Vec::new();
    }
    let at: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.key.as_str(), i))
        .collect();
    let mut uf = UnionFind::new(rows.len());

    // Same intent or concept key, over a row's key and each wording.
    let mut concepts: HashMap<&str, String> = HashMap::new();
    let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut intents: HashSet<String> = HashSet::new();
    for (i, r) in rows.iter().enumerate() {
        for text in wordings(r) {
            let concept = concepts.entry(text).or_insert_with(|| {
                let concept = classifier::concept_key(text, "");
                if !concept.is_empty() && concept == classifier::intent_of(text) {
                    intents.insert(concept.clone());
                }
                concept
            });
            if concept.is_empty() {
                continue;
            }
            let members = buckets.entry(concept.clone()).or_default();
            if members.last() != Some(&i) {
                members.push(i);
            }
        }
    }
    buckets.retain(|_, members| members.len() > 1);
    for members in buckets.values() {
        for m in &members[1..] {
            uf.union(members[0], *m);
        }
    }

    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..rows.len() {
        groups.entry(uf.find(i)).or_default().push(i);
    }
    let mut reasons: HashMap<usize, BTreeSet<String>> = HashMap::new();
    for (concept, members) in &buckets {
        let what = if intents.contains(concept) {
            "intent"
        } else {
            "concept"
        };
        reasons
            .entry(uf.find(members[0]))
            .or_default()
            .insert(format!("same {what}: {concept}"));
    }

    let group_of: Vec<usize> = (0..rows.len()).map(|i| uf.find(i)).collect();
    let mut claims = Claims {
        grouped: group_of.iter().map(|g| groups[g].len() > 1).collect(),
        edges: edges(similar, &at, rows.len()),
        assigned: vec![false; rows.len()],
        rows: &rows,
        settings,
        out: Vec::new(),
    };
    // Deterministic groups are the seeds, best survivor first. A row grouped by
    // nothing else joins a seed only on a direct pair with it (with any member of
    // a deterministic group, else with the seed row itself, which outranks every
    // row it claims), so A~B and B~C never put C with A. Unchecked "possible"
    // pairs are a second round over what the first left alone.
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|l, r| rank(rows[*l], rows[*r]));
    for i in &order {
        let group = &groups[&group_of[*i]];
        if group.len() > 1 {
            claims.claim(
                group,
                false,
                reasons.remove(&group_of[*i]).unwrap_or_default(),
            );
        }
    }
    for possible in [false, true] {
        for i in &order {
            claims.claim(&[*i], possible, BTreeSet::new());
        }
    }
    let Claims {
        assigned, mut out, ..
    } = claims;

    // The same answer under different questions, among rows nothing else groups.
    let mut by_value: BTreeMap<(&str, bool, String), Vec<&Answer>> = BTreeMap::new();
    for r in rows
        .iter()
        .zip(&assigned)
        .filter(|(_, assigned)| !**assigned)
        .map(|(r, _)| *r)
    {
        let words = |v: &String| {
            v.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let value = r.value.iter().map(words).collect::<Vec<_>>().join("\n");
        if value.encode_utf16().count() >= MIN_VALUE_CHARS {
            by_value
                .entry((r.sensitivity.raw_value(), r.kind.is_choice(), value))
                .or_default()
                .push(r);
        }
    }
    for same in by_value.values().filter(|same| same.len() > 1) {
        out.push(cluster(
            same,
            vec!["same answer, different question".to_owned()],
            settings,
            false,
        ));
    }
    out.sort_by(|l, r| {
        r.default_selected
            .cmp(&l.default_selected)
            .then_with(|| l.keys.cmp(&r.keys))
    });
    out
}

/// A similar-wording pair as seen from one of its rows.
struct Edge {
    to: usize,
    cos: f64,
    possible: bool,
}

/// Each row's similar-wording pairs. Unknown keys, self pairs, repeats and non-finite scores are ignored.
/// A pair is an edge for one hop only: it never unites groups (no chaining).
fn edges(similar: &[SimilarPair], at: &HashMap<&str, usize>, rows: usize) -> Vec<Vec<Edge>> {
    let mut seen = HashSet::new();
    let mut edges: Vec<Vec<Edge>> = (0..rows).map(|_| Vec::new()).collect();
    for p in similar.iter().filter(|p| p.cos.is_finite() && p.a != p.b) {
        let (Some(&i), Some(&j)) = (at.get(p.a.as_str()), at.get(p.b.as_str())) else {
            continue;
        };
        if seen.insert((i.min(j), i.max(j))) {
            let possible = p.tier.as_deref() == Some("possible");
            edges[i].push(Edge {
                to: j,
                cos: p.cos,
                possible,
            });
            edges[j].push(Edge {
                to: i,
                cos: p.cos,
                possible,
            });
        }
    }
    edges
}

/// The rows taken so far and the clusters they made.
struct Claims<'a> {
    rows: &'a [&'a Answer],
    settings: &'a Settings,
    edges: Vec<Vec<Edge>>,
    /// Whether the row is in a deterministic group, which no seed may take it from.
    grouped: Vec<bool>,
    assigned: Vec<bool>,
    out: Vec<DedupCluster>,
}

impl Claims<'_> {
    fn claim(&mut self, seed: &[usize], possible: bool, mut reasons: BTreeSet<String>) {
        if seed.iter().any(|m| self.assigned[*m]) {
            return;
        }
        let mut members = seed.to_vec();
        let mut lowest: Option<f64> = None;
        for e in seed.iter().flat_map(|m| &self.edges[*m]) {
            if e.possible == possible && !self.assigned[e.to] && !self.grouped[e.to] {
                self.assigned[e.to] = true;
                members.push(e.to);
                lowest = Some(lowest.map_or(e.cos, |l| l.min(e.cos)));
            }
        }
        if members.len() < 2 {
            return;
        }
        for m in seed {
            self.assigned[*m] = true;
        }
        if let Some(cos) = lowest {
            reasons.insert(format!("similar wording {cos:.2}"));
        }
        let rows: Vec<&Answer> = members.iter().map(|m| self.rows[*m]).collect();
        self.out.push(cluster(
            &rows,
            reasons.into_iter().collect(),
            self.settings,
            !possible,
        ));
    }
}

/// The survivor order: most used, then newest, then the smaller key.
fn rank(l: &Answer, r: &Answer) -> Ordering {
    r.uses
        .cmp(&l.uses)
        .then_with(|| r.updated_at.cmp(&l.updated_at))
        .then_with(|| l.key.cmp(&r.key))
}

fn cluster(
    rows: &[&Answer],
    reasons: Vec<String>,
    settings: &Settings,
    selected: bool,
) -> DedupCluster {
    let mut ranked = rows.to_vec();
    ranked.sort_by(|l, r| rank(l, r));
    let survivor = ranked[0];
    let mut by_key = rows.to_vec();
    by_key.sort_by(|l, r| l.key.cmp(&r.key));
    let others: Vec<Answer> = by_key
        .iter()
        .filter(|a| a.key != survivor.key)
        .map(|a| (*a).clone())
        .collect();
    // Newest value first; on a tie the survivor's, then the smaller key.
    let mut by_newest = by_key.clone();
    by_newest.sort_by(|l, r| {
        r.updated_at
            .cmp(&l.updated_at)
            .then_with(|| (l.key != survivor.key).cmp(&(r.key != survivor.key)))
    });
    let mut seen = HashSet::new();
    let mut value_choices: Vec<DedupValueChoice> = Vec::new();
    for r in by_newest.into_iter().filter(|r| seen.insert(&r.value)) {
        value_choices.push(DedupValueChoice {
            from_key: r.key.clone(),
            value: r.value.clone(),
            preselected: value_choices.is_empty(),
        });
    }
    DedupCluster {
        keys: by_key.iter().map(|a| a.key.clone()).collect(),
        survivor: survivor.key.clone(),
        value_choices,
        reasons,
        blocked: guard_reason(survivor, &others, settings, false),
        cross_kind: rows
            .iter()
            .any(|a| a.kind.is_choice() != survivor.kind.is_choice()),
        default_selected: selected,
    }
}

// Guards

fn classify(a: &Answer, labels: &[String]) -> Sensitivity {
    classifier::classify(a.kind, &format!("{} {}", a.key, labels.join(" ")), "", "")
}

/// Why merging `others` into `survivor` is refused, or None. Messages name the row at fault.
pub(crate) fn guard_reason(
    survivor: &Answer,
    others: &[Answer],
    settings: &Settings,
    allow_cross_kind: bool,
) -> Option<String> {
    let mut all = std::iter::once(survivor).chain(others);
    if let Some(a) = all.clone().find(|a| a.sensitivity == Sensitivity::Secret) {
        return Some(format!(
            "“{}” looks like a secret; secrets are never merged.",
            a.key
        ));
    }
    if !settings.capture_self_id
        && let Some(a) = all.find(|a| a.sensitivity == Sensitivity::SelfID)
    {
        return Some(format!(
            "“{}” is a self-identification answer; turn self-identification on in Settings to merge it.",
            a.key
        ));
    }
    if let Some(a) = others
        .iter()
        .find(|a| a.sensitivity != survivor.sensitivity)
    {
        return Some(format!(
            "“{}” is {} but “{}” is {}.",
            a.key,
            a.sensitivity.raw_value(),
            survivor.key,
            survivor.sensitivity.raw_value()
        ));
    }
    if !allow_cross_kind
        && let Some(a) = others
            .iter()
            .find(|a| a.kind.is_choice() != survivor.kind.is_choice())
    {
        return Some(format!(
            "“{}” is a {} answer and “{}” is {}: choice and text answers are not merged unless you allow it.",
            a.key,
            a.kind.raw_value(),
            survivor.key,
            survivor.kind.raw_value()
        ));
    }
    let reclassified = |others: &[Answer]| {
        classify(survivor, &merged_labels(survivor, others).0) != survivor.sensitivity
    };
    if reclassified(others) {
        let culprit = others
            .iter()
            .find(|a| reclassified(std::slice::from_ref(a)));
        let named = culprit.map_or("these rows".to_owned(), |a| format!("“{}”", a.key));
        return Some(format!(
            "Merging {named} into “{}” would change its sensitivity.",
            survivor.key
        ));
    }
    None
}

/// The survivor's wordings, then each merged row's key, then theirs; over the cap the
/// merged keys are kept first (they are what the form is matched by), then wordings in order.
///
/// Returns the labels and the number dropped.
pub(crate) fn merged_labels(survivor: &Answer, others: &[Answer]) -> (Vec<String>, usize) {
    let mut order: Vec<(&String, bool)> = Vec::new();
    let mut at: HashMap<&String, usize> = HashMap::new();
    let own = survivor.labels.iter().map(|l| (l, false));
    let keys = others.iter().map(|o| (&o.key, true));
    let theirs = others.iter().flat_map(|o| &o.labels).map(|l| (l, false));
    for (label, must) in own.chain(keys).chain(theirs) {
        let i = *at.entry(label).or_insert(order.len());
        if i == order.len() {
            order.push((label, must));
        }
        order[i].1 |= must;
    }
    let musts = order
        .iter()
        .filter(|(_, must)| *must)
        .count()
        .min(MAX_LABELS);
    let mut room = (musts, MAX_LABELS - musts);
    let labels: Vec<String> = order
        .iter()
        .filter(|(_, must)| {
            let left = if *must { &mut room.0 } else { &mut room.1 };
            let fits = *left > 0;
            *left -= usize::from(fits);
            fits
        })
        .map(|(label, _)| (*label).clone())
        .collect();
    let dropped = order.len() - labels.len();
    (labels, dropped)
}

// Merging

/// The row a plan would produce, or why it cannot. Reads only.
pub fn merged(
    bank: &Bank,
    plan: &DedupMergePlan,
    now: OffsetDateTime,
) -> Result<DedupMerged, BankError> {
    let refused = |why: String| BankError::new(why, None);
    if plan.merged.is_empty() {
        return Err(refused(format!(
            "Choose at least one row to merge into “{}”.",
            plan.survivor
        )));
    }
    let distinct: HashSet<&String> = plan.merged.iter().collect();
    if distinct.len() != plan.merged.len() || distinct.contains(&plan.survivor) {
        return Err(refused(format!(
            "The rows to merge must be distinct from each other and from “{}”.",
            plan.survivor
        )));
    }
    let row = |key: &String| {
        let gone = || {
            refused(format!(
                "“{key}” is no longer in the bank; nothing was merged."
            ))
        };
        bank.answers.get(key).cloned().ok_or_else(gone)
    };
    let survivor = row(&plan.survivor)?;
    let others = plan.merged.iter().map(row).collect::<Result<Vec<_>, _>>()?;
    let all = || std::iter::once(&survivor).chain(&others);
    let source = all().find(|a| a.key == plan.value_from).ok_or_else(|| {
        refused("The chosen answer must come from one of the merged rows.".to_owned())
    })?;
    if let Some(why) = guard_reason(&survivor, &others, &bank.settings, plan.allow_cross_kind) {
        return Err(refused(why));
    }

    let (labels, dropped_labels) = merged_labels(&survivor, &others);
    let mut seen = HashSet::new();
    let mut signatures: Vec<String> = all()
        .flat_map(|a| &a.signatures)
        .filter(|s| seen.insert(*s))
        .cloned()
        .collect();
    let dropped_signatures = signatures.len().saturating_sub(MAX_SIGNATURES);
    signatures.truncate(MAX_SIGNATURES);
    let answer = Answer {
        labels,
        signatures,
        uses: saturating_sum(all().map(|a| a.uses)),
        fills: saturating_sum(all().map(|a| a.fills)),
        value: source.value.clone(),
        review: source.review,
        updated_at: iso_now(now),
        ..survivor.clone()
    };
    Ok(DedupMerged {
        answer,
        dropped_labels,
        dropped_signatures,
    })
}

/// Apply plans in order, all or nothing: on any refusal `bank` is left as it was.
pub fn merge(
    bank: &mut Bank,
    plans: &[DedupMergePlan],
    now: OffsetDateTime,
) -> Result<(), BankError> {
    let mut work = bank.clone();
    for plan in plans {
        let merged = merged(&work, plan, now)?;
        work.answers.insert(plan.survivor.clone(), merged.answer);
        for key in &plan.merged {
            work.answers.remove(key);
        }
    }
    *bank = work;
    Ok(())
}

fn saturating_sum(counts: impl Iterator<Item = i64>) -> i64 {
    counts.fold(0_i64, |total, n| {
        total.saturating_add(n.max(0)).min(MAX_COUNT)
    })
}

// A new wording

/// `key`'s row with `label` added as another wording of the same question.
///
/// Refusals are `EditError` (empty or duplicate wording) or `BankError`.
pub fn adding_wording(
    label: &str,
    key: &str,
    bank: &Bank,
    now: OffsetDateTime,
) -> anyhow::Result<Answer> {
    let refused = |why: String| anyhow::Error::from(BankError::new(why, None));
    let text = classifier::normalize_label(label);
    if text.encode_utf16().count() < 2 {
        return Err(EditError::EmptyQuestion.into());
    }
    let a = bank
        .answers
        .get(key)
        .ok_or_else(|| refused(format!("“{key}” is no longer in the bank.")))?;
    if !offered(a, &bank.settings) {
        return Err(refused(format!(
            "“{key}” is a {} answer and cannot take new wordings here.",
            a.sensitivity.raw_value()
        )));
    }
    if wordings(a).any(|w| w == text) {
        return Ok(a.clone());
    }
    if bank.answers.contains_key(&text) {
        return Err(EditError::Duplicate(text).into());
    }
    if a.labels.len() >= MAX_LABELS {
        return Err(refused(format!(
            "“{key}” already has {MAX_LABELS} wordings."
        )));
    }
    let mut out = a.clone();
    out.labels.push(text);
    if classify(&out, &out.labels) != a.sensitivity {
        return Err(refused(format!(
            "That wording would change the sensitivity of “{key}”, so it was not added."
        )));
    }
    out.updated_at = iso_now(now);
    Ok(out)
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
        }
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

#[cfg(test)]
mod tests;
