//! Ports `testOnlyTheOtherEndingIsBlocked` and the job stage cases of `AccessibleStatusPrimitivesTests.swift`.

use gpui_kit::TestAppContext;
use serde_json::json;
use vani_kit::jobs::JobStage;

use super::*;
use crate::job_detail::fixture::{Detail, in_own_process, posted};
use crate::jobs_fixture::A;
use crate::test_app::TestApp;

#[test]
fn only_the_other_ending_is_blocked() {
    for next in JobStage::ALL_CASES {
        assert!(!blocked(next, None), "{next:?} from applied");
        for current in JobStage::ALL_CASES {
            let want = current.is_terminal() && next.is_terminal() && current != next;
            assert_eq!(
                blocked(next, Some(current)),
                want,
                "{current:?} -> {next:?}"
            );
        }
    }
}

#[gpui_kit::test]
async fn the_stage_a_job_is_at_has_a_border_that_shows_whatever_the_stage(cx: &mut TestAppContext) {
    let _app = TestApp::new(cx).await;
    cx.update(|cx| {
        for stage in JobStage::ALL_CASES {
            assert!(active_border_color(stage, cx).a > 0., "{stage:?}");
        }
        let primary = cx.theme().foreground;
        assert_eq!(
            active_border_color(JobStage::Withdrawn, cx),
            primary,
            "not a gray too faint to see"
        );
    });
}

#[gpui_kit::test]
async fn a_job_that_was_applied_to_moves_through_its_stages(cx: &mut TestAppContext) {
    in_own_process!();
    let applied = json!({"mark": "applied", "stage": "interview", "furthest_stage": "interview"});
    let d = Detail::new(&[posted(&applied)], cx).await;
    d.says(&["Stage"], cx);
    let active = d.act(cx, |window, _| {
        use gpui_kit::test::TestWindowExt as _;
        JobStage::ALL_CASES.map(|s| {
            window
                .find(gpui_kit::ElementId::from(SharedString::from(format!(
                    "jobs.stage.{}",
                    s.raw_value()
                ))))
                .selected()
        })
    });
    let want = JobStage::ALL_CASES.map(|s| Some(s == JobStage::Interview));
    assert_eq!(active, want);

    d.list
        .set_write_reply(A, &json!({"mark": "applied", "stage": "offer"}));
    d.click("jobs.stage.offer", cx);
    d.until("the stage to be written", cx, |_| {
        !d.list.calls_to("jobs mark").is_empty()
    })
    .await;
    assert!(
        d.list.calls_to("jobs mark")[0].contains("offer"),
        "{:?}",
        d.list.calls_to("jobs mark")
    );
}

#[gpui_kit::test]
async fn a_stage_that_was_not_written_says_so_and_stays_as_it_was(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({"mark": "applied"}))], cx).await;
    d.click("jobs.stage.screening", cx);
    let jobs = d.app.models.jobs.clone();
    d.until("the failure", cx, |cx| {
        jobs.read(cx).action_error().is_some()
    })
    .await;
    assert!(
        jobs.read_with(cx, |m, _| m.selected().unwrap().stage())
            .is_none()
    );
}

#[gpui_kit::test]
async fn a_job_that_was_not_applied_to_has_no_stage(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    assert!(!d.shows("jobs.stage.screening", cx));
    d.never_says(&["Stage"], cx);
}
