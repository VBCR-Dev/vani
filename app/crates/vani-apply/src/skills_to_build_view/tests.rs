//! Ports `JobsGapsPanelTests.swift`: what the card says for each state of `vani jobs gaps`, and that clicking an
//! example role selects it without touching the list.

use gpui_kit::base::test_support::texts;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use serde_json::{Value, json};

use super::*;
use crate::jobs_fixture::{JobsFixture, eventually, script, standard_order};
use crate::test_app::{TestApp, act, alone_with_a11y_tree, until_shown};

struct Card {
    app: TestApp,
    list: JobsFixture,
    window: AnyWindowHandle,
}

impl Card {
    async fn new(gaps: Option<&Value>, cx: &mut TestAppContext) -> Self {
        let app = TestApp::new(cx).await;
        let list = JobsFixture::new();
        if let Some(gaps) = gaps {
            list.write("gaps.json", gaps);
        }
        script(
            &app.path("vani"),
            &format!("#!/bin/sh\nexec '{}' \"$@\"\n", list.vani().display()),
        );
        let jobs = app.models.jobs.clone();
        jobs.update(cx, |m, cx| m.refresh(false, cx)).await;
        let (window, _) = app
            .window((900., 600.), cx, |window, cx| {
                cx.new(|cx| SkillsToBuildCard::new(window, cx))
            })
            .await;
        jobs.update(cx, |m, cx| m.set_show_insights(true, cx));
        eventually(cx, "the gaps", |cx| {
            let m = jobs.read(cx);
            m.gaps().is_some() || m.gaps_error().is_some()
        })
        .await;
        act(window, cx, |_, _| {});
        Self { app, list, window }
    }

    fn texts(&self, cx: &mut TestAppContext) -> Vec<String> {
        act(self.window, cx, |window, _| {
            texts(window).iter().map(|t| t.text().to_owned()).collect()
        })
    }

    #[track_caller]
    fn says(&self, start: &str, cx: &mut TestAppContext) -> String {
        let texts = self.texts(cx);
        texts
            .iter()
            .find(|t| t.starts_with(start))
            .unwrap_or_else(|| panic!("{start:?} is not among {texts:#?}"))
            .clone()
    }
}

#[gpui_kit::test]
async fn it_lists_the_gaps_and_an_example_selects_its_role_without_touching_the_list(
    cx: &mut TestAppContext,
) {
    if !alone_with_a11y_tree(
        "skills_to_build_view::tests::it_lists_the_gaps_and_an_example_selects_its_role_without_touching_the_list",
    ) {
        return;
    }
    let c = Card::new(None, cx).await;
    assert_eq!(c.says("Showing", cx), "Showing 2 of 3");
    let label = |id, cx: &mut TestAppContext| {
        act(c.window, cx, |window, _| {
            window.find(id).label().unwrap_or_default().to_owned()
        })
    };
    let kubernetes = label("skills-to-build.gap.Kubernetes", cx);
    assert!(kubernetes.starts_with("Kubernetes, infra,"), "{kubernetes}");
    assert!(
        kubernetes.contains("Found missing by DevPrism"),
        "{kubernetes}"
    );
    let terraform = label("skills-to-build.gap.Terraform", cx);
    assert!(terraform.starts_with("Terraform, infra,"), "{terraform}");
    assert!(
        terraform.contains("Not named by your target summary"),
        "{terraform}"
    );
    const GAMMA: &str = "skills-to-build.role.Kubernetes.fx:gamma:3";
    act(c.window, cx, |window, _| {
        assert!(
            window.try_find(GAMMA).is_none(),
            "folded until the skill is opened"
        )
    });

    let lists = c.list.calls_to("jobs list").len();
    act(c.window, cx, |window, cx| {
        window.click("skills-to-build.gap.Kubernetes", cx)
    });
    until_shown(c.window, GAMMA, cx).await;
    assert_eq!(
        label(GAMMA, cx),
        "Open Site Reliability Engineer at Gamma Works"
    );
    act(c.window, cx, |window, cx| window.click(GAMMA, cx));
    c.app.models.jobs.read_with(cx, |m, _| {
        assert_eq!(m.selection(), Some("fx:gamma:3"));
        let keys: Vec<_> = m.jobs().iter().map(|j| j.key.as_str()).collect();
        assert_eq!(keys, standard_order(), "the list keeps its order");
    });
    act(c.window, cx, |window, _| {
        assert_eq!(window.find(GAMMA).selected(), Some(true))
    });
    assert_eq!(
        c.list.calls_to("jobs list").len(),
        lists,
        "selecting re-lists nothing"
    );
    assert_eq!(
        c.list.calls_to("jobs gaps"),
        ["jobs gaps --json --view new"]
    );
    act(c.window, cx, |window, cx| {
        window.click("skills-to-build.gap.Kubernetes", cx)
    });
    act(c.window, cx, |window, _| {
        assert!(window.try_find(GAMMA).is_none(), "and folds again")
    });
}

#[gpui_kit::test]
async fn nothing_judged_says_so_and_never_no_gaps(cx: &mut TestAppContext) {
    let gaps = json!({"view": "new", "roles": 4, "with_missing": 0, "target_known": false, "total_gaps": 0,
        "gaps": [], "insight": {"target": false, "warning": "the target summary was not read"}});
    let c = Card::new(Some(&gaps), cx).await;
    assert!(
        !c.says("No gaps could be judged", cx)
            .to_lowercase()
            .contains("no gaps found")
    );
    c.says("the target summary was not read", cx);
    c.says("Only DevPrism gaps were counted", cx);
}

#[gpui_kit::test]
async fn no_gaps_found_is_said_only_when_judged(cx: &mut TestAppContext) {
    let gaps = json!({"view": "new", "roles": 4, "with_missing": 1, "target_known": true, "total_gaps": 0,
        "gaps": [], "insight": {"target": true}});
    let c = Card::new(Some(&gaps), cx).await;
    assert_eq!(c.says("No gaps found", cx), "No gaps found.");
}

#[gpui_kit::test]
async fn a_failed_call_shows_the_error_and_leaves_the_list_alone(cx: &mut TestAppContext) {
    let c = Card::new(
        Some(&json!({"error": "jobs gaps: the ledger is locked"})),
        cx,
    )
    .await;
    let texts = c.texts(cx);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("the ledger is locked") || t.contains("without a reply")),
        "{texts:?}"
    );
    c.app
        .models
        .jobs
        .read_with(cx, |m, _| assert_eq!(m.jobs().len(), 4));
}
