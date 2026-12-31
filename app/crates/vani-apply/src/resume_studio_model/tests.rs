//! The Resume Studio flow in this process against a fake `vani jobs resume` (and the Jobs fixture for the list
//! and `jobs show`), through JobsModel, which owns it. The PDF is a generated one with a neutral name.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::PoisonError;

use gpui_kit::{Entity, TestAppContext};
use serde_json::{Value, json};
use vani_kit::bank_store::ActivityEntryEvent;
use vani_kit::jobs::{JobMark, JobsClient, JobsClientOptions};
use vani_kit::resume_card::{self, ResumeCardKind, ResumeKnowledge, ResumeUseAction};
use vani_kit::resume_studio::ResumeStudioClientTimeouts;

use super::*;
use crate::jobs_fixture::*;
use crate::jobs_model::{JobsModel, JobsModelOptions};

const POSTING: &str = "https://boards.greenhouse.io/acme/jobs/123";
const APPLY: &str = "https://jobs.lever.co/acme/abc-def";
/// Of `pdf(b'A')`.
const PDF_SHA: &str = "d4ea4f45f3e8a4abfe61478ac2db625e1e2111c1e81551b90dab051fbd57d0ff";
const DRY_CALL: &str = "jobs resume build --json --dry-run fx:alpha:1";

fn pdf(fill: u8) -> Vec<u8> {
    let mut data = b"%PDF-1.4\n".to_vec();
    data.resize(data.len() + 1500, fill);
    data
}

fn summary(current: i64, used: i64) -> Value {
    json!({"current": current, "used": used, "versions": 1, "pages": 2, "fit": "passed", "eligibility": "current",
        "source": "tailored"})
}

/// A fake `vani jobs resume`: each verb answers from its own file and fails when VERB.fail is there; `slow` makes a
/// build sleep, so a test can stop it. With no show.json, `show` answers what is no show reply.
struct Fake(FakeVani);

impl Fake {
    fn new() -> Self {
        let f = Self(FakeVani::new(
            r#"
case " $* " in *" --dry-run "*)
    if [ -f "$d/dry.wait" ]; then i=0; while [ ! -f "$d/dry.go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
    cat "$d/dry.json"; exit 0 ;;
esac
if [ "$3" = build ] && [ -f "$d/slow" ]; then echo $$ > "$d/pid.new"; mv "$d/pid.new" "$d/pid"; exec sleep 30; fi
if [ -f "$d/$3.json" ]; then cat "$d/$3.json"; else echo '{"version":3}'; fi
[ -f "$d/$3.fail" ] && exit 1
exit 0
"#,
        ));
        std::fs::write(f.pdf(), pdf(b'A')).unwrap();
        f.0.write(
            "dry.json",
            &json!({"key": A, "dry_run": true, "model": "claude-opus-5-5", "opus_usable": true, "current": 0,
            "budget": {"daily_cap_usd": 20, "spent_usd": 1.25, "remaining_usd": 18.75},
            "estimate": {"turns": 2, "input_tokens": 18400, "max_output_tokens": 24000, "max_usd": 0.42,
                "price_source": "rates", "cap_reached": false}}),
        );
        f.saves("build", 3, &json!({}));
        f.0.write(
            "use.json",
            &json!({"key": A, "version": 3, "pdf_path": f.pdf(), "name": "Alpha_Resume.pdf",
            "pdf_sha256": PDF_SHA}),
        );
        f.saves(
            "revalidate",
            4,
            &json!({"source": "revalidated", "dropped_stale": ["b7"]}),
        );
        f
    }

    fn pdf(&self) -> PathBuf {
        self.0.path("v3.pdf")
    }

    /// `verb` saves this version, with `fields` over the usual record.
    fn saves(&self, verb: &str, version: i64, fields: &Value) {
        let mut saved = json!({"schema": 1, "key": A, "version": version, "source": "tailored",
            "cost": {"usd": 0.31, "complete": true, "turns": 2},
            "checks": {"eligibility": "current", "lint": "passed", "fit": "passed", "figures": "verified"}, "pages": 2,
            "bullets": [{"id": "b1", "text_hash": "abc123def456"}], "pdf_sha256": PDF_SHA,
            "created": "2026-10-25T12:00:00Z", "current_moved": true, "pdf_path": self.pdf()});
        for (key, value) in fields.as_object().unwrap() {
            saved[key] = value.clone();
        }
        self.0.write(&format!("{verb}.json"), &saved);
    }

    fn fails(&self, verb: &str, reply: &Value) {
        self.0.write(&format!("{verb}.json"), reply);
        self.0.put(&format!("{verb}.fail"), "");
    }

    /// `show` answers v3 alone, with these fields over it.
    fn shows(&self, fields: &Value) {
        let mut version = json!({"schema": 1, "key": A, "version": 3, "source": "edited",
            "checks": {"eligibility": "current", "lint": "passed", "fit": "passed", "figures": "verified"}, "pages": 2,
            "created": "2026-10-25T12:00:00Z"});
        for (key, value) in fields.as_object().unwrap() {
            version[key] = value.clone();
        }
        let shown = json!({"key": A, "eligibility_checked": false, "current": 3, "version": 3, "versions": [version]});
        self.0.write("show.json", &shown);
    }

    fn calls(&self) -> Vec<String> {
        self.0.calls()
    }

    fn dry_runs(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.contains("--dry-run"))
            .count()
    }

    fn client(&self) -> Rc<dyn Fn(&App) -> ResumeStudioClient> {
        let runner = self.0.runner();
        Rc::new(move |_| {
            ResumeStudioClient::new(runner.clone(), ResumeStudioClientTimeouts::STANDARD)
        })
    }
}

struct Rig {
    list: JobsFixture,
    folder: tempfile::TempDir,
    jobs: Jobs,
    m: Entity<ResumeStudioModel>,
}

impl Rig {
    fn new(f: Option<&Fake>, cx: &TestAppContext) -> Self {
        let list = JobsFixture::new();
        let client = list.client();
        let r = Self::over(f, list, client, true, cx);
        r.show(Some(POSTING), Some(APPLY), None);
        r
    }

    fn over(
        f: Option<&Fake>,
        list: JobsFixture,
        client: Rc<dyn Fn(&App) -> JobsClient>,
        with_bank: bool,
        cx: &TestAppContext,
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let options = Self::options(f, with_bank.then(|| bank(&folder)));
        let jobs = Jobs::over(client, options, cx);
        let m = jobs.read(|m| m.resume.clone());
        Self {
            list,
            folder,
            jobs,
            m,
        }
    }

    fn options(f: Option<&Fake>, bank: Option<Arc<BankStore>>) -> JobsModelOptions {
        JobsModelOptions {
            resume: f.map(Fake::client),
            bank_store: Rc::new(move |_| bank.clone()),
            ..Default::default()
        }
    }

    /// What `jobs show` says about the first role: its addresses and, when given, its `resume` summary.
    fn show(&self, url: Option<&str>, apply: Option<&str>, resume: Option<Value>) {
        let mut shown = job(&ROLES[0]);
        shown["url"] = json!(url);
        shown["apply_url"] = json!(apply);
        shown["description"] = json!("A made-up posting.");
        if let Some(resume) = resume {
            shown["resume"] = resume;
        }
        self.list.write(&format!("show-{A}.json"), &shown);
    }

    /// `jobs show` gives the usual addresses and this summary.
    fn has(&self, resume: Value) {
        self.show(Some(POSTING), Some(APPLY), Some(resume));
    }

    fn shows(&self) -> usize {
        self.list.calls_to("jobs show").len()
    }

    /// Lists the roles, opens the first and waits for `jobs show` to give it its addresses.
    async fn open(&mut self) -> Job {
        self.jobs.refresh().await;
        self.jobs.select(Some(A));
        self.jobs
            .eventually("the detail", |m| m.detail().is_some_and(|d| d.key == A))
            .await;
        self.detail()
    }

    fn detail(&self) -> Job {
        self.jobs.read(|m| m.detail().cloned()).expect("a detail")
    }

    async fn first(&mut self) -> Job {
        self.jobs.refresh().await;
        self.jobs.read(|m| m.jobs()[0].clone())
    }

    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut ResumeStudioModel, &mut Context<ResumeStudioModel>) -> R,
    ) -> R {
        self.m.update(&mut self.jobs.cx, change)
    }

    fn read<R>(&self, look: impl FnOnce(&ResumeStudioModel) -> R) -> R {
        self.m.read_with(&self.jobs.cx, |m, _| look(m))
    }

    fn phase(&self) -> ResumeStudioModelPhase {
        self.read(|m| m.phase().clone())
    }

    fn start(&mut self, job: &Job) {
        self.jobs.update(|m, cx| m.start_resume(job, cx));
    }

    fn using(&mut self, job: &Job, version: i64) {
        self.update(|m, cx| m.r#use(job, version, cx));
    }

    fn confirm(&mut self) {
        self.update(|m, cx| m.confirm(cx));
    }

    async fn until(&mut self, what: &str, done: impl Fn(&ResumeStudioModel) -> bool) {
        let m = self.m.clone();
        eventually(&mut self.jobs.cx, what, |cx| done(m.read(cx))).await;
    }

    async fn asked(&mut self) {
        self.until("the confirmation", |m| m.confirming().is_some())
            .await;
    }

    async fn ask(&mut self, job: &Job) {
        self.start(job);
        self.asked().await;
    }

    async fn built(&mut self) -> ResumeSaved {
        self.until("the version", |m| {
            matches!(m.phase(), ResumeStudioModelPhase::Built { .. })
        })
        .await;
        let ResumeStudioModelPhase::Built { key, saved } = self.phase() else {
            unreachable!()
        };
        assert_eq!(key, A);
        saved
    }

    async fn used(&mut self) -> String {
        self.until("the use", |m| {
            matches!(m.phase(), ResumeStudioModelPhase::Used { .. })
        })
        .await;
        let ResumeStudioModelPhase::Used { version, note, .. } = self.phase() else {
            unreachable!()
        };
        assert_eq!(version, 3);
        note
    }

    async fn failed(&mut self) -> ResumeFailure {
        self.until("the failure", |m| {
            matches!(m.phase(), ResumeStudioModelPhase::Failed { .. })
        })
        .await;
        let ResumeStudioModelPhase::Failed { failure, .. } = self.phase() else {
            unreachable!()
        };
        failure
    }

    async fn shown_again(&mut self, before: usize) {
        let list = &self.list;
        let shows = |_: &mut App| list.calls_to("jobs show").len() > before;
        eventually(&mut self.jobs.cx, "the job to be shown again", shows).await;
    }

    async fn preview(&mut self, job: &Job, summary: Value) -> Result<PathBuf, String> {
        let summary: ResumeSummary = serde_json::from_value(summary).unwrap();
        self.update(|m, cx| m.preview_copy(job, Some(&summary), cx))
            .await
            .map_err(|e| e.message)
    }

    /// How many resumes the browsers have.
    fn bound(&self) -> usize {
        resumes(&bank(&self.folder)).catalog().unwrap().len()
    }

    fn logged(&self) -> usize {
        let activity = bank(&self.folder)
            .recent_activity(BankStore::DEFAULT_ACTIVITY_LIMIT)
            .unwrap();
        activity
            .iter()
            .filter(|e| e.event == ActivityEntryEvent::Resume)
            .count()
    }
}

fn bank(folder: &tempfile::TempDir) -> Arc<BankStore> {
    let wait = BankStore::DEFAULT_LOCK_WAIT;
    Arc::new(BankStore::new(
        folder.path(),
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        wait,
    ))
}

fn words_of(failure: &ResumeFailure) -> words::ResumeFailureText {
    words::failure(failure, None).expect("words")
}

/// The keys each binding of an address with `part` in it was told with, until dropped.
struct Heard {
    keys: Arc<Mutex<Vec<Vec<String>>>>,
    token: Option<resume_binding::ResumeBoundToken>,
}

impl Heard {
    fn new(part: &'static str) -> Self {
        let keys = Arc::<Mutex<Vec<Vec<String>>>>::default();
        let into = Arc::clone(&keys);
        // Other tests bind at the same time, to the same center.
        let token =
            ResumeBoundCenter::default_center().add_observer(Arc::new(move |keys: &[String]| {
                if keys.iter().any(|k| k.contains(part)) {
                    into.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(keys.to_vec());
                }
            }));
        Self {
            keys,
            token: Some(token),
        }
    }

    fn all(&self) -> Vec<Vec<String>> {
        self.keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Heard {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            ResumeBoundCenter::default_center().remove_observer(token);
        }
    }
}

// MARK: Happy path

#[gpui_kit::test]
async fn estimate_confirm_build_then_use_spends_only_on_confirm_and_binds_both_addresses(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let (url, apply) = (
        "https://boards.greenhouse.io/acme/jobs/7001",
        "https://jobs.lever.co/acme/bound-7001",
    );
    r.show(Some(url), Some(apply), None);
    let job = r.open().await;
    assert_eq!(job.resume(), None);

    r.ask(&job).await;
    assert_eq!(
        f.calls(),
        [DRY_CALL],
        "only the estimate has run: nothing is spent"
    );
    assert!(r.read(ResumeStudioModel::is_busy));
    assert!(
        r.read(|m| m.blocked_reason(&job).is_some()),
        "nothing else starts while one waits"
    );
    assert!(r.read(ResumeStudioModel::confirming_in_jobs));

    // The build saves v3 and the job now reports it.
    r.show(Some(url), Some(apply), Some(summary(3, 0)));
    let shows = r.shows();
    r.confirm();
    assert_eq!(r.built().await.version.version, 3);
    assert_eq!(f.calls(), [DRY_CALL, "jobs resume build --json fx:alpha:1"]);
    assert_eq!(r.read(|m| m.known_pdf()[A].version), 3);
    r.jobs
        .eventually("the new summary", |m| {
            m.detail()
                .and_then(Job::resume)
                .is_some_and(|s| s.current == 3)
        })
        .await;
    assert!(r.shows() > shows);
    assert!(
        !r.read(ResumeStudioModel::is_busy),
        "a shown result does not block the next step"
    );
    let job = r.detail();
    assert_eq!(
        resume_card::card(job.resume().as_ref()).r#use,
        ResumeUseAction::Available { version: 3 }
    );

    // Use for this job: vani checks it afresh, then the PDF is saved for the browsers under both addresses.
    let heard = Heard::new("7001");
    r.using(&job, 3);
    let note = r.used().await;
    assert!(note.contains("2 addresses"), "{note}");
    assert_eq!(f.calls()[2], "jobs resume use --json fx:alpha:1 v3");
    let targets = resume_binding::targets(Some(url), Some(apply));
    assert_eq!(targets.keys.len(), 2);
    for key in &targets.keys {
        let (entry, data) = resumes(&bank(&r.folder)).get(key).unwrap().expect("bound");
        assert_eq!((entry.name.as_str(), data), ("Alpha_Resume.pdf", pdf(b'A')));
    }
    assert_eq!(r.logged(), 1, "one activity entry for one choice");
    assert_eq!(
        heard.all(),
        [targets.keys],
        "the notification names the bound keys"
    );
    assert_eq!(
        r.read(|m| m.known_pdf()[A].sha256.clone()).as_deref(),
        Some(PDF_SHA)
    );
}

#[gpui_kit::test]
async fn closing_the_confirmation_spends_nothing_and_asked_twice_is_two_estimates(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    r.ask(&job).await;
    r.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(r.phase(), ResumeStudioModelPhase::Idle);
    assert_eq!(f.calls().len(), 1, "closing the confirmation asked nothing");
    r.ask(&job).await;
    assert_eq!(f.calls(), [DRY_CALL, DRY_CALL]);
}

/// A redraft a Studio window asked for is confirmed there, and Retry asks for the same one.
#[gpui_kit::test]
async fn a_studio_windows_redraft_is_confirmed_there_and_retried_as_it_was(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let usual = read_json(&f.0.path("dry.json"));
    f.0.write(
        "dry.json",
        &json!({"error": "another build is running", "code": "busy"}),
    );
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    let redraft = ResumeRedraft::new(3, None, Vec::new(), Some("shorter".to_owned()));
    let studio = ResumeStudioModelConfirmationHost::Studio;
    r.update(|m, cx| m.start(&job, Some(redraft.clone()), studio, cx));
    assert_eq!(r.failed().await.code, "busy");
    assert_eq!(
        r.read(|m| m.active_redraft().cloned()),
        Some(redraft.clone())
    );
    let first = f.calls();
    assert!(
        first[0].contains("--from") && first[0].contains("shorter"),
        "{first:?}"
    );
    r.update(|m, cx| m.retry(cx));
    r.failed().await;
    assert_eq!(f.calls(), [first[0].clone(), first[0].clone()]);
    f.0.write("dry.json", &usual);
    r.update(|m, cx| m.retry(cx));
    r.asked().await;
    assert!(
        !r.read(ResumeStudioModel::confirming_in_jobs),
        "no sheet pops on the Jobs window behind it"
    );
    assert!(r.read(|m| m.confirming_in_studio(A).is_some() && m.confirming_in_studio(B).is_none()));
}

// MARK: Cancel and busy

#[gpui_kit::test]
async fn cancelling_a_build_stops_the_child_says_nothing_and_looks_for_the_version(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    f.0.put("slow", "");
    let mut r = Rig::new(Some(&f), cx);
    let job = r.open().await;
    r.ask(&job).await;
    let shows = r.shows();
    r.confirm();
    r.until("the child to start", |_| f.0.exists("pid")).await;
    let child = std::fs::read_to_string(f.0.path("pid"))
        .unwrap()
        .trim()
        .to_owned();
    let building = |cancelling| ResumeStudioModelPhase::Building {
        key: A.to_owned(),
        allow_base: false,
        cancelling,
    };
    // Closing the confirmation sheet must never stop a build.
    r.update(|m, cx| m.dismiss_confirmation(cx));
    assert_eq!(r.phase(), building(false));
    assert!(r.read(ResumeStudioModel::is_busy));

    r.update(|m, cx| m.cancel(cx));
    assert_eq!(
        r.phase(),
        building(true),
        "still busy until the child is gone"
    );
    r.until("the build to end", |m| {
        *m.phase() == ResumeStudioModelPhase::Idle
    })
    .await;
    let seen = std::process::Command::new("/bin/kill")
        .args(["-0", &child])
        .output()
        .unwrap();
    assert!(
        !seen.status.success(),
        "the child was terminated and reaped"
    );
    r.shown_again(shows).await;
    assert_eq!(r.jobs.action_error(), None);
}

/// An estimate given up ends as "cancelled" while the next one runs, and must not end that one with it.
#[gpui_kit::test]
async fn an_estimate_given_up_does_not_end_the_next_one(cx: &mut TestAppContext) {
    let f = Fake::new();
    f.0.put("dry.wait", "");
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    r.start(&job);
    r.until("the first estimate", |_| f.dry_runs() == 1).await;
    r.update(|m, cx| m.cancel(cx));
    r.start(&job);
    r.jobs.pause(500).await;
    assert!(
        matches!(r.phase(), ResumeStudioModelPhase::Estimating { .. }),
        "{:?}",
        r.phase()
    );
    f.0.put("dry.go", "");
    r.asked().await;
}

#[gpui_kit::test]
async fn only_one_step_runs_at_a_time_and_vanis_busy_is_worded_with_nothing_spent(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let first = r.first().await;
    let second = r.jobs.read(|m| m.jobs()[1].clone());
    r.ask(&first).await;
    r.start(&second);
    r.using(&second, 1);
    r.update(|m, cx| m.revalidate(&second, 1, cx));
    assert!(
        !r.update(|m, cx| m.claim_render(cx)),
        "a Studio render waits too"
    );
    assert_eq!(r.phase().key(), Some(A), "the second posting did not start");
    assert_eq!(f.calls().len(), 1);
    r.update(|m, cx| m.cancel(cx));

    f.fails(
        "build",
        &json!({"error": "another build is running", "code": "busy"}),
    );
    r.ask(&first).await;
    r.confirm();
    let failure = r.failed().await;
    assert_eq!(failure.code, "busy");
    let words = words_of(&failure);
    assert!(
        words.message.contains("Nothing was spent") && words.can_retry,
        "{words:?}"
    );
    assert_eq!(
        r.jobs.action_error(),
        None,
        "an error is inline in the detail, never the blocking alert"
    );
    assert!(!r.read(ResumeStudioModel::is_busy));
}

/// A Studio window's render holds vani's one build slot, so nothing else starts until it is given back.
#[gpui_kit::test]
async fn a_studio_render_takes_the_one_slot(cx: &mut TestAppContext) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    assert!(r.update(|m, cx| m.claim_render(cx)));
    assert!(!r.update(|m, cx| m.claim_render(cx)));
    r.start(&job);
    assert_eq!(r.phase(), ResumeStudioModelPhase::Idle);
    r.update(|m, cx| m.release_render(cx));
    r.update(|m, cx| m.release_render(cx)); // one too many is not a debt
    assert_eq!(r.read(ResumeStudioModel::external_ops), 0);
    r.ask(&job).await;
}

// MARK: No model

#[gpui_kit::test]
async fn when_opus_cannot_run_the_base_selection_is_only_an_explicit_choice(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    f.0.write(
        "dry.json",
        &json!({"key": A, "dry_run": true, "model": "claude-opus-5-5", "opus_usable": false,
        "no_model": "the model provider is not available", "budget": {"daily_cap_usd": 20}}),
    );
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    r.ask(&job).await;
    let c = r.read(|m| words::confirmation(m.confirming().unwrap().1, None));
    assert!(!c.can_confirm && c.offers_base);

    r.confirm();
    r.jobs.pause(150).await;
    assert!(
        r.read(|m| m.confirming().is_some()),
        "Build is refused while Opus cannot run"
    );
    assert_eq!(f.calls().len(), 1, "no build ran, with or without the flag");

    let note = "v2 stays current: this is the owner's base selection";
    f.saves(
        "build",
        1,
        &json!({"source": "base", "current_moved": false, "current_note": note}),
    );
    r.update(|m, cx| m.confirm_base(cx));
    let saved = r.built().await;
    assert_eq!(
        f.calls()[1],
        "jobs resume build --json --allow-base fx:alpha:1"
    );
    assert_eq!(saved.version.source, "base");
    assert!(!saved.current_moved);
    let line = words::saved_line(&saved);
    assert!(
        line.contains("v2 stays current"),
        "a base build that did not take the pointer says so: {line}"
    );
}

#[gpui_kit::test]
async fn a_usable_opus_never_takes_the_base_flag_and_a_refusal_offers_it_through_a_new_estimate(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.open().await;
    r.ask(&job).await;
    r.update(|m, cx| m.confirm_base(cx));
    r.jobs.pause(150).await;
    assert!(
        r.read(|m| m.confirming().is_some()),
        "the base choice is not on a confirmation whose model can run"
    );
    assert_eq!(f.calls().len(), 1);

    f.fails(
        "build",
        &json!({"error": "the model provider is not available", "code": "no_model"}),
    );
    r.confirm();
    let failure = r.failed().await;
    assert_eq!(words_of(&failure).offer, Some(ResumeOffer::BuildBase));
    r.update(|m, cx| m.take(ResumeOffer::BuildBase, &job, cx));
    r.asked().await;
    assert_eq!(
        f.dry_runs(),
        2,
        "the base build is chosen from a fresh estimate"
    );
    assert!(
        !f.calls().iter().any(|c| c.contains("--allow-base")),
        "offered, never taken: {:?}",
        f.calls()
    );
}

#[gpui_kit::test]
async fn retry_after_a_failed_build_goes_back_through_the_confirmation(cx: &mut TestAppContext) {
    let f = Fake::new();
    f.fails(
        "build",
        &json!({"error": "the bank changed", "code": "kb_changed"}),
    );
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    r.ask(&job).await;
    r.confirm();
    r.failed().await;
    f.0.remove("build.fail");
    f.saves("build", 1, &json!({}));
    r.update(|m, cx| m.retry(cx));
    r.asked().await;
    assert_eq!(f.dry_runs(), 2, "a retry asks for the cost again");
    assert_eq!(f.calls().len(), 3, "and spends nothing until confirmed");
}

// MARK: Stale, revalidate

#[gpui_kit::test]
async fn a_stale_version_on_use_offers_revalidate_and_that_rebuilds_it(cx: &mut TestAppContext) {
    let f = Fake::new();
    f.fails(
        "use",
        &json!({"error": "v3 is stale", "code": "stale",
        "eligibility": {"state": "stale", "reworded": ["b1"], "gone": ["b2"]}}),
    );
    let mut r = Rig::new(Some(&f), cx);
    r.has(summary(3, 0));
    let job = r.open().await;
    r.using(&job, 3);
    let failure = r.failed().await;
    assert_eq!(failure.code, "stale");
    let words = words_of(&failure);
    assert_eq!(words.offer, Some(ResumeOffer::Revalidate));
    assert!(
        words.message.contains("1 reworded, 1 gone"),
        "{}",
        words.message
    );
    assert_eq!(
        (r.bound(), r.logged()),
        (0, 0),
        "a refused version is bound nowhere"
    );

    let shows = r.shows();
    r.update(|m, cx| m.take(ResumeOffer::Revalidate, &job, cx));
    let saved = r.built().await;
    assert_eq!(
        f.calls()[1],
        "jobs resume revalidate --json fx:alpha:1 v3",
        "it revalidates the version Use refused"
    );
    assert_eq!(saved.version.version, 4);
    assert_eq!(saved.dropped_stale, ["b7"]);
    assert!(words::saved_line(&saved).contains("Dropped: b7"));
    r.shown_again(shows).await;
}

#[gpui_kit::test]
async fn an_unusable_version_offers_revalidate_never_use(cx: &mut TestAppContext) {
    let mut stale = summary(2, 0);
    stale["eligibility"] = json!("stale");
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    r.has(stale);
    let job = r.open().await;
    let action = resume_card::card(job.resume().as_ref()).r#use;
    let ResumeUseAction::Blocked { offer, .. } = action else {
        panic!("{action:?}")
    };
    assert_eq!(offer, ResumeOffer::Revalidate);
    r.update(|m, cx| m.take(offer, &job, cx));
    r.built().await;
    assert_eq!(
        f.calls(),
        ["jobs resume revalidate --json fx:alpha:1 v2"],
        "revalidate, not use"
    );
}

// MARK: Damaged store, bind failures

#[gpui_kit::test]
async fn a_damaged_store_is_shown_as_damaged_not_as_no_resume(cx: &mut TestAppContext) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    r.has(json!({"versions": 0, "error": "unreadable"}));
    let job = r.open().await;
    let card = resume_card::card(job.resume().as_ref());
    let ResumeCardKind::Unreadable(why) = &card.kind else {
        panic!("must not read as no resume: {:?}", card.kind)
    };
    assert!(why.contains("not the same as having none"), "{why}");
    assert_eq!(card.r#use, ResumeUseAction::None);

    // A build is refused by vani before anything is paid for, and it says damaged.
    f.0.write(
        "dry.json",
        &json!({"error": "v2.json is damaged", "code": "damaged"}),
    );
    r.start(&job);
    let failure = r.failed().await;
    assert_eq!(failure.code, "damaged");
    let text = words_of(&failure).message;
    assert!(
        text.contains("damaged") && text.contains("not the same as having no resume"),
        "{text}"
    );
    assert_eq!(f.calls().len(), 1, "nothing was spent");

    f.fails(
        "use",
        &json!({"error": "v3.json is damaged", "code": "damaged"}),
    );
    r.update(|m, cx| m.dismiss(cx));
    assert_eq!(r.phase(), ResumeStudioModelPhase::Idle);
    r.using(&job, 3);
    assert!(words_of(&r.failed().await).message.contains("damaged"));
}

#[gpui_kit::test]
async fn a_pdf_that_cannot_be_saved_for_the_browsers_is_said_after_vani_bound_it(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    r.show(
        Some("https://boards.greenhouse.io/acme/jobs/7002"),
        None,
        None,
    );
    let job = r.open().await;
    let heard = Heard::new("7002");
    let shows = r.shows();

    // The file is changed after vani checked it: the checksum no longer matches.
    std::fs::write(f.pdf(), pdf(b'B')).unwrap();
    r.using(&job, 3);
    let failure = r.failed().await;
    assert_eq!(failure.code, "bind");
    assert!(
        failure.message.contains("marked in use in Vani"),
        "{}",
        failure.message
    );
    assert!(failure.message.contains("checksum"), "{}", failure.message);
    assert!(words_of(&failure).can_retry);
    assert_eq!((r.bound(), r.logged()), (0, 0));
    assert!(heard.all().is_empty());
    r.shown_again(shows).await; // vani did mark it used

    std::fs::remove_file(f.pdf()).unwrap();
    r.update(|m, cx| m.retry(cx));
    assert_eq!(r.failed().await.code, "bind");
    assert_eq!(
        f.calls().iter().filter(|c| c.contains(" use ")).count(),
        2,
        "Retry used the version again"
    );
}

#[gpui_kit::test]
async fn with_no_open_answer_bank_there_is_nowhere_to_save_and_it_is_said(cx: &mut TestAppContext) {
    let f = Fake::new();
    let list = JobsFixture::new();
    let client = list.client();
    let mut r = Rig::over(Some(&f), list, client, false, cx);
    let job = r.open().await;
    r.using(&job, 3);
    let failure = r.failed().await;
    assert_eq!(failure.code, "bind");
    assert!(
        failure.message.contains("answer bank is not open"),
        "{}",
        failure.message
    );
}

#[gpui_kit::test]
async fn an_address_with_no_key_is_left_out_and_said(cx: &mut TestAppContext) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    r.show(Some(POSTING), Some("mailto:jobs@example.invalid"), None);
    let job = r.open().await;
    r.using(&job, 3);
    let note = r.used().await;
    assert!(
        note.contains("1 address") && note.contains("The application page has no address"),
        "{note}"
    );
    assert_eq!(r.bound(), 1);
}

// MARK: Not knowing is not "no resume"

#[gpui_kit::test]
async fn before_and_after_a_failed_show_the_jobs_resumes_are_unknown_never_none(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let row = r.first().await;
    assert_eq!(row.resume(), None, "a list row carries no resume summary");
    assert_eq!(
        ResumeKnowledge::of(None, &row, false),
        ResumeKnowledge::Loading
    );

    // `jobs show` fails for the selected job: unknown.
    r.list.remove(&format!("show-{A}.json"));
    r.jobs.select(Some(A));
    r.jobs
        .eventually("the show to fail", |m| m.detail_error().is_some())
        .await;
    let known = |m: &JobsModel| {
        ResumeKnowledge::of(
            m.detail(),
            m.selected().expect("a role"),
            m.detail_error().is_some(),
        )
    };
    assert_eq!(r.jobs.read(known), ResumeKnowledge::Failed);

    // Once shown, a job with no resume is known to have none.
    r.show(Some(POSTING), None, None);
    r.jobs.select(None);
    r.jobs.select(Some(A));
    r.jobs
        .eventually("the detail", |m| m.detail().is_some())
        .await;
    assert_eq!(r.jobs.read(known), ResumeKnowledge::Known(None));
}

#[gpui_kit::test]
async fn saving_a_job_keeps_its_resume_summary_which_a_mark_reply_does_not_carry(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let list = JobsFixture::new();
    // The list is the All view's, where a saved role stays (in New it would leave, and the selection with it).
    let mut page = read_json(&list.path("list.json"));
    page["view"] = json!("all");
    list.write("list.json", &page);
    list.set_write_reply(A, &json!({"mark": "saved"}));
    let vani = list.vani();
    let client = move |_: &App| JobsClient::new(&vani, JobsClientOptions::default());
    let mut r = Rig::over(Some(&f), list, Rc::new(client), true, cx);
    r.has(summary(3, 3));
    assert_eq!(r.open().await.resume().map(|s| s.current), Some(3));

    r.jobs
        .update(|m, cx| m.set_mark(A, Some(JobMark::Saved), cx))
        .await;
    let job = r.detail();
    assert_eq!(
        job.mark(),
        Some(JobMark::Saved),
        "the mark reply is what is shown"
    );
    assert_eq!(
        r.jobs.read(|m| m.page_index().by_key[A].mark()),
        Some(JobMark::Saved),
        "and the row shows it"
    );
    assert_eq!(
        job.resume().map(|s| s.current),
        Some(3),
        "saving a job never turns its resumes into no resume"
    );
    assert_eq!(
        resume_card::card(job.resume().as_ref()).kind,
        ResumeCardKind::Ready
    );
}

// MARK: Preview, hooks, availability

#[gpui_kit::test]
async fn preview_opens_the_known_pdf_then_the_browsers_copy_and_otherwise_says_why(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.open().await;
    let why = r.preview(&job, summary(3, 0)).await.unwrap_err();
    assert!(
        why.contains("not on hand") && why.contains("cannot read"),
        "{why}"
    );

    r.using(&job, 3);
    r.used().await;
    let copy = r.preview(&job, summary(3, 3)).await.expect("the known PDF");
    assert_eq!(std::fs::read(copy).unwrap(), pdf(b'A'));

    // A new session finds the browsers' copy when that version is the one in use.
    let options = Rig::options(Some(&f), Some(bank(&r.folder)));
    let later = Jobs::over(r.list.client(), options, cx);
    r.m = later.read(|m| m.resume.clone());
    let copy = r
        .preview(&job, summary(3, 3))
        .await
        .expect("the browsers' copy");
    assert_eq!(std::fs::read(copy).unwrap(), pdf(b'A'));
    assert!(
        r.preview(&job, summary(4, 3)).await.is_err(),
        "the browsers' copy is of v3, not v4"
    );
}

/// Gap 37: `jobs resume show` names every version's PDF, so the card opens any version in Preview, one this
/// session never built or used and one the browsers never saw.
#[gpui_kit::test]
async fn preview_asks_show_for_the_versions_pdf_whatever_this_session_knows(
    cx: &mut TestAppContext,
) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.open().await;
    f.shows(&json!({"pdf_sha256": PDF_SHA, "pdf_path": f.pdf()}));
    assert!(
        r.read(|m| m.known_pdf().is_empty()),
        "this session was told nothing, and nothing was used"
    );
    let copy = r
        .preview(&job, summary(3, 0))
        .await
        .expect("show names the PDF");
    assert_eq!(std::fs::read(&copy).unwrap(), pdf(b'A'));
    assert_eq!(
        copy.file_name().unwrap(),
        "Resume_Alpha_Labs.pdf",
        "named for the company, as vani names it"
    );
    assert_eq!(
        f.calls(),
        ["jobs resume show --json --no-check fx:alpha:1 v3"]
    );

    // A version with no PDF says so (never fitted), and does not fall back to another version's file.
    f.shows(&json!({}));
    let why = r.preview(&job, summary(3, 0)).await.unwrap_err();
    assert!(why.contains("no PDF"), "{why}");

    f.shows(&json!({"pdf_sha256": "0".repeat(64), "pdf_path": f.pdf()}));
    let why = r.preview(&job, summary(3, 0)).await.unwrap_err();
    assert!(why.contains("checksum"), "{why}");
}

#[gpui_kit::test]
async fn the_studio_opens_only_once_a_window_can_open_it(cx: &mut TestAppContext) {
    let f = Fake::new();
    let mut r = Rig::new(Some(&f), cx);
    let job = r.first().await;
    r.jobs.update(|m, cx| m.open_studio(&job, cx));
    assert!(r.read(|m| m.open_studio.is_none() && m.studio_jobs.is_empty()));
    let opened = Rc::<RefCell<Vec<String>>>::default();
    let into = Rc::clone(&opened);
    r.update(|m, _| {
        m.open_studio = Some(Rc::new(move |key, _| {
            into.borrow_mut().push(key.to_owned())
        }))
    });
    r.jobs.update(|m, cx| m.open_studio(&job, cx));
    r.jobs.cx.run_until_parked();
    assert_eq!(*opened.borrow(), [A]);
    assert_eq!(r.read(|m| m.studio_jobs[A].company.clone()), "Alpha Labs");
}

#[gpui_kit::test]
async fn without_a_runner_the_actions_are_absent(cx: &mut TestAppContext) {
    let mut r = Rig::new(None, cx);
    let job = r.first().await;
    assert!(!r.read(ResumeStudioModel::is_available));
    r.start(&job);
    r.using(&job, 3);
    assert_eq!(r.phase(), ResumeStudioModelPhase::Idle);
}
