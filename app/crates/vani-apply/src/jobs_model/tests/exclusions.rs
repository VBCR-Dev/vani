//! Excluding a posting's company from Jobs, and taking it back.

use super::*;

struct Excluding {
    jobs: Jobs,
    exclusions: Entity<ExclusionsModel>,
    feedback: Entity<FeedbackCoordinator>,
}

impl Excluding {
    /// The first role is open.
    async fn new(f: &JobsFixture, cx: &TestAppContext) -> Self {
        let mut jobs = Jobs::unreconciled(f, cx);
        jobs.refresh().await;
        jobs.select(Some(A));
        let feedback = jobs.cx.new(|_| FeedbackCoordinator::new());
        jobs.update(|m, cx| m.set_feedback(Some(feedback.clone()), cx));
        let client = f.exclusions_client();
        let exclusions = jobs
            .cx
            .new(|cx| ExclusionsModel::new(client, Rc::new(|_| ()), None, cx));
        Self {
            jobs,
            exclusions,
            feedback,
        }
    }

    async fn exclude_first(&mut self) {
        let job = self
            .jobs
            .read(|m| m.page_index().by_key[A].as_ref().clone());
        let exclusions = self.exclusions.clone();
        self.jobs
            .update(|m, cx| m.exclude_company(&job, &exclusions, None, cx))
            .await;
    }

    fn excluded(&self) -> Vec<String> {
        self.exclusions
            .read_with(&self.jobs.cx, |e, _| e.lists().companies)
    }
}

#[gpui_kit::test]
async fn an_excluded_company_leaves_the_list_and_can_be_brought_back(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut t = Excluding::new(&f, cx).await;
    f.list_without(A);
    t.exclude_first().await;
    assert_eq!(t.jobs.action_error(), None);
    assert_eq!(
        read_json(&f.path("excluded.json")),
        exclusions(&["Alpha Labs"])
    );
    assert!(!t.jobs.keys().contains(&A.to_owned()));
    assert_eq!(
        t.jobs.selection().as_deref(),
        Some(B),
        "the job that took its place"
    );
    let toast = t.feedback.read_with(&t.jobs.cx, |f, _| {
        f.current_toast().map(|t| t.message.clone())
    });
    assert_eq!(
        toast.as_deref(),
        Some("Excluded \u{201C}Alpha Labs\u{201D}.")
    );

    f.list_notes(&[]);
    t.feedback
        .update(&mut t.jobs.cx, |f, cx| f.perform_undo(cx))
        .expect("an undo")
        .await;
    assert!(t.excluded().is_empty());
    assert_eq!(read_json(&f.path("excluded.json")), exclusions(&[]));
    assert_eq!(t.jobs.keys(), standard_order());
}

#[gpui_kit::test]
async fn a_refused_exclusion_is_an_error_that_can_be_retried(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    f.refuse();
    let mut t = Excluding::new(&f, cx).await;
    let lists = f.calls_to("jobs list").len();
    t.exclude_first().await;
    assert_eq!(
        t.jobs.action_error().as_deref(),
        Some("refused by the fake")
    );
    assert!(
        t.feedback
            .read_with(&t.jobs.cx, |f, _| f.current_alert().is_some()
                && f.current_toast().is_none())
    );
    assert_eq!(
        f.calls_to("jobs list").len(),
        lists,
        "nothing was excluded, so nothing is listed again"
    );

    f.remove("refuse");
    f.list_without(A);
    let retry = t
        .jobs
        .read(JobsModel::action_retry)
        .expect("it can be tried again");
    t.jobs.cx.update(|cx| retry(cx)).await;
    assert_eq!(t.excluded(), ["Alpha Labs"]);
    assert!(!t.jobs.keys().contains(&A.to_owned()));
}
