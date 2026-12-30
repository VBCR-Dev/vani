//! Ports `ResumeVersionsTests.swift`; its words tests, and the scan of Go's codes, are in `resume_studio_words`.

use serde_json::json;

use super::*;
use crate::resume_studio::tests::{decode, strings};

fn version(n: i64, parent: i64, source: &str, instruction: Option<&str>) -> ResumeVersion {
    let mut v: ResumeVersion = serde_json::from_value(json!({
        "schema": 2, "key": "k", "version": n, "parent": parent, "source": source, "pages": 2, "created": "2026-10-25T10:00:00Z",
        "checks": {"eligibility": "current", "lint": "passed", "fit": "passed", "figures": "verified"},
    }))
    .unwrap();
    v.instruction = instruction.map(str::to_owned);
    v
}

fn pool() -> ResumePool {
    let json: ResumeJSON = decode(
        r#"{"summary":[{"id":"s1","text":"Builds data pipelines.","text_hash":"aaaaaaaaaaaa"}],"summary_sections":["Summary"],
 "reorderable_sections":["Projects","Open Source"],"headings":[{"section":"Experience","entry":"job1"}],
 "entries":[
  {"id":"job1","title":"ML Engineer","org":"Acme","dates":"2022","sections":["Experience"],
   "bullets":[{"id":"j1","text":"Trained models.","text_hash":"111111111111"},{"id":"j2","text":"Used CUDA kernels.","text_hash":"222222222222"}]},
  {"id":"projA","title":"Project A","sections":["Projects","Open Source"],
   "bullets":[{"id":"p1","text":"Built a compiler.","text_hash":"333333333333"}]},
  {"id":"edu","title":"BS","sections":["Education"],"bullets":[{"id":"e1","text":"Graduated.","text_hash":"444444444444"}]}],
 "base":{"sections":[{"title":"Summary","bullets":["s1"]}]}}"#,
    )
    .unwrap();
    ResumePool::new(Some(&json)).unwrap()
}

// MARK: Instruction of a version

#[test]
fn a_derived_version_shows_its_parents_instruction_named_and_a_model_shaped_one_its_own_or_none() {
    let all = [
        version(1, 0, "tailored", Some("lead with the serving work")),
        version(2, 1, "edited", None),
        version(3, 2, "revalidated", None),
        version(4, 3, "tailored", None),
        version(5, 4, "edited", None),
        version(6, 1, "tailored", Some("prefer Go")),
        version(7, 0, "base", None),
    ];
    let shown = |n: usize| instruction(&all[n - 1], &all).map(|l| l.display());
    assert_eq!(
        instruction(&all[0], &all),
        Some(ResumeInstructionLine {
            text: "lead with the serving work".into(),
            from: None
        })
    );
    assert_eq!(
        shown(2).as_deref(),
        Some("from v1: lead with the serving work")
    );
    assert_eq!(
        shown(3).as_deref(),
        Some("from v1: lead with the serving work"),
        "through a chain of derived versions, naming the one that was asked"
    );
    assert_eq!(
        shown(4),
        None,
        "a tailored version asked with none shows none, never its parent's"
    );
    assert_eq!(
        shown(5),
        None,
        "an edit of a version that was asked with none has nothing to show"
    );
    assert_eq!(shown(6).as_deref(), Some("prefer Go"));
    assert_eq!(shown(7), None);
}

#[test]
fn the_instruction_walk_is_bounded_and_never_loops_on_a_parent_that_is_not_older() {
    let all = [version(2, 3, "edited", None), version(3, 2, "edited", None)];
    assert_eq!(instruction(&all[0], &all), None);
    assert_eq!(instruction(&all[1], &all), None);
    let lone = version(2, 9, "edited", None);
    assert_eq!(instruction(&lone, std::slice::from_ref(&lone)), None);
    let orphan = version(9, 2, "edited", None);
    assert_eq!(
        instruction(&orphan, std::slice::from_ref(&orphan)),
        None,
        "a parent that is not in the list"
    );
}

#[test]
fn the_versions_list_shows_every_version_newest_first_with_badges_kept_parts_and_instruction() {
    let v1 = version(1, 0, "tailored", Some("prefer tracing"));
    let v2 = ResumeVersion {
        used: true,
        ..version(2, 1, "edited", None)
    };
    let v3 = ResumeVersion {
        current: true,
        scope: Some("GPU Systems".into()),
        lock: strings(&["Summary", "Experience"]),
        ..version(3, 1, "tailored", None)
    };
    let all = [v1, v2, v3];
    let rows = rows(&all);
    assert_eq!(
        rows.iter().map(|r| r.version).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert_eq!(rows[0].badges, ["current"]);
    assert_eq!(rows[1].badges, ["in use"]);
    assert!(rows[2].badges.is_empty());
    assert_eq!(
        rows[0].kept.as_deref(),
        Some("re-picked only GPU Systems · kept Summary, Experience")
    );
    assert_eq!(rows[1].kept, None);
    assert_eq!(rows[0].parent, 1);
    assert_eq!(
        rows[1].instruction.as_ref().unwrap().display(),
        "from v1: prefer tracing"
    );
    assert_eq!(
        rows[0].instruction, None,
        "v3 was asked with no instruction"
    );
    assert_eq!(rows[0].title, "v3 · tailored · 2 pages");
    assert_eq!(comparable(2, &all), [3, 1]);
    assert_eq!(kept_line(None, &strings(&["A"])).as_deref(), Some("kept A"));
    assert_eq!(kept_line(Some(""), &[]), None);
}

// MARK: Comparison

#[test]
fn a_comparison_shows_bullet_text_from_the_pool_and_ids_where_the_pool_has_none() {
    let d: ResumeDiff = decode(
        r#"{"key":"k","from":{"version":2,"source":"edited","parent":1,"created":"2026-10-25T10:00:00Z"},
         "to":{"version":5,"source":"tailored","parent":2,"instruction":"prefer tracing","scope":"Projects","created":"2026-10-25T12:00:00Z"},
         "same":false,
         "bullets":{"added":[{"id":"p1","section":"Projects","entry":"projA","index":0}],
                    "removed":[{"id":"gone9","section":"Experience","entry":"job1","index":1}],
                    "moved":[{"id":"j2","from":{"section":"Experience","entry":"job1","index":1},"to":{"section":"Experience","entry":"job1","index":0}}]},
         "overrides":[{"entry":"job1","field":"title","from":"","to":"Principal"},{"entry":"projA","field":"lead","from":"old","to":""}],
         "section_order":{"from":["Summary","Projects"],"to":["Projects","Summary"]},
         "keywords":{"added":["tracing"],"removed":[]}}"#,
    )
    .unwrap();
    let v = make_diff(
        &d,
        Some(&pool()),
        &[
            version(2, 0, "edited", None),
            version(5, 0, "tailored", Some("prefer tracing")),
        ],
    );
    assert_eq!(v.title, "v2 → v5");
    let bullet = |id: &str, text: Option<&str>, place: &str| ResumeDiffBullet {
        id: id.into(),
        text: text.map(str::to_owned),
        place: place.into(),
    };
    assert_eq!(
        v.added,
        [bullet(
            "p1",
            Some("Built a compiler."),
            "Projects · Project A · #1"
        )]
    );
    assert_eq!(
        v.removed,
        [bullet("gone9", None, "Experience · ML Engineer · #2")],
        "an id the pool does not offer is shown as its id"
    );
    assert_eq!(v.moved[0].text.as_deref(), Some("Used CUDA kernels."));
    assert_eq!(
        v.moved[0].change,
        "Experience · ML Engineer · #2 → Experience · ML Engineer · #1"
    );
    assert_eq!(
        v.overrides,
        [
            "ML Engineer · Title: (no override) → Principal",
            "Project A · Lead line: old → (no override)"
        ]
    );
    assert_eq!(
        v.section_order.as_deref(),
        Some("Summary, Projects → Projects, Summary")
    );
    assert_eq!(v.keywords_added, ["tracing"]);
    assert_eq!(
        v.headline,
        "v2 to v5: 1 added, 1 removed, 1 moved, 2 overrides changed, 1 section order changed, 1 keyword changed"
    );
    assert_eq!(
        v.to_line,
        "v5 · tailored · re-picked only Projects · asked: prefer tracing"
    );
    assert_eq!(v.from_line, "v2 · edited by hand");
    // Without a pool the ids stand in, and the place falls back to the entry id.
    let bare = make_diff(
        &d,
        None,
        &[
            version(1, 0, "tailored", Some("lead with Go")),
            version(2, 1, "edited", None),
        ],
    );
    assert_eq!(bare.added, [bullet("p1", None, "Projects · projA · #1")]);
    assert_eq!(
        bare.from_line,
        "v2 · edited by hand · asked from v1: lead with Go"
    );
}

#[test]
fn a_same_comparison_says_so_and_says_the_versions_can_still_be_made_differently() {
    let d: ResumeDiff = decode(
        r#"{"key":"k","from":{"version":1,"source":"tailored"},"to":{"version":2,"source":"revalidated","parent":1},
         "same":true,"bullets":{"added":[],"removed":[],"moved":[]},"overrides":[],"keywords":{"added":[],"removed":[]}}"#,
    )
    .unwrap();
    let v = make_diff(&d, None, &[]);
    assert!(v.same && d.lists_are_empty());
    assert!(
        v.headline
            .starts_with("No difference in bullets, overrides, section order or keywords."),
        "{}",
        v.headline
    );
    assert!(v.headline.contains("made differently"));
}

// MARK: Coverage

#[test]
fn coverage_words_keep_what_a_swap_can_fix_apart_from_what_the_bank_lacks() {
    let c: ResumeCoverage = decode(
        r#"{"key":"k","version":3,"keywords_source":"posting","hit":[{"term":"CUDA","bullets":["j2","gone7"],"n":4}],
         "miss":["Rust","Triton"],"uncovered":["triton"],"unjudged":["x y z a b c"],"unresolved":["b9"],"terms_total":205,"terms_truncated":true,"gap_missing":["Triton"]}"#,
    )
    .unwrap();
    let v = make_coverage(&c, Some(&pool()), true);
    assert_eq!(v.headline, "v3 covers 1 of 3 judged keywords.");
    assert_eq!(
        v.scope_line,
        "Measured on v3 as saved. Your unsaved edits are not counted."
    );
    assert_eq!(
        v.swappable,
        ["Rust"],
        "uncovered is matched without regard to case"
    );
    assert_eq!(v.uncovered, ["triton"]);
    assert_eq!(v.unjudged, ["x y z a b c"]);
    assert_eq!(v.unresolved, ["b9"]);
    assert_eq!(v.hits[0].count, 4);
    let bullet = |id: &str, text: Option<&str>| ResumeCoverageHitRowBullet {
        id: id.into(),
        text: text.map(str::to_owned),
    };
    assert_eq!(
        v.hits[0].bullets,
        [
            bullet("j2", Some("Used CUDA kernels.")),
            bullet("gone7", None)
        ],
        "an id the pool lacks stays an id"
    );
    assert_eq!(
        v.notes,
        [
            "205 terms were asked about and only the first 200 were judged. The rest are in no list below.",
            "1 phrase could not be matched at all. They are not counted as misses."
        ]
    );
    assert_eq!(v.gap_missing, ["Triton"]);
    assert_eq!(v.source_line, "Judged on the posting's keywords.");
    assert_eq!(
        make_coverage(&c, None, false).scope_line,
        "Measured on v3 as saved."
    );
}

#[test]
fn coverage_with_nothing_judged_is_not_a_hundred_percent_and_the_base_is_said_to_be_the_base() {
    let c: ResumeCoverage = decode(
        r#"{"key":"k","base":true,"keywords_source":"none","keywords_error":"the posting's keywords could not be read: x","hit":[],"miss":[],"uncovered":[],"unjudged":[],"unresolved":[],"terms_total":0}"#,
    )
    .unwrap();
    let v = make_coverage(&c, None, false);
    assert_eq!(
        v.headline,
        "No keyword could be judged, so there is no coverage to report."
    );
    assert_eq!(
        v.scope_line,
        "Measured on your base selection: this job has no saved version yet."
    );
    assert_eq!(v.source_line, "No keywords were available to judge.");
    assert_eq!(
        v.notes,
        ["the posting's keywords could not be read: x"],
        "a read that failed is a note, not a silence"
    );
    assert!(source_line("posting+jd_keywords").contains("and the ones the tailoring model took"));
    assert!(source_line("future").contains("does not recognise"));
}

// MARK: Orphan last lines

#[test]
fn orphan_ids_are_read_back_from_gos_fit_note_and_only_when_on_the_page() {
    // The note vani writes: rkb's advice, then fitIDs' ids in parentheses (internal/rkbresume/build.go).
    let note = "OK: 2 page(s). STRICT: 2 orphan last line(s) (orphan b1, orphan b4, long b2)";
    let ids = |notes: &[&str], page: &[&str]| {
        let page: Vec<ResumeBulletRef> = page
            .iter()
            .map(|id| ResumeBulletRef::new(*id, "aaaaaaaaaaaa"))
            .collect();
        let mut out: Vec<String> = orphan_ids(&strings(notes), &page).into_iter().collect();
        out.sort();
        out
    };
    let page = ["b1", "b2", "b3"];
    assert_eq!(
        ids(&[note], &page),
        ["b1"],
        "b4 is not on the page; b2 is long, not an orphan; \"last\" is not a bullet"
    );
    assert_eq!(ids(&["tight (orphan b3)", note], &page), ["b1", "b3"]);
    assert!(ids(&["no orphans here", "orphan", "orphan "], &page).is_empty());
    assert!(ids(&[], &page).is_empty());
    // A bullet literally named "last" is the one id the advice text could name by accident: it must be on the page to count.
    assert_eq!(ids(&[note], &["last"]), ["last"]);
}

// MARK: Quit

#[test]
fn quitting_asks_once_naming_the_jobs_and_not_at_all_when_nothing_is_unsaved() {
    assert_eq!(quit_prompt(&[]), None);
    let one = quit_prompt(&strings(&["Alpha Labs, Platform Engineer"])).unwrap();
    assert_eq!(one.title, "Quit and discard your unsaved resume edits?");
    assert!(
        one.message
            .contains("\nAlpha Labs, Platform Engineer\nQuitting discards them."),
        "{}",
        one.message
    );
    assert_eq!(
        (one.quit.as_str(), one.stay.as_str()),
        ("Quit and Discard", "Keep Editing")
    );
    let many = quit_prompt(&(1..=10).map(|n| format!("Job {n}")).collect::<Vec<_>>()).unwrap();
    assert_eq!(
        many.title,
        "Quit and discard unsaved resume edits in 10 windows?"
    );
    assert!(
        many.message.contains("Job 8\nand 2 more\n") && !many.message.contains("Job 9"),
        "the list is capped"
    );
}

// MARK: The redraft form

fn targets() -> ResumeRedraftTargets {
    let selection: ResumeJSON = decode(
        r#"{"sections":[{"title":"Summary","bullets":["s1"]},
                     {"title":"Experience","entries":[{"entry":"job1","bullets":["j1"]}]},
                     {"title":"Projects","entries":[{"entry":"projA","bullets":["p1"],"title":"Compiler"},{"entry":"projB","bullets":["q1"]}]},
                     {"title":"Education","entries":[{"entry":"edu","bullets":[]}]}]}"#,
    )
    .unwrap();
    ResumeRedraftTargets::of(Some(&selection), Some(&pool())).unwrap()
}

fn set(names: &[&str]) -> HashSet<String> {
    strings(names).into_iter().collect()
}

#[test]
fn the_targets_are_the_sections_the_model_fills_and_their_entries() {
    let t = targets();
    let titles: Vec<&str> = t.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Summary", "Experience", "Projects", "Education"],
        "in the version's own order, only what the pool can fill"
    );
    let shown: Vec<&str> = t.sections[2]
        .entries
        .iter()
        .map(|e| e.title.as_str())
        .collect();
    assert_eq!(
        shown,
        ["Compiler", "projB"],
        "an override's title, else the pool's, else the id"
    );
    assert_eq!(t.sections[1].entries[0].title, "ML Engineer");
    assert_eq!(t.section_containing_entry("projA"), Some("Projects"));
    assert_eq!(t.section_containing_entry("nowhere"), None);
    let of = |json: &str, pool: Option<&ResumePool>| {
        ResumeRedraftTargets::of(Some(&decode(json).unwrap()), pool)
    };
    let pool = pool();
    assert_eq!(ResumeRedraftTargets::of(None, Some(&pool)), None);
    assert_eq!(
        of(r#"{"sections":[]}"#, Some(&pool)),
        None,
        "nothing to redraft"
    );
    assert_eq!(
        of(r#"{"sections":[{"title":"Summary","bullets":[]}]}"#, None),
        None,
        "without a pool what the model fills is not known"
    );
    assert_eq!(
        of(
            r#"{"sections":[{"title":"Skills","lines":[]}]}"#,
            Some(&pool)
        ),
        None,
        "a section the pool cannot fill is not offered"
    );
}

#[test]
fn the_form_builds_the_request_in_the_pages_order_and_drops_a_lock_on_the_scoped_section() {
    let t = targets();
    let mut f = ResumeRedraftForm::new(
        ResumeRedraftFormScope::Whole,
        set(&["Projects", "Summary", "Experience"]),
        "  prefer tracing  ",
    );
    let r = f.request(3, &t);
    assert_eq!(
        r,
        ResumeRedraft::new(
            3,
            None,
            strings(&["Summary", "Experience", "Projects"]),
            Some("  prefer tracing  ".into())
        )
    );
    assert_eq!(
        r.arguments().last().unwrap(),
        "--instruction=prefer tracing",
        "the flag carries the trimmed text"
    );
    f.scope = ResumeRedraftFormScope::Entry("projA".into());
    assert_eq!(f.scoped_section(&t).as_deref(), Some("Projects"));
    assert!(!f.is_lockable("Projects", &t) && f.is_lockable("Summary", &t));
    let r = f.request(3, &t);
    assert_eq!(r.scope.as_deref(), Some("projA"));
    assert_eq!(
        r.lock,
        ["Summary", "Experience"],
        "the section being re-picked cannot also be kept"
    );
    f.scope = ResumeRedraftFormScope::Section("Experience".into());
    let r = f.request(3, &t);
    assert_eq!(r.scope.as_deref(), Some("Experience"));
    assert_eq!(r.lock, ["Summary", "Projects"]);
}

#[test]
fn the_form_stops_only_what_go_certainly_refuses() {
    let t = targets();
    let mut f = ResumeRedraftForm::default();
    assert!(
        f.problems(&t).is_empty(),
        "the whole page, no locks, no instruction is a valid redraft"
    );
    f.instruction = "x".repeat(501);
    assert_eq!(
        f.problems(&t),
        ["The instruction is 501 characters, over 500."]
    );
    f.instruction = "x".repeat(500);
    assert!(f.problems(&t).is_empty());
    f.instruction = "call 555-123-4567".into();
    assert!(
        f.problems(&t).is_empty(),
        "the phone screen is Go's: its refusal is shown when it comes"
    );
    f.instruction.clear();
    f.locked = set(&["Summary", "Experience", "Projects", "Education"]);
    assert_eq!(
        f.problems(&t),
        ["Every section is locked, so there is nothing to redraft."]
    );
    f.scope = ResumeRedraftFormScope::Section("Projects".into());
    assert!(
        f.problems(&t).is_empty(),
        "a scope leaves its own section open"
    );
    f.scope = ResumeRedraftFormScope::Section("Nowhere".into());
    assert_eq!(
        f.problems(&t),
        ["The section to re-pick is not on this version."]
    );
    f.scope = ResumeRedraftFormScope::Entry("nowhere".into());
    assert_eq!(
        f.problems(&t),
        ["The entry to re-pick is not on this version."]
    );
}

#[test]
fn the_counter_counts_trimmed_unicode_scalars_like_go() {
    assert_eq!(instruction_count("  héllo  "), 5);
    assert_eq!(
        instruction_count("👩‍💻"),
        3,
        "scalars, as Go's runes: one emoji sequence is three"
    );
    assert_eq!(counter(&"é".repeat(62)), "62 / 500");
    assert_eq!(
        instruction_problem("   "),
        None,
        "whitespace only is no instruction"
    );
    assert!(instruction_problem("a\nb").is_some());
    assert!(
        instruction_problem("a\u{200b}b").is_some(),
        "an invisible character is refused"
    );
    assert_eq!(instruction_problem("a trailing newline is trimmed\n"), None);
}
