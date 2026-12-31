//! The Studio's redraft, versions, coverage, hand-off and quit question, against the same fake. Nothing here spends:
//! the fake is the only thing a "build" reaches.
//!
//! Of ResumeStudioRedraftTests, `testAStudioWindowIsNotRestoredAtLaunch` has no meaning here (GPUI restores no
//! windows), `testOpeningTheStudioFromTheJobsListRemembersTheJobAndAsksTheWindowToOpen` is in the Jobs model's tests,
//! and `testTheNewPanelsDraw` is in the panels'.

use ResumeStudioEditorComparison as Comparison;
use ResumeStudioEditorHandOff as HandOff;
use gpui_kit::{AppContext as _, TestAppContext};
use serde_json::{Value, json};
use vani_kit::resume_studio::ResumeDryRun;
use vani_kit::resume_studio_words::ResumeConfirmation;

use super::fixture::*;
use super::*;
use crate::jobs_fixture::{A, eventually};

/// What an estimate for the usual redraft says, with these fields over it.
pub(crate) fn dry(fields: &Value) -> Value {
    let usual = json!({"key": A, "dry_run": true, "model": "claude-opus-5-5", "opus_usable": true, "current": 3,
        "from": 3, "scope": "Projects", "lock": ["Summary"], "instruction_runes": 24,
        "budget": {"daily_cap_usd": 20, "spent_usd": 1, "remaining_usd": 19},
        "estimate": {"turns": 2, "input_tokens": 18000, "max_output_tokens": 24000, "max_usd": 0.42, "cap_reached": false}});
    with(usual, fields)
}

pub(crate) fn asked() -> Value {
    json!({"parent": 3, "instruction": "prefer tracing", "scope": "Projects", "lock": ["Summary"]})
}

/// The estimate, and the version a redraft saves: v4, made from v3, asked with an instruction, scoped and locked.
pub(crate) fn arm_redraft(r: &Rig) {
    r.f.write("dry.json", &dry(&json!({})));
    r.f.write(
        "build.json",
        &r.saved4(&with(asked(), &json!({"source": "tailored", "schema": 2}))),
    );
    let v4 = r.fitted(
        4,
        "v4.pdf",
        &with(
            asked(),
            &json!({"selection": selection2(), "current": true}),
        ),
    );
    let v3 = r.v3(&json!({"selection": null, "current": false}));
    r.f.write("show-v4.json", &shown(4, &[v4, v3], &json!({"current": 4})));
}

/// Four versions: v4 (a revalidation of v3) is current, v3 (asked with an instruction, scoped, locked) is the one
/// shown, v2 is in use.
pub(crate) fn arm_versions(r: &Rig) {
    let v4 = r.fitted(
        4,
        "v4.pdf",
        &json!({"source": "revalidated", "current": true, "parent": 3}),
    );
    let v3 = r.v3(&with(asked(), &json!({"parent": 2, "current": false})));
    let v2 = version(2, &json!({"source": "edited", "used": true, "parent": 1}));
    r.f.write(
        "show.json",
        &shown(
            3,
            &[v4, v3, v2, version(1, &json!({}))],
            &json!({"current": 4}),
        ),
    );
}

fn builds(r: &Rig) -> Vec<String> {
    r.calls_with(" build ")
}

/// The builds that would have spent.
fn paid(r: &Rig) -> Vec<String> {
    builds(r)
        .into_iter()
        .filter(|c| !c.contains("--dry-run"))
        .collect()
}

fn fill_form(r: &mut Rig) {
    r.update(|e, cx| {
        e.set_redraft_form(
            |form| {
                form.scope = ResumeRedraftFormScope::Section("Projects".into());
                // Projects is the scope, so its lock is not sent.
                form.locked = ["Summary".to_owned(), "Projects".to_owned()].into();
                form.instruction = "  prefer tracing  ".into();
            },
            cx,
        );
    });
}

fn phase(r: &Rig) -> Phase {
    r.resume.read_with(&r.cx, |m, _| m.phase().clone())
}

async fn until_phase(r: &mut Rig, what: &str, done: impl Fn(&Phase) -> bool) {
    let m = r.resume.clone();
    eventually(&mut r.cx, what, |cx| done(m.read(cx).phase())).await;
}

/// Tells the editor what the step is at, as its window does.
async fn tell(r: &mut Rig) {
    let phase = phase(r);
    r.update(|e, cx| e.phase_changed(&phase, cx)).await;
}

async fn ask_cost(r: &mut Rig) {
    r.update(|e, cx| e.ask_redraft_cost(cx));
    until_phase(r, "the confirmation", |p| {
        matches!(p, Phase::Confirming { .. })
    })
    .await;
}

async fn failed(r: &mut Rig) -> ResumeFailure {
    until_phase(r, "the failure", |p| matches!(p, Phase::Failed { .. })).await;
    let Phase::Failed { failure, .. } = phase(r) else {
        unreachable!()
    };
    failure
}

fn confirm(r: &mut Rig) {
    r.resume.update(&mut r.cx, |m, cx| m.confirm(cx));
}

fn confirmation(r: &Rig) -> ResumeConfirmation {
    r.resume.read_with(&r.cx, |m, _| {
        let (_, dry): (&str, &ResumeDryRun) = m.confirming().unwrap();
        words::confirmation(dry, m.active_redraft())
    })
}

fn is_open(r: &Rig) -> bool {
    r.read(ResumeStudioEditor::is_redraft_open)
}

async fn opened(cx: &TestAppContext) -> Rig {
    let mut r = Rig::new(cx);
    arm_redraft(&r);
    r.open().await;
    r.update(|e, cx| e.open_redraft(cx));
    r
}

// MARK: The redraft, end to end

#[gpui_kit::test]
async fn redraft_asks_the_cost_in_the_studio_window_then_builds_with_the_flags_and_loads_the_new_version(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    assert_eq!(r.ask(|e, cx| e.redraft_blocked_reason(cx)), None);
    assert!(is_open(&r));
    fill_form(&mut r);
    assert_eq!(
        r.read(ResumeStudioEditor::redraft_problems),
        Vec::<String>::new()
    );
    ask_cost(&mut r).await;
    // The dry run carries the flags, trimmed, in the equals form.
    let flags = "--from=v3 --scope=Projects --lock=Summary --instruction=prefer tracing fx:alpha:1";
    assert_eq!(
        builds(&r),
        [format!("jobs resume build --json --dry-run {flags}")]
    );
    // Only this window shows the confirmation: the Jobs window's sheet does not.
    r.resume.read_with(&r.cx, |m, _| {
        assert!(!m.confirming_in_jobs());
        assert!(m.confirming_in_studio(A).is_some());
    });
    let asks = confirmation(&r);
    let redraft = "Redraft of v3: re-picks only Projects, keeps Summary, and sends your 24-character instruction with the posting (it is never printed on the page).";
    assert_eq!(asks.redraft_text.as_deref(), Some(redraft));
    assert!(asks.can_confirm && !asks.offers_base);
    assert!(paid(&r).is_empty(), "nothing was spent so far");
    confirm(&mut r);
    until_phase(&mut r, "the redraft to be saved", |p| {
        matches!(p, Phase::Built { .. })
    })
    .await;
    assert_eq!(paid(&r), [format!("jobs resume build --json {flags}")]);
    tell(&mut r).await;
    assert!(!is_open(&r), "a saved redraft closes the sheet");
    r.read(|e| {
        assert_eq!(e.shown_version(), Some(4), "the new version loads");
        let v = e.version().unwrap();
        assert_eq!(
            (v.instruction.as_deref(), v.scope.as_deref()),
            (Some("prefer tracing"), Some("Projects"))
        );
        assert_eq!(v.lock, ["Summary"]);
        assert!(!e.is_dirty());
    });
}

#[gpui_kit::test]
async fn an_instruction_that_looks_like_a_verb_or_a_version_is_only_a_value(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    let text = "show use v2 revalidate --dry-run -x";
    r.update(|e, cx| e.set_redraft_form(|form| form.instruction = text.into(), cx));
    ask_cost(&mut r).await;
    let call =
        format!("jobs resume build --json --dry-run --from=v3 --instruction={text} fx:alpha:1");
    assert_eq!(
        builds(&r),
        [call],
        "the fake treated it as the build it is, not as another verb"
    );
}

#[gpui_kit::test]
async fn an_estimate_vani_refuses_comes_back_on_the_form_with_what_was_typed_and_nothing_spent(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    let refusal = "the instruction looks like it holds a phone number; leave contact details out";
    r.fails("dry", "bad_instruction", refusal);
    fill_form(&mut r);
    r.update(|e, cx| e.ask_redraft_cost(cx));
    let f = failed(&mut r).await;
    tell(&mut r).await;
    assert!(
        is_open(&r),
        "the sheet stays open on a refusal of the redraft"
    );
    assert_eq!(
        r.read(|e| e.redraft_form().instruction.clone()),
        "  prefer tracing  ",
        "what was typed is still there"
    );
    assert_eq!(f.code, "bad_instruction");
    let text = words::failure(&f, None).unwrap().message;
    assert!(
        text.contains("phone number") && text.contains("Nothing was spent"),
        "{text}"
    );
    assert!(paid(&r).is_empty());
    // Closing the sheet dismisses the refusal; asking again goes back through the estimate.
    r.update(|e, cx| e.close_redraft(cx));
    assert!(!is_open(&r));
    assert_eq!(phase(&r), Phase::Idle);
}

#[gpui_kit::test]
async fn a_scope_refusal_after_the_build_reopens_the_sheet(cx: &mut TestAppContext) {
    let mut r = opened(cx).await;
    r.fails("build", "scope", "the model changed a part that was kept");
    let cost = json!({"usd": 0.2, "complete": true, "turns": 2});
    let reply = with(
        crate::jobs_fixture::read_json(&r.f.path("build.json")),
        &json!({"cost": cost, "attempt_recorded": true}),
    );
    r.f.write("build.json", &reply);
    fill_form(&mut r);
    ask_cost(&mut r).await;
    tell(&mut r).await;
    assert!(is_open(&r));
    confirm(&mut r);
    tell(&mut r).await;
    assert!(
        !is_open(&r),
        "the build runs in the status band where it can be stopped"
    );
    let f = failed(&mut r).await;
    tell(&mut r).await;
    assert!(
        is_open(&r),
        "a refusal of the redraft itself opens the form again, to be corrected in place"
    );
    let note = "The tailoring model was asked and charged $0.200, but nothing was saved; Vani recorded the attempt.";
    assert_eq!(
        words::failure(&f, None).unwrap().cost_note.as_deref(),
        Some(note)
    );
    assert_eq!(r.read(|e| e.redraft_form().locked.len()), 2);
}

#[gpui_kit::test]
async fn a_failure_that_is_not_a_refusal_of_the_redraft_leaves_the_sheet_shut(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    r.fails("build", "timeout", "rkb timed out");
    ask_cost(&mut r).await;
    confirm(&mut r);
    tell(&mut r).await;
    failed(&mut r).await;
    tell(&mut r).await;
    assert!(!is_open(&r));
}

#[gpui_kit::test]
async fn closing_the_sheet_before_confirming_spends_nothing_and_drops_the_cost(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    ask_cost(&mut r).await;
    r.ask(|e, cx| {
        assert_eq!(
            e.redraft_ask_blocked_reason(cx).as_deref(),
            Some("The cost is already shown.")
        )
    });
    r.update(|e, cx| e.close_redraft(cx));
    assert!(!is_open(&r));
    assert_eq!(
        phase(&r),
        Phase::Idle,
        "closing is cancelling the cost question"
    );
    assert!(paid(&r).is_empty());
}

#[gpui_kit::test]
async fn the_base_selection_is_never_built_for_a_redraft(cx: &mut TestAppContext) {
    let mut r = opened(cx).await;
    r.f.write(
        "dry.json",
        &dry(&json!({"opus_usable": false, "no_model": "no key", "estimate": null})),
    );
    ask_cost(&mut r).await;
    let asks = confirmation(&r);
    assert!(!asks.can_confirm && !asks.offers_base);
    r.resume.update(&mut r.cx, |m, cx| m.confirm_base(cx));
    confirm(&mut r);
    assert!(
        matches!(phase(&r), Phase::Confirming { .. }),
        "neither button builds anything"
    );
    assert!(paid(&r).is_empty());
}

#[gpui_kit::test]
async fn retry_asks_for_the_same_redraft_again_and_a_plain_build_carries_no_flags(
    cx: &mut TestAppContext,
) {
    let mut r = opened(cx).await;
    r.fails("dry", "timeout", "vani took too long");
    fill_form(&mut r);
    r.update(|e, cx| e.ask_redraft_cost(cx));
    failed(&mut r).await;
    r.f.remove("dry.fail");
    r.f.write("dry.json", &dry(&json!({})));
    r.resume.update(&mut r.cx, |m, cx| m.retry(cx));
    let confirming = |p: &Phase| matches!(p, Phase::Confirming { .. });
    until_phase(&mut r, "the confirmation", confirming).await;
    let calls = builds(&r);
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0], calls[1],
        "the retry asks for the very same redraft"
    );
    assert!(calls[1].contains("--instruction=prefer tracing"));
    // A plain build afterwards has none of it.
    r.resume.update(&mut r.cx, |m, cx| {
        m.cancel(cx);
        m.start(&job(), None, ConfirmationHost::Jobs, cx);
    });
    until_phase(&mut r, "a new confirmation", confirming).await;
    assert_eq!(
        r.last_call(),
        "jobs resume build --json --dry-run fx:alpha:1"
    );
    r.resume.read_with(&r.cx, |m, _| {
        assert_eq!(m.active_redraft(), None);
        assert!(
            m.confirming_in_jobs(),
            "and its confirmation is the Jobs window's"
        );
    });
}

#[gpui_kit::test]
async fn redraft_is_refused_with_unsaved_edits_without_a_pool_or_with_nothing_to_redraft(
    cx: &mut TestAppContext,
) {
    let blocked = |r: &Rig| {
        r.ask(|e, cx| e.redraft_blocked_reason(cx))
            .unwrap_or_default()
    };
    let mut r = Rig::new(cx);
    assert!(!blocked(&r).is_empty(), "before anything is loaded");
    r.open().await;
    assert_eq!(blocked(&r), "");
    r.edit();
    assert!(blocked(&r).contains("Fit or discard your edits first"));
    r.update(|e, cx| e.open_redraft(cx));
    assert!(!is_open(&r));
    let mut none = Rig::with(
        Setup {
            versions: false,
            ..Default::default()
        },
        cx,
    );
    none.open().await;
    assert!(blocked(&none).contains("no saved version"));
    let setup = Setup {
        pool: false,
        check_error: Some("rkb could not be run"),
        ..Default::default()
    };
    let mut no_pool = Rig::with(setup, cx);
    no_pool.open().await;
    assert!(blocked(&no_pool).contains("could not be checked"));
}

#[gpui_kit::test]
async fn the_sheet_offers_only_what_the_pool_can_fill_and_never_a_lock_on_the_scoped_section(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    let t = r.read(ResumeStudioEditor::redraft_targets).unwrap();
    let titles: Vec<&str> = t.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Summary", "Experience", "Projects", "Education"]);
    assert_eq!(t.sections[2].entries[0].id, "projA");
    let locked =
        |names: &[&str]| -> HashSet<String> { names.iter().map(|s| (*s).to_owned()).collect() };
    let mut form = ResumeRedraftForm::new(
        ResumeRedraftFormScope::Entry("projA".into()),
        locked(&["Projects", "Experience"]),
        String::new(),
    );
    assert!(!form.is_lockable("Projects", &t));
    assert_eq!(form.request(3, &t).lock, ["Experience"]);
    // A form that names something this version does not hold is cleaned when the sheet opens.
    form.scope = ResumeRedraftFormScope::Section("Gone".into());
    form.locked = locked(&["Gone", "Summary"]);
    r.update(|e, cx| {
        e.set_redraft_form(|f| *f = form, cx);
        e.open_redraft(cx);
        assert_eq!(e.redraft_form().scope, ResumeRedraftFormScope::Whole);
        assert_eq!(e.redraft_form().locked, locked(&["Summary"]));
        e.set_redraft_form(|f| *f = ResumeRedraftForm::default(), cx);
    });
    // A whole redraft sends only --from.
    r.f.write(
        "dry.json",
        &dry(&json!({"scope": null, "lock": null, "instruction_runes": null})),
    );
    ask_cost(&mut r).await;
    assert_eq!(
        builds(&r),
        ["jobs resume build --json --dry-run --from=v3 fx:alpha:1"]
    );
}

// MARK: Versions

#[gpui_kit::test]
async fn the_versions_list_carries_badges_kept_parts_and_the_instruction_or_the_parents(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    r.open().await;
    let rows = r.read(ResumeStudioEditor::version_rows);
    assert_eq!(
        rows.iter().map(|r| r.version).collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );
    assert_eq!(rows[0].badges, ["current"]);
    assert_eq!(rows[2].badges, ["in use"]);
    assert_eq!(
        rows[1].kept.as_deref(),
        Some("re-picked only Projects · kept Summary")
    );
    let asked = |i: usize| rows[i].instruction.as_ref().map(|i| i.display());
    assert_eq!(asked(1).as_deref(), Some("prefer tracing"));
    assert_eq!(
        asked(0).as_deref(),
        Some("from v3: prefer tracing"),
        "made without a model: the parent's, named"
    );
    assert_eq!(asked(2), None, "v2 came from v1, which was asked with none");
    assert_eq!(rows[0].parent, 3);
}

pub(crate) fn diff(from: Value, to: Value, fields: &Value) -> Value {
    let usual = json!({"key": A, "from": from, "to": to, "same": false,
        "bullets": {"added": [], "removed": [], "moved": []}, "overrides": [], "keywords": {"added": [], "removed": []}});
    with(usual, fields)
}

pub(crate) fn side(version: i64, fields: &Value) -> Value {
    with(
        json!({"version": version, "source": "tailored", "created": "2026-10-25T12:00:00Z"}),
        fields,
    )
}

#[gpui_kit::test]
async fn comparing_with_the_parent_runs_diff_and_shows_text_from_the_pool(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    let from = side(3, &with(asked(), &json!({"parent": 2})));
    let to = side(4, &json!({"source": "revalidated", "parent": 3}));
    let removed = json!([{"id": "j2", "section": "Experience", "entry": "job1", "index": 1}]);
    let changes = json!({"bullets": {"added": [], "removed": removed, "moved": []},
        "keywords": {"added": [], "removed": ["etl"]}});
    r.f.write("diff.json", &diff(from, to, &changes));
    r.open().await;
    r.update(|e, cx| e.compare_with_parent(4, cx)).await;
    assert_eq!(r.last_call(), "jobs resume diff --json fx:alpha:1 v3 v4");
    let view = r.read(ResumeStudioEditor::comparison_view).unwrap();
    assert_eq!(
        view.removed[0].text.as_deref(),
        Some("Shipped them."),
        "the wording is the pool's"
    );
    assert_eq!(view.removed[0].place, "Experience · ML Engineer · #2");
    assert_eq!(view.keywords_removed, ["etl"]);
    assert!(
        view.from_line.contains("asked: prefer tracing"),
        "{}",
        view.from_line
    );
    assert!(
        view.to_line.contains("asked from v3: prefer tracing"),
        "the parent's instruction: {}",
        view.to_line
    );
    r.update(|e, cx| e.clear_comparison(cx));
    // A version with no parent has nothing to compare with.
    r.update(|e, cx| e.compare_with_parent(1, cx)).await;
    r.read(|e| assert_eq!(e.comparison(), None));
    r.update(|e, cx| e.compare(2, 4, cx)).await;
    assert_eq!(r.last_call(), "jobs resume diff --json fx:alpha:1 v2 v4");
}

#[gpui_kit::test]
async fn a_comparison_that_could_not_be_made_is_said_so_never_shown_as_no_difference(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    r.fails("diff", "not_found", "v9 does not exist");
    r.open().await;
    r.update(|e, cx| e.compare(3, 4, cx)).await;
    let refused = |e: &ResumeStudioEditor| match e.comparison() {
        Some(Comparison::Failed {
            from: 3,
            to: 4,
            failure,
        }) => failure.code.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(r.read(refused), "not_found");
    assert_eq!(r.read(ResumeStudioEditor::comparison_view), None);
    // A reply that contradicts itself is not a comparison either.
    r.f.remove("diff.fail");
    let added = json!([{"id": "p1", "section": "Projects", "entry": "projA", "index": 0}]);
    let odd = json!({"same": true, "bullets": {"added": added, "removed": [], "moved": []}});
    r.f.write(
        "diff.json",
        &diff(side(3, &json!({})), side(4, &json!({})), &odd),
    );
    r.update(|e, cx| e.compare(3, 4, cx)).await;
    assert_eq!(r.read(refused), "unreadable_reply");
}

#[gpui_kit::test]
async fn make_current_runs_current_then_rereads_the_versions_and_says_what_moved(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    r.open().await;
    let blocked = |r: &Rig, v| r.ask(|e, cx| e.make_current_blocked_reason(v, cx));
    assert_eq!(
        blocked(&r, 4).as_deref(),
        Some("v4 already is the current version.")
    );
    assert_eq!(blocked(&r, 3), None);
    r.f.write(
        "current.json",
        &json!({"key": A, "version": 3, "previous": 4, "changed": true}),
    );
    let v4 = r.fitted(4, "v4.pdf", &json!({"source": "revalidated", "parent": 3}));
    let v3 = r.v3(&json!({"parent": 2}));
    r.f.write("show-v3.json", &shown(3, &[v4, v3], &json!({"current": 3})));
    r.update(|e, cx| e.make_current(3, cx)).await;
    assert_eq!(
        r.calls_with(" current "),
        ["jobs resume current --json fx:alpha:1 v3"]
    );
    r.read(|e| {
        assert_eq!(
            e.versions_note(),
            Some("v3 is now the current version (it was v4).")
        );
        assert_eq!(e.versions_failure(), None);
        assert_eq!(e.shown().unwrap().current, 3, "the list was read again");
    });
    assert_eq!(
        blocked(&r, 3).as_deref(),
        Some("v3 already is the current version.")
    );
    assert!(
        r.last_call().contains("--no-check"),
        "a stored-files read, no rkb check"
    );
    // One that moved nothing says so.
    r.f.write(
        "current.json",
        &json!({"key": A, "version": 4, "changed": false}),
    );
    r.update(|e, cx| e.make_current(4, cx)).await;
    r.read(|e| {
        assert_eq!(
            e.versions_note(),
            Some("v4 already was the current version. Nothing changed.")
        )
    });
}

#[gpui_kit::test]
async fn make_current_failing_shows_vanis_words_and_moves_nothing(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    r.fails("current", "damaged", "v3 is damaged");
    r.open().await;
    r.update(|e, cx| e.make_current(3, cx)).await;
    r.read(|e| {
        assert_eq!(e.versions_note(), None);
        assert_eq!(e.versions_failure().unwrap().code, "damaged");
        assert_eq!(e.shown().unwrap().current, 4, "nothing moved");
    });
    r.update(|e, cx| e.dismiss_versions_message(cx));
    r.read(|e| assert_eq!(e.versions_failure(), None));
}

#[gpui_kit::test]
async fn make_current_waits_for_a_step_that_may_move_current_itself(cx: &mut TestAppContext) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    r.f.write("dry.json", &dry(&json!({})));
    r.open().await;
    ask_cost(&mut r).await;
    let blocked = r.ask(|e, cx| e.make_current_blocked_reason(3, cx)).unwrap();
    assert!(
        blocked.contains("Another resume step is running"),
        "{blocked}"
    );
    r.update(|e, cx| e.make_current(3, cx)).await;
    assert!(
        r.calls_with(" current ").is_empty(),
        "no restore ran while a build waited"
    );
}

// MARK: Coverage

pub(crate) fn arm_coverage(r: &Rig) {
    r.f.write(
        "coverage.json",
        &json!({"key": A, "version": 3, "keywords_source": "posting+jd_keywords",
            "hit": [{"term": "Kubernetes", "bullets": ["s3", "j2"], "n": 2}], "miss": ["Rust", "Triton"],
            "uncovered": ["Triton"], "unjudged": [], "unresolved": [], "terms_total": 3, "gap_missing": []}),
    );
}

fn one_missed(fields: &Value) -> Value {
    let usual = json!({"key": A, "keywords_source": "posting", "hit": [], "miss": ["Rust"], "uncovered": [],
        "unjudged": [], "unresolved": [], "terms_total": 1});
    with(usual, fields)
}

#[gpui_kit::test]
async fn coverage_is_asked_for_the_shown_version_and_read_as_hit_missed_uncovered(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_coverage(&r);
    r.open().await;
    r.update(|e, cx| e.load_coverage(false, cx)).await;
    assert_eq!(r.last_call(), "jobs resume coverage --json fx:alpha:1 v3");
    let v = r.read(ResumeStudioEditor::coverage_view).unwrap();
    assert_eq!(v.headline, "v3 covers 1 of 3 judged keywords.");
    let texts: Vec<_> = v.hits[0]
        .bullets
        .iter()
        .map(|b| b.text.as_deref().unwrap())
        .collect();
    assert_eq!(
        texts,
        ["Writes Kubernetes operators.", "Shipped them."],
        "the hit expands to the pool's bullets"
    );
    assert_eq!(
        (v.swappable, v.uncovered),
        (vec!["Rust".to_owned()], vec!["Triton".to_owned()])
    );
    // Loaded for this version: not measured again unless asked.
    let before = r.calls().len();
    r.update(|e, cx| e.load_coverage(false, cx)).await;
    assert_eq!(r.calls().len(), before);
    r.update(|e, cx| e.load_coverage(true, cx)).await;
    assert_eq!(r.calls().len(), before + 1);
    // Another version shown: the coverage on screen is stale, and measured again for it.
    assert!(!r.read(ResumeStudioEditor::coverage_is_stale));
    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert!(r.read(ResumeStudioEditor::coverage_is_stale));
    r.f.write("coverage.json", &one_missed(&json!({"version": 2})));
    r.update(|e, cx| e.load_coverage(false, cx)).await;
    assert_eq!(r.last_call(), "jobs resume coverage --json fx:alpha:1 v2");
    let headline = r.read(ResumeStudioEditor::coverage_view).unwrap().headline;
    assert_eq!(headline, "v2 covers 0 of 1 judged keywords.");
}

#[gpui_kit::test]
async fn a_job_with_no_version_is_measured_on_its_base_and_a_failure_is_not_a_zero(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::with(
        Setup {
            versions: false,
            ..Default::default()
        },
        cx,
    );
    r.f.write("coverage.json", &one_missed(&json!({"base": true})));
    r.open().await;
    r.update(|e, cx| e.load_coverage(false, cx)).await;
    assert_eq!(
        r.last_call(),
        "jobs resume coverage --json fx:alpha:1",
        "no version asked, none sent"
    );
    let line = "Measured on your base selection: this job has no saved version yet.";
    assert_eq!(
        r.read(ResumeStudioEditor::coverage_view)
            .unwrap()
            .scope_line,
        line
    );
    r.fails("coverage", "kb", "the knowledge base could not be read");
    r.update(|e, cx| e.load_coverage(true, cx)).await;
    r.read(|e| {
        assert!(
            matches!(e.coverage(), ResumeStudioEditorCoverageState::Failed(f) if f.code == "kb")
        );
        assert_eq!(
            e.coverage_view(),
            None,
            "no coverage is shown for a measurement that did not run"
        );
    });
}

#[gpui_kit::test]
async fn clicking_a_covered_bullet_selects_its_row_and_one_missing_from_the_draft_says_so(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.open().await;
    r.update(|e, cx| {
        let tick = e.selection_tick();
        e.select_bullet("j2", cx);
        assert_eq!(
            (e.selected_bullet(), e.selection_tick()),
            (Some("j2"), tick + 1)
        );
        e.select_bullet("j2", cx);
        assert_eq!(e.selection_tick(), tick + 2, "clicking again scrolls again");
        e.select_bullet("zzz", cx);
        assert_eq!(
            e.selected_bullet(),
            Some("j2"),
            "a bullet that is not in the draft selects nothing"
        );
        assert!(
            e.edit_note()
                .unwrap()
                .contains("not on the page you are editing")
        );
        // A row switched off is still a row.
        e.set_included(
            "s1",
            false,
            &ResumeDraftPlace::Summary("Summary".into()),
            cx,
        );
        e.select_bullet("s1", cx);
        assert_eq!(e.selected_bullet(), Some("s1"));
    });
}

// MARK: Hand-off

pub(crate) fn gaps(terms: &[&str], fields: &Value) -> Value {
    with(
        json!({"key": A, "terms": terms, "written": false, "dry_run": true}),
        fields,
    )
}

#[gpui_kit::test]
async fn the_hand_off_shows_the_terms_first_and_writes_only_after_confirmation(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    let written = json!({"written": true, "dry_run": null, "file": "/s/resumes/gaps.jsonl"});
    r.f.write(
        "gaps-dry.json",
        &gaps(&["Triton", "Rust"], &json!({"note": "dry run"})),
    );
    r.f.write("gaps.json", &gaps(&["Triton", "Rust"], &written));
    r.open().await;
    r.update(|e, cx| e.start_hand_off(cx)).await;
    assert_eq!(
        r.calls_with(" gaps "),
        ["jobs resume gaps --json --dry-run fx:alpha:1"],
        "the dry run, and only that"
    );
    r.read(|e| {
        let HandOff::Confirming(g) = e.hand_off() else {
            panic!("{:?}", e.hand_off())
        };
        assert_eq!(g.terms, ["Triton", "Rust"]);
        assert!(!g.written);
    });
    r.update(|e, cx| e.confirm_hand_off(cx)).await;
    assert_eq!(
        r.last_call(),
        "jobs resume gaps --json fx:alpha:1",
        "the write has no --dry-run"
    );
    r.read(|e| {
        let HandOff::Done(done) = e.hand_off() else {
            panic!("{:?}", e.hand_off())
        };
        assert!(done.written && words::hand_off(done).starts_with("Sent 2 terms"));
    });
    r.update(|e, cx| e.dismiss_hand_off(cx));
    r.read(|e| assert_eq!(*e.hand_off(), HandOff::Idle));
}

#[gpui_kit::test]
async fn cancelling_the_hand_off_writes_nothing_and_an_empty_one_cannot_be_sent(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    r.f.write("gaps-dry.json", &gaps(&["Triton"], &json!({})));
    r.open().await;
    r.update(|e, cx| e.start_hand_off(cx)).await;
    r.update(|e, cx| e.dismiss_hand_off(cx));
    r.update(|e, cx| e.confirm_hand_off(cx)).await;
    assert_eq!(r.calls_with(" gaps ").len(), 1, "no write after a cancel");
    let note =
        "no eligible bullet is missing a term, and DevPrism named none: nothing to hand over";
    r.f.write("gaps-dry.json", &gaps(&[], &json!({"note": note})));
    r.update(|e, cx| e.start_hand_off(cx)).await;
    r.update(|e, cx| e.confirm_hand_off(cx)).await;
    assert_eq!(
        r.calls_with(" gaps ").len(),
        2,
        "an empty hand-off is never written"
    );
    r.read(|e| {
        let HandOff::Confirming(empty) = e.hand_off() else {
            panic!("{:?}", e.hand_off())
        };
        assert!(empty.terms.is_empty() && words::hand_off(empty).contains("Nothing to hand over"));
    });
}

#[gpui_kit::test]
async fn a_hand_off_that_fails_or_comes_back_as_the_wrong_kind_is_never_shown_as_sent(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    let why = "the posting's keywords could not be read, so the gaps cannot be judged and nothing was written";
    r.f.write("gaps-dry.json", &json!({"error": why, "code": "failed"}));
    r.f.put("gaps.fail", "");
    r.open().await;
    let code = |r: &Rig| {
        r.read(|e| match e.hand_off() {
            HandOff::Failed(f) => f.code.clone(),
            other => panic!("{other:?}"),
        })
    };
    r.update(|e, cx| e.start_hand_off(cx)).await;
    assert_eq!(code(&r), "failed");
    // A real write that comes back as a dry run is unreadable, not "sent".
    r.f.remove("gaps.fail");
    r.f.write("gaps-dry.json", &gaps(&["Triton"], &json!({})));
    r.f.write("gaps.json", &gaps(&["Triton"], &json!({})));
    r.update(|e, cx| e.start_hand_off(cx)).await;
    r.update(|e, cx| e.confirm_hand_off(cx)).await;
    assert_eq!(code(&r), "unreadable_reply");
}

#[gpui_kit::test]
async fn the_hand_off_says_when_it_uses_the_current_version_and_not_the_one_on_screen(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    arm_versions(&r);
    let current = |shown: i64| {
        format!("The hand-off uses the current version, v4, not the v{shown} on screen.")
    };
    let stored = json!({"current": 4, "pool": null, "eligibility_checked": false});
    let v4 = r.fitted(
        4,
        "v4.pdf",
        &json!({"current": true, "selection": selection2()}),
    );
    let v2 = version(2, &json!({"used": true, "selection": selection2()}));
    r.f.write(
        "show-v2.json",
        &shown(
            2,
            &[with(v4.clone(), &json!({"selection": null})), v2],
            &stored,
        ),
    );
    r.f.write("show-v4.json", &shown(4, &[v4], &stored));
    r.open().await;
    assert_eq!(r.read(ResumeStudioEditor::hand_off_note), Some(current(3)));
    r.update(|e, cx| e.request_switch(2, cx)).await;
    assert_eq!(r.read(ResumeStudioEditor::hand_off_note), Some(current(2)));
    r.update(|e, cx| e.request_switch(4, cx)).await;
    assert_eq!(
        r.read(ResumeStudioEditor::hand_off_note),
        None,
        "v4 is on screen and is the current one"
    );
}

// MARK: Orphans

#[gpui_kit::test]
async fn a_bullet_rkb_named_as_an_orphan_is_marked_only_while_the_draft_is_the_fitted_version(
    cx: &mut TestAppContext,
) {
    let mut r = Rig::new(cx);
    let noted = json!({"notes": ["OK: 2 page(s). STRICT: 1 orphan last line(s) (orphan j2, orphan zz9)"],
        "bullets": [{"id": "j1", "text_hash": "111111111111"}, {"id": "j2", "text_hash": "222222222222"}]});
    r.f.write("show.json", &shown(3, &[r.v3(&noted)], &json!({})));
    r.open().await;
    assert_eq!(
        r.read(ResumeStudioEditor::orphan_bullets),
        HashSet::from(["j2".to_owned()]),
        "zz9 is not on the page"
    );
    r.edit();
    let none = r.read(ResumeStudioEditor::orphan_bullets);
    assert!(
        none.is_empty(),
        "once the draft differs from the fitted page the line breaks are not known"
    );
}

// MARK: Quitting

/// What a Studio window registers for its editor.
fn register(e: &Entity<ResumeStudioEditor>, cx: &mut App) {
    let key = e.read(cx).key().to_owned();
    let editor = e.downgrade();
    StudioWindows::register(
        &key,
        move |cx| editor.upgrade().and_then(|e| e.read(cx).unsaved_job(cx)),
        cx,
    );
}

#[gpui_kit::test]
async fn quitting_asks_once_for_all_windows_whose_edits_cannot_be_kept(cx: &mut TestAppContext) {
    let mut a = Rig::new(cx);
    a.open().await;
    let b = Rig::new(cx);
    a.block_drafts();
    b.block_drafts();
    let mut works = job();
    works.company = "Beta Works".into();
    let shown = std::fs::read_to_string(b.f.path("show.json"))
        .unwrap()
        .replace(A, "fx:beta:2");
    b.f.put("show.json", &shown);
    let second =
        a.cx.new(|_| ResumeStudioEditor::new("fx:beta:2", b.resume.clone(), Some(works)));
    a.cx.update(|cx| {
        register(&a.e, cx);
        register(&second, cx);
        assert_eq!(
            StudioWindows::quit_prompt(cx),
            None,
            "nothing unsaved: not asked"
        );
    });
    a.edit();
    a.cx.update(|cx| {
        assert_eq!(
            StudioWindows::dirty_jobs(cx),
            ["Alpha Labs, Platform Engineer"]
        )
    });
    second.update(&mut a.cx, |e, cx| e.open(cx)).await;
    second.update(&mut a.cx, |e, cx| {
        e.set_included("j3", false, &place("job1"), cx)
    });
    let prompt = a.cx.update(|cx| StudioWindows::quit_prompt(cx)).unwrap();
    assert_eq!(
        prompt.title, "Quit and discard unsaved resume edits in 2 windows?",
        "one question for both"
    );
    for name in [
        "Beta Works, Platform Engineer",
        "Alpha Labs, Platform Engineer",
    ] {
        assert!(prompt.message.contains(name), "{}", prompt.message);
    }
    // A closed window is forgotten, and one that is gone is not asked about.
    a.update(|e, cx| e.shutdown(cx));
    drop(second);
    a.cx.run_until_parked();
    a.cx.update(|cx| assert_eq!(StudioWindows::quit_prompt(cx), None));
}
