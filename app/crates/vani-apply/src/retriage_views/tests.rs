//! The Manual re-triage card and its confirmation, in the detail pane over a fake `vani jobs retriage`.

use gpui_kit::TestAppContext;
use serde_json::{Value, json};

use super::*;
use crate::job_detail::fixture::{Detail, in_own_process, posted};

fn dry() -> Value {
    json!({"key": "fx:alpha:1", "dry_run": true, "model": "claude-sonnet-5-5", "estimate": {"input_tokens": 1800,
        "typical_usd": 0.0053, "max_usd": 0.0164, "daily_cap_usd": 20, "spent_usd": 1.25, "remaining_usd": 18.75,
        "cap_reached": false}})
}

fn read() -> Value {
    json!({"key": "fx:alpha:1", "model": "claude-sonnet-5-5", "status": "scored",
        "before": {"slots": {"role_fit": {"value": "adjacent"}}, "relevance": 71.2, "priority": 55.1},
        "after": {"slots": {"role_fit": {"value": "strong_fit", "backend": "manual"},
            "work_mode": {"value": "remote", "backend": "manual"}}, "relevance": 74.0, "priority": 60.2,
            "at": "2026-10-24T10:00:00Z"},
        "cost": {"input_tokens": 1790, "output_tokens": 212, "usd": 0.0072}})
}

fn stored(current: bool) -> Value {
    json!({"manual_triage": {"slots": {"role_fit": "strong_fit", "work_mode": "remote"}, "model": "claude-sonnet-5-5",
        "at": "2026-10-24T10:00:00Z", "current": current}})
}

fn paid_calls(d: &Detail) -> usize {
    d.other
        .calls_to("jobs retriage")
        .iter()
        .filter(|c| !c.contains("--dry-run"))
        .count()
}

#[gpui_kit::test]
async fn it_shows_the_cost_first_and_nothing_is_spent_when_it_is_closed(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.other.write("retriage-dry.json", &dry());
    d.says(
        &[
            "Manual re-triage",
            "manual: you confirm the cost first",
            "Re-triage posting",
        ],
        cx,
    );
    d.click("retriage.start", cx);
    let model = d.app.models.jobs.read_with(cx, |m, _| m.retriage.clone());
    d.until("the confirmation", cx, |cx| {
        matches!(
            model.read(cx).phase(),
            RetriageModelPhase::Confirming { .. }
        )
    })
    .await;
    assert!(d.shows("retriage.sheet", cx));
    let texts = d.texts(cx).join("\n");
    assert!(
        texts.contains("at most $0.016"),
        "the most it may cost: {texts}"
    );
    d.says(
        &[
            "Waiting for your confirmation…",
            "Nothing is spent until you confirm.",
        ],
        cx,
    );
    d.press("escape", cx);
    d.until_gone("retriage.sheet", cx).await;
    assert_eq!(
        model.read_with(cx, |m, _| m.phase().clone()),
        RetriageModelPhase::Idle
    );
    assert_eq!(paid_calls(&d), 0);
}

#[gpui_kit::test]
async fn confirming_with_enter_asks_once_and_compares_the_readings(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.other.write("retriage-dry.json", &dry());
    d.other.write("retriage.json", &read());
    d.press(RETRIAGE_SHORTCUT, cx);
    let model = d.app.models.jobs.read_with(cx, |m, _| m.retriage.clone());
    d.until("the confirmation", cx, |cx| {
        matches!(
            model.read(cx).phase(),
            RetriageModelPhase::Confirming { .. }
        )
    })
    .await;
    d.press("enter", cx);
    d.until("the reading", cx, |cx| {
        matches!(model.read(cx).phase(), RetriageModelPhase::Succeeded { .. })
    })
    .await;
    assert_eq!(paid_calls(&d), 1);
    d.until_gone("retriage.sheet", cx).await;
    assert!(d.shows("retriage.result", cx));
    let texts = d.texts(cx).join("\n");
    assert!(texts.contains("71") && texts.contains("74"), "{texts}");
    d.click("retriage.done", cx);
    assert!(!d.shows("retriage.result", cx));
}

#[gpui_kit::test]
async fn a_run_that_failed_says_why_and_can_be_put_away(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    d.other.write(
        "retriage-dry.json",
        &json!({"error": "the ledger is locked", "code": "locked"}),
    );
    d.other.put("retriage-dry.fail", "");
    d.click("retriage.start", cx);
    d.until_says("the ledger is locked", cx).await;
    assert!(!d.shows("retriage.sheet", cx));
    d.click("feedback.inlineErrorDismiss", cx);
    d.never_says(&["the ledger is locked"], cx);
    assert!(!d.is_disabled("retriage.start", cx));
}

#[gpui_kit::test]
async fn a_spent_daily_cap_cannot_be_confirmed_by_the_button_or_by_enter(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&json!({}))], cx).await;
    let mut capped = dry();
    capped["estimate"]["cap_reached"] = json!(true);
    capped["estimate"]["remaining_usd"] = json!(0);
    d.other.write("retriage-dry.json", &capped);
    d.click("retriage.start", cx);
    let model = d.app.models.jobs.read_with(cx, |m, _| m.retriage.clone());
    d.until("the confirmation", cx, |cx| {
        matches!(
            model.read(cx).phase(),
            RetriageModelPhase::Confirming { .. }
        )
    })
    .await;
    assert!(d.is_disabled("retriage.confirm", cx));
    d.press("enter", cx);
    assert!(matches!(
        model.read_with(cx, |m, _| m.phase().clone()),
        RetriageModelPhase::Confirming { .. }
    ));
    assert_eq!(paid_calls(&d), 0);
}

#[gpui_kit::test]
async fn a_stored_reading_is_cleared_only_after_the_question(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&stored(false))], cx).await;
    d.other.write(
        "clear.json",
        &json!({"key": "fx:alpha:1", "cleared": true, "had_manual": true, "relevance": 71.2, "priority": 55.1}),
    );
    assert!(d.shows("retriage.stored", cx));
    d.says(
        &[
            "This reading is out of date. Ranking ignores it.",
            "Re-run manual triage",
        ],
        cx,
    );
    d.click("retriage.clear", cx);
    d.says(&["Clear manual reading?", "Clear Reading"], cx);
    d.click("feedback.confirmCancel", cx);
    assert!(d.other.calls_to("jobs retriage").is_empty());
    d.click("retriage.clear", cx);
    d.click("feedback.confirm", cx);
    d.until_says("The manual reading was cleared.", cx).await;
    d.says(&["Nothing was spent."], cx);
    assert_eq!(d.other.calls_to("jobs retriage").len(), 1);
}

#[gpui_kit::test]
async fn a_reading_that_ranking_uses_is_not_called_old(cx: &mut TestAppContext) {
    in_own_process!();
    let d = Detail::new(&[posted(&stored(true))], cx).await;
    assert!(d.shows("retriage.stored", cx));
    d.never_says(&["out of date"], cx);
}
