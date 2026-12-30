//! AuditModel in this process against a fake `vani`.

use gpui_kit::TestAppContext;
use serde_json::{Value, json};
use vani_kit::jobs::{JobsClient, JobsClientOptions};

use super::*;
use crate::jobs_fixture::*;

const FIRST: &str = "gh:a:1";
const DRAW: &str = "audit --json --blind --soft-overlays";

/// With the file answer.fail every answer fails with vani's {"error"} reply; with draw.fail the draw does, and
/// with impressions.fail the report of what was shown.
fn fake() -> FakeVani {
    FakeVani::new(
        r#"
fails() { [ -f "$d/$1.fail" ] && { echo "{\"error\":\"$2\"}"; exit 1; }; }
case "$*" in
"audit answer"*) fails answer 'timed out'; echo '{"key":"k","verdict":"yes","stratum":"decile:1","p_select":0.5}'; exit 0 ;;
"audit --json"*) fails draw 'labels unreadable'
    echo '{"seed":"2026-W43","blind":true,"picks":[{"key":"gh:a:1","stratum":"decile:1","p_select":0.5},{"key":"gh:a:2","stratum":"decile:2","p_select":0.25}]}'; exit 0 ;;
"impressions log"*) fails impressions 'disk full'; cat >> "$d/impressions.in"; echo '{"logged":1}'; exit 0 ;;
"jobs show"*) fails show 'no such posting'
    [ -f "$d/show.slow" ] && { rm "$d/show.slow"; sleep 0.5; echo '{"key":"gh:a:1","company":"Co","title":"Late","status":"live"}'; exit 0; }
    echo "{\"key\":\"$4\",\"company\":\"Co\",\"title\":\"Title $4\",\"status\":\"live\"}"; exit 0 ;;
esac
exit 2
"#,
    )
}

/// Settings of the test's own, kept in the fake's folder.
fn settings(f: &FakeVani) -> Preferences {
    Preferences::new(f.path("settings.json"))
}

type Audit = Driven<AuditModel>;

impl Audit {
    fn over(f: &FakeVani, cx: &TestAppContext) -> Self {
        let (vani, defaults) = (f.vani(), settings(f));
        let timeout = std::time::Duration::from_secs(10);
        let client = move |_: &App| {
            AuditClient::new(JobsClient::new(
                &vani,
                JobsClientOptions {
                    timeout,
                    ..Default::default()
                },
            ))
        };
        Self::new(cx, |_| AuditModel::new(Rc::new(client), defaults))
    }

    async fn start(&mut self) {
        self.update(|m, cx| m.start(cx)).await;
    }

    async fn choose(&mut self, verdict: AuditVerdict) {
        self.update(|m, cx| m.choose(verdict, cx)).await;
    }

    async fn reason(&mut self, reason: Option<AuditReason>) {
        self.update(|m, cx| m.give_reason(reason, cx)).await;
    }

    async fn answer(&mut self, verdict: AuditVerdict) {
        self.update(|m, cx| m.answer(verdict, None, cx)).await;
    }

    fn quotas(&self) -> [i64; 3] {
        self.read(|m| [m.disagree(), m.neighbours(), m.engineering()])
    }

    fn set(&mut self, disagree: i64, neighbours: i64, engineering: i64) {
        self.update(|m, cx| {
            m.set_disagree(disagree, cx);
            m.set_neighbours(neighbours, cx);
            m.set_engineering(engineering, cx);
        });
    }

    fn answered(&self) -> usize {
        self.read(|m| m.session().map_or(0, |s| s.answered()))
    }

    fn title(&self) -> Option<String> {
        self.read(|m| m.card().map(|c| c.title.clone()))
    }

    fn pending(&self) -> Option<AuditVerdict> {
        self.read(AuditModel::pending_verdict)
    }

    fn answer_error(&self) -> Option<String> {
        self.read(|m| m.answer_error().map(str::to_owned))
    }

    /// Settings are written off the UI thread.
    async fn kept(&mut self, f: &FakeVani, key: &str, value: Option<i64>) {
        let settings = settings(f);
        self.eventually("the setting to be written", |_| {
            settings.integer(key) == value
        })
        .await;
    }
}

const VANI_DEFAULTS: [i64; 3] = [
    AuditClient::DEFAULT_DISAGREE,
    AuditClient::DEFAULT_NEIGHBOURS,
    AuditClient::DEFAULT_ENGINEERING,
];

// MARK: The overlay quotas

#[gpui_kit::test]
async fn the_overlays_are_on_by_default_and_left_to_vani(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    assert_eq!(
        m.quotas(),
        VANI_DEFAULTS,
        "vani's defaults until the owner sets one"
    );
    assert!(m.read(|m| m.chosen().is_empty()));
    m.start().await;
    assert_eq!(
        f.calls()[0],
        DRAW,
        "an unset stepper sends no flag: vani's own default applies"
    );
}

#[gpui_kit::test]
async fn the_overlay_quotas_reach_the_draw_and_are_kept(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.update(|m, cx| m.set_disagree(10, cx));
    let room = m.read(AuditModel::max_neighbours);
    assert_eq!(
        room,
        AuditClient::MAX_DISAGREE - 10,
        "the neighbour picks share the disagreement picks' cap"
    );
    m.set(10, 5, 20);
    assert_eq!(
        m.read(AuditModel::max_disagree),
        AuditClient::MAX_DISAGREE - 5
    );
    m.start().await;
    assert_eq!(
        f.calls()[0],
        format!("{DRAW} --disagree=10 --yes-neighbours=5 --engineering=20")
    );
    m.kept(&f, AuditModel::ENGINEERING_KEY, Some(20)).await;
    assert_eq!(
        Audit::over(&f, cx).quotas(),
        [10, 5, 20],
        "kept across launches"
    );

    for (key, value) in [
        (AuditModel::DISAGREE_KEY, 25),
        (AuditModel::NEIGHBOURS_KEY, 25),
        (AuditModel::ENGINEERING_KEY, 999),
    ] {
        settings(&f).set(key, Some(json!(value))).unwrap();
    }
    let clamped = [
        25,
        AuditClient::MAX_DISAGREE - 25,
        AuditClient::MAX_ENGINEERING,
    ];
    assert_eq!(
        Audit::over(&f, cx).quotas(),
        clamped,
        "stored values out of range are clamped"
    );
    settings(&f)
        .set(AuditModel::DISAGREE_KEY, Some(json!(999)))
        .unwrap();
    assert_eq!(Audit::over(&f, cx).quotas()[0], AuditClient::MAX_DISAGREE);
}

#[gpui_kit::test]
async fn zero_is_kept_and_sent_not_taken_for_unset(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.set(0, 0, 0);
    m.kept(&f, AuditModel::ENGINEERING_KEY, Some(0)).await;
    let mut again = Audit::over(&f, cx);
    assert_eq!(
        again.quotas(),
        [0, 0, 0],
        "a stored 0 is the owner's off, not vani's default"
    );
    again.start().await;
    assert_eq!(
        f.calls()[0],
        format!("{DRAW} --disagree=0 --yes-neighbours=0 --engineering=0")
    );
}

#[gpui_kit::test]
async fn use_vani_defaults_forgets_the_steppers(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.update(|m, cx| m.set_disagree(0, cx));
    m.update(|m, cx| m.set_engineering(12, cx));
    let chosen = m.read(|m| m.chosen().clone());
    assert_eq!(
        chosen,
        BTreeSet::from([AuditModel::DISAGREE_KEY, AuditModel::ENGINEERING_KEY])
    );
    m.kept(&f, AuditModel::ENGINEERING_KEY, Some(12)).await;
    m.update(|m, cx| m.use_vani_defaults(cx));
    assert!(m.read(|m| m.chosen().is_empty()));
    assert_eq!(m.quotas(), VANI_DEFAULTS);
    m.kept(&f, AuditModel::DISAGREE_KEY, None).await;
    m.kept(&f, AuditModel::ENGINEERING_KEY, None).await;
    m.start().await;
    assert_eq!(f.calls()[0], DRAW);
    assert!(
        Audit::over(&f, cx).read(|m| m.chosen().is_empty()),
        "the next launch follows vani's defaults too"
    );
}

#[gpui_kit::test]
async fn a_neighbour_default_clamped_by_the_cap_is_sent(cx: &mut TestAppContext) {
    let (f, most) = (fake(), AuditClient::MAX_DISAGREE);
    settings(&f)
        .set(AuditModel::DISAGREE_KEY, Some(json!(most)))
        .unwrap();
    let mut m = Audit::over(&f, cx);
    assert_eq!(m.quotas()[1], 0, "no room left under the shared cap");
    m.start().await;
    let sent = format!("{DRAW} --disagree={most} --yes-neighbours=0");
    assert_eq!(
        f.calls()[0],
        sent,
        "left unsent, vani's default would put the two over the cap"
    );
}

// MARK: Answers

#[gpui_kit::test]
async fn a_maybe_waits_for_its_reason_then_writes_it(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.choose(AuditVerdict::Maybe).await;
    assert_eq!(m.pending(), Some(AuditVerdict::Maybe));
    assert!(
        f.calls_to("audit answer").is_empty(),
        "nothing is written until the reason is given"
    );
    assert_eq!(m.answered(), 0);
    m.choose(AuditVerdict::No).await; // a change of mind replaces the pending verdict
    assert_eq!(m.pending(), Some(AuditVerdict::No));
    m.reason(Some(AuditReason::Location)).await;
    assert_eq!(m.pending(), None);
    assert_eq!(m.answered(), 1);
    let sent = "audit answer --json --key=gh:a:1 --verdict=no --source=decile:1 --p-select=0.5 --reason=location";
    assert_eq!(f.calls_to("audit answer"), [sent]);
    // No reason is a plain answer; cancel leaves the card unanswered.
    m.choose(AuditVerdict::Maybe).await;
    m.update(|m, cx| m.cancel_reason(cx));
    assert_eq!(m.pending(), None);
    m.reason(None).await; // nothing pending: ignored
    assert_eq!(m.answered(), 1);
    m.choose(AuditVerdict::Maybe).await;
    m.reason(None).await;
    let sent = "audit answer --json --key=gh:a:2 --verdict=maybe --source=decile:2 --p-select=0.25";
    assert_eq!(f.calls_to("audit answer")[1..], [sent]);
    assert!(m.read(|m| m.session().unwrap().is_done()));
}

#[gpui_kit::test]
async fn yes_is_written_at_once(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.choose(AuditVerdict::Yes).await;
    assert_eq!((m.pending(), m.answered()), (None, 1));
    let sent = "audit answer --json --key=gh:a:1 --verdict=yes --source=decile:1 --p-select=0.5";
    assert_eq!(f.calls_to("audit answer"), [sent]);
}

#[gpui_kit::test]
async fn a_failed_reasoned_write_keeps_the_verdict_pending(cx: &mut TestAppContext) {
    let f = fake();
    f.put("answer.fail", "");
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.choose(AuditVerdict::No).await;
    m.reason(Some(AuditReason::Domain)).await;
    assert_eq!(
        m.pending(),
        Some(AuditVerdict::No),
        "the owner can try again without re-choosing"
    );
    assert_eq!(m.answered(), 0);
    assert!(m.answer_error().is_some());

    f.remove("answer.fail");
    let retry = m
        .read(AuditModel::answer_retry)
        .expect("it can be tried again");
    m.cx.update(|cx| retry(cx)).await;
    assert_eq!(
        (m.pending(), m.answered(), m.answer_error()),
        (None, 1, None)
    );
    m.cx.update(|cx| retry(cx)).await;
    assert_eq!(
        m.answered(),
        1,
        "an old Retry must not answer the next card"
    );
}

#[gpui_kit::test]
async fn start_draws_blind_and_shows_the_first_card(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.read(|m| {
        assert_eq!(m.load_error(), None);
        assert_eq!(m.seed(), Some("2026-W43"));
        assert_eq!(m.session().unwrap().picks().len(), 2);
        assert_eq!(m.impressions_error(), None);
    });
    assert_eq!(m.title().as_deref(), Some("Title gh:a:1"));
    let shown = "impressions log --json --surface audit --slate 2026-w43 --section decile:1";
    assert_eq!(f.calls(), [DRAW, "jobs show --json gh:a:1", shown]);
    let sent: Value = read_json(&f.path("impressions.in"));
    assert_eq!(
        sent["rows"],
        json!([{"key": FIRST, "position": 1, "source": "decile:1", "p_select": 0.5}])
    );
}

#[gpui_kit::test]
async fn an_answer_is_written_then_the_next_card_shows(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.answer(AuditVerdict::Maybe).await;
    assert_eq!(m.answered(), 1);
    assert_eq!(m.title().as_deref(), Some("Title gh:a:2"));
    let sent = "audit answer --json --key=gh:a:1 --verdict=maybe --source=decile:1 --p-select=0.5";
    assert_eq!(f.calls_to("audit answer"), [sent]);
    m.answer(AuditVerdict::Skip).await;
    assert_eq!(m.title(), None);
    let done = m.read(|m| {
        m.session()
            .map(|s| (s.is_done(), s.count(AuditVerdict::Skip)))
    });
    assert_eq!(done, Some((true, 1)));
}

#[gpui_kit::test]
async fn a_failed_write_leaves_the_card_and_counts_nothing(cx: &mut TestAppContext) {
    let f = fake();
    f.put("answer.fail", "");
    let mut m = Audit::over(&f, cx);
    m.start().await;
    m.answer(AuditVerdict::Yes).await;
    assert_eq!(m.answered(), 0);
    assert_eq!(m.title().as_deref(), Some("Title gh:a:1"));
    assert!(m.answer_error().is_some_and(|e| e.contains("timed out")));
    assert!(!m.read(AuditModel::saving));
}

/// A second key press while the first answer is being written is not a second answer.
#[gpui_kit::test]
async fn an_answer_while_one_is_written_is_ignored(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    let first = m.update(|m, cx| m.answer(AuditVerdict::Yes, None, cx));
    m.answer(AuditVerdict::No).await;
    first.await;
    assert_eq!(f.calls_to("audit answer").len(), 1, "{:?}", f.calls());
    assert_eq!(m.answered(), 1);
}

#[gpui_kit::test]
async fn a_draw_that_fails_is_shown_as_an_error_not_an_empty_audit(cx: &mut TestAppContext) {
    let f = fake();
    f.put("draw.fail", "");
    let mut m = Audit::over(&f, cx);
    m.start().await;
    assert!(m.read(|m| {
        m.load_error()
            .is_some_and(|e| e.contains("labels unreadable"))
            && m.session().is_none()
    }));
    m.answer(AuditVerdict::Yes).await; // nothing to answer: ignored
    assert_eq!(m.answer_error(), None);
}

#[gpui_kit::test]
async fn an_answer_before_any_card_is_ignored(cx: &mut TestAppContext) {
    let f = fake();
    Audit::over(&f, cx).answer(AuditVerdict::Yes).await;
    assert!(f.calls().is_empty(), "{:?}", f.calls());
}

/// A card read again before the first read landed: the first is dropped, and only the second is reported as seen.
#[gpui_kit::test]
async fn a_card_that_lands_after_a_newer_one_is_dropped(cx: &mut TestAppContext) {
    let f = fake();
    let mut m = Audit::over(&f, cx);
    m.start().await;
    let seen = f.calls_to("impressions log").len();
    f.put("show.slow", "");
    let late = m.update(|m, cx| m.load_card(cx));
    m.eventually("the slow read", |_| !f.exists("show.slow"))
        .await;
    m.update(|m, cx| m.load_card(cx)).await;
    late.await;
    assert_eq!(m.title().as_deref(), Some("Title gh:a:1"));
    assert_eq!(f.calls_to("impressions log").len(), seen + 1);
}

#[gpui_kit::test]
async fn a_failed_report_of_what_was_shown_can_be_retried(cx: &mut TestAppContext) {
    let f = fake();
    f.put("impressions.fail", "");
    let mut m = Audit::over(&f, cx);
    m.start().await;
    assert_eq!(
        m.read(|m| m.impressions_error().map(str::to_owned))
            .as_deref(),
        Some("disk full")
    );
    assert_eq!(
        m.title().as_deref(),
        Some("Title gh:a:1"),
        "it never blocks the card"
    );
    f.remove("impressions.fail");
    m.update(|m, cx| m.retry_impressions(cx)).await;
    assert!(m.read(|m| m.impressions_error().is_none() && m.impressions_user_error().is_none()));
    assert_eq!(f.calls_to("impressions log").len(), 2);
}
