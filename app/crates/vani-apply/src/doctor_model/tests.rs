//! The Pipeline tab's doctor flow, in this process, against a fake `vani doctor`. Nothing is sent.

use gpui_kit::TestAppContext;

use super::*;
use crate::jobs_fixture::*;

const PLAN: &str = r#"{"model":"claude-opus-5-5","runs_read":30,"boards_signaled":7,"drops_sampled":40,"seed":"2026-W46","worst_case_usd":1.21922,"requests":{"boards":"b","drops":"d"},"sent":false}"#;
const REPORT: &str = r#"{"at":"2026-11-12T14:30:05Z","model":"claude-opus-5-5","boards":{"asked":1,"answered":1},"drops":{"asked":1,"answered":1},"board_findings":[{"board":"wd:snap","verdict":"silent_failure","confidence":"high","evidence":"e","next_step":"n"}],"drop_findings":[{"key":"gh:a:1","verdict":"wrong_drop","cause":"seniority_rule","why":"w"}],"drops_sent":[{"key":"gh:a:1","stratum":"dropped:title:seniority","company":"Acme","title":"Staff Engineer"}]}"#;
const UNREADABLE: &str =
    r#"{"error":"doctor: the newest report x.json is unreadable","code":"runtime"}"#;

/// `run` is the real run's reply; the files run.fail and last.fail make either call fail, and with `wait` the run
/// waits for `go` to exist.
fn fake(run: &str, last: &str) -> FakeVani {
    let f = FakeVani::new(
        r#"
case " $* " in
*" --last "*) cat "$d/last.json"; [ -f "$d/last.fail" ] && exit 1; exit 0 ;;
*" --dry-run "*)
    if [ -f "$d/dry.wait" ]; then i=0; while [ ! -f "$d/dry.go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
    cat "$d/plan.json"; exit 0 ;;
esac
if [ -f "$d/wait" ]; then i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
cat "$d/run.json"
[ -f "$d/run.fail" ] && exit 1
exit 0
"#,
    );
    f.put("plan.json", PLAN);
    f.put("run.json", run);
    f.put("last.json", last);
    f
}

fn last_report(path: &str) -> String {
    format!(r#"{{"report":"{path}","result":{REPORT}}}"#)
}

fn reply(sent: bool, report: bool, error: Option<&str>) -> String {
    let mut fields = vec![format!(
        r#""model":"claude-opus-5-5","worst_case_usd":1.21922,"sent":{sent}"#
    )];
    if report {
        fields.push(format!(
            r#""report":"/state/doctor/r.md","result":{REPORT}"#
        ));
    }
    if let Some(error) = error {
        fields.push(format!(r#""error":"{error}","code":"runtime""#));
    }
    format!("{{{}}}", fields.join(","))
}

type Doctor = Driven<DoctorModel>;

impl Doctor {
    fn over(f: &FakeVani, cx: &TestAppContext) -> Self {
        let (runner, seconds) = (f.runner(), std::time::Duration::from_secs(10));
        Self::new(cx, |_| {
            DoctorModel::new(Some(Rc::new(move |_| {
                DoctorClient::new(runner.clone(), seconds, seconds)
            })))
        })
    }

    async fn load(&mut self) {
        self.update(|m, cx| m.load_last(cx)).await;
    }

    async fn priced(&mut self) {
        self.update(|m, cx| m.estimate(cx));
        self.eventually("the confirmation", |m| m.confirming().is_some())
            .await;
    }

    fn confirm(&mut self) {
        self.update(|m, cx| m.confirm(cx));
    }

    async fn finished(&mut self) {
        self.eventually("the end", |m| {
            matches!(m.phase(), DoctorModelPhase::Finished(_))
        })
        .await;
    }

    async fn failed(&mut self) -> DoctorModelFailure {
        self.eventually("the failure", |m| {
            matches!(m.phase(), DoctorModelPhase::Failed(_))
        })
        .await;
        let DoctorModelPhase::Failed(failure) = self.read(|m| m.phase().clone()) else {
            unreachable!()
        };
        failure
    }

    fn blocker(&self) -> Option<String> {
        self.read(|m| m.run_blocker(m.confirming().expect("a plan")))
    }

    /// The path of the report on screen.
    fn path(&self) -> Option<String> {
        self.read(|m| m.report().and_then(|r| r.1.map(str::to_owned)))
    }

    fn has_report(&self) -> bool {
        self.read(|m| m.report().is_some())
    }

    fn stale(&self) -> bool {
        self.read(DoctorModel::report_is_stale)
    }

    fn last_error(&self) -> Option<String> {
        self.read(|m| m.last_error().map(str::to_owned))
    }

    fn phase(&self) -> DoctorModelPhase {
        self.read(|m| m.phase().clone())
    }
}

#[gpui_kit::test]
async fn a_review_is_priced_then_run_with_the_seed_it_was_priced_with(cx: &mut TestAppContext) {
    let f = fake(&reply(true, true, None), "{}");
    f.put("wait", "");
    let mut m = Doctor::over(&f, cx);
    m.load().await;
    assert!(!m.has_report() && m.read(DoctorModel::last_loaded));

    m.priced().await;
    assert_eq!(
        m.read(DoctorModel::budget),
        1.75,
        "a quarter over the worst case, to the next quarter dollar"
    );
    assert_eq!(m.blocker(), None);
    assert!(m.read(DoctorModel::is_busy));

    m.confirm();
    assert_eq!(m.phase(), DoctorModelPhase::Running { cancelling: false });
    m.eventually("the paid call", |_| f.calls().len() == 3)
        .await;
    assert_eq!(
        f.calls()[2],
        "doctor --json --budget-usd 1.75 --seed 2026-W46"
    );
    f.put("go", "");
    m.finished().await;
    let verdict = m.read(|m| m.report().map(|r| r.0.board_findings[0].verdict.clone()));
    assert_eq!(verdict.as_deref(), Some("silent_failure"));
    assert_eq!(m.path().as_deref(), Some("/state/doctor/r.md"));
    let newest = m.read(|m| m.last().and_then(|l| l.report.clone()));
    assert_eq!(
        newest.as_deref(),
        Some("/state/doctor/r.md"),
        "the newest report is the one just written"
    );
    m.update(|m, cx| m.dismiss(cx));
    assert_eq!(m.phase(), DoctorModelPhase::Idle);
    assert!(
        m.has_report(),
        "the newest report stays shown after Dismiss"
    );
}

#[gpui_kit::test]
async fn a_budget_that_no_longer_covers_the_worst_case_asks_for_a_new_estimate(
    cx: &mut TestAppContext,
) {
    let refusal = "doctor: the worst case $1.9000 is over --budget-usd $1.7500; nothing was sent";
    let f = fake(&reply(false, false, Some(refusal)), "{}");
    f.put("run.fail", "");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    m.confirm();
    let failure = m.failed().await;
    assert_eq!(failure.title(), "The review was refused; nothing was sent");
    assert!(!failure.may_have_spent() && failure.wants_new_estimate());
    assert!(!m.has_report());
}

#[gpui_kit::test]
async fn a_partial_review_is_a_failure_whose_report_is_shown(cx: &mut TestAppContext) {
    let partial = "doctor: drops: judged 0 of the 40 sent; the rest are not examined";
    let f = fake(&reply(true, true, Some(partial)), "{}");
    f.put("run.fail", "");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    m.confirm();
    let failure = m.failed().await;
    assert_eq!(failure.title(), "The review is incomplete");
    assert!(failure.may_have_spent() && !failure.wants_new_estimate());
    assert_eq!(
        m.path().as_deref(),
        Some("/state/doctor/r.md"),
        "the partial report is shown, not lost"
    );
    assert!(m.read(|m| m.last().is_some()));
}

#[gpui_kit::test]
async fn a_failure_without_a_reply_may_have_spent(cx: &mut TestAppContext) {
    let f = fake("not json", "{}");
    f.put("run.fail", "");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    m.confirm();
    let failure = m.failed().await;
    assert_eq!(failure.title(), "The review failed");
    assert!(
        failure.may_have_spent(),
        "unknown is not shown as nothing spent"
    );
}

#[gpui_kit::test]
async fn nothing_to_ask_offers_no_run(cx: &mut TestAppContext) {
    let f = fake("", "{}");
    f.put(
        "plan.json",
        r#"{"model":"claude-opus-5-5","runs_read":30,"worst_case_usd":0,"sent":false}"#,
    );
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    assert!(m.read(|m| m.confirming().unwrap().nothing_to_ask()));
    assert!(m.blocker().is_some());
    m.confirm();
    m.pause(100).await;
    assert_eq!(f.calls().len(), 1, "nothing was run");
    m.update(|m, cx| m.cancel(cx));
    assert_eq!(m.phase(), DoctorModelPhase::Idle);
}

#[gpui_kit::test]
async fn a_budget_vani_would_refuse_is_blocked_here(cx: &mut TestAppContext) {
    let f = fake("", "{}");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    for (usd, why) in [
        (1., "under the worst case"),
        (25., "over vani's ceiling"),
        (f64::NAN, "not a number"),
    ] {
        m.update(|m, cx| m.set_budget(usd, cx));
        assert!(m.blocker().is_some(), "{why}");
        m.confirm();
    }
    m.pause(100).await;
    assert_eq!(f.calls().len(), 1, "nothing was run");
}

/// A stopped review may still have written what it had: the newest report is read again.
#[gpui_kit::test]
async fn stopping_a_review_shows_any_report_it_wrote(cx: &mut TestAppContext) {
    let f = fake(&reply(true, true, None), "{}");
    f.put("wait", "");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    m.confirm();
    m.eventually("the paid call", |_| f.calls().len() == 2)
        .await;
    f.put("last.json", &last_report("/state/doctor/stopped.md"));
    m.update(|m, cx| m.cancel(cx));
    assert_eq!(m.phase(), DoctorModelPhase::Running { cancelling: true });
    m.eventually("the stop", |m| *m.phase() == DoctorModelPhase::Stopped)
        .await;
    let path = |m: &DoctorModel| m.report().and_then(|r| r.1.map(str::to_owned));
    m.eventually("the newest report", |m| {
        path(m).as_deref() == Some("/state/doctor/stopped.md")
    })
    .await;
    assert_eq!(f.calls().last().unwrap(), "doctor --last --json");
}

/// The confirmation sheet closing after Run Review must not stop the review it started.
/// An estimate given up ends as "cancelled" while the next one runs, and must not end that one with it.
#[gpui_kit::test]
async fn an_estimate_given_up_does_not_end_the_next_one(cx: &mut TestAppContext) {
    let f = fake(&reply(true, true, None), "{}");
    f.put("dry.wait", "");
    let mut m = Doctor::over(&f, cx);
    m.update(|m, cx| m.estimate(cx));
    m.eventually("the first estimate", |_| f.calls().len() == 1)
        .await;
    m.update(|m, cx| m.cancel(cx));
    m.update(|m, cx| m.estimate(cx));
    m.pause(500).await;
    assert!(
        matches!(m.phase(), DoctorModelPhase::Estimating),
        "{:?}",
        m.phase()
    );
    f.put("dry.go", "");
    m.eventually("the confirmation", |m| m.confirming().is_some())
        .await;
}

#[gpui_kit::test]
async fn closing_the_confirmation_does_not_stop_the_review(cx: &mut TestAppContext) {
    let f = fake(&reply(true, true, None), "{}");
    f.put("wait", "");
    let mut m = Doctor::over(&f, cx);
    m.priced().await;
    m.confirm();
    m.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(m.phase(), DoctorModelPhase::Running { cancelling: false });
    f.put("go", "");
    m.finished().await;

    let mut m = Doctor::over(&fake("", "{}"), cx);
    m.update(|m, cx| m.estimate(cx));
    m.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(
        m.phase(),
        DoctorModelPhase::Estimating,
        "there is no confirmation to close yet"
    );
    let g = fake("", "{}");
    let mut m = Doctor::over(&g, cx);
    m.priced().await;
    m.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(
        m.phase(),
        DoctorModelPhase::Idle,
        "closing a confirmation still cancels it"
    );
}

#[test]
fn only_an_unknown_outcome_without_a_reply_may_have_spent() {
    let failure = |stage, code| DoctorModelFailure {
        stage,
        failure: RetriageFailure::new(code, "m"),
        reply: None,
    };
    for code in ["timeout", "no_reply", "too_large"] {
        assert!(
            failure(DoctorModelFailureStage::Run, code).may_have_spent(),
            "{code}"
        );
    }
    for code in ["config", "bad_request", "account", "keychain"] {
        assert!(
            !failure(DoctorModelFailureStage::Run, code).may_have_spent(),
            "{code}"
        );
    }
    assert!(!failure(DoctorModelFailureStage::Estimate, "timeout").may_have_spent());
}

// MARK: The newest report

/// A later read that fails leaves the report from the earlier read on screen: the error is kept and
/// the report is marked stale, until a read succeeds again.
#[gpui_kit::test]
async fn a_failed_reread_keeps_the_error_and_marks_the_old_report_stale(cx: &mut TestAppContext) {
    let f = fake("", &last_report("/state/doctor/old.md"));
    let mut m = Doctor::over(&f, cx);
    m.load().await;
    assert_eq!(m.path().as_deref(), Some("/state/doctor/old.md"));
    assert_eq!(m.last_error(), None);
    assert!(!m.stale());

    f.put("last.json", UNREADABLE);
    f.put("last.fail", "");
    m.load().await;
    let said = "doctor: the newest report x.json is unreadable";
    assert_eq!(
        m.last_error().as_deref(),
        Some(said),
        "the failure is not dropped"
    );
    assert!(m.has_report(), "the old report is kept, not blanked");
    assert!(m.stale(), "and not presented as the newest");

    f.put("last.json", &last_report("/state/doctor/new.md"));
    f.remove("last.fail");
    m.load().await;
    assert_eq!(m.last_error(), None);
    assert!(!m.stale());
    assert_eq!(m.path().as_deref(), Some("/state/doctor/new.md"));

    f.put("last.json", "garbage");
    m.load().await;
    assert!(m.last_error().is_some() && m.stale());

    // A read that finds no report drops the older one, and the mark.
    f.put("last.json", "{}");
    m.load().await;
    assert!(!m.has_report() && !m.stale());
    assert_eq!(m.last_error(), None);
}

#[gpui_kit::test]
async fn a_failed_read_with_no_earlier_report_is_not_stale(cx: &mut TestAppContext) {
    for (last, fails) in [(UNREADABLE, true), ("garbage", false)] {
        let f = fake("", last);
        if fails {
            f.put("last.fail", "");
        }
        let mut m = Doctor::over(&f, cx);
        m.load().await;
        assert!(m.last_error().is_some());
        assert!(!m.has_report());
        assert!(!m.stale(), "there is no report to be stale");
    }
}

#[gpui_kit::test]
async fn a_report_from_the_review_just_run_is_never_stale(cx: &mut TestAppContext) {
    let f = fake(&reply(true, true, None), "garbage");
    let mut m = Doctor::over(&f, cx);
    m.load().await;
    assert!(m.last_error().is_some());
    m.priced().await;
    m.confirm();
    m.finished().await;
    assert_eq!(
        m.last_error(),
        None,
        "the run's own report supersedes the failed read"
    );
    assert!(!m.stale());
    assert_eq!(m.path().as_deref(), Some("/state/doctor/r.md"));
}
