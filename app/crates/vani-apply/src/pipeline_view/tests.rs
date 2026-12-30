//! The Pipeline pane over a fake `vani`, and the view parts of AccessibleStatusPrimitivesTests (spend) and
//! PipelineCopyTests (the button, the clipboard). What a run does after it starts is in `pipeline_model`'s tests.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, TestAppContext};
use serde_json::{Value, json};

use super::*;
use crate::jobs_fixture::{eventually, script};
use crate::pipeline_board_view::tests::{there, until_there, words};
use crate::test_app::{TestApp, act};
use crate::window_key_monitor::key_released;

/// With NAME.fail the call NAME fails.
const VANI: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/calls.log"
fails() { [ -f "$d/$1.fail" ] && { echo "{\"error\":\"$2\"}"; exit 1; }; }
case "$*" in
status*) fails status 'the ledger is **locked**'; cat "$d/status.json" ;;
"runs failures"*) fails report 'no run has failed'; cat "$d/report.json" ;;
"watchlist list"*) fails watchlist 'config unreadable'; cat "$d/watchlist.json" ;;
run-request*) now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  sed "s/\"run_request\":null/\"run_request\":{\"ok\":true,\"pending\":true,\"requested_at\":\"$now\",\"claimed\":false}/" "$d/status.json" > "$d/status.new" && mv "$d/status.new" "$d/status.json"
  printf '{"requested_at":"%s","options":{},"daemon_pid":4242}\n' "$now" ;;
*) exit 2 ;;
esac
"#;

const BOARDS: &str = r#"[
 {"ats":"gh","token":"acme","company":"Acme Corp"},{"ats":"GH","token":"ACME","company":"Acme again"},
 {"ats":"lv","token":"bramble","company":"Bramble"},{"ats":"ab","token":"quill"}]"#;

/// A finished run with something in every section, and a daemon that keeps the schedule.
fn status() -> Value {
    json!({
        "version": 1, "generated_at": "2026-12-27T12:00:00Z", "state_dir": "/nowhere",
        "config": {"ok": true, "boards": 11},
        "ledger": {"ok": true, "exists": true, "path": "/l", "total": 12, "by_status": {"live": 5, "digested": 7}, "torn": true},
        "last_run": {
            "ok": true, "state": "failed", "trigger": "manual", "options": {"advance": 9},
            "started_at": "2026-12-27T08:30:00Z", "finished_at": "2026-12-27T08:33:00Z", "duration_sec": 170.4,
            "stage": "digest", "error": "disk **full**", "postings_before": 40, "postings_after": 52,
            "advance": {"eligible": 9, "limit": 9, "attempted": 9, "unread": 0, "failed": 0, "deferred": 0},
            "backend_errors": {"causes": [{"backend": "anthropic", "count": 2, "example": "HTTP 529 <b>overloaded</b>"}]},
            "log_dropped": 3
        },
        "schedule": {"ok": true, "daily_at": "08:30", "timezone": "UTC", "next_run": "2026-12-28T08:30:00Z"},
        "backends": {"ok": true, "day": "2026-12-27", "items": [
            {"ok": true, "name": "gemini", "kind": "openrouter", "cap_usd": 5.0, "spent_usd": 5.0, "remaining_usd": 0.0, "exhausted": true},
            {"ok": true, "name": "anthropic", "kind": "llm", "cap_usd": 0.25, "spent_usd": 0.0612, "remaining_usd": 0.1888},
            {"ok": false, "name": "other", "kind": "llm", "cap_usd": 1.0, "reason": "budget file is corrupt"}]},
        "decide": {"ok": true, "shadow": "", "local_configured": true, "local_mode": "server", "lappi_configured": false},
        "daemon": {"ok": true, "running": true, "pid": 4242},
        "run_request": null
    })
}

struct Pane {
    app: TestApp,
    window: AnyWindowHandle,
}

impl Pane {
    /// Opens the pane high enough to draw all of it, with a fake whose status is this.
    async fn open(status: &Value, fails: &[&str], cx: &mut TestAppContext) -> Self {
        let app = TestApp::new(cx).await;
        let put = |name: &str, text: &str| std::fs::write(app.path(name), text).unwrap();
        put("status.json", &status.to_string());
        put("watchlist.json", BOARDS);
        put(
            "report.json",
            r#"{"version":1,"id":"r","has_failures":true,"text":"gh:acme failed: HTTP 500","cut_lines":0,"shortened_lines":0}"#,
        );
        fails
            .iter()
            .for_each(|what| put(&format!("{what}.fail"), ""));
        script(&app.path("vani"), VANI);
        let (window, _) = app
            .window((1000., 3000.), cx, |window, cx| {
                cx.new(|cx| PipelineView::new(window, cx))
            })
            .await;
        let pane = Self { app, window };
        pane.settled(cx).await;
        pane
    }

    /// Waits for the read that is going.
    async fn settled(&self, cx: &mut TestAppContext) {
        let pipeline = self.app.models.pipeline.clone();
        eventually(cx, "the status", |cx| {
            let pipeline = pipeline.read(cx);
            !pipeline.loading() && (pipeline.status().is_some() || pipeline.error().is_some())
        })
        .await;
        act(self.window, cx, |_, _| {});
        let error = pipeline.read_with(cx, |m, _| m.error().map(str::to_owned));
        assert!(
            error.as_ref().is_none_or(|e| e.contains("locked")),
            "{error:?}"
        );
    }

    fn mend(&self, what: &str) {
        std::fs::remove_file(self.app.path(&format!("{what}.fail"))).unwrap();
    }

    fn reads(&self, id: &str, cx: &mut TestAppContext) -> String {
        words(self.window, id, cx)
    }

    fn there(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        there(self.window, id, cx)
    }

    async fn until(&self, id: &'static str, cx: &mut TestAppContext) {
        until_there(self.window, id, cx).await;
    }

    /// Scrolls the run sheet until this is in it.
    fn scroll_to(&self, id: &'static str, cx: &mut TestAppContext) {
        let scroll = |by: f32, cx: &mut TestAppContext| {
            let by = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(by)));
            act(self.window, cx, |window, cx| {
                window.scroll("pipeline.run.body", by, cx)
            });
        };
        let whole = |cx: &mut TestAppContext| {
            act(self.window, cx, |window, _| {
                let sheet = window.find("pipeline.run.body").bounds();
                window.try_find(id).is_some_and(|e| {
                    let e = e.bounds();
                    e.top() >= sheet.top() && e.bottom() <= sheet.bottom()
                })
            })
        };
        for by in [
            1200., -90., -90., -90., -90., -90., -90., -90., -90., -90., -90., -90., -90.,
        ] {
            if whole(cx) {
                return;
            }
            scroll(by, cx);
        }
        assert!(whole(cx), "{id} is not in the sheet");
    }

    fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        let in_sheet = id.starts_with("pipeline.run.")
            && !id.contains("run.start")
            && !id.contains("run.dismiss");
        if in_sheet {
            self.scroll_to(id, cx);
        }
        act(self.window, cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        act(self.window, cx, |window, cx| {
            window.press(key, cx);
            key_released(cx);
        });
    }

    /// Waits for the run sheet to have closed, which it does over a moment.
    async fn sheet_closed(&self, cx: &mut TestAppContext) {
        let pipeline = self.app.models.pipeline.clone();
        eventually(cx, "the sheet to close", |cx| {
            pipeline.read(cx).run_sheet().is_none()
        })
        .await;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while self.there("pipeline.run.start", cx) {
            assert!(
                std::time::Instant::now() < deadline,
                "the sheet is still drawn"
            );
            crate::jobs_fixture::pause(cx, 10).await;
        }
    }

    fn off(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        act(self.window, cx, |window, _| {
            window.find(id).disabled() == Some(true)
        })
    }

    fn calls(&self, of: &str) -> Vec<String> {
        let log = std::fs::read_to_string(self.app.path("calls.log")).unwrap_or_default();
        log.lines()
            .filter(|l| l.starts_with(of))
            .map(str::to_owned)
            .collect()
    }

    /// The run sheet, with the watchlist read.
    async fn run_sheet(&self, cx: &mut TestAppContext) {
        self.click("pipeline.run_button", cx);
        self.until("pipeline.run.start", cx).await;
        let boards = self.app.path("calls.log");
        eventually(cx, "the watchlist", |_| {
            std::fs::read_to_string(&boards)
                .unwrap()
                .contains("watchlist list")
        })
        .await;
    }

    fn type_in(&self, id: &'static str, text: &str, cx: &mut TestAppContext) {
        self.click(id, cx);
        self.press(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            cx,
        );
        act(self.window, cx, |window, cx| window.input(text, cx));
    }
}

#[gpui_kit::test]
async fn every_section_reads_what_vani_reported(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    assert_eq!(
        pane.reads("pipeline.health.title", cx),
        "Pipeline needs attention"
    );
    assert!(pane.reads("pipeline.health", cx).contains("disk **full**"));
    assert_eq!(
        pane.reads("pipeline.schedule.daemon", cx),
        "A daemon is keeping the schedule (pid 4242)."
    );
    for (row, value) in [
        ("state", "State Failed"),
        ("started_by", "Started by You (Run Now or vani run-once): "),
        ("took", "Took 3 min"),
        ("ledger", "Ledger +12 postings (40 → 52)"),
        ("failed_at_digest", "Failed at digest disk **full**"),
        ("advanced", "Advanced "),
        ("backend_errors", "Backend errors "),
        (
            "anthropic__2_calls",
            "anthropic: 2 calls HTTP 529 <b>overloaded</b>",
        ),
        ("run_log", "Run log 3 line(s) dropped after the 1 MiB cap"),
        ("next_run", "Next run "),
    ] {
        let read = pane.reads(&format!("pipeline.last_run.{row}"), cx);
        assert!(read.starts_with(value), "{row}: {read}");
    }
    assert!(
        pane.reads("pipeline.last_run.next_run", cx)
            .ends_with("(daily at 08:30 UTC)")
    );
    assert!(pane.there("pipeline.doctor", cx));
    assert_eq!(
        pane.reads("pipeline.spend.title", cx),
        "Spend today (UTC 2026-12-27)"
    );
    assert_eq!(pane.reads("pipeline.ledger.postings", cx), "Postings 12");
    assert!(
        pane.reads("pipeline.ledger.note", cx)
            .starts_with("A run was writing as this was read")
    );
    assert_eq!(pane.reads("pipeline.config.boards", cx), "Boards 11");
    assert_eq!(
        pane.reads("pipeline.config.shadow_model", cx),
        "Shadow model off"
    );
    assert_eq!(
        pane.reads("pipeline.config.local_model", cx),
        "Local model unnamed, server started for each run"
    );
    assert_eq!(
        pane.reads("pipeline.config.lappi", cx),
        "Lappi not configured"
    );
    act(pane.window, cx, |window, _| {
        for id in [
            "pipeline.health.title",
            "pipeline.last_run.title",
            "pipeline.config.title",
        ] {
            assert_eq!(window.find(id).role(), Some(Role::Heading), "{id}");
        }
    });
}

/// Nothing yet is said as nothing yet, and never as zero.
#[gpui_kit::test]
async fn a_new_install_says_what_is_not_there_yet(cx: &mut TestAppContext) {
    let mut s = status();
    s["last_run"] = json!({"ok": true, "state": "none"});
    s["ledger"] = json!({"ok": true, "exists": false, "path": "/l", "total": 0, "by_status": {}});
    s["backends"] = json!({"ok": true, "day": "2026-12-27", "items": []});
    s["config"] = json!({"ok": false, "reason": "config.json is missing"});
    s["decide"] = json!({"ok": false, "reason": "no models", "local_configured": false, "lappi_configured": false});
    s["schedule"] = json!({"ok": true, "daily_at": "08:30", "timezone": "UTC", "kept": false, "unkept": {"why": "no daemon"}});
    s["daemon"] = json!({"ok": true, "running": false});
    let pane = Pane::open(&s, &[], cx).await;
    assert_eq!(
        pane.reads("pipeline.last_run.state", cx),
        "State No run recorded yet"
    );
    assert_eq!(pane.reads("pipeline.ledger.note", cx), "No ledger yet.");
    assert_eq!(
        pane.reads("pipeline.spend.note", cx),
        "No paid backend is configured."
    );
    assert_eq!(
        pane.reads("pipeline.config.config", cx),
        "Config Unknown: config.json is missing"
    );
    assert_eq!(
        pane.reads("pipeline.config.decision_models", cx),
        "Decision models Unknown: no models"
    );
    assert_eq!(
        pane.reads("pipeline.last_run.schedule", cx),
        "Schedule Not kept: no daemon is running, so the run set daily at 08:30 UTC does not happen on its own"
    );
    assert_eq!(
        pane.reads("pipeline.last_run.daemon", cx),
        "Daemon no daemon"
    );
    // There is no switch here, so none is named.
    assert!(
        !pane
            .reads("pipeline.last_run.to_keep_it", cx)
            .contains("switch")
    );
    assert!(!pane.there("pipeline.runOnSchedule", cx) && !pane.there("pipeline.copy_failures", cx));
    assert!(!pane.there("pipeline.last_run.next_run", cx) && !pane.there("pipeline.logs", cx));
}

#[gpui_kit::test]
async fn a_status_that_cannot_be_read_says_so_and_keeps_the_last_one(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &["status"], cx).await;
    assert_eq!(
        pane.reads("pipeline.error.title", cx),
        "Vani could not report its status"
    );
    assert!(
        pane.reads("pipeline.error.message", cx)
            .contains("the ledger is **locked**")
    );
    assert!(!pane.there("pipeline.error.stale", cx) && !pane.there("pipeline.health", cx));
    assert!(!pane.there("pipeline.reading", cx) && pane.off("pipeline.run_button", cx));
    pane.click("pipeline.error.copy", cx);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(
        copied.starts_with("Vani could not report its status\n") && copied.contains("locked"),
        "{copied}"
    );
    pane.mend("status");
    pane.click("pipeline.refresh", cx);
    pane.until("pipeline.health", cx).await;
    assert!(!pane.there("pipeline.error", cx));
    std::fs::write(pane.app.path("status.fail"), "").unwrap();
    pane.settled(cx).await;
    pane.press(
        if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        },
        cx,
    );
    pane.until("pipeline.error.stale", cx).await;
    assert!(pane.there("pipeline.health", cx));
}

#[gpui_kit::test]
async fn failures_are_copied_and_a_copy_that_fails_says_why(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &["report"], cx).await;
    assert_eq!(pane.reads("pipeline.copy_failures", cx), "Copy failures");
    pane.click("pipeline.copy_failures", cx);
    pane.until("pipeline.failures.dismiss", cx).await;
    assert!(
        pane.reads("pipeline.failures.error", cx)
            .contains("no run has failed")
    );
    assert_eq!(cx.read_from_clipboard(), None);
    pane.click("pipeline.failures.dismiss", cx);
    assert!(!pane.there("pipeline.failures.dismiss", cx));
    pane.mend("report");
    pane.click("pipeline.copy_failures", cx);
    let pipeline = pane.app.models.pipeline.clone();
    eventually(cx, "the copy", |cx| {
        *pipeline.read(cx).failure_copy() == PipelineModelFailureCopy::Copied
    })
    .await;
    act(pane.window, cx, |_, _| {});
    assert_eq!(pane.reads("pipeline.copy_failures", cx), "Copied");
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("gh:acme failed: HTTP 500"));
    eventually(cx, "the button's own words again", |cx| {
        *pipeline.read(cx).failure_copy() == PipelineModelFailureCopy::Idle
    })
    .await;
}

/// The Logs menu lists the files that are there, and no others.
#[gpui_kit::test]
async fn the_logs_menu_lists_the_files_there_are(cx: &mut TestAppContext) {
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(state.path().join("runs")).unwrap();
    std::fs::write(state.path().join("runs/last.json"), "{}").unwrap();
    let mut s = status();
    s["state_dir"] = json!(state.path());
    let pane = Pane::open(&s, &[], cx).await;
    pane.until("pipeline.logs", cx).await;
    pane.click("pipeline.logs", cx);
    act(pane.window, cx, |window, _| {
        use gpui_kit::test::TestQueryExt as _;
        assert!(window.try_find_by_label("Open Run Record").is_some());
        assert!(
            window
                .try_find_by_label(&format!("Show Run Record in {FILES}"))
                .is_some()
        );
        assert!(window.try_find_by_label("Open Log").is_none());
    });
}

#[gpui_kit::test]
async fn a_run_going_elsewhere_is_named_and_not_stopped_from_here(cx: &mut TestAppContext) {
    let mut s = status();
    let now = OffsetDateTime::now_utc() - Duration::from_secs(130);
    let started = now
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    s["last_run"] =
        json!({"ok": true, "state": "running", "trigger": "schedule", "started_at": started});
    let pane = Pane::open(&s, &[], cx).await;
    assert_eq!(pane.reads("pipeline.board.mark.title", cx), "Running");
    assert!(
        pane.reads("pipeline.last_run.started", cx)
            .ends_with("(2 min ago)")
    );
    assert!(pane.there("pipeline.running", cx) && pane.off("pipeline.run_button", cx));
    assert!(!pane.there("pipeline.run.stop", cx) && !pane.there("pipeline.run.show_log", cx));
    // Its key does what its button does: nothing.
    pane.press(
        if cfg!(target_os = "macos") {
            "cmd-shift-r"
        } else {
            "ctrl-shift-r"
        },
        cx,
    );
    assert!(!pane.there("pipeline.run.start", cx));
}

#[gpui_kit::test]
async fn the_run_sheet_sends_the_choices_made(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    pane.press(
        if cfg!(target_os = "macos") {
            "cmd-shift-r"
        } else {
            "ctrl-shift-r"
        },
        cx,
    );
    pane.until("pipeline.run.start", cx).await;
    assert_eq!(pane.reads("pipeline.run.title", cx), "Run the pipeline now");
    assert!(!pane.there("pipeline.run.problem", cx) && !pane.there("pipeline.run.cap", cx));
    pane.click("pipeline.run.cap_on", cx);
    pane.type_in("pipeline.run.cap", "0", cx);
    assert_eq!(
        pane.reads("pipeline.run.problem", cx),
        "Postings this run must be a number from 1 to 5,000."
    );
    assert!(pane.off("pipeline.run.start", cx));
    // Return starts nothing while there is a problem.
    pane.press("enter", cx);
    assert!(pane.there("pipeline.run.start", cx) && pane.calls("run-request").is_empty());
    pane.type_in("pipeline.run.cap", "120", cx);
    pane.click("pipeline.run.workers_on", cx);
    pane.click("pipeline.run.us_first", cx);
    pane.click("pipeline.run.digest", cx);
    assert!(
        pane.reads("pipeline.run.digest.note", cx)
            .contains("stay pending")
    );
    pane.click("pipeline.run.chosen_boards", cx);
    pane.until("pipeline.run.board_search", cx).await;
    assert_eq!(
        pane.reads("pipeline.run.problem", cx),
        "Choose at least one board, or run every board."
    );
    // The same board named twice is one row.
    assert_eq!(pane.reads("pipeline.run.chosen", cx), "0 of 3 chosen");
    pane.type_in("pipeline.run.board_search", "ACM", cx);
    pane.click("pipeline.run.choose_shown", cx);
    assert_eq!(pane.reads("pipeline.run.chosen", cx), "1 of 3 chosen");
    pane.type_in("pipeline.run.board_search", "nothing", cx);
    assert_eq!(
        pane.reads("pipeline.run.boards.no_match", cx),
        "No board matches the filter."
    );
    pane.type_in("pipeline.run.board_search", "quill", cx);
    pane.click("pipeline.run.board.ab:quill", cx);
    // Return in a field starts the run, once.
    pane.click("pipeline.run.board_search", cx);
    pane.press("enter", cx);
    eventually(cx, "the request", |_| !pane.calls("run-request").is_empty()).await;
    pane.sheet_closed(cx).await;
    let asked = pane.calls("run-request");
    assert_eq!(asked.len(), 1, "{asked:?}");
    for part in [
        "--advance 120",
        "--workers 4",
        "--us-first",
        "--no-digest",
        "gh:acme",
        "ab:quill",
    ] {
        assert!(asked[0].contains(part), "{part}: {asked:?}");
    }
    assert!(!asked[0].contains("bramble"), "{asked:?}");
    // The daemon has it now, and says so until its run shows.
    pane.until("pipeline.running", cx).await;
    eventually(cx, "the wait", |cx| {
        pane.app.models.pipeline.read(cx).waiting_for_daemon()
    })
    .await;
    act(pane.window, cx, |_, _| {});
    assert_eq!(
        pane.reads("pipeline.running.title", cx),
        "Waiting for the daemon to pick up your run"
    );
    assert!(
        pane.reads("pipeline.running.detail", cx)
            .starts_with("The daemon checks for it every few seconds")
    );
    assert!(pane.off("pipeline.run_button", cx));
}

/// Only listing sends none of the choices that are hidden with triage, and Clear takes every board back.
#[gpui_kit::test]
async fn listing_only_hides_what_it_does_not_use(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    pane.run_sheet(cx).await;
    pane.click("pipeline.run.cap_on", cx);
    pane.click("pipeline.run.chosen_boards", cx);
    pane.until("pipeline.run.choose_shown", cx).await;
    pane.click("pipeline.run.choose_shown", cx);
    assert_eq!(pane.reads("pipeline.run.chosen", cx), "3 of 3 chosen");
    pane.click("pipeline.run.clear", cx);
    assert_eq!(pane.reads("pipeline.run.chosen", cx), "0 of 3 chosen");
    pane.click("pipeline.run.every_board", cx);
    pane.click("pipeline.run.advance", cx);
    assert!(!pane.there("pipeline.run.cap_on", cx) && !pane.there("pipeline.run.us_first", cx));
    pane.click("pipeline.run.start", cx);
    eventually(cx, "the request", |_| !pane.calls("run-request").is_empty()).await;
    let asked = pane.calls("run-request").join("\n");
    assert!(
        asked.contains("--list-only") && !asked.contains("--advance"),
        "{asked}"
    );
}

#[gpui_kit::test]
async fn escape_and_cancel_start_nothing(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    for by_key in [true, false] {
        pane.run_sheet(cx).await;
        if by_key {
            pane.press("escape", cx)
        } else {
            pane.click("pipeline.run.dismiss", cx)
        }
        pane.sheet_closed(cx).await;
    }
    assert!(pane.calls("run-request").is_empty() && pane.calls("run-once").is_empty());
}

/// A watchlist nobody could read is an error with a retry; an empty one leads to the setup.
#[gpui_kit::test]
async fn a_watchlist_that_fails_is_not_an_empty_one(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &["watchlist"], cx).await;
    pane.run_sheet(cx).await;
    pane.click("pipeline.run.chosen_boards", cx);
    pane.until("pipeline.run.boards.error", cx).await;
    assert_eq!(
        pane.reads("pipeline.run.problem", cx),
        "The watchlist could not be read, so boards cannot be chosen."
    );
    assert!(!pane.there("pipeline.run.boards.none", cx) && pane.off("pipeline.run.start", cx));
    pane.mend("watchlist");
    std::fs::write(pane.app.path("watchlist.json"), "null").unwrap();
    act(pane.window, cx, |window, cx| {
        use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
        let retry = window.find_by_label("Retry").bounds().center();
        window.pointer_down(retry, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(retry, gpui_kit::MouseButton::Left, cx);
    });
    pane.until("pipeline.run.setup", cx).await;
    pane.click("pipeline.run.setup", cx);
    pane.sheet_closed(cx).await;
    pane.app
        .models
        .app
        .read_with(cx, |app, _| assert!(app.show_onboarding_wizard()));
}

fn backend(spent: f64, exhausted: bool) -> PipelineStatusBackend {
    let left = 5. - spent;
    serde_json::from_value(
        json!({"ok": true, "name": "OpenAI", "kind": "llm", "cap_usd": 5.0, "spent_usd": spent,
        "remaining_usd": left, "exhausted": exhausted}),
    )
    .unwrap()
}

#[test]
fn spend_near_and_at_the_cap_is_said_in_words() {
    let of = |spent: f64| SpendCapStatus::of(&backend(spent, false));
    assert_eq!(of(3.99), SpendCapStatus::Normal);
    assert_eq!(of(3.99).badge(), None);
    let under = SpendCapStatus::accessibility_value(
        &backend(3.99, false),
        0.798,
        "$3.99 of $5.00 ($1.01 left)",
    );
    assert_eq!(under, "80%, $3.99 of $5.00 ($1.01 left)");
    assert_eq!(of(4.), SpendCapStatus::NearCap);
    assert_eq!(
        of(4.).badge(),
        Some((
            "Near cap",
            AccessibleStatusTone::Warning,
            IconName::TriangleAlert
        ))
    );
    let near = SpendCapStatus::accessibility_value(
        &backend(4., false),
        0.8,
        "$4.00 of $5.00 ($1.00 left)",
    );
    assert!(near.starts_with("Near cap, 80%"), "{near}");
    assert_eq!(of(4.95), SpendCapStatus::NearCap);
    assert_eq!(
        SpendCapStatus::of(&backend(5., true)),
        SpendCapStatus::CapReached
    );
    assert_eq!(of(7.), SpendCapStatus::CapReached);
    let full =
        SpendCapStatus::accessibility_value(&backend(5., true), 1.4, "$5.00 of $5.00: spent");
    assert!(full.starts_with("Cap reached, 100%"), "{full}");
    let unread =
        json!({"ok": false, "name": "x", "kind": "llm", "cap_usd": 5.0, "reason": "corrupt"});
    let unread: PipelineStatusBackend = serde_json::from_value(unread).unwrap();
    assert_eq!(SpendCapStatus::of(&unread), SpendCapStatus::Normal);
    assert_eq!(spend_amount(&unread), "unknown of $5.00");
    assert_eq!(usd(0.0612), "$0.061");
    assert_eq!(usd(1234.5), "$1,234.50");
}

#[gpui_kit::test]
async fn each_backend_shows_its_spend_or_why_not(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    let read = pane.reads("pipeline.spend", cx);
    for said in [
        "gemini OpenRouter Cap reached $5.00 of $5.00: spent",
        "$0.061 of $0.25 ($0.189 left)",
        "unknown of $1.00",
        "Unknown: budget file is corrupt",
    ] {
        assert!(read.contains(said), "{said}: {read}");
    }
}

#[test]
fn a_daemon_nobody_heard_from_is_not_a_running_one() {
    assert!(daemon_line(None).contains("did not say"));
    let unread = PipelineStatusDaemon {
        ok: false,
        reason: Some("x".repeat(900)),
        ..PipelineStatusDaemon::new(true)
    };
    let said = daemon_line(Some(&unread));
    assert!(
        said.starts_with("The daemon's state is unknown") && said.chars().count() < 400,
        "{said}"
    );
    assert!(
        daemon_line(Some(&PipelineStatusDaemon::new(false))).starts_with("No daemon is running")
    );
}

/// A `systemctl` that keeps what is on in a file. With `refuse` there, turning it on fails.
#[gpui_kit::test]
async fn the_schedule_switch_turns_the_agent_on_and_off(cx: &mut TestAppContext) {
    let pane = Pane::open(&status(), &[], cx).await;
    assert!(
        !pane.there("pipeline.runOnSchedule", cx),
        "no switch where the app cannot do it"
    );
    assert!(
        pane.reads("pipeline.schedule.note", cx)
            .contains("This app does not start it")
    );

    let folder = pane.app.path("");
    let at = |name: &str| folder.join(name);
    script(
        &at("systemctl"),
        "#!/bin/sh\nd=$(dirname \"$0\")\ncase \"$2\" in\n\
         is-enabled) [ -f \"$d/on\" ] && echo enabled || exit 1 ;;\n\
         enable) [ -f \"$d/refuse\" ] && { echo 'no space left' >&2; exit 1; }; touch \"$d/on\" ;;\n\
         disable) rm \"$d/on\" ;;\nesac\n",
    );
    script(&at("vani-schedule-agent"), "#!/bin/sh\n");
    let unit = vani_kit::schedule_agent::ScheduleUnit {
        systemctl: at("systemctl"),
        units: at("units"),
        helper: at("vani-schedule-agent"),
        store: folder.clone(),
    };
    let model = pane.app.models.app.clone();
    let store = model.read_with(cx, |m, _| m.store().cloned());
    let options = crate::app_model::AppModelOptions {
        auto_start_timer: false,
        vani: Some(at("vani")),
        schedule: Some(unit.clone()),
        ..Default::default()
    };
    let app = cx.update(|cx| {
        let app = cx.new(|cx| crate::app_model::AppModel::with_store(store, options, cx));
        cx.set_global(AppModels {
            app: app.clone(),
            ..cx.global::<AppModels>().clone()
        });
        app
    });
    app.update(cx, |app, cx| app.refresh_schedule(cx)).await;
    let is_on = |cx: &App| {
        app.read(cx)
            .schedule_toggle(None)
            .is_some_and(|t| t.is_on && t.is_enabled)
    };
    let (window, _) = pane
        .app
        .window((1000., 3000.), cx, |window, cx| {
            cx.new(|cx| PipelineView::new(window, cx))
        })
        .await;
    let pane = Pane { window, ..pane };
    pane.until("pipeline.runOnSchedule", cx).await;

    std::fs::write(at("refuse"), "").unwrap();
    pane.click("pipeline.runOnSchedule", cx);
    let problem = |cx: &App| {
        app.read(cx)
            .schedule_toggle(None)
            .and_then(|t| t.detail)
            .unwrap_or_default()
    };
    eventually(cx, "the refusal", |cx| {
        problem(cx).contains("no space left")
    })
    .await;
    assert!(!cx.update(|cx| is_on(cx)), "a refused switch is not on");
    std::fs::remove_file(at("refuse")).unwrap();
    pane.click("pipeline.runOnSchedule", cx);
    eventually(cx, "the switch on", |cx| is_on(cx)).await;
    assert!(unit.file().exists());
    act(pane.window, cx, |_, _| {});
    pane.click("pipeline.runOnSchedule", cx);
    eventually(cx, "the switch off", |cx| {
        !is_on(cx) && !unit.file().exists()
    })
    .await;
}

#[test]
fn long_words_and_odd_names_make_an_id() {
    assert_eq!(Row::new("", "é".repeat(500)).id("s").chars().count(), 62);
    assert_eq!(duration(89.4), "89 s");
    assert_eq!(duration(90.), "2 min");
}

#[test]
fn the_run_keys_need_their_modifiers() {
    let here = WindowKeyFocus::default();
    let held = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let press = |keys: String, focus| {
        pipeline_key(&Keystroke::parse(keys.leak()).unwrap(), focus).is_some()
    };
    assert!(press(format!("{held}-r"), here) && press(format!("{held}-shift-r"), here));
    for keys in ["r", "shift-r", "alt-r"] {
        assert!(!press(keys.to_owned(), here), "{keys}");
    }
    assert!(!press(format!("{held}-alt-r"), here) && !press(format!("{held}-s"), here));
    assert!(!press(
        format!("{held}-r"),
        WindowKeyFocus {
            sheet: true,
            ..here
        }
    ));
}
