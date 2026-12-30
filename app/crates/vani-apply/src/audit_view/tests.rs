//! The Audit pane over a fake `vani`: its cards, keys, draw options and what it says when something fails. The
//! blocked reasons are DemoActionTests' "audit" cases.

use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};

use super::*;
use crate::jobs_fixture::{eventually, script};
use crate::pipeline_board_view::tests::{there, until_there, words};
use crate::test_app::{TestApp, act};
use crate::window_key_monitor::key_released;

/// With draw.fail the draw fails, with show.fail a card does, with answer.fail an answer, with impressions.fail the
/// report of what was shown. draw.json is what is drawn.
const VANI: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls.log"
fails() { [ -f "$d/$1.fail" ] && { echo "{\"error\":\"$2\"}"; exit 1; }; }
case "$*" in
"audit answer"*) fails answer 'timed out'; echo '{"key":"k","verdict":"yes","stratum":"decile:1","p_select":0.5}' ;;
"audit --json"*) fails draw 'labels unreadable'; cat "$d/draw.json" ;;
"impressions log"*) fails impressions 'disk full'; cat > /dev/null; echo '{"logged":1}' ;;
"jobs show"*) fails show 'no such posting'
  echo "{\"key\":\"$4\",\"company\":\"Co\",\"title\":\"**Title** $4\",\"status\":\"live\",\"location\":\"Remote\"}" ;;
*) exit 2 ;;
esac
"#;

const TWO: &str = r#"{"seed":"2026-W43","blind":true,"skipped":["disagreement cells: no readings"],"picks":[{"key":"gh:a:1","stratum":"decile:1","p_select":0.5},{"key":"gh:a:2","stratum":"decile:2","p_select":0.25}]}"#;
const NONE: &str = r#"{"seed":"2026-W43","blind":true,"picks":[]}"#;

struct Pane {
    app: TestApp,
    window: AnyWindowHandle,
}

impl Pane {
    async fn open(draw: &str, fails: &[&str], cx: &mut TestAppContext) -> Self {
        let app = TestApp::new(cx).await;
        std::fs::write(app.path("draw.json"), draw).unwrap();
        fails
            .iter()
            .for_each(|what| std::fs::write(app.path(&format!("{what}.fail")), "").unwrap());
        script(&app.path("vani"), VANI);
        let (window, _) = app
            .window((820., 520.), cx, |window, cx| {
                cx.new(|cx| AuditView::new(window, cx))
            })
            .await;
        Self { app, window }
    }

    fn mend(&self, what: &str) {
        std::fs::remove_file(self.app.path(&format!("{what}.fail"))).unwrap();
    }

    async fn until(&self, id: &'static str, cx: &mut TestAppContext) {
        until_there(self.window, id, cx).await;
    }

    fn reads(&self, id: &'static str, cx: &mut TestAppContext) -> String {
        words(self.window, id, cx)
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    /// A key pressed and let go, as the main window tells it.
    fn press(&self, key: &str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| {
            window.press(key, cx);
            key_released(cx);
        });
    }

    async fn answered(&self, call: &str, cx: &mut TestAppContext) {
        let log = self.app.path("calls.log");
        eventually(cx, call, |_| {
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .contains(call)
        })
        .await;
    }

    async fn at(&self, position: &str, cx: &mut TestAppContext) {
        let audit = self.app.models.audit.clone();
        eventually(cx, position, |cx| {
            let audit = audit.read(cx);
            audit.card().is_some() && audit.session().is_some_and(|s| s.position() == position)
        })
        .await;
        act(self.window, cx, |_, _| {});
    }

    fn see<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&AuditModel) -> R) -> R {
        self.app.models.audit.read_with(cx, |m, _| f(m))
    }
}

#[gpui_kit::test]
async fn a_card_is_read_and_answered_by_key_to_the_end(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &[], cx).await;
    pane.at("1 of 2", cx).await;
    assert_eq!(pane.reads("audit.title", cx), "Weekly audit");
    assert_eq!(pane.reads("audit.seed", cx), "2026-W43");
    assert_eq!(
        pane.reads("audit.skipped.0", cx),
        "Not drawn: disagreement cells: no readings"
    );
    // Board text is shown as it is, never as Markdown.
    assert_eq!(pane.reads("audit.card.title", cx), "**Title** gh:a:1");
    assert_eq!(pane.reads("audit.card.company", cx), "Co");
    assert_eq!(pane.reads("audit.card.description", cx), "No description.");
    act(pane.window, cx, |window, _| {
        assert_eq!(window.find("audit.title").role(), Some(Role::Heading));
        assert_eq!(window.find("audit.card.title").role(), Some(Role::Heading));
    });
    // A maybe waits for its reason, and Escape takes it back.
    pane.press("m", cx);
    assert_eq!(
        pane.reads("audit.reasons.title", cx),
        "Maybe: what kept it from a yes?"
    );
    pane.press("escape", cx);
    assert!(!there(pane.window, "audit.reasons", cx));
    pane.press("m", cx);
    pane.press("2", cx);
    pane.at("2 of 2", cx).await;
    pane.answered("audit answer", cx).await;
    pane.press("y", cx);
    pane.until("audit.done.title", cx).await;
    assert_eq!(
        pane.reads("audit.done.answered", cx),
        "2 answered (draw 2026-W43)"
    );
    assert_eq!(pane.reads("audit.done.yes", cx), "Yes: 1");
    assert_eq!(pane.reads("audit.done.maybe", cx), "Maybe: 1");
    let log = std::fs::read_to_string(pane.app.path("calls.log")).unwrap();
    let answers: Vec<&str> = log
        .lines()
        .filter(|l| l.starts_with("audit answer"))
        .collect();
    assert_eq!(answers.len(), 2, "{log}");
    assert!(
        answers[0].contains("gh:a:1")
            && answers[0].contains("maybe")
            && answers[0].contains("domain"),
        "{log}"
    );
    assert!(
        answers[1].contains("gh:a:2") && answers[1].contains("yes"),
        "{log}"
    );
    pane.click("audit.start", cx);
    pane.at("1 of 2", cx).await;
}

#[gpui_kit::test]
async fn the_buttons_answer_too_and_return_gives_no_reason(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &[], cx).await;
    pane.at("1 of 2", cx).await;
    pane.click("audit.verdict.no", cx);
    pane.press("enter", cx);
    pane.at("2 of 2", cx).await;
    pane.click("audit.verdict.maybe", cx);
    // In the lowest window the card gives way, and no button is over another or off the screen.
    act(pane.window, cx, |window, _| {
        let of = |id: &'static str| window.find(id).bounds();
        assert!(of("audit.card").bottom() <= of("audit.verdicts").top());
        assert!(of("audit.verdicts").bottom() <= of("audit.reasons").top());
        assert!(of("audit.reason.cancel").bottom() <= px(520.));
    });
    pane.click("audit.reason.cancel", cx);
    assert!(!there(pane.window, "audit.reasons", cx));
    pane.click("audit.verdict.maybe", cx);
    pane.click("audit.reason.none", cx);
    pane.until("audit.done.title", cx).await;
    let log = std::fs::read_to_string(pane.app.path("calls.log")).unwrap();
    assert!(!log.contains("--reason"), "{log}");
}

#[gpui_kit::test]
async fn a_draw_that_fails_says_why_and_tries_again(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &["draw"], cx).await;
    pane.until("audit.message.title", cx).await;
    assert_eq!(
        pane.reads("audit.message.title", cx),
        "The audit could not be read"
    );
    assert!(
        pane.reads("audit.message.detail", cx)
            .contains("labels unreadable")
    );
    assert_eq!(
        pane.see(cx, verdict_blocked_reason).as_deref(),
        Some("The audit could not be read.")
    );
    pane.mend("draw");
    pane.click("audit.start", cx);
    pane.at("1 of 2", cx).await;
    assert!(there(pane.window, "audit.card", cx));
}

#[gpui_kit::test]
async fn an_empty_draw_is_not_an_error(cx: &mut TestAppContext) {
    let pane = Pane::open(NONE, &[], cx).await;
    pane.until("audit.message.title", cx).await;
    assert_eq!(pane.reads("audit.message.title", cx), "Nothing to audit");
    assert_eq!(
        pane.reads("audit.message.detail", cx),
        "Every posting in the scored and dropped pools has an answer already."
    );
    assert_eq!(pane.see(cx, draw_blocked_reason), None);
    pane.press("y", cx);
    let log = std::fs::read_to_string(pane.app.path("calls.log")).unwrap();
    assert!(!log.contains("audit answer"), "{log}");
}

/// A posting nobody could read cannot be judged, by key or button.
#[gpui_kit::test]
async fn an_unread_card_takes_no_verdict(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &["show", "impressions"], cx).await;
    pane.until("audit.card_error", cx).await;
    assert!(
        pane.reads("audit.card_error.detail", cx)
            .contains("no such posting")
    );
    act(pane.window, cx, |window, _| {
        assert!(window.find("audit.verdict.yes").disabled().unwrap())
    });
    pane.press("y", cx);
    pane.press("n", cx);
    assert!(!there(pane.window, "audit.reasons", cx));
    pane.mend("show");
    pane.click("audit.card.retry", cx);
    pane.at("1 of 2", cx).await;
    // What was shown could not be reported: said over the card, which can still be answered.
    pane.until("audit.impressions", cx).await;
    pane.mend("impressions");
    let audit = pane.app.models.audit.clone();
    act(pane.window, cx, |window, cx| {
        let retry = window
            .within("audit.impressions")
            .find_by_label("Retry")
            .bounds()
            .center();
        window.pointer_down(retry, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(retry, gpui_kit::MouseButton::Left, cx);
    });
    eventually(cx, "the report", |cx| {
        audit.read(cx).impressions_error().is_none()
    })
    .await;
    act(pane.window, cx, |_, _| {});
    assert!(!there(pane.window, "audit.impressions", cx));
}

/// Without the app's alert the pane says that an answer was not saved, and saves it on Retry.
#[gpui_kit::test]
async fn an_answer_that_was_not_saved_stays_on_its_card(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &["answer"], cx).await;
    pane.at("1 of 2", cx).await;
    pane.app.models.audit.update(cx, |m, _| m.feedback = None);
    pane.press("y", cx);
    pane.until("audit.answer_error", cx).await;
    assert_eq!(pane.reads("audit.position", cx), "1 of 2");
}

#[gpui_kit::test]
async fn the_draw_options_step_within_their_bounds(cx: &mut TestAppContext) {
    let pane = Pane::open(TWO, &[], cx).await;
    pane.at("1 of 2", cx).await;
    pane.click("audit.options.button", cx);
    pane.until("audit.options.panel", cx).await;
    assert_eq!(pane.reads("audit.options.title", cx), "Draw options");
    assert_eq!(
        pane.reads("audit.options.disagree.value", cx),
        "Disagreement picks: 5"
    );
    assert_eq!(
        pane.reads("audit.options.neighbours.value", cx),
        "Near your yeses: 3"
    );
    assert_eq!(
        pane.reads("audit.options.engineering.value", cx),
        "Engineering picks: 3"
    );
    act(pane.window, cx, |window, _| {
        assert!(window.find("audit.options.defaults").disabled().unwrap())
    });
    pane.click("audit.options.disagree.more", cx);
    assert_eq!(
        pane.reads("audit.options.disagree.value", cx),
        "Disagreement picks: 6"
    );
    for _ in 0..3 {
        pane.click("audit.options.engineering.less", cx);
    }
    act(pane.window, cx, |window, _| {
        assert!(
            window
                .find("audit.options.engineering.less")
                .disabled()
                .unwrap()
        );
        assert_ne!(
            window.find("audit.options.engineering.more").disabled(),
            Some(true)
        );
    });
    // The card's keys are not taken under the options.
    pane.press("y", cx);
    assert_eq!(pane.reads("audit.position", cx), "1 of 2");
    pane.click("audit.options.defaults", cx);
    assert_eq!(
        pane.reads("audit.options.engineering.value", cx),
        "Engineering picks: 3"
    );
    assert_eq!(
        pane.see(cx, |m| (m.disagree(), defaults_blocked_reason(m).is_some())),
        (5, true)
    );
}

#[gpui_kit::test]
async fn why_a_button_is_off_is_said_in_words(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let audit = app.models.audit.clone();
    audit.read_with(cx, |m, _| {
        assert!(defaults_blocked_reason(m).unwrap().contains("already"));
        assert!(draw_blocked_reason(m).unwrap().contains("still loading"));
        assert!(verdict_blocked_reason(m).unwrap().contains("no posting"));
    });
    std::fs::write(app.path("draw.json"), TWO).unwrap();
    script(&app.path("vani"), VANI);
    audit.update(cx, |m, cx| m.start(cx)).await;
    audit.read_with(cx, |m, _| {
        assert!(
            draw_blocked_reason(m)
                .unwrap()
                .contains("still has postings")
        )
    });
}

#[test]
fn the_keys_yield_to_text_sheets_and_modifiers() {
    let key = |text: &'static str| Keystroke::parse(text).unwrap();
    let here = WindowKeyFocus::default();
    let all = KeysTaken {
        verdicts: true,
        reasons: true,
        on_a_reason: false,
    };
    assert_eq!(
        all.action(&key("y"), here),
        Some(AuditKey::Verdict(AuditVerdict::Yes))
    );
    assert_eq!(
        all.action(&key("1"), here),
        Some(AuditKey::Reason(Some(AuditReason::ALL_CASES[0])))
    );
    assert_eq!(
        all.action(&key("enter"), here),
        Some(AuditKey::Reason(None))
    );
    // Return on a focused button is that button's.
    assert_eq!(
        KeysTaken {
            on_a_reason: true,
            ..all
        }
        .action(&key("enter"), here),
        None
    );
    for text in ["ctrl-y", "alt-1", "f1", "space", "x", "6"] {
        assert_eq!(all.action(&key(text), here), None, "{text}");
    }
    let busy = [
        WindowKeyFocus {
            text_editing: true,
            ..here
        },
        WindowKeyFocus {
            sheet: true,
            ..here
        },
    ];
    assert!(
        busy.into_iter()
            .all(|focus| all.action(&key("y"), focus).is_none())
    );
    assert_eq!(KeysTaken::default().action(&key("y"), here), None);
    assert_eq!(
        KeysTaken {
            verdicts: true,
            ..KeysTaken::default()
        }
        .action(&key("escape"), here),
        None
    );
}

#[test]
fn a_line_not_drawn_is_cut() {
    assert_eq!(
        not_drawn(&"é".repeat(900)).chars().count(),
        "Not drawn: ".len() + 300
    );
}
