//! The selection's pane, banner and confirmation over the Jobs fixture and a fake `vani jobs retriage --batch`. Swift
//! has no tests of these views; the flow itself is tested in `retriage_batch_model`.

use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};

use super::*;
use crate::jobs_fixture::*;
use crate::test_app::{TestApp, act, shows, until_shown};

const C: &str = "fx:beta:2";
const PLAN: &str = r#"{"batch":true,"dry_run":true,"model":"claude-sonnet-5-5",
 "items":[{"key":"fx:alpha:1"},{"key":"fx:beta:2","read":"current"}],
 "estimate":{"input_tokens":2200,"typical_usd":0.008,"max_usd":0.03,"daily_cap_usd":30,"spent_usd":1,"remaining_usd":29,"cap_reached":false,"postings":2,"fit_at_max":2},
 "estimate_unread":{"input_tokens":1100,"typical_usd":0.004,"max_usd":0.015,"daily_cap_usd":30,"spent_usd":1,"remaining_usd":29,"cap_reached":false,"postings":1,"fit_at_max":1}}"#;
const RUN: [&str; 4] = [
    r#"{"event":"start","total":2}"#,
    r#"{"event":"item","key":"fx:alpha:1","result":{"key":"fx:alpha:1","model":"claude-sonnet-5-5","status":"scored","before":{"slots":{"role_fit":{"value":"adjacent"}},"relevance":50},"after":{"slots":{"role_fit":{"value":"strong_fit","backend":"manual"}},"relevance":60},"cost":{"usd":0.004}}}"#,
    r#"{"event":"item","key":"fx:beta:2","error":"the model gave no reading","code":"provider"}"#,
    r#"{"event":"done","summary":{"kept":1,"failed":1,"not_asked":0,"skipped":0,"changed":1,"usd":0.004}}"#,
];

/// What the Jobs pane does with these views: the banner over the selection's pane, and the confirmation.
struct Host {
    banner: Entity<RetriageBatchBanner>,
    pane: Entity<SelectionPane>,
    _confirmation: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(self.banner.clone())
            .child(div().flex_1().min_h_0().child(self.pane.clone()))
    }
}

struct Open {
    app: TestApp,
    batch: FakeVani,
    _list: JobsFixture,
    window: AnyWindowHandle,
}

impl Open {
    /// The pane with Alpha's and Beta's roles selected.
    async fn new(plan: &str, cx: &mut TestAppContext) -> Self {
        let list = JobsFixture::new();
        let batch = FakeVani::new(
            r#"
case " $* " in
*" --dry-run "*) cat "$d/plan.json"; [ -f "$d/refuse" ] && exit 1; exit 0 ;;
esac
cat "$d/first"
if [ -f "$d/wait" ]; then i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
cat "$d/rest"
exit 0
"#,
        );
        batch.put("plan.json", plan);
        batch.put("first", &format!("{}\n", RUN[..2].join("\n")));
        batch.put("rest", &format!("{}\n", RUN[2..].join("\n")));
        let app = TestApp::new(cx).await;
        script(
            &app.path("vani"),
            &format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n\"jobs retriage\") exec '{}' \"$@\" ;;\nesac\nexec '{}' \"$@\"\n",
                batch.vani().display(),
                list.vani().display()
            ),
        );
        let jobs = app.models.jobs.clone();
        let listed = jobs.update(cx, |jobs, cx| jobs.refresh(false, cx));
        listed.await;
        let (window, _) = app
            .window((900., 900.), cx, |window, cx| {
                cx.new(|cx| Host {
                    banner: cx.new(|cx| RetriageBatchBanner::new(window, cx)),
                    pane: cx.new(|cx| SelectionPane::new(window, cx)),
                    _confirmation: RetriageBatchConfirmSheet::present(window, cx),
                })
            })
            .await;
        let open = Self {
            app,
            batch,
            _list: list,
            window,
        };
        open.select(&[A, C], cx);
        open
    }

    fn select(&self, keys: &[&str], cx: &mut TestAppContext) {
        let keys = keys.iter().map(|k| (*k).to_owned()).collect();
        self.app
            .models
            .jobs
            .update(cx, |jobs, cx| jobs.set_selected_keys(keys, cx));
        act(self.window, cx, |_, _| ());
    }

    fn selected(&self, cx: &TestAppContext) -> Vec<String> {
        self.app
            .models
            .jobs
            .read_with(cx, |jobs, _| jobs.selected_keys().iter().cloned().collect())
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    fn phase(&self, cx: &TestAppContext) -> RetriageBatchModelPhase {
        self.app
            .models
            .jobs
            .read_with(cx, |jobs, cx| jobs.batch.read(cx).phase().clone())
    }

    async fn until(
        &self,
        what: &str,
        done: fn(&RetriageBatchModelPhase) -> bool,
        cx: &mut TestAppContext,
    ) {
        let jobs = self.app.models.jobs.clone();
        eventually(cx, what, |cx| done(jobs.read(cx).batch.read(cx).phase())).await;
        act(self.window, cx, |_, _| ());
    }

    fn paid_calls(&self) -> Vec<String> {
        self.batch
            .calls()
            .into_iter()
            .filter(|c| !c.contains("--dry-run"))
            .collect()
    }
}

fn said(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    act(window, cx, |window, _| {
        // Buttons and headings are read by their name, other text as it is drawn.
        let named = snapshots(window)
            .into_iter()
            .filter(|e| e.visible())
            .filter_map(|e| e.label().map(str::to_owned));
        let drawn = texts(window)
            .into_iter()
            .filter(|t| t.visible())
            .map(|t| t.text().to_owned());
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

#[gpui_kit::test]
async fn the_pane_says_what_is_selected_and_opens_one_role_or_none(cx: &mut TestAppContext) {
    let open = Open::new(PLAN, cx).await;
    has(
        &said(open.window, cx),
        &[
            "2 roles selected",
            "Manual re-triage",
            "manual: you confirm the cost first",
            "Re-triage 2 roles…",
            "nothing is spent until you confirm",
            retriage::RULE_SEVEN,
            "Selected roles",
            "Platform Engineer",
            "Alpha Labs",
            "Data Engineer",
            "Beta Systems",
        ],
    );
    open.click("selection.role.fx:beta:2", cx);
    assert_eq!(open.selected(cx), [C]);
    open.select(&[A, C], cx);
    open.click("selection.clear", cx);
    assert!(open.selected(cx).is_empty());
    // Nothing selected is no error, and nothing to press.
    has(&said(open.window, cx), &["Selected roles"]);
    act(open.window, cx, |window, _| {
        assert_eq!(window.find("batch.start").disabled(), Some(true))
    });
}

#[gpui_kit::test]
async fn the_cost_is_confirmed_before_anything_is_asked(cx: &mut TestAppContext) {
    let open = Open::new(PLAN, cx).await;
    open.batch.put("wait", "");
    open.click("batch.start", cx);
    until_shown(open.window, "batch.confirm", cx).await;
    assert!(open.paid_calls().is_empty());
    let sheet = said(open.window, cx);
    has(
        &sheet,
        &[
            "Ask claude-sonnet-5-5",
            "Read them again",
            "This spends from the same daily cap as drafts",
        ],
    );
    has(&sheet, &["about 1 role", "They are left out."]);
    open.click("batch.readAgain", cx);
    has(
        &said(open.window, cx),
        &["about 2 roles", "Asking again replaces their readings."],
    );
    open.click("batch.confirm", cx);
    open.until(
        "the run",
        |p| matches!(p, RetriageBatchModelPhase::Running { .. }),
        cx,
    )
    .await;
    eventually(cx, "the first reading", |cx| {
        cx.global::<AppModels>().jobs.read(cx).batch.read(cx).kept() == 1
    })
    .await;
    has(
        &said(open.window, cx),
        &[
            "The list re-sorts when the batch ends",
            "1 of ",
            "Fit changed",
            "Stop",
        ],
    );

    open.batch.put("go", "");
    open.until(
        "the end",
        |p| matches!(p, RetriageBatchModelPhase::Finished(_)),
        cx,
    )
    .await;
    eventually(cx, "the sheet to close", |cx| {
        !cx.global::<AppModels>()
            .jobs
            .read(cx)
            .batch
            .read(cx)
            .is_busy()
    })
    .await;
    has(
        &said(open.window, cx),
        &["Select 1 Changed", "Retry 1…", "Done"],
    );
    open.click("batch.selectChanged", cx);
    assert_eq!(open.selected(cx), [A]);
    open.click("batch.done", cx);
    assert_eq!(open.phase(cx), RetriageBatchModelPhase::Idle);
    assert!(!shows(open.window, "batch.banner", cx) && !shows(open.window, "batch.done", cx));
}

#[gpui_kit::test]
async fn enter_asks_and_cancel_and_escape_ask_nothing(cx: &mut TestAppContext) {
    let open = Open::new(PLAN, cx).await;
    let start = |cx: &mut TestAppContext| {
        act(open.window, cx, |window, cx| {
            window.press(&RETRIAGE_KEYS.replace("secondary", SECONDARY), cx)
        });
    };
    start(cx);
    until_shown(open.window, "batch.confirm", cx).await;
    open.click("batch.sheetCancel", cx);
    assert_eq!(open.phase(cx), RetriageBatchModelPhase::Idle);
    act(open.window, cx, |_, cx| {
        crate::window_key_monitor::key_released(cx)
    });
    start(cx);
    open.until(
        "the second estimate",
        |p| matches!(p, RetriageBatchModelPhase::Confirming(_)),
        cx,
    )
    .await;
    act(open.window, cx, |window, cx| window.press("escape", cx));
    assert_eq!(open.phase(cx), RetriageBatchModelPhase::Idle);
    assert!(
        open.paid_calls().is_empty(),
        "nothing was asked: {:?}",
        open.batch.calls()
    );
    act(open.window, cx, |_, cx| {
        crate::window_key_monitor::key_released(cx)
    });
    start(cx);
    open.until(
        "the third estimate",
        |p| matches!(p, RetriageBatchModelPhase::Confirming(_)),
        cx,
    )
    .await;
    act(open.window, cx, |window, cx| window.press("enter", cx));
    open.until(
        "the end",
        |p| matches!(p, RetriageBatchModelPhase::Finished(_)),
        cx,
    )
    .await;
    assert_eq!(open.paid_calls().len(), 1);
}

#[cfg(target_os = "macos")]
const SECONDARY: &str = "cmd";
#[cfg(not(target_os = "macos"))]
const SECONDARY: &str = "ctrl";

#[gpui_kit::test]
async fn one_selected_role_leaves_the_shortcut_to_its_own_pane(cx: &mut TestAppContext) {
    let open = Open::new(PLAN, cx).await;
    open.select(&[A], cx);
    act(open.window, cx, |window, cx| {
        window.press(&RETRIAGE_KEYS.replace("secondary", SECONDARY), cx)
    });
    pause(cx, 100).await;
    assert_eq!(open.phase(cx), RetriageBatchModelPhase::Idle);
    assert!(open.batch.calls().is_empty());
}

#[gpui_kit::test]
async fn an_estimate_that_fails_says_why_and_is_dismissed(cx: &mut TestAppContext) {
    let open = Open::new(
        r#"{"error":"the ledger could not be read","code":"runtime"}"#,
        cx,
    )
    .await;
    open.batch.put("refuse", "");
    open.click("batch.start", cx);
    open.until(
        "the failure",
        |p| matches!(p, RetriageBatchModelPhase::Failed(_)),
        cx,
    )
    .await;
    has(
        &said(open.window, cx),
        &["the ledger could not be read", "Dismiss"],
    );
    assert!(!shows(open.window, "batch.confirm", cx));
    open.click("batch.dismiss", cx);
    assert_eq!(open.phase(cx), RetriageBatchModelPhase::Idle);
}

#[gpui_kit::test]
async fn a_cap_that_is_spent_blocks_the_question(cx: &mut TestAppContext) {
    let plan = PLAN
        .replace("\"cap_reached\":false", "\"cap_reached\":true")
        .replace("\"remaining_usd\":29", "\"remaining_usd\":0");
    let open = Open::new(&plan, cx).await;
    open.click("batch.start", cx);
    until_shown(open.window, "batch.blocked", cx).await;
    act(open.window, cx, |window, cx| {
        assert_eq!(window.find("batch.confirm").disabled(), Some(true));
        window.press("enter", cx);
    });
    pause(cx, 100).await;
    assert!(open.paid_calls().is_empty(), "{:?}", open.batch.calls());
}

struct MenuHost(Entity<PopupMenu>);

impl Render for MenuHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

#[gpui_kit::test]
async fn the_menu_over_several_rows_copies_and_exports_them(cx: &mut TestAppContext) {
    let open = Open::new(PLAN, cx).await;
    let mut picked = open
        .app
        .models
        .jobs
        .read_with(cx, |jobs, _| jobs.selected_jobs());
    picked[0].url = Some("https://example.com/a".into());
    picked[1].url = Some("javascript:alert(1)".into());
    let exported = Rc::new(RefCell::new(Vec::new()));
    let to = exported.clone();
    let (window, _) = open
        .app
        .window((400., 400.), cx, move |window, cx| {
            let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
                selection_menu(
                    menu,
                    picked,
                    move |scope, _, _| to.borrow_mut().push(scope),
                    cx,
                )
            });
            cx.new(|_| MenuHost(menu))
        })
        .await;
    act(window, cx, |_, _| ());
    has(
        &said(window, cx),
        &[
            "Re-triage 2 roles…",
            "Copy 2 Titles",
            "Copy 1 Links",
            "Export 2 to Excel…",
        ],
    );
    let press = |label: &'static str, cx: &mut TestAppContext| {
        act(window, cx, |window, cx| {
            let position = snapshots(window)
                .into_iter()
                .find(|e| e.label() == Some(label))
                .unwrap()
                .bounds()
                .center();
            let button = gpui_kit::MouseButton::Left;
            let down = gpui_kit::MouseDownEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            let up = gpui_kit::MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
        });
    };
    press("Copy 2 Titles", cx);
    let copied = |cx: &TestAppContext| {
        cx.read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default()
    };
    assert_eq!(
        copied(cx),
        "Platform Engineer · Alpha Labs\nData Engineer · Beta Systems"
    );
    press("Export 2 to Excel…", cx);
    assert_eq!(
        *exported.borrow(),
        [JobsExportScope::Keys(vec![A.into(), C.into()])]
    );
}
