// Ports DedupTests. A sum past the largest counter, followed into the store, is in bank_store's tests.

use super::*;
use crate::bank::{FieldKind, MAX_LABELS, MAX_SIGNATURES};
use crate::bank_store::tests::{answer, bank_of, temp_store};
use crate::bank_validator;

fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| (*s).to_owned()).collect()
}

fn row(key: &str) -> Answer {
    answer(key, "v")
}

fn valued(key: &str, value: &str) -> Answer {
    answer(key, value)
}

fn used(key: &str, uses: i64) -> Answer {
    Answer { uses, ..row(key) }
}

fn sensed(key: &str, sensitivity: Sensitivity) -> Answer {
    Answer {
        sensitivity,
        ..row(key)
    }
}

fn pair(a: &str, b: &str, cos: f64) -> SimilarPair {
    SimilarPair::new(a.to_owned(), b.to_owned(), cos, None)
}

fn tiered(a: &str, b: &str, cos: f64, tier: &str) -> SimilarPair {
    SimilarPair::new(a.to_owned(), b.to_owned(), cos, Some(tier.to_owned()))
}

fn plan(survivor: &str, merged: &[&str], value_from: &str) -> DedupMergePlan {
    DedupMergePlan::new(survivor, strings(merged), value_from, false)
}

/// The keys of each cluster.
fn grouped(clusters: &[DedupCluster]) -> Vec<Vec<&str>> {
    clusters
        .iter()
        .map(|c| c.keys.iter().map(String::as_str).collect())
        .collect()
}

fn refused(bank: &Bank, plans: &[DedupMergePlan]) -> String {
    let mut copy = bank.clone();
    let e = merge(&mut copy, plans, now()).unwrap_err();
    assert_eq!(&copy, bank, "a refused merge changes nothing");
    e.to_string()
}

fn linked_in() -> Vec<Answer> {
    let row =
        |key: &str, value: &str, signatures: &[&str], (uses, fills), updated_at: &str| Answer {
            signatures: strings(signatures),
            uses,
            fills,
            updated_at: updated_at.to_owned(),
            ..valued(key, value)
        };
    let new = ("https://linkedin.com/in/new", "2026-09-01T00:00:00.000Z");
    vec![
        row(
            "linkedin",
            "https://linkedin.com/in/old",
            &["a|1", "b|2"],
            (5, 2),
            "2026-01-01T00:00:00.000Z",
        ),
        Answer {
            labels: strings(&["linkedin profile url", "your linkedin"]),
            review: true,
            ..row(
                "linkedin profile url",
                new.0,
                &["b|2", "c|3"],
                (3, 4),
                new.1,
            )
        },
        row(
            "your linkedin profile",
            "https://linkedin.com/in/mid",
            &[],
            (1, 1),
            "2026-05-01T00:00:00.000Z",
        ),
    ]
}

const LINKED_IN: [&str; 3] = ["linkedin", "linkedin profile url", "your linkedin profile"];

// Finding

#[test]
fn linked_in_rows_form_one_cluster_with_survivor_and_newest_value() {
    let all = clusters(&bank_of(linked_in()), &[]);
    assert_eq!(grouped(&all), [LINKED_IN]);
    let c = &all[0];
    assert_eq!(c.survivor, "linkedin", "most used");
    assert!(c.default_selected);
    assert_eq!(c.blocked, None);
    let choices: Vec<_> = c
        .value_choices
        .iter()
        .map(|v| (v.from_key.as_str(), v.preselected))
        .collect();
    let want = [
        ("linkedin profile url", true),
        ("your linkedin profile", false),
        ("linkedin", false),
    ];
    assert_eq!(choices, want, "the newest is preselected");
    assert_eq!(c.preselected_value_key(), "linkedin profile url");
    assert!(
        c.reasons.iter().any(|r| r.starts_with("same concept")),
        "{:?}",
        c.reasons
    );
}

#[test]
fn the_survivor_tie_breaks_on_newest_then_key() {
    let newer = Answer {
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
        ..used("linkedin profile url", 2)
    };
    let tie = bank_of([used("your linkedin profile", 2), used("linkedin", 2), newer]);
    assert_eq!(
        clusters(&tie, &[])[0].survivor,
        "linkedin profile url",
        "newest"
    );
    let tie = bank_of([
        used("your linkedin profile", 2),
        used("linkedin profile url", 2),
    ]);
    assert_eq!(
        clusters(&tie, &[])[0].survivor,
        "linkedin profile url",
        "then the key"
    );
}

#[test]
fn an_intent_groups_different_wordings() {
    let b = bank_of([
        row("are you legally authorized to work in the united states"),
        used("do you have the right to work in the us", 2),
    ]);
    let all = clusters(&b, &[]);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].keys.len(), 2);
    assert!(
        all[0].reasons.iter().any(|r| r.starts_with("same intent")),
        "{:?}",
        all[0].reasons
    );
}

#[test]
fn identical_answers_under_different_questions_are_shown_but_not_selected() {
    let b = bank_of([
        valued("favourite colour", "Ultramarine blue"),
        valued("shirt shade", "ultramarine  Blue"),
        valued("short one", "yes"),
        valued("short two", "yes"),
    ]);
    let all = clusters(&b, &[]);
    assert_eq!(
        grouped(&all),
        [["favourite colour", "shirt shade"]],
        "a generic answer such as yes does not group"
    );
    assert!(!all[0].default_selected);
    assert_eq!(all[0].reasons, ["same answer, different question"]);
}

#[test]
fn similar_pairs_group_and_bad_pairs_are_ignored() {
    let b = bank_of(["alpha", "beta", "gamma"].map(row));
    let pairs = [
        pair("alpha", "beta", 0.93),
        pair("beta", "alpha", 0.50),     // the same pair again
        pair("alpha", "alpha", 0.99),    // itself
        pair("alpha", "missing", 0.99),  // not in the bank
        pair("beta", "gamma", f64::NAN), // not a score
    ];
    let all = clusters(&b, &pairs);
    assert_eq!(grouped(&all), [["alpha", "beta"]]);
    assert_eq!(all[0].reasons, ["similar wording 0.93"]);
}

#[test]
fn similar_rows_join_only_on_a_direct_pair_with_the_survivor() {
    let b = bank_of(["alpha", "beta", "gamma", "delta"].map(row));
    // Both pairs touch alpha (the survivor): a star, not a chain.
    let star = clusters(
        &b,
        &[pair("alpha", "beta", 0.95), pair("gamma", "alpha", 0.91)],
    );
    assert_eq!(grouped(&star), [["alpha", "beta", "gamma"]]);
    assert_eq!(
        star[0].reasons,
        ["similar wording 0.91"],
        "the weakest link is the one reported"
    );
    // alpha~beta and beta~gamma, no alpha~gamma.
    let chain = clusters(
        &b,
        &[pair("alpha", "beta", 0.95), pair("beta", "gamma", 0.93)],
    );
    assert_eq!(
        grouped(&chain),
        [["alpha", "beta"]],
        "gamma has no direct pair with the survivor"
    );
}

#[test]
fn a_similar_row_attaches_to_a_concept_group_by_a_pair_with_any_member() {
    let b = bank_of(
        linked_in()
            .into_iter()
            .chain([row("zeta thing"), row("omega thing")]),
    );
    let pairs = [
        pair("your linkedin profile", "zeta thing", 0.92),
        pair("zeta thing", "omega thing", 0.9),
    ];
    let all = clusters(&b, &pairs);
    assert_eq!(
        grouped(&all),
        [[
            "linkedin",
            "linkedin profile url",
            "your linkedin profile",
            "zeta thing"
        ]]
    );
    assert!(all[0].reasons.iter().any(|r| r.starts_with("same concept")));
}

#[test]
fn a_pairs_tier_sets_the_default_selection() {
    let b = bank_of(["alpha", "beta", "gamma", "delta"].map(row));
    let pairs = [
        tiered("alpha", "beta", 0.95, "likely"),
        tiered("gamma", "delta", 0.8, "possible"),
    ];
    let all = clusters(&b, &pairs);
    assert_eq!(
        grouped(&all),
        [["alpha", "beta"], ["delta", "gamma"]],
        "checked clusters first"
    );
    assert_eq!(
        [all[0].default_selected, all[1].default_selected],
        [true, false]
    );

    let b = bank_of(linked_in().into_iter().chain([row("zeta thing")]));
    let all = clusters(&b, &[tiered("linkedin", "zeta thing", 0.8, "possible")]);
    assert_eq!(
        grouped(&all),
        [LINKED_IN],
        "a possible pair never unchecks a concept group"
    );
    assert!(all[0].default_selected);
}

#[test]
fn empty_and_single_row_banks_have_no_clusters() {
    assert_eq!(clusters(&Bank::empty(), &[]), []);
    assert_eq!(
        clusters(&bank_of([row("only")]), &[pair("only", "x", 1.0)]),
        []
    );
}

/// A bank keeps its rows in key order, so only the pairs can come in another order.
#[test]
fn clusters_are_deterministic() {
    let rows = linked_in().into_iter().chain([
        valued("favourite colour", "Ultramarine blue"),
        valued("shirt shade", "Ultramarine blue"),
        row("alpha"),
        row("beta"),
        row("gamma"),
    ]);
    let b = bank_of(rows);
    let first = clusters(
        &b,
        &[pair("alpha", "beta", 0.9), pair("alpha", "gamma", 0.9)],
    );
    for _ in 0..5 {
        assert_eq!(
            clusters(
                &b,
                &[pair("gamma", "alpha", 0.9), pair("beta", "alpha", 0.9)]
            ),
            first
        );
    }
    assert!(
        first[0].default_selected && !first.last().unwrap().default_selected,
        "checked clusters come first"
    );
}

#[test]
fn two_thousand_rows_cluster_within_a_bound() {
    let rows = (0..2000).map(|i| Answer {
        labels: vec![format!("field{i} question"), format!("field{i} wording")],
        ..valued(
            &format!("field{i} question"),
            &format!("answer text number {i}"),
        )
    });
    let b = bank_of(rows);
    let started = std::time::Instant::now();
    let all = clusters(&b, &[pair("field1 question", "field2 question", 0.9)]);
    assert!(started.elapsed().as_secs() < 20);
    assert_eq!(grouped(&all), [["field1 question", "field2 question"]]);
}

// Guards

#[test]
fn secret_rows_are_never_offered() {
    let b = bank_of(
        ["passport number", "passport no", "passport"].map(|k| sensed(k, Sensitivity::Secret)),
    );
    assert_eq!(
        clusters(&b, &[pair("passport number", "passport no", 1.0)]),
        []
    );
    refused(
        &b,
        &[plan("passport number", &["passport no"], "passport no")],
    );
}

#[test]
fn self_id_and_standard_are_refused_naming_the_row() {
    let mut b = bank_of([
        sensed("gender", Sensitivity::SelfID),
        sensed("gender identity", Sensitivity::SelfID),
        sensed("gender note", Sensitivity::Standard),
    ]);
    b.settings.capture_self_id = true;
    let why = refused(&b, &[plan("gender", &["gender note"], "gender")]);
    assert!(
        why.contains("“gender note”") && why.contains("standard"),
        "{why}"
    );
    assert!(
        clusters(&b, &[pair("gender", "gender note", 0.9)])[0]
            .blocked
            .is_some()
    );
}

#[test]
fn self_id_clusters_only_when_the_setting_allows_it() {
    let mut b = bank_of(["gender", "gender identity"].map(|k| sensed(k, Sensitivity::SelfID)));
    assert_eq!(
        clusters(&b, &[]),
        [],
        "not offered while the setting is off"
    );
    refused(&b, &[plan("gender", &["gender identity"], "gender")]);
    b.settings.capture_self_id = true;
    let all = clusters(&b, &[]);
    assert_eq!(all[0].blocked, None);
    merge(&mut b, &[all[0].plan(false)], now()).unwrap();
    assert_eq!(b.answers.len(), 1);
}

#[test]
fn a_merge_that_would_reclassify_the_survivor_is_refused_naming_the_row() {
    // Each row alone is standard; "social" + "security" read together as a secret.
    let b = bank_of([used("social", 5), row("security")]);
    let why = refused(&b, &[plan("social", &["security"], "social")]);
    assert!(
        why.contains("“security”") && why.contains("sensitivity"),
        "{why}"
    );
    let all = clusters(&b, &[pair("social", "security", 0.9)]);
    assert!(
        all[0].blocked.as_ref().unwrap().contains("“security”"),
        "{:?}",
        all[0].blocked
    );
}

#[test]
fn choice_and_text_need_allow_cross_kind() {
    let select = Answer {
        kind: FieldKind::Select,
        value: strings(&["Yes"]),
        ..used("work authorization", 3)
    };
    let mut b = bank_of([select, valued("authorized to work", "Yes, I am")]);
    let all = clusters(&b, &[]);
    let c = &all[0];
    assert!(c.cross_kind && c.blocked.is_some());
    refused(&b, &[c.plan(false)]);
    merge(&mut b, &[c.plan(true)], now()).unwrap();
    assert_eq!(b.answers.len(), 1);
    assert_eq!(
        b.answers["work authorization"].kind,
        FieldKind::Select,
        "the survivor's kind stays"
    );
}

#[test]
fn select_radio_and_checkbox_may_merge_together() {
    let b = bank_of([
        Answer {
            kind: FieldKind::Select,
            ..used("linkedin", 2)
        },
        Answer {
            kind: FieldKind::Radio,
            ..used("your linkedin profile", 1)
        },
    ]);
    assert_eq!(clusters(&b, &[])[0].blocked, None);
}

#[test]
fn a_plan_that_does_not_hold_never_partly_applies() {
    let b = bank_of(linked_in());
    let ok = plan("linkedin", &["your linkedin profile"], "linkedin");
    refused(&b, &[ok.clone(), plan("linkedin", &["gone"], "linkedin")]);
    refused(&b, &[ok.clone(), ok]);
    for bad in [
        plan("linkedin", &[], "linkedin"),
        plan("linkedin", &["linkedin"], "linkedin"),
        plan(
            "linkedin",
            &["your linkedin profile", "your linkedin profile"],
            "linkedin",
        ),
        plan(
            "linkedin",
            &["your linkedin profile"],
            "linkedin profile url",
        ),
        plan("gone", &["linkedin"], "linkedin"),
    ] {
        refused(&b, &[bad]);
    }
}

// Merging

#[test]
fn a_merge_through_the_store_writes_one_revision() {
    let (_dir, store) = temp_store();
    let seeded = store
        .update(|bank| {
            *bank = bank_of(linked_in());
            Ok(())
        })
        .unwrap();
    let all = clusters(&seeded.bank, &[]);
    let after = store
        .update(|bank| Ok(merge(bank, &[all[0].plan(false)], now())?))
        .unwrap();
    assert_eq!(after.rev, seeded.rev + 1);
    assert_eq!(store.read().unwrap(), after);
    assert_eq!(
        after.bank.answers.keys().collect::<Vec<_>>(),
        ["linkedin"],
        "the others are deleted"
    );
    let m = &after.bank.answers["linkedin"];
    let labels = [
        "linkedin",
        "linkedin profile url",
        "your linkedin profile",
        "your linkedin",
    ];
    assert_eq!(
        m.labels, labels,
        "own wordings, then the merged keys, then their wordings"
    );
    assert_eq!(
        m.signatures,
        ["a|1", "b|2", "c|3"],
        "union, survivor's first"
    );
    assert_eq!((m.uses, m.fills), (9, 7));
    assert_eq!(
        m.value,
        ["https://linkedin.com/in/new"],
        "the newest, preselected"
    );
    assert!(m.review, "the chosen row's draft flag");
    assert_eq!(m.kind, FieldKind::Text);
    assert!(m.updated_at.as_str() > "2026-09-01T00:00:00.000Z");
}

#[test]
fn the_chosen_value_and_its_draft_flag_come_from_the_chosen_row() {
    let mut b = bank_of(linked_in());
    let mut chosen = clusters(&b, &[])[0].plan(false);
    chosen.value_from = "your linkedin profile".to_owned();
    merge(&mut b, &[chosen], now()).unwrap();
    assert_eq!(b.answers["linkedin"].value, ["https://linkedin.com/in/mid"]);
    assert!(!b.answers["linkedin"].review);
}

#[test]
fn another_survivor_keeps_its_own_row() {
    let mut b = bank_of(linked_in());
    merge(
        &mut b,
        &[plan(
            "your linkedin profile",
            &["linkedin", "linkedin profile url"],
            "linkedin",
        )],
        now(),
    )
    .unwrap();
    assert_eq!(
        b.answers.keys().collect::<Vec<_>>(),
        ["your linkedin profile"]
    );
    let labels = &b.answers["your linkedin profile"].labels;
    assert_eq!(
        labels[..3],
        ["your linkedin profile", "linkedin", "linkedin profile url"]
    );
}

#[test]
fn the_label_cap_keeps_merged_keys_first() {
    let with = |key: &str, more: &str, n: usize| Answer {
        labels: std::iter::once(key.to_owned())
            .chain((0..n).map(|i| format!("{more} {i}")))
            .collect(),
        ..row(key)
    };
    let survivor = with("alpha", "survivor wording", MAX_LABELS - 1);
    let mut b = bank_of([
        survivor,
        with("beta", "beta wording", 10),
        with("gamma", "gamma wording", 1),
    ]);
    merge(&mut b, &[plan("alpha", &["beta", "gamma"], "alpha")], now()).unwrap();
    let labels = &b.answers["alpha"].labels;
    assert_eq!(labels.len(), MAX_LABELS);
    assert!(
        labels.iter().any(|l| l == "beta") && labels.iter().any(|l| l == "gamma"),
        "merged keys survive the cap"
    );
    assert_eq!(labels[0], "alpha", "order is kept");
    assert!(
        !labels.iter().any(|l| l == "beta wording 9"),
        "wordings are what is cut"
    );
    bank_validator::validate_bank(&b).unwrap();
}

#[test]
fn the_signature_cap_keeps_the_survivors_first() {
    let of = |tag: &str| (0..40).map(|i| format!("{tag}|{i}")).collect::<Vec<_>>();
    let mut b = bank_of([
        Answer {
            signatures: of("s"),
            ..used("alpha linkedin", 5)
        },
        Answer {
            signatures: of("o"),
            ..row("beta linkedin")
        },
    ]);
    merge(
        &mut b,
        &[plan("alpha linkedin", &["beta linkedin"], "alpha linkedin")],
        now(),
    )
    .unwrap();
    let signatures = &b.answers["alpha linkedin"].signatures;
    assert_eq!(signatures.len(), MAX_SIGNATURES);
    assert_eq!(signatures[..40], of("s"));
}

#[test]
fn counts_stop_at_the_largest_the_validator_keeps() {
    let big = MAX_COUNT - 1;
    let mut b = bank_of([
        Answer {
            fills: big,
            ..used("alpha linkedin", big)
        },
        Answer {
            fills: 5,
            ..used("beta linkedin", big)
        },
    ]);
    merge(
        &mut b,
        &[plan("alpha linkedin", &["beta linkedin"], "alpha linkedin")],
        now(),
    )
    .unwrap();
    assert_eq!(b.answers["alpha linkedin"].uses, MAX_COUNT);
    let checked = bank_validator::validate_bank(&b).unwrap();
    assert_eq!(
        checked.bank.answers["alpha linkedin"].uses, MAX_COUNT,
        "the validator does not zero it"
    );
}

// A new wording

#[test]
fn adding_a_wording() {
    let b = bank_of(linked_in());
    let add = |label: &str, key: &str| super::adding_wording(label, key, &b, now());
    assert_eq!(
        add("LinkedIn Profile Link", "linkedin").unwrap().labels,
        ["linkedin", "linkedin profile link"]
    );
    assert_eq!(
        add("linkedin", "linkedin").unwrap(),
        b.answers["linkedin"],
        "already there: unchanged"
    );
    assert!(add("x", "linkedin").is_err());
    assert!(add("whatever", "missing").is_err());
    assert!(
        add("your linkedin profile", "linkedin").is_err(),
        "that is another row's key"
    );
}

#[test]
fn adding_a_wording_refuses_a_reclassified_or_overfull_row() {
    let full = Answer {
        labels: (0..MAX_LABELS).map(|i| format!("w{i}")).collect(),
        ..row("full")
    };
    let b = bank_of([row("social"), full]);
    let why = adding_wording("security", "social", &b, now())
        .unwrap_err()
        .to_string();
    assert!(why.contains("sensitivity"), "{why}");
    assert!(adding_wording("one more", "full", &b, now()).is_err());
}
