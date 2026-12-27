//! JobListPresentationTests, and the parts of AwaitingTriageViewTests about this module's words.
//! The `measure` benchmarks are bounds here: a quadratic index would not finish within them.

use std::time::{Duration, Instant};

use super::*;
use crate::jobs::JobFreshSource;
use crate::jobs::tests::{decode, new_job as job};

fn aged(age: Option<i64>) -> Job {
    let mut j = job("a", "A", "T");
    j.age_days = age;
    j
}

fn keys(jobs: &[Arc<Job>]) -> Vec<&str> {
    jobs.iter().map(|j| j.key.as_str()).collect()
}

// MARK: grouping

#[test]
fn groups_the_same_role_across_case_accents_and_spacing() {
    let g = PostingGroups::new(&[
        job("a", "Acme", "Senior Systems Engineer"),
        job("b", "Other", "Senior Systems Engineer"),
        job("c", "  ACME ", "senior   systems\tengineer"),
    ]);
    assert_eq!(
        g.groups,
        [vec!["a", "c"], vec!["b"]],
        "groups keep first-appearance order"
    );
    assert_eq!(keys(&g.others("a")), ["c"]);
    assert_eq!(keys(&g.others("c")), ["a"]);
    assert!(g.others("b").is_empty());
    assert!(g.others("nope").is_empty());
    for (one, two) in [
        ("Café", "Cafe"),
        ("Cafe\u{301}", "CAFÉ"),
        ("🚀 Rocket", "🚀 rocket"),
        ("شركة النور", "شركة  النور"),
    ] {
        let g = PostingGroups::new(&[job("x", one, "Chef"), job("y", two, "chef")]);
        assert_eq!(g.groups, [["x", "y"]], "{one} {two}");
        assert_eq!(keys(&g.others("x")), ["y"]);
    }
    let marks = [job("x", "が", "T"), job("y", "か", "T")];
    assert_eq!(
        PostingGroups::new(&marks).groups.len(),
        2,
        "a mark outside Latin, Greek and Cyrillic is another letter"
    );
}

#[test]
fn an_off_page_posting_finds_siblings_by_role() {
    let g = PostingGroups::new(&[
        job("b", "Acme", "Dev"),
        job("c", "ACME", "dev"),
        job("z", "Zed", "Ops"),
    ]);
    let others = |key: &str, company: &str, title: &str| {
        let found = g.others_of_job(&job(key, company, title));
        found.iter().map(|j| j.key.clone()).collect::<Vec<_>>()
    };
    assert_eq!(others("a", "Acme", "Dev"), ["b", "c"]);
    assert!(others("a", "Acme", "Other").is_empty());
    assert!(others("a", "", "Dev").is_empty());
    assert_eq!(
        others("b", "Acme", "Dev"),
        ["c"],
        "an on-page key keeps the indexed path"
    );
}

#[test]
fn a_blank_company_or_title_never_groups() {
    let g = PostingGroups::new(&[
        job("a", "Acme", "   "),
        job("b", "Acme", ""),
        job("c", "", "Dev"),
        job("d", " ", "Dev"),
    ]);
    assert_eq!(g.groups, [["a"], ["b"], ["c"], ["d"]]);
    assert!(g.others("a").is_empty());
}

#[test]
fn an_empty_list_and_duplicate_keys() {
    assert!(PostingGroups::new(&[]).groups.is_empty());
    let dev = |key: &str| job(key, "Acme", "Dev");
    // The same key listed twice is one posting, not its own sibling.
    let g = PostingGroups::new(&[dev("a"), dev("a")]);
    assert!(g.others("a").is_empty());
    // A duplicate key paired with distinct siblings excludes itself and preserves order.
    let g = PostingGroups::new(&[dev("a"), dev("b"), dev("a"), dev("c")]);
    assert_eq!(g.groups, [["a", "b", "a", "c"]]);
    assert_eq!(keys(&g.others("a")), ["b", "c"]);
    assert_eq!(keys(&g.others("b")), ["a", "a", "c"]);
    // A later singleton group with the same key does not erase an earlier multi-member group.
    let g = PostingGroups::new(&[dev("a"), dev("b"), job("a", "Solo", "Unique")]);
    assert_eq!(keys(&g.others("a")), ["b"]);
}

// MARK: JobsPageIndex

/// `n` rows in `groups` groups, some without an age, a relevance or a name of their own.
fn many(n: usize, groups: usize) -> Vec<Job> {
    let row = |i: usize| {
        let mut j = job(
            format!("k{i}"),
            format!("Company {}", i % groups),
            format!("Role {}", i % groups),
        );
        j.age_days = (!i.is_multiple_of(5)).then_some((i % 365) as i64);
        j.relevance = (!i.is_multiple_of(7)).then_some((i % 101) as f64);
        j.set_dup_candidate_of((i.is_multiple_of(4)).then(|| "k0".to_owned()));
        j
    };
    (0..n).map(row).collect()
}

fn assert_index_matches_the_helpers(jobs: &[Job]) {
    let index = JobsPageIndex::new(jobs);
    let plain = |rows: &[Arc<Job>]| rows.iter().map(|j| (**j).clone()).collect::<Vec<_>>();
    let kept = Job::hiding_possible_duplicates(jobs);
    let kept_keys: Vec<_> = kept.iter().map(|j| j.key.clone()).collect();
    let all: Vec<_> = jobs.iter().map(|j| j.key.clone()).collect();
    let mut scatter = jobs.to_vec();
    scatter.retain(|j| j.age_days.is_some() && j.relevance.is_some());
    assert_eq!(plain(&index.without_possible_duplicates), kept);
    assert_eq!(index.without_possible_duplicates_keys, kept_keys);
    assert_eq!(index.all_keys, all);
    assert_eq!(plain(&index.scatter_points), scatter);
    assert_eq!(index.posting_groups.groups, PostingGroups::new(jobs).groups);
    for j in jobs {
        let first = jobs.iter().find(|other| other.key == j.key).unwrap();
        assert_eq!(*index.by_key[&j.key], *first, "the first row of a key wins");
        if jobs.len() > 100 {
            break;
        }
    }
}

#[test]
fn the_page_index_matches_the_helpers() {
    assert_index_matches_the_helpers(&[]);
    let mut jobs = many(6, 4);
    jobs[4].set_dup_candidate_of(Some(String::new()));
    jobs.push(job("k0", "Acme Duplicate Key", "Other"));
    assert_index_matches_the_helpers(&jobs);
    assert_index_matches_the_helpers(&many(5000, 80));
}

#[test]
fn large_groups_index_in_order_and_quickly() {
    let jobs = many(5000, 50);
    let started = Instant::now();
    let index = JobsPageIndex::new(&jobs);
    let g = &index.posting_groups;
    assert_eq!((g.groups.len(), g.groups[0].len()), (50, 100));
    let others = g.others("k0");
    assert_eq!(others.len(), 99);
    assert_eq!((&*others[0].key, &*others[98].key), ("k50", "k4950"));
    for i in (0..5000).step_by(25) {
        assert_eq!(g.others(&format!("k{i}")).len(), 99);
    }
    let ten_thousand = PostingGroups::new(&many(10_000, 500));
    assert_eq!(
        ten_thousand.groups.iter().map(Vec::len).sum::<usize>(),
        10_000
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn also_posted_wording() {
    let mut seen = aged(Some(3));
    seen.set_fresh_source(Some(JobFreshSource::Seen));
    let seen = Arc::new(seen);
    let one = |j: Job| also_posted(&[Arc::new(j)]).unwrap();
    assert_eq!(also_posted(&[]), None);
    assert_eq!(one(aged(Some(12))), "Also posted 12d ago");
    assert_eq!(one(aged(Some(0))), "Also posted today");
    assert_eq!(one(aged(None)), "Also posted once more");
    assert_eq!(
        also_posted(std::slice::from_ref(&seen)).unwrap(),
        "Also posted ~3d ago"
    );
    let three = [seen.clone(), seen.clone(), seen];
    assert_eq!(also_posted(&three).unwrap(), "3 other postings");
}

// MARK: monogram

#[test]
fn monogram_initials() {
    for (company, want) in [
        ("Acme Robotics", "AR"),
        ("OpenAI", "O"),
        ("  the big  three corp ", "TB"),
        ("& - Acme", "A"), // punctuation-only words are skipped
        ("", "?"),
        (" \n\t", "?"),
        ("🚀🚀", "🚀"), // no letter: the first visible character
        ("élan vital", "ÉV"),
        (&"x ".repeat(10_000), "XX"),
    ] {
        assert_eq!(CompanyMonogram::new(company).initials, want);
    }
    let arabic = CompanyMonogram::new("شركة النور").initials;
    assert_eq!(arabic.graphemes(true).count(), 2);
}

/// Golden values from an independent FNV-1a (32-bit) over the folded name, mod 360.
#[test]
fn the_monogram_hue_is_stable_and_folded() {
    let hue = |company: &str| CompanyMonogram::new(company).hue;
    for (company, degrees) in [
        ("Acme", 55.0),
        (" ACME ", 55.0),
        ("Anthropic", 355.0),
        ("Café", 256.0),
        ("Cafe", 256.0),
    ] {
        assert_eq!(hue(company), degrees / 360.0, "{company}");
    }
    for name in ["", " ", "🚀", "شركة", &"z".repeat(5000)] {
        assert!((0.0..1.0).contains(&hue(name)));
    }
}

// MARK: score

#[test]
fn score_display_clamps_and_refuses_non_finite() {
    for (v, want) in [
        (87.4, Some(87)),
        (87.5, Some(88)),
        (-5.0, Some(0)),
        (250.0, Some(100)),
        (f64::NAN, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
    ] {
        assert_eq!(JobScore::display(Some(v)), want, "{v}");
    }
    assert_eq!(JobScore::display(None), None);
}

#[test]
fn score_grade_cut_points_match_the_bars() {
    for (v, want) in [
        (60, JobScoreGrade::High),
        (59, JobScoreGrade::Medium),
        (35, JobScoreGrade::Medium),
        (34, JobScoreGrade::Low),
        (0, JobScoreGrade::Low),
    ] {
        assert_eq!(JobScore::grade(v), want, "{v}");
    }
}

#[test]
fn a_rows_score_follows_the_sort() {
    let mut j = aged(None);
    let score = |j: &Job, sort| JobScore::for_row(j, sort).map(|s| (s.value, s.basis, s.grade));
    use JobScoreBasis::{Priority, Relevance};
    use JobScoreGrade::{High, Medium};
    assert_eq!(
        score(&j, JobSort::Standard),
        None,
        "no score is no badge, not a zero"
    );
    j.relevance = Some(80.0);
    assert_eq!(
        score(&j, JobSort::Standard),
        Some((80, Relevance, High)),
        "priority absent: relevance"
    );
    j.priority = Some(45.0);
    for sort in [JobSort::Standard, JobSort::Fresh] {
        assert_eq!(score(&j, sort), Some((45, Priority, Medium)));
    }
    assert_eq!(score(&j, JobSort::Relevance), Some((80, Relevance, High)));
    j.priority = Some(f64::NAN);
    assert_eq!(
        score(&j, JobSort::Priority),
        Some((80, Relevance, High)),
        "NaN priority falls back"
    );
    j.relevance = Some(f64::NAN);
    assert_eq!(score(&j, JobSort::Priority), None);
}

// MARK: state lines

#[test]
fn the_sort_caption_names_the_sort_and_the_badge() {
    assert_eq!(
        sort_caption(JobSort::Standard, JobView::New),
        "Sorted by Rank, then fit. Badge: priority."
    );
    assert_eq!(
        sort_caption(JobSort::Relevance, JobView::New),
        "Sorted by Relevance. Badge: relevance."
    );
    for s in JobSort::ALL_CASES {
        for view in [JobView::All, JobView::Pending] {
            assert!(sort_caption(s, view).contains(s.title()));
        }
        assert!(!sort_caption(s, JobView::Pending).contains("Badge"));
    }
}

#[test]
fn counts_are_unknown_not_zero() {
    assert_eq!(count(None, JobView::New), None);
    let page: JobsPage =
        decode(r#"{"view":"new","jobs":[],"total":0,"shown":0,"counts":{"new":0,"all":4}}"#);
    assert_eq!(
        count(Some(&page), JobView::New),
        Some(0),
        "a reported zero is a zero"
    );
    assert_eq!(
        count(Some(&page), JobView::Saved),
        None,
        "a count vani did not send is unknown"
    );
    assert_eq!(count(Some(&page), JobView::All), Some(4));
}

#[test]
fn the_triage_banner_and_the_cap_notice() {
    let banner = |total| triage_banner(Some(&PendingTriage::new(total, total, Vec::new())));
    assert_eq!(
        triage_banner(None),
        None,
        "unknown pending is not shown as zero"
    );
    assert_eq!(banner(0), None);
    assert_eq!(banner(1186).unwrap(), "1,186 awaiting triage");
    assert_eq!(cap_notice(1000, 1682).unwrap(), "Showing 1,000 of 1,682");
    for (shown, total) in [(5, 5), (9, 3), (-1, 3)] {
        assert_eq!(cap_notice(shown, total), None);
    }
}

#[test]
fn the_insight_warning_is_shown_only_when_present() {
    let warning = |json: &str| {
        let insight: JobsInsight = decode(json);
        insight_warning(Some(&insight))
    };
    let w = "knowledge-base matching has no scores yet; run `vani semantic warm`";
    for around in [w.to_owned(), format!("  {w}\\n")] {
        let json = format!(r#"{{"target":true,"warning":"{around}"}}"#);
        assert_eq!(warning(&json).as_deref(), Some(w), "trimmed");
    }
    assert_eq!(
        insight_warning(None),
        None,
        "no insight block: an older vani"
    );
    for none in [
        "",
        r#","warning":null"#,
        r#","warning":"""#,
        r#","warning":" \t\n ""#,
    ] {
        assert_eq!(warning(&format!(r#"{{"target":true{none}}}"#)), None);
    }
}

#[test]
fn a_description_splits_into_paragraphs() {
    assert!(paragraphs("").is_empty());
    assert!(paragraphs(" \n \n\t").is_empty());
    assert_eq!(
        paragraphs("One\r\nstill one\r\n\r\n\r\nTwo\n  \nThree "),
        ["One\nstill one", "Two", "Three"]
    );
    assert_eq!(paragraphs("- a\n- b"), ["- a\n- b"]);
    let big: Vec<_> = (0..10_000).map(|n| format!("p{n}")).collect();
    assert_eq!(paragraphs(&big.join("\n\n")).len(), 10_000);
}
