//! The doctor's panel and sheets over a fake `vani doctor`. Swift has no tests of these views; the flow itself is
//! tested in `doctor_model`. Nothing is sent.

use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};
use serde_json::{Value, json};

use super::*;
use crate::jobs_fixture::*;
use crate::test_app::{TestApp, act, shows, until_shown};

const PLAN: &str = r#"{"model":"claude-opus-5-5","runs_read":30,"boards_signaled":7,"drops_sampled":40,"seed":"2026-W46","worst_case_usd":1.21922,"requests":{"boards":"b bytes","drops":"d bytes"},"sent":false}"#;

fn report() -> Value {
    json!({"at": "2026-11-12T14:30:05Z", "model": "claude-opus-5-5", "seed": "2026-W46",
        "boards": {"asked": 2, "answered": 1,
            "patterns": [{"title": "Moved boards", "detail": "Two moved.", "refs": ["wd:snap"], "fix": "Search again."}]},
        "drops": {"asked": 1, "answered": 1},
        "board_findings": [{"board": "wd:snap", "verdict": "silent_failure", "confidence": "high",
            "evidence": "**0** of 30 runs listed a posting", "next_step": "Open the board."}],
        "boards_not_examined": ["gh:quiet"],
        "drop_findings": [{"key": "gh:a:1", "verdict": "wrong_drop", "cause": "seniority_rule", "why": "It says mid level."}],
        "drops_sent": [{"key": "gh:a:1", "stratum": "dropped:title:seniority", "company": "Acme",
            "title": "Staff Engineer", "body_missing": true}],
        "logs": {"logs_read": 30, "lines_seen": 12, "distinct": 3, "withheld": 1, "lines": []}})
}

struct Open {
    app: TestApp,
    vani: FakeVani,
    window: AnyWindowHandle,
}

impl Open {
    async fn new(last: &str, cx: &mut TestAppContext) -> Self {
        let vani = FakeVani::new(
            r#"
case " $* " in
" config "*) exit 1 ;;
*" --last "*) cat "$d/last.json"; [ -f "$d/last.fail" ] && exit 1; exit 0 ;;
*" --dry-run "*) cat "$d/plan.json"; exit 0 ;;
esac
if [ -f "$d/wait" ]; then i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
cat "$d/run.json"
[ -f "$d/run.fail" ] && exit 1
exit 0
"#,
        );
        vani.put("plan.json", PLAN);
        vani.put("last.json", last);
        if last.contains("\"error\"") {
            vani.put("last.fail", "");
        }
        vani.write(
            "run.json",
            &json!({"model": "claude-opus-5-5", "worst_case_usd": 1.2, "sent": true,
            "report": "/state/doctor/r.md", "result": report()}),
        );
        let app = TestApp::new(cx).await;
        script(
            &app.path("vani"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", vani.vani().display()),
        );
        let (window, _) = app
            .window((900., 1100.), cx, |window, cx| {
                cx.new(|cx| DoctorSection::new(window, cx))
            })
            .await;
        let doctor = app.models.doctor.clone();
        eventually(cx, "the last report", |cx| {
            doctor.read(cx).last_loaded() || doctor.read(cx).last_error().is_some()
        })
        .await;
        act(window, cx, |_, _| ());
        Self { app, vani, window }
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    async fn until(
        &self,
        what: &str,
        done: fn(&DoctorModelPhase) -> bool,
        cx: &mut TestAppContext,
    ) {
        let doctor = self.app.models.doctor.clone();
        eventually(cx, what, |cx| done(doctor.read(cx).phase())).await;
        act(self.window, cx, |_, _| ());
    }

    fn phase(&self, cx: &TestAppContext) -> DoctorModelPhase {
        self.app
            .models
            .doctor
            .read_with(cx, |doctor, _| doctor.phase().clone())
    }

    fn budget(&self, cx: &TestAppContext) -> f64 {
        self.app
            .models
            .doctor
            .read_with(cx, |doctor, _| doctor.budget())
    }

    fn paid_calls(&self) -> Vec<String> {
        self.vani
            .calls()
            .into_iter()
            .filter(|c| c.contains("--budget-usd"))
            .collect()
    }
}

fn said(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    act(window, cx, |window, _| {
        // Scrolled away or not. Buttons and headings are read by their name, other text as it is drawn.
        let named = snapshots(window)
            .into_iter()
            .filter_map(|e| e.label().map(str::to_owned));
        let drawn = texts(window).into_iter().map(|t| t.text().to_owned());
        named.chain(drawn).collect::<Vec<_>>().join("\n")
    })
}

fn has(said: &str, words: &[&str]) {
    for words in words {
        assert!(
            said.contains(words),
            "{words:?} is not on the screen:\n{said}"
        );
    }
}

fn last() -> String {
    json!({"report": "/state/doctor/r.md", "result": report()}).to_string()
}

#[test]
fn a_budget_is_read_with_or_without_its_sign_and_nonsense_is_none() {
    assert_eq!(parse_budget(" $1,250.50 "), Some(1250.5));
    assert_eq!(parse_budget("1.75"), Some(1.75));
    for text in ["", "$", "x", "-1", "nan", "inf", "1.2.3"] {
        assert_eq!(parse_budget(text), None, "{text:?}");
    }
}

#[test]
fn a_board_signal_says_what_tripped_and_what_it_listed() {
    let signal: DoctorSignal =
        serde_json::from_value(json!({"board": "wd:snap", "signals": ["x_new_signal"], "runs": 3,
        "reads": 3, "zero_reads": 1, "failures": 2, "median_listed": 4, "listed_series": [4, -1, 0], "max_missed": 0}))
        .unwrap();
    assert_eq!(
        signal_line(&signal),
        "x_new_signal · listed, oldest first: 4 – 0 · 2 failed runs"
    );
    let quiet = DoctorSignal {
        signals: vec![],
        listed_series: vec![],
        failures: 0,
        ..signal
    };
    assert_eq!(signal_line(&quiet), "");
}

#[gpui_kit::test]
async fn with_no_review_yet_the_panel_says_so(cx: &mut TestAppContext) {
    let open = Open::new("{}", cx).await;
    has(
        &said(open.window, cx),
        &[
            "Pipeline doctor",
            "It only reports: no posting, rule or board changes.",
            "Check the Pipeline…",
            "No review has been run yet.",
        ],
    );
    assert!(!shows(open.window, "pipeline.doctor.show", cx));
}

#[gpui_kit::test]
async fn a_last_report_that_cannot_be_read_is_an_error_not_an_absence(cx: &mut TestAppContext) {
    let open = Open::new(
        r#"{"error":"doctor: the newest report x.json is unreadable","code":"runtime"}"#,
        cx,
    )
    .await;
    let said = said(open.window, cx);
    has(
        &said,
        &[
            "The newest report could not be read: ",
            "x.json is unreadable",
        ],
    );
    assert!(!said.contains("No review has been run yet."), "{said}");
}

#[gpui_kit::test]
async fn the_report_opens_whole_and_plain(cx: &mut TestAppContext) {
    let open = Open::new(&last(), cx).await;
    has(
        &said(open.window, cx),
        &[
            "Report of Nov 12, 2026 at ",
            " by claude-opus-5-5",
            "Show Report…",
        ],
    );
    open.click("pipeline.doctor.show", cx);
    until_shown(open.window, "doctor.report.boards", cx).await;
    has(
        &said(open.window, cx),
        &[
            "seed 2026-W46",
            "1 of 2 boards that tripped a signal were judged.",
            "wd:snap",
            "high confidence",
            // As the model wrote it, not as Markdown.
            "**0** of 30 runs listed a posting",
            "Next: Open the board.",
            "Not examined: gh:quiet",
            "Moved boards",
            "Fix: Search again.",
            "1 of 1 sampled drops were judged.",
            "Staff Engineer",
            "Acme",
            "It says mid level.",
            "gh:a:1 · dropped:title:seniority",
            "1 sampled drop was sent without their description; their verdicts rest on the title and readings.",
            "30 run logs; 12 trouble lines, 3 distinct, 0 sent.",
            "1 trouble line was withheld for an identifying word (not sent).",
            "Open as Markdown",
        ],
    );
    open.click("doctor.report.dismiss", cx);
    act(open.window, cx, |window, cx| {
        assert!(!window.has_active_dialog(cx))
    });
}

#[gpui_kit::test]
async fn a_reply_nobody_could_read_unfolds_as_received(cx: &mut TestAppContext) {
    let mut broken = report();
    broken["boards"]["raw_reply"] = json!("not { json");
    let open = Open::new(
        &json!({"report": "/r.md", "result": broken}).to_string(),
        cx,
    )
    .await;
    open.click("pipeline.doctor.show", cx);
    until_shown(open.window, "doctor.report.boards", cx).await;
    assert!(!said(open.window, cx).contains("not { json"));
    act(open.window, cx, |window, cx| {
        window.click(("doctor.report.raw", BOARDS), cx)
    });
    has(
        &said(open.window, cx),
        &["The reply as received (it could not be read)", "not { json"],
    );
}

#[gpui_kit::test]
async fn a_review_runs_only_on_a_budget_that_covers_it(cx: &mut TestAppContext) {
    let open = Open::new("{}", cx).await;
    open.vani.put("wait", "");
    open.click("pipeline.doctor.check", cx);
    until_shown(open.window, "pipeline.doctor.run", cx).await;
    has(
        &said(open.window, cx),
        &[
            "Review the pipeline with claude-opus-5-5?",
            "Run records read",
            "30",
            "7 tripped a signal",
            "40 sampled from 0 drop classes (seed 2026-W46)",
            "Boards request",
            "b bytes",
            "Drops request",
            "Worst case",
            "$1.2192",
            "Spend at most",
            "Nothing about sponsorship is sent.",
        ],
    );
    assert_eq!(open.budget(cx), 1.75);
    let kind = |text: &'static str, cx: &mut TestAppContext| {
        act(open.window, cx, |window, cx| {
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-a"
                } else {
                    "ctrl-a"
                },
                cx,
            );
            window.press("backspace", cx);
            window.input(text, cx);
        });
        act(open.window, cx, |_, _| ());
    };
    for (text, budget) in [("1", 1.), ("", 0.)] {
        kind(text, cx);
        assert_eq!(open.budget(cx), budget, "{text:?}");
        has(
            &said(open.window, cx),
            &["The budget must cover the worst case, $1.2192, and be at most $20."],
        );
        act(open.window, cx, |window, cx| {
            assert_eq!(window.find("pipeline.doctor.run").disabled(), Some(true));
            window.press("enter", cx);
        });
        assert!(
            matches!(open.phase(cx), DoctorModelPhase::Confirming(_)),
            "Enter runs nothing on {text:?}"
        );
    }
    kind("2.5", cx);
    act(open.window, cx, |window, cx| window.press("enter", cx));
    open.until(
        "the run",
        |p| matches!(p, DoctorModelPhase::Running { .. }),
        cx,
    )
    .await;
    has(
        &said(open.window, cx),
        &["This can take up to 20 minutes.", "Stop"],
    );
    eventually(cx, "the paid call", |_| {
        open.paid_calls() == ["doctor --json --budget-usd 2.50 --seed 2026-W46"]
    })
    .await;
    open.vani.put("go", "");
    open.until(
        "the end",
        |p| matches!(p, DoctorModelPhase::Finished(_)),
        cx,
    )
    .await;
    has(
        &said(open.window, cx),
        &[
            "Review finished",
            "Written to /state/doctor/r.md.",
            "Show Report…",
        ],
    );
    open.click("pipeline.doctor.dismiss", cx);
    assert_eq!(open.phase(cx), DoctorModelPhase::Idle);
    assert!(shows(open.window, "pipeline.doctor.check", cx));
}

#[gpui_kit::test]
async fn the_steppers_move_the_budget_by_a_quarter_within_its_bounds(cx: &mut TestAppContext) {
    let open = Open::new("{}", cx).await;
    open.click("pipeline.doctor.check", cx);
    until_shown(open.window, "pipeline.doctor.run", cx).await;
    act(open.window, cx, |window, cx| window.press("up", cx));
    assert_eq!(open.budget(cx), 2.);
    for _ in 0..12 {
        act(open.window, cx, |window, cx| window.press("down", cx));
    }
    assert_eq!(open.budget(cx), 0.25);
    act(open.window, cx, |window, cx| window.press("escape", cx));
    assert_eq!(open.phase(cx), DoctorModelPhase::Idle);
    act(open.window, cx, |window, cx| {
        assert!(!window.has_active_dialog(cx))
    });
    assert!(open.paid_calls().is_empty());
}

#[gpui_kit::test]
async fn nothing_to_ask_offers_no_budget_and_no_run(cx: &mut TestAppContext) {
    let open = Open::new("{}", cx).await;
    open.vani.put(
        "plan.json",
        r#"{"model":"m","runs_read":3,"boards_signaled":0,"drops_sampled":0,"worst_case_usd":0,"requests":{},"sent":false}"#,
    );
    open.click("pipeline.doctor.check", cx);
    until_shown(open.window, "doctor.blocker", cx).await;
    let said = said(open.window, cx);
    has(
        &said,
        &["Nothing to ask: no board tripped a signal and no dropped posting was sampled."],
    );
    assert!(!said.contains("Spend at most"));
    act(open.window, cx, |window, _| {
        assert_eq!(window.find("pipeline.doctor.run").disabled(), Some(true))
    });
}

#[gpui_kit::test]
async fn a_refused_review_says_what_was_spent_and_prices_again(cx: &mut TestAppContext) {
    let open = Open::new("{}", cx).await;
    open.vani.put("run.fail", "");
    open.vani.put(
        "run.json",
        r#"{"error":"doctor: the worst case $1.9000 is over --budget-usd $1.7500; nothing was sent","code":"runtime","model":"m","worst_case_usd":1.9,"sent":false}"#,
    );
    open.click("pipeline.doctor.check", cx);
    until_shown(open.window, "pipeline.doctor.run", cx).await;
    open.click("pipeline.doctor.run", cx);
    open.until(
        "the refusal",
        |p| matches!(p, DoctorModelPhase::Failed(_)),
        cx,
    )
    .await;
    has(
        &said(open.window, cx),
        &[
            "The review was refused; nothing was sent",
            "the worst case $1.9000",
            "Nothing was sent.",
            "Dismiss",
        ],
    );
    assert_eq!(
        open.app
            .models
            .doctor
            .read_with(cx, |d, _| d.estimate_blocked_reason()),
        None
    );
    open.click("pipeline.doctor.priceAgain", cx);
    until_shown(open.window, "pipeline.doctor.run", cx).await;
}

#[gpui_kit::test]
async fn a_blocked_estimate_says_why(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let none = cx.new(|_| DoctorModel::new(None));
    assert_eq!(
        none.read_with(cx, |d, _| d.estimate_blocked_reason()),
        Some("There is no vani to ask.")
    );
    app.models
        .doctor
        .update(cx, |doctor, cx| doctor.estimate(cx));
    let reason = app
        .models
        .doctor
        .read_with(cx, |d, _| d.estimate_blocked_reason());
    assert_eq!(reason, Some("A review is already being priced or run."));
}
