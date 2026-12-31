//! Ports `ResumeEditTests.swift`; the save-as name and the cost chip are tested in `resume_studio_words`. Every id,
//! title and sentence here is invented: no personal data in any test.

use serde_json::Value;

use super::*;
use crate::resume_studio::tests::{decode, strings};

const POOL: &str = r#"{"summary":[{"id":"s1","text":"Builds data pipelines.","text_hash":"aaaaaaaaaaaa"},
            {"id":"s2","text":"Keeps them fast.","text_hash":"bbbbbbbbbbbb","follows":"s1"},
            {"id":"s3","text":"Writes Kubernetes operators.","text_hash":"cccccccccccc"}],
 "summary_sections":["Summary"],
 "reorderable_sections":["Projects","Open Source"],
 "headings":[{"section":"Experience","entry":"job1"},{"section":"Education","entry":"edu"}],
 "entries":[
   {"id":"job1","title":"ML Engineer","org":"Acme","dates":"2022 – 2024","sections":["Experience"],
    "bullets":[{"id":"j1","text":"Trained models.","text_hash":"111111111111"},
               {"id":"j2","text":"Shipped them.","text_hash":"222222222222","follows":"j1"},
               {"id":"j3","text":"Watched them.","text_hash":"333333333333","follows":"j2"},
               {"id":"j4","text":"Used CUDA kernels.","text_hash":"444444444444"}]},
   {"id":"projA","title":"Project A","sections":["Projects","Open Source"],
    "bullets":[{"id":"p1","text":"Built a compiler.","text_hash":"555555555555"},{"id":"p2","text":"Wrote docs.","text_hash":"666666666666"}]},
   {"id":"projB","title":"Project B","sections":["Projects","Open Source"],
    "bullets":[{"id":"q1","text":"Built a router.","text_hash":"777777777777"}]},
   {"id":"edu","title":"BS Computer Science","sections":["Education"],"bullets":[{"id":"e1","text":"Graduated.","text_hash":"888888888888"}]}],
 "base":{"sections":[
   {"title":"Summary","bullets":["s1"]},
   {"title":"Experience","entries":[{"entry":"job1","bullets":["j1","j2"]}]},
   {"title":"Projects","entries":[{"entry":"projA","bullets":["p1"]}]},
   {"title":"Open Source"},
   {"title":"Education","entries":[{"entry":"edu","bullets":[]}]}],
   "jd_keywords":["CUDA"]}}"#;

const SELECTION: &str = r#"{"sections":[
  {"title":"Summary","bullets":["s1","s2"]},
  {"title":"Experience","entries":[{"entry":"job1","bullets":["j1","j2","j3"]}]},
  {"title":"Projects","entries":[{"entry":"projA","bullets":["p1"],"title":"Compiler"}]},
  {"title":"Education","entries":[{"entry":"edu","bullets":[]}]}],
 "jd_keywords":["Kubernetes","CUDA"]}"#;

const FIGURED_POOL: &str = r#"{"summary":[
  {"id":"s1","text":"Cut latency 40%.","text_hash":"aaaaaaaaaaaa","figure_kind":"impact"},
  {"id":"s2","text":"Architected engine.","text_hash":"bbbbbbbbbbbb","figure_kind":"none","unquantified_ok":true}],
 "summary_sections":["Summary"],
 "reorderable_sections":[],
 "headings":[{"section":"Experience","entry":"job1"}],
 "entries":[
   {"id":"job1","title":"Engineer","org":"Acme","dates":"2022 – 2024","sections":["Experience"],
    "bullets":[
      {"id":"i1","text":"Raised throughput 2.4x.","text_hash":"111111111111","figure_kind":"impact"},
      {"id":"i2","text":"Cut memory 35%.","text_hash":"222222222222","figure_kind":"impact"},
      {"id":"i3","text":"Served 18k req/s.","text_hash":"333333333333","figure_kind":"impact"},
      {"id":"i4","text":"Cut tail 12 ms.","text_hash":"444444444444","figure_kind":"impact"},
      {"id":"c1","text":"Shipped 12 services.","text_hash":"555555555555","figure_kind":"count"},
      {"id":"c2","text":"Ran 8 regions.","text_hash":"666666666666","figure_kind":"count"},
      {"id":"u1","text":"Built harness.","text_hash":"777777777777","figure_kind":"none","unquantified_ok":true}]}]}"#;

fn json(s: &str) -> ResumeJSON {
    decode(s).unwrap()
}

fn try_pool(s: &str) -> Option<ResumePool> {
    ResumePool::new(Some(&json(s)))
}

fn pool() -> ResumePool {
    try_pool(POOL).unwrap()
}

fn parse(selection: &str) -> ResumeDraft {
    ResumeDraft::parse(Some(&json(selection)), Some(&pool())).unwrap()
}

fn draft() -> ResumeDraft {
    parse(SELECTION)
}

fn written(d: &ResumeDraft) -> Value {
    serde_json::from_slice(&d.edit_json().unwrap()).unwrap()
}

fn written_titles(d: &ResumeDraft) -> Vec<String> {
    written(d)["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_owned())
        .collect()
}

fn titles(d: &ResumeDraft) -> Vec<&str> {
    d.sections.iter().map(|s| s.title.as_str()).collect()
}

fn job() -> ResumeDraftPlace {
    ResumeDraftPlace::Entry("job1".into())
}

fn summary() -> ResumeDraftPlace {
    ResumeDraftPlace::Summary("Summary".into())
}

fn ids(d: &ResumeDraft, place: &ResumeDraftPlace) -> Vec<String> {
    d.rows(place)
        .unwrap()
        .iter()
        .map(|r| r.id.clone())
        .collect()
}

fn included(d: &ResumeDraft, place: &ResumeDraftPlace) -> Vec<bool> {
    d.rows(place).unwrap().iter().map(|r| r.included).collect()
}

fn on(id: &str) -> ResumeDraftBulletRow {
    ResumeDraftBulletRow::new(id, true)
}

fn off(id: &str) -> ResumeDraftBulletRow {
    ResumeDraftBulletRow::new(id, false)
}

fn entry(id: &str, bullets: &[&str]) -> ResumeDraftEntryRow {
    ResumeDraftEntryRow::new(
        id,
        bullets.iter().map(|b| on(b)).collect(),
        ResumeOverrides::default(),
    )
}

// MARK: Pool

#[test]
fn the_pool_reads_every_entry_bullet_and_continuation() {
    let p = pool();
    assert_eq!(
        p.summary.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
        ["s1", "s2", "s3"]
    );
    let follows = [("s2", "s1"), ("j2", "j1"), ("j3", "j2")];
    assert_eq!(
        p.follows,
        follows
            .into_iter()
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect()
    );
    assert_eq!(p.entry("job1").unwrap().bullets.len(), 4);
    assert_eq!(
        p.entry("projA").unwrap().sections,
        ["Projects", "Open Source"]
    );
    assert_eq!(
        p.section_titles(),
        [
            "Summary",
            "Experience",
            "Projects",
            "Open Source",
            "Education"
        ]
    );
    assert_eq!(
        p.reorderable_order,
        ["Projects", "Open Source"],
        "the sections the pool says may be reordered, nothing inferred"
    );
    assert_eq!(p.reorderable_sections.len(), 2);
    assert_eq!(p.headings.len(), 2);
    assert!(
        p.may_stay_as_heading("job1", "Experience") && p.may_stay_as_heading("edu", "Education")
    );
    assert!(
        !p.may_stay_as_heading("projA", "Projects"),
        "a project the base lists with bullets is not kept bare"
    );
    assert!(
        !p.may_stay_as_heading("job1", "Projects"),
        "a heading is allowed in a place, not everywhere"
    );
    assert_eq!(p.bullet_text("p2"), Some("Wrote docs."));
    assert_eq!(p.bullet("p2", &job()), None);
}

#[test]
fn the_pool_says_what_reorders_and_not_the_sections_an_entry_may_go_in() {
    // Two sections that take the same entries, yet the pool says neither reorders: the app does not infer it.
    let none = try_pool(&POOL.replace(
        r#""reorderable_sections":["Projects","Open Source"]"#,
        r#""reorderable_sections":[]"#,
    ))
    .unwrap();
    assert!(
        none.reorderable_sections.is_empty(),
        "entries with two homes do not make sections reorderable"
    );
    assert_eq!(none.entry("projA").unwrap().sections.len(), 2);
}

#[test]
fn a_pool_that_is_not_whole_is_no_pool_never_an_empty_one() {
    assert_eq!(ResumePool::new(None), None);
    for (what, partial) in [
        ("a list", "[]"),
        ("null", "null"),
        (
            "no entries: not an empty pool",
            r#"{"summary":[],"reorderable_sections":[],"headings":[]}"#,
        ),
        (
            "no summary",
            r#"{"entries":[],"reorderable_sections":[],"headings":[]}"#,
        ),
        // A pool from a vani that does not say which sections reorder or where a heading may stay is no pool:
        // the editor would otherwise guess, and Go decides.
        ("no rules at all", r#"{"summary":[],"entries":[]}"#),
        (
            "no reorderable_sections",
            r#"{"summary":[],"entries":[],"headings":[]}"#,
        ),
        (
            "no headings",
            r#"{"summary":[],"entries":[],"reorderable_sections":[]}"#,
        ),
    ] {
        assert_eq!(try_pool(partial), None, "{what}");
    }
    assert!(
        try_pool(r#"{"summary":[],"entries":[],"reorderable_sections":[],"headings":[]}"#)
            .is_some()
    );
    let odd = try_pool(
        r#"{"summary":[{"text":"no id"},{"id":""}],"entries":[{"title":"no id"}],"reorderable_sections":["A",1,null],"headings":[{"section":"S"},{"entry":"e"},{"section":"S","entry":"e"}]}"#,
    )
    .unwrap();
    assert!(
        odd.summary.is_empty() && odd.entries.is_empty(),
        "a bullet or entry with no id cannot be placed"
    );
    assert_eq!(odd.reorderable_order, ["A"]);
    assert_eq!(
        odd.headings,
        HashSet::from([ResumePoolHeading {
            section: "S".into(),
            entry: "e".into()
        }]),
        "a heading needs both its section and its entry"
    );
}

// MARK: Draft and edit JSON

#[test]
fn a_selection_becomes_a_draft_and_writes_back_the_same_edit() {
    let d = draft();
    assert_eq!(
        titles(&d),
        [
            "Summary",
            "Experience",
            "Projects",
            "Education",
            "Open Source"
        ],
        "the selection's sections in its order, then the ones it leaves out"
    );
    assert!(!d.sections[4].listed);
    assert_eq!(d.sections[0].kind, ResumeDraftKind::Bullets);
    assert_eq!(d.entry("projA").unwrap().overrides.title, "Compiler");
    assert_eq!(d.keywords, ["Kubernetes", "CUDA"]);
    let edit = String::from_utf8(d.edit_json().unwrap()).unwrap();
    assert_eq!(
        parse(&edit),
        d,
        "reading the edit back gives the draft (an unlisted empty section is not written, then comes back unlisted)"
    );
    // The bytes Swift writes: sorted keys, a heading-only entry with an empty list, no key for an empty override.
    assert_eq!(
        edit,
        concat!(
            r#"{"jd_keywords":["Kubernetes","CUDA"],"sections":[{"bullets":["s1","s2"],"title":"Summary"},"#,
            r#"{"entries":[{"bullets":["j1","j2","j3"],"entry":"job1"}],"title":"Experience"},"#,
            r#"{"entries":[{"bullets":["p1"],"entry":"projA","title":"Compiler"}],"title":"Projects"},"#,
            r#"{"entries":[{"bullets":[],"entry":"edu"}],"title":"Education"}]}"#
        )
    );
}

#[test]
fn the_edit_never_carries_anything_but_the_keys_go_reads() {
    let mut d = draft();
    for (field, value, id) in [
        (ResumeOverrideField::Stack, "Swift, Go/C", "projA"),
        (ResumeOverrideField::Lead, "Built a thing.", "projA"),
        (ResumeOverrideField::Org, "Acme Labs", "job1"),
        (ResumeOverrideField::Dates, "2022 – 2024", "job1"),
    ] {
        d.set_override(field, value, id);
    }
    let edit = written(&d);
    assert_eq!(
        edit["sections"][1]["entries"][0],
        serde_json::json!({"entry": "job1", "bullets": ["j1", "j2", "j3"], "org": "Acme Labs", "dates": "2022 – 2024"})
    );
    assert_eq!(
        edit["sections"][2]["entries"][0],
        serde_json::json!({"entry": "projA", "bullets": ["p1"], "title": "Compiler", "stack": "Swift, Go/C", "lead": "Built a thing."})
    );
    assert!(
        String::from_utf8(d.edit_json().unwrap())
            .unwrap()
            .contains("Go/C"),
        "a slash is not escaped"
    );
}

#[test]
fn no_keywords_means_no_key_and_a_base_draft_carries_the_bases_own() {
    let mut d = draft();
    d.keywords.clear();
    assert!(written(&d).get("jd_keywords").is_none());
    let p = pool();
    let base = ResumeDraft::parse(p.base.as_ref(), Some(&p)).unwrap();
    assert_eq!(base.keywords, ["CUDA"]);
    let open = base.section("Open Source").unwrap();
    assert!(
        open.listed,
        "the base lists it, so it is written even when empty"
    );
    assert_eq!(
        open.kind,
        ResumeDraftKind::Entries,
        "an empty section's kind comes from the pool"
    );
    assert_eq!(ids(&base, &summary()), ["s1"]);
}

#[test]
fn an_unlisted_section_is_written_once_it_has_an_entry_and_an_emptied_listed_one_keeps_its_place() {
    let mut d = draft();
    assert_eq!(d.add_entry("projB", "Open Source", &pool()), None);
    assert_eq!(written_titles(&d).last().unwrap(), "Open Source");
    d.remove_entry("projB");
    assert!(!written_titles(&d).contains(&"Open Source".to_owned()));
    d.remove_entry("projA");
    assert_eq!(
        written(&d)["sections"][2],
        serde_json::json!({"title": "Projects"}),
        "no entries key for an empty section; the title keeps its place"
    );
}

#[test]
fn something_that_is_not_a_selection_is_not_a_draft() {
    let of = |s: &str| ResumeDraft::parse(Some(&json(s)), None);
    assert_eq!(ResumeDraft::parse(None, None), None);
    assert_eq!(of("null"), None);
    assert_eq!(of(r#"{"sections":"x"}"#), None);
    assert_eq!(
        of(r#"{"sections":[{"bullets":["a"]}]}"#),
        None,
        "a section with no title"
    );
    assert_eq!(
        of(r#"{"sections":[{"title":"A","entries":[{"bullets":[]}]}]}"#),
        None,
        "an entry with no id"
    );
    assert_eq!(
        of(r#"{"sections":[{"title":"A","bullets":["a"]}]}"#)
            .unwrap()
            .sections
            .len(),
        1,
        "without a pool only what the selection lists"
    );
}

// MARK: Editing

#[test]
fn switching_a_lead_off_switches_its_continuations_off_and_a_continuation_needs_its_lead() {
    let (mut d, p) = (draft(), pool());
    let mut set = |id: &str, on: bool| {
        let refused = d.set_included(id, on, &job(), &p);
        (refused, included(&d, &job()))
    };
    assert_eq!(
        set("j1", false),
        (None, vec![false; 3]),
        "j2 and j3 continue j1, so they go with it (a chain of two)"
    );
    assert!(set("j3", true).0.is_some(), "j3 continues j2, which is off");
    assert!(set("j2", true).0.is_some(), "j2 continues j1, which is off");
    assert_eq!(
        set("j1", true),
        (None, vec![true, false, false]),
        "switching a lead on does not bring its continuations back"
    );
    assert_eq!(set("j2", true).0, None);
    assert_eq!(set("j3", true), (None, vec![true; 3]));
    assert_eq!(
        set("j3", false),
        (None, vec![true, true, false]),
        "a continuation can go alone"
    );
    assert!(set("nope", true).0.is_some());
    assert!(
        d.set_included("j1", true, &ResumeDraftPlace::Entry("nowhere".into()), &p)
            .is_some()
    );
}

#[test]
fn moving_a_bullet_moves_its_continuations_with_it() {
    let (mut d, p) = (draft(), pool());
    assert_eq!(d.add_bullet("j4", &job(), &p), None);
    assert_eq!(ids(&d, &job()), ["j1", "j2", "j3", "j4"]);
    assert_eq!(
        ResumeDraft::groups(d.rows(&job()).unwrap(), &p.follows),
        [0..3, 3..4]
    );
    assert!(ResumeDraft::groups(&[], &p.follows).is_empty());
    d.move_group(&job(), 1, 0, &p);
    assert_eq!(
        ids(&d, &job()),
        ["j4", "j1", "j2", "j3"],
        "j4 first; the chain j1 j2 j3 stayed together and in order"
    );
    d.move_group(&job(), 0, 2, &p);
    assert_eq!(
        ids(&d, &job()),
        ["j1", "j2", "j3", "j4"],
        "a drop below the last group (destination 2) lands last"
    );
    d.move_group(&job(), 0, 9, &p);
    d.move_group(&job(), 5, 0, &p);
    assert_eq!(
        ids(&d, &job()),
        ["j1", "j2", "j3", "j4"],
        "an out-of-range move changes nothing"
    );
    assert_eq!(d.issues(Some(&p)), []);
}

#[test]
fn adding_a_bullet_keeps_continuations_after_their_lead_and_refuses_orphans() {
    let (mut d, p) = (draft(), pool());
    d.remove_entry("job1");
    assert_eq!(
        d.add_bullet("j1", &job(), &p).as_deref(),
        Some("That place is not on the page.")
    );
    assert_eq!(d.add_entry("job1", "Experience", &p), None);
    assert_eq!(
        ids(&d, &job()),
        ["j1"],
        "a new entry comes with its first bullet that is not a continuation"
    );
    assert!(
        d.add_bullet("j3", &job(), &p).is_some(),
        "j3 continues j2, which is not on the page"
    );
    for id in ["j2", "j3", "j4"] {
        assert_eq!(d.add_bullet(id, &job(), &p), None);
    }
    assert_eq!(ids(&d, &job()), ["j1", "j2", "j3", "j4"]);
    assert!(d.candidates(&job(), &p).is_empty());
    assert!(
        d.add_bullet("j4", &job(), &p).is_some(),
        "already on the page"
    );
    assert!(
        d.add_bullet("p1", &job(), &p).is_some(),
        "a bullet of another entry is not offered here"
    );
    assert_eq!(d.set_included("j4", false, &job(), &p), None);
    assert!(
        d.candidates(&job(), &p).is_empty(),
        "a bullet switched off is a row, switched back on in place"
    );
    assert_eq!(
        d.add_bullet("j4", &job(), &p),
        None,
        "a bullet switched off is switched on again where it was"
    );
    assert_eq!(
        (ids(&d, &job()).len(), included(&d, &job())),
        (4, vec![true; 4])
    );

    let mut d = parse(r#"{"sections":[{"title":"Summary","bullets":["s1","s3"]}]}"#);
    assert_eq!(
        d.candidates(&summary(), &p)
            .iter()
            .map(|b| b.id.as_str())
            .collect::<Vec<_>>(),
        ["s2"]
    );
    assert_eq!(d.add_bullet("s2", &summary(), &p), None);
    assert_eq!(
        ids(&d, &summary()),
        ["s1", "s2", "s3"],
        "s2 continues s1: right after it, not at the end"
    );
}

#[test]
fn swapping_replaces_a_lead_and_its_continuations_in_place() {
    let (mut d, p) = (draft(), pool());
    assert!(
        d.swap_bullet("j1", "j2", &job(), &p).is_some(),
        "a continuation is added with its lead, not swapped in"
    );
    assert!(d.swap_bullet("j1", "j3", &job(), &p).is_some());
    assert_eq!(d.swap_bullet("j1", "j4", &job(), &p), None);
    assert_eq!(
        ids(&d, &job()),
        ["j4"],
        "j1 went with j2 and j3, which continued it"
    );
    assert!(d.swap_bullet("j4", "j4", &job(), &p).is_some());
    assert!(d.swap_bullet("zz", "j1", &job(), &p).is_some());
    assert!(
        d.swap_bullet("j4", "p1", &job(), &p).is_some(),
        "p1 is not offered under job1"
    );
}

#[test]
fn entries_move_and_sections_move_only_among_the_reorderable_ones() {
    let (mut d, p) = (draft(), pool());
    let movable = &p.reorderable_sections;
    assert_eq!(d.add_entry("projB", "Projects", &p), None);
    let entries = |d: &ResumeDraft| {
        d.section("Projects")
            .unwrap()
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(entries(&d), ["projA", "projB"]);
    d.move_entry("projB", -1);
    assert_eq!(entries(&d), ["projB", "projA"]);
    d.move_entry("projB", -1);
    d.move_entry("projB", i64::MAX);
    d.move_entry("projB", i64::MIN);
    assert_eq!(entries(&d), ["projB", "projA"], "already first");

    d.move_section("Open Source", -1, movable);
    let moved = [
        "Summary",
        "Experience",
        "Open Source",
        "Education",
        "Projects",
    ];
    assert_eq!(
        titles(&d),
        moved,
        "the two project sections trade places; the sections between them stay where they are"
    );
    d.move_section("Experience", 1, movable);
    d.move_section("Open Source", -1, movable);
    assert_eq!(
        titles(&d),
        moved,
        "a section that is not reorderable never moves; the first one cannot go up"
    );
    assert_eq!(
        written_titles(&d),
        ["Summary", "Experience", "Education", "Projects"],
        "Open Source was never listed and is empty, so it is not written"
    );
}

#[test]
fn what_can_move_reflects_exact_bounds() {
    let (mut d, p) = (draft(), pool());
    for (id, delta) in [("job1", -1), ("job1", 1), ("job1", 0), ("missing", 1)] {
        assert!(!d.can_move_entry(id, delta), "{id} {delta}");
    }
    assert_eq!(d.add_entry("projB", "Projects", &p), None);
    let entries = |d: &ResumeDraft| {
        [("projA", -1), ("projA", 1), ("projB", -1), ("projB", 1)]
            .map(|(id, by)| d.can_move_entry(id, by))
    };
    assert_eq!(entries(&d), [false, true, true, false]);
    d.move_entry("projB", -1);
    assert_eq!(entries(&d), [true, false, false, true]);

    let movable = &p.reorderable_sections;
    for (title, delta) in [
        ("Summary", 1),
        ("Experience", -1),
        ("Missing", 1),
        ("Projects", 0),
    ] {
        assert!(
            !d.can_move_section(title, delta, movable),
            "{title} {delta}"
        );
    }
    let sections = |d: &ResumeDraft, movable: &HashSet<String>| {
        [
            ("Projects", -1),
            ("Projects", 1),
            ("Open Source", -1),
            ("Open Source", 1),
        ]
        .map(|(t, by)| d.can_move_section(t, by, movable))
    };
    assert_eq!(sections(&d, movable), [false, true, true, false]);
    d.move_section("Open Source", -1, movable);
    assert_eq!(
        sections(&d, movable),
        [true, false, false, true],
        "after swapping, the bounds invert"
    );
    assert_eq!(
        sections(&d, &HashSet::from(["Projects".to_owned()])),
        [false; 4],
        "a single reorderable section cannot move"
    );
}

#[test]
fn adding_an_entry_only_where_the_pool_says_it_may_go() {
    let (mut d, p) = (draft(), pool());
    assert!(
        d.add_entry("job1", "Experience", &p).is_some(),
        "already on the page"
    );
    d.remove_entry("job1");
    assert!(
        d.add_entry("job1", "Projects", &p).is_some(),
        "a job goes only in the work history"
    );
    assert!(d.add_entry("nope", "Projects", &p).is_some());
    assert!(d.add_entry("projB", "Experience", &p).is_some());
    assert!(
        d.add_entry("projB", "Summary", &p).is_some(),
        "Summary takes bullets, not entries"
    );
    assert_eq!(
        d.addable_entries("Projects", &p)
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["projB"]
    );
    assert_eq!(d.add_entry("projB", "Projects", &p), None);
    assert!(
        d.add_entry("projB", "Open Source", &p).is_some(),
        "an entry is on the page once"
    );
}

// MARK: Rules

use ResumeDraftIssueTarget as Target;

fn targets(d: &ResumeDraft, p: Option<&ResumePool>) -> Vec<Target> {
    d.issues(p).into_iter().map(|i| i.target).collect()
}

fn bullet(id: &str) -> Target {
    Target::Bullet(id.into())
}

fn on_entry(id: &str) -> Target {
    Target::Entry(id.into())
}

fn says(d: &ResumeDraft, p: Option<&ResumePool>, target: Target, words: &str) -> bool {
    d.issues(p)
        .iter()
        .any(|i| i.target == target && i.message.contains(words))
}

#[test]
fn an_untouched_version_has_no_issues() {
    let p = pool();
    assert_eq!(draft().issues(Some(&p)), []);
    assert_eq!(
        ResumeDraft::parse(p.base.as_ref(), Some(&p))
            .unwrap()
            .issues(Some(&p)),
        []
    );
}

#[test]
fn a_bullet_or_entry_on_the_page_twice_is_marked() {
    let (mut d, p) = (draft(), pool());
    d.sections[2].entries.push(entry("projB", &["p1", "q1"]));
    assert!(
        says(&d, Some(&p), bullet("p1"), "twice"),
        "even across entries"
    );
    assert!(
        says(&d, Some(&p), bullet("p1"), "does not offer"),
        "p1 is not offered under projB either"
    );
    d.sections[2].entries[1].bullets = vec![on("q1")];
    d.sections[2].entries.push(entry("projB", &["q1"]));
    assert!(
        says(&d, None, on_entry("projB"), "twice"),
        "an entry once, with no pool too"
    );
}

#[test]
fn a_bullet_not_offered_under_its_entry_and_an_entry_in_the_wrong_section_are_marked() {
    let p = Some(pool());
    let p = p.as_ref();
    let mut d = draft();
    d.sections[1].entries[0].bullets.push(on("p2"));
    assert!(targets(&d, p).contains(&bullet("p2")));
    d = draft();
    let moved = d.sections[1].entries.remove(0);
    d.sections[2].entries.push(moved);
    assert!(says(&d, p, on_entry("job1"), "does not go in Projects"));
    d = draft();
    d.sections[1].entries.push(entry("ghost", &["g1"]));
    assert!(targets(&d, p).contains(&on_entry("ghost")) && targets(&d, p).contains(&bullet("g1")));
    d = draft();
    d.sections[0].bullets.push(on("j4"));
    assert!(
        targets(&d, p).contains(&bullet("j4")),
        "a summary bullet must come from the summary pool"
    );
    d = draft();
    d.sections[1].kind = ResumeDraftKind::Bullets;
    d.sections[1].bullets = vec![on("s3")];
    assert!(
        targets(&d, p).contains(&Target::Section("Experience".into())),
        "a section that takes entries is not a summary"
    );
}

#[test]
fn a_continuation_that_is_not_directly_after_its_lead_is_marked() {
    let (mut d, p) = (draft(), pool());
    let mut with = |rows: Vec<ResumeDraftBulletRow>| {
        d.sections[1].entries[0].bullets = rows;
        targets(&d, Some(&p))
    };
    let wrong = with(vec![on("j2"), on("j1"), on("j3")]);
    assert!(
        wrong.contains(&bullet("j2")),
        "j2 comes first, before its lead"
    );
    assert!(wrong.contains(&bullet("j3")), "j3 follows j1, not j2");
    assert!(
        with(vec![on("j1"), on("j4"), on("j2")]).contains(&bullet("j2")),
        "something sits between"
    );
    assert!(
        with(vec![on("j1"), off("j4"), on("j2")]).is_empty(),
        "a row switched off is not on the page, so j2 is directly after j1"
    );
    assert!(
        with(vec![off("j1"), on("j2")]).contains(&bullet("j2")),
        "its lead is off"
    );
    d.sections[0].bullets = vec![on("s2")];
    assert!(
        targets(&d, Some(&p)).contains(&bullet("s2")),
        "the summary's continuations too"
    );
}

#[test]
fn an_entry_with_no_bullets_may_stay_only_where_the_pool_says_so() {
    let (mut d, p) = (draft(), pool());
    d.sections[1].entries[0].bullets.clear();
    assert!(
        targets(&d, Some(&p)).is_empty(),
        "a job (org and dates) stays as a heading"
    );
    d.sections[2].entries[0].bullets.clear();
    assert_eq!(
        targets(&d, Some(&p)),
        [on_entry("projA")],
        "a project with nothing under it is refused"
    );
    d.sections[2].entries[0].bullets = vec![off("p1")];
    let issues = d.issues(Some(&p));
    assert_eq!(
        issues.len(),
        1,
        "switching its only bullet off leaves it bare"
    );
    assert!(
        issues[0].target == on_entry("projA") && issues[0].blocking,
        "the pool says it may not stay bare, so it blocks, as Go refuses it"
    );

    // A bare entry has no eligible bullet, so it is not among the pool's entries; its place is in `headings`.
    let bare = try_pool(&POOL.replace(
        r#""headings":["#,
        r#""headings":[{"section":"Open Source","entry":"projBare"},"#,
    ))
    .unwrap();
    assert_eq!(bare.entry("projBare"), None);
    let mut d = draft();
    d.sections[4].entries = vec![entry("projBare", &[])];
    assert!(
        targets(&d, Some(&bare)).is_empty(),
        "listed as a heading there"
    );
    d.sections[4].entries = vec![entry("projBare", &["p2"])];
    assert_eq!(
        targets(&d, Some(&bare)),
        [on_entry("projBare"), bullet("p2")],
        "an entry the pool does not offer is refused once it has bullets"
    );
    d.sections[4].entries.clear();
    d.sections[2].entries = vec![entry("projBare", &[])];
    assert!(
        targets(&d, Some(&bare)).contains(&on_entry("projBare")),
        "and refused bare in a section where the pool does not list it"
    );
}

#[test]
fn an_empty_page_is_marked_whatever_the_pool() {
    let mut d = draft();
    assert!(
        targets(&d, None).is_empty(),
        "with no pool nothing else is checked"
    );
    for s in &mut d.sections {
        s.bullets.clear();
        s.entries.clear();
    }
    assert_eq!(targets(&d, Some(&pool())), [Target::Page]);
    assert_eq!(targets(&d, None), [Target::Page]);
}

#[test]
fn every_override_rule_of_go_is_marked_on_its_field() {
    use ResumeOverrideField::*;
    let bad = |f, v: &str| override_problem(f, v).is_some();
    for f in ResumeOverrideField::ALL_CASES {
        assert!(!bad(f, ""), "empty overrides nothing");
    }
    assert!(!bad(Lead, "-"), "a lead of exactly - suppresses the lead");
    assert_eq!(
        override_problem(Org, "   ").unwrap(),
        "Organization is only whitespace; leave it empty to override nothing."
    );
    for (f, v) in [
        (Title, "-x\n"),
        (Org, " Acme"),
        (Org, "Acme "),
        (Org, "Acme\u{a0}"),
        (Title, "two\nlines"),
        (Title, "tab\there"),
        (Title, "bidi \u{202e}evil"),
        (Title, "a\u{a0}b"),
        // The lead holds no figure of any kind; the others may.
        (Lead, "Cut cost by 3x"),
        (Lead, "Second to none, ²"),
        (Dates, "2023 (est)"),
        (Dates, "2023; 2024"),
    ] {
        assert!(bad(f, v), "{f:?} {v:?}");
    }
    for (f, v) in [
        (Title, "CUDA 12 · 3M"),
        (Title, "Ünïcode ☕"),
        (Lead, "Cut cost sharply"),
        (Org, "3M"),
        (Dates, "AUG 2023 – APR 2025"),
        (Dates, "09/2023 - Present, 2.5 yrs"),
        (Title, "[a] (b)"),
    ] {
        assert_eq!(override_problem(f, v), None, "{f:?} {v:?}");
    }
    // Lengths count characters (runes), not bytes.
    for (f, c, max) in [
        (Title, "é", 120),
        (Stack, "a", 120),
        (Lead, "a", 300),
        (Dates, "1", 40),
    ] {
        assert!(
            !bad(f, &c.repeat(max)) && bad(f, &c.repeat(max + 1)),
            "{f:?}"
        );
    }
    // Markup rkb would render.
    for v in [
        "{{claim}}",
        "a }} b",
        "[a](b)",
        "*bold*",
        "`code`",
        "<b>",
        "a > b",
    ] {
        assert!(bad(Title, v) && bad(Lead, v), "{v}");
    }
}

#[test]
fn an_override_problem_is_marked_on_the_entry_and_field_it_is_about() {
    use ResumeOverrideField::{Dates, Lead};
    let (mut d, p) = (draft(), pool());
    d.set_override(Lead, "Doubled it 2x", "projA");
    d.set_override(Dates, "2023!", "job1");
    let over = |entry: &str, field| Target::Override {
        entry: entry.into(),
        field,
    };
    assert_eq!(
        targets(&d, Some(&p)),
        [over("job1", Dates), over("projA", Lead)]
    );
    d.set_override(Lead, "", "projA");
    d.set_override(Dates, "2023", "job1");
    assert_eq!(d.issues(Some(&p)), []);
}

#[test]
fn only_bullets_on_the_page_are_checked_and_a_switched_off_row_is_not() {
    let (mut d, p) = (draft(), pool());
    d.sections[1].entries[0].bullets.push(off("zzz"));
    assert!(targets(&d, Some(&p)).is_empty());
    d.sections[1].entries[0].bullets[3].included = true;
    assert_eq!(targets(&d, Some(&p)), [bullet("zzz")]);
}

#[test]
fn figure_share_warnings_guide_the_editor_without_blocking_when_the_pool_carries_figure_metadata() {
    let p = try_pool(FIGURED_POOL).unwrap();
    assert!(p.enforces_figure_shares() && !pool().enforces_figure_shares());
    // s1 + i1..i4 + c1 + u1: 6 of 7 (85.7%) figured, 5 of 6 (83.3%) impact.
    let selection = r#"{"sections":[{"title":"Summary","bullets":["s1"]},
        {"title":"Experience","entries":[{"entry":"job1","bullets":["i1","i2","i3","i4","c1","u1"]}]}]}"#;
    let mut d = ResumeDraft::parse(Some(&json(selection)), Some(&p)).unwrap();
    assert_eq!(
        d.issues(Some(&p)),
        [],
        "a draft meeting 85% figured and 75% impact has no issues"
    );
    // s2 and c2 on, i3 and i4 off: 3 impact + 2 count + 2 with none.
    assert_eq!(d.add_bullet("s2", &summary(), &p), None);
    assert_eq!(d.add_bullet("c2", &job(), &p), None);
    for id in ["i3", "i4"] {
        assert_eq!(d.set_included(id, false, &job(), &p), None);
    }
    let issues = d.issues(Some(&p));
    assert!(
        issues
            .iter()
            .all(|i| i.target == Target::Page && !i.blocking),
        "{issues:?}"
    );
    assert_eq!(
        issues
            .iter()
            .map(|i| i.message.as_str())
            .collect::<Vec<_>>(),
        [
            "Only 5 of 7 bullets carry a figure (71%); rkb's lint requires at least 85%.",
            "Only 3 of 5 quantified bullets carry a percentage, multiple, time or rate (60%); rkb's lint requires at least 75%.",
        ]
    );
}

// MARK: Keywords

#[test]
fn keywords_are_found_case_and_accent_insensitively_each_once() {
    let of = |text: &str, terms: &[&str]| hits(text, &strings(terms));
    assert_eq!(
        of(
            "Wrote CUDA kernels for kubernetes, then more cuda.",
            &["cuda", "Kubernetes", "Rust", "", "CUDA"]
        ),
        ["cuda", "Kubernetes"]
    );
    assert!(of("", &["a"]).is_empty());
    assert_eq!(of("Résumé", &["resume"]), ["resume"]);
    assert_eq!(
        of("Re\u{301}sume\u{301}", &["RÉSUMÉ"]),
        ["RÉSUMÉ"],
        "composed or not"
    );
    assert_eq!(of("Straße", &["STRASSE"]), ["STRASSE"]);
    assert!(
        of("か", &["が"]).is_empty(),
        "a mark outside Latin, Greek and Cyrillic is another letter"
    );
    assert!(same_ignoring_case("CI/CD", "ci/cd") && !same_ignoring_case("é", "e"));
}

#[test]
fn highlighted_runs_join_back_to_the_text_and_mark_every_hit() {
    let runs = |text: &str, terms: &[&str]| -> Vec<String> {
        segments(text, &strings(terms))
            .into_iter()
            .map(|(t, hit)| if hit { format!("[{t}]") } else { t })
            .collect()
    };
    assert_eq!(
        runs(
            "Wrote CUDA kernels for kubernetes.",
            &["cuda", "Kubernetes"]
        ),
        ["Wrote ", "[CUDA]", " kernels for ", "[kubernetes]", "."]
    );
    assert_eq!(runs("no hits", &["go"]), ["no hits"]);
    assert!(runs("", &["go"]).is_empty());
    assert_eq!(runs("abc", &[]), ["abc"]);
    assert_eq!(
        runs("GoGo go", &["go"]),
        ["[GoGo]", " ", "[go]"],
        "each occurrence; touching ones are one run"
    );
    assert_eq!(
        runs("kubernetes", &["kube", "netes", "kubernetes"]),
        ["[kubernetes]"],
        "overlapping hits merge into one run"
    );
    assert_eq!(
        runs("a ☕ b", &[""]),
        ["a ☕ b"],
        "an empty term matches nothing"
    );
    assert_eq!(
        runs("cafe\u{301} x", &["cafe"]),
        ["[cafe\u{301}]", " x"],
        "a hit takes the whole character"
    );
    for text in [
        "Wrote CUDA kernels",
        "Résumé café",
        "ÀÉ x",
        "a ☕ cuda",
        "e\u{301}👩‍💻\r\n",
    ] {
        let joined: String = segments(text, &strings(&["cuda", "e", "é"]))
            .into_iter()
            .map(|s| s.0)
            .collect();
        assert_eq!(joined, text);
    }
}
