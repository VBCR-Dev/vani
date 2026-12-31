//! Ports the board parts of AccessibleStatusPrimitivesTests. Its pictures are here the board opened in a window.

use std::collections::HashSet;

use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, Context, ElementId, Render, TestAppContext};
use serde_json::{Value, json};
use vani_kit::pipeline::PipelineStatusLastRun;

use super::*;
use crate::jobs_fixture::pause;
use crate::test_app::{TestApp, act};

const KINDS: [PipelineBoardSegmentKind; 5] = [
    PipelineBoardSegmentKind::Scraped,
    PipelineBoardSegmentKind::Broken,
    PipelineBoardSegmentKind::Limited,
    PipelineBoardSegmentKind::Skipped,
    PipelineBoardSegmentKind::Left,
];

#[test]
fn every_segment_kind_has_a_symbol_of_its_own() {
    let symbols: HashSet<IconName> = KINDS.into_iter().map(segment_symbol).collect();
    assert_eq!(symbols.len(), KINDS.len());
    assert_eq!(SEGMENT_DIVIDER_WIDTH, 2.);
}

/// Every symbol the kit names for a board and for the pipeline's health; one it adds later shows as a question.
#[test]
fn the_kits_symbols_all_have_an_icon() {
    let kit = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vani-kit/src/pipeline_board.rs"
    );
    let source = std::fs::read_to_string(kit).unwrap();
    let is_symbol = |s: &&str| {
        s.contains('.')
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
    };
    let mut named: Vec<&str> = source
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(is_symbol)
        .collect();
    named.push("hourglass");
    assert!(named.len() > 8, "{named:?}");
    for symbol in named.into_iter().filter(|s| *s != "questionmark.circle") {
        assert_ne!(
            symbol_icon(symbol),
            IconName::CircleQuestionMark,
            "{symbol}"
        );
    }
    assert_eq!(
        symbol_icon("a.symbol.of.a.newer.kit"),
        IconName::CircleQuestionMark
    );
}

struct Page {
    board: PipelineBoard,
    compact: bool,
    controls: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let board = PipelineBoardView::new(self.board.clone());
        let board = if self.compact { board.compact() } else { board };
        div().w_full().child(if self.controls {
            board.shows_run_controls()
        } else {
            board
        })
    }
}

fn board(run: Value) -> PipelineBoard {
    let run: PipelineStatusLastRun = serde_json::from_value(run).unwrap();
    PipelineBoard::present(&run).expect("a board")
}

async fn open(
    board: PipelineBoard,
    compact: bool,
    width: f32,
    cx: &mut TestAppContext,
) -> (TestApp, AnyWindowHandle) {
    let app = TestApp::new(cx).await;
    let page = move |_: &mut Window, cx: &mut App| {
        cx.new(|_| Page {
            board,
            compact,
            controls: false,
        })
    };
    let (window, _) = app.window((width, 1400.), cx, page).await;
    act(window, cx, |_, _| {});
    (app, window)
}

fn finished() -> Value {
    json!({"ok": true, "state": "ok", "boards": {
    "configured": 60, "read": 42, "failed": 3, "rate_limited": 2, "skipped": 5, "not_reached": 8, "listed": 120,
    "items": [
        {"ats": "gh", "token": "acme", "company": "**Acme**", "outcome": "failed", "error": "HTTP 500"},
        {"ats": "lv", "token": "bramble", "company": "Bramble", "outcome": "read", "listed": 1200}
    ]}})
}

/// Whether the element is drawn, on the screen or scrolled out of it. A label is known only by its text.
pub(crate) fn there(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> bool {
    let id = ElementId::from(SharedString::from(id.to_owned()));
    act(window, cx, |window, _| {
        window.try_find(id.clone()).is_some()
            || gpui_kit::base::test_support::texts(window)
                .iter()
                .any(|t| t.path().contains(&id))
    })
}

/// Waits until it is.
pub(crate) async fn until_there(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !there(window, id, cx) {
        if std::time::Instant::now() > deadline {
            let shown = act(window, cx, |window, _| {
                let texts = gpui_kit::base::test_support::texts(window);
                texts
                    .iter()
                    .map(|t| t.text().to_owned())
                    .collect::<Vec<_>>()
            });
            panic!("timed out waiting for {id}: {shown:?}");
        }
        pause(cx, 10).await;
    }
}

/// The words an element shows: its own label, or what is painted in it.
pub(crate) fn words(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> String {
    let id = ElementId::from(SharedString::from(id.to_owned()));
    act(window, cx, |window, _| {
        if let Some(label) = window
            .try_find(id.clone())
            .and_then(|e| e.label().map(str::to_owned))
        {
            return label;
        }
        let texts = gpui_kit::base::test_support::texts(window);
        let inside = texts
            .iter()
            .filter(|t| t.path().contains(&id))
            .map(|t| t.text());
        inside.collect::<Vec<_>>().join(" ")
    })
}

#[gpui_kit::test]
async fn a_finished_board_reads_and_filters_its_boards(cx: &mut TestAppContext) {
    let (_app, window) = open(board(finished()), false, 760., cx).await;
    assert_eq!(words(window, "pipeline.board.mark.title", cx), "Succeeded");
    assert_eq!(
        words(window, "pipeline.board.step.boards", cx),
        "Boards, done"
    );
    let outcome = words(window, "pipeline.board.outcome", cx);
    for said in ["42 scraped", "1 broken", "2 rate-limited", "5 skipped"] {
        assert!(outcome.contains(said), "{outcome}");
    }
    assert_eq!(words(window, "pipeline.board.count.listed", cx), "120");
    // A board that failed: the list opens on the problems, and its name is plain text.
    assert!(there(window, "pipeline.board.row.0-gh:acme", cx));
    assert!(!there(window, "pipeline.board.row.1-lv:bramble", cx));
    let row = words(window, "pipeline.board.row.0-gh:acme", cx);
    assert!(
        row.starts_with("**Acme** gh:acme listed Not reported"),
        "{row}"
    );
    act(window, cx, |window, cx| {
        window.click("pipeline.board.all", cx)
    });
    assert_eq!(
        words(window, "pipeline.board.row.1-lv:bramble.listed", cx),
        "1,200"
    );
    act(window, cx, |window, cx| {
        window.click("pipeline.board.problems_only", cx)
    });
    assert!(!there(window, "pipeline.board.row.1-lv:bramble", cx));
}

/// A count that was not reported never shows as 0.
#[gpui_kit::test]
async fn a_count_nobody_reported_says_so(cx: &mut TestAppContext) {
    let (_app, window) = open(board(finished()), false, 760., cx).await;
    assert_eq!(
        words(window, "pipeline.board.count.added", cx),
        "Not reported"
    );
    assert_eq!(
        words(window, "pipeline.board.row.0-gh:acme.listed", cx),
        "Not reported"
    );
}

#[gpui_kit::test]
async fn the_compact_board_leaves_the_list_out(cx: &mut TestAppContext) {
    let (_app, window) = open(board(finished()), true, 360., cx).await;
    for id in [
        "pipeline.board.mark.title",
        "pipeline.board.outcome",
        "pipeline.board.count.scraped",
    ] {
        assert!(there(window, id, cx), "{id}");
    }
    for id in [
        "pipeline.board.all",
        "pipeline.board.row.0-gh:acme",
        "pipeline.board.footer",
    ] {
        assert!(!there(window, id, cx), "{id}");
    }
    act(window, cx, |window, _| {
        for e in window.elements() {
            let right = e.bounds().right();
            assert!(right <= px(361.), "{:?} ends at {right}", e.label());
        }
    });
}

#[gpui_kit::test]
async fn a_filter_with_nothing_in_it_says_so(cx: &mut TestAppContext) {
    let mut run = finished();
    run["boards"]["items"].as_array_mut().unwrap().remove(0);
    run["boards"]["failed"] = json!(0);
    run["boards"]["rate_limited"] = json!(0);
    let (_app, window) = open(board(run), false, 760., cx).await;
    act(window, cx, |window, cx| {
        window.click("pipeline.board.problems_only", cx)
    });
    assert_eq!(
        words(window, "pipeline.board.none", cx),
        "No boards in this filter."
    );
}

/// vani names up to 500 boards: only those on the screen are drawn.
#[gpui_kit::test]
async fn a_long_list_draws_what_is_on_the_screen(cx: &mut TestAppContext) {
    let items: Vec<Value> = (0..500)
        .map(|n| json!({"ats": "gh", "token": format!("t{n}"), "company": "X".repeat(300), "outcome": "read", "listed": n}))
        .collect();
    let run = json!({"ok": true, "state": "ok", "boards": {"configured": 500, "read": 500, "failed": 0, "skipped": 0, "listed": 9, "items": items}});
    let (_app, window) = open(board(run), false, 760., cx).await;
    assert!(there(window, "pipeline.board.row.0-gh:t0", cx));
    let drawn = act(window, cx, |window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|t| t.text() == "listed")
            .count()
    });
    assert!((5..60).contains(&drawn), "{drawn}");
}

#[gpui_kit::test]
async fn an_unreadable_snapshot_shows_no_numbers(cx: &mut TestAppContext) {
    let run = json!({"ok": true, "state": "running", "progress": {"ok": false, "reason": "progress time is missing"}});
    let (_app, window) = open(board(run), false, 760., cx).await;
    assert_eq!(
        words(window, "pipeline.board.mark.title", cx),
        "Live progress could not be read"
    );
    assert!(words(window, "pipeline.board.mark.detail", cx).contains("progress time is missing"));
    assert!(
        !there(window, "pipeline.board.outcome", cx)
            && !there(window, "pipeline.board.count.scraped", cx)
    );
}

/// A run this app did not start has neither button.
#[gpui_kit::test]
async fn a_run_of_the_daemons_cannot_be_stopped_here(cx: &mut TestAppContext) {
    let app = TestApp::new(cx).await;
    let run = json!({"ok": true, "state": "running", "progress": {"ok": true, "stage": "listing", "phase": "listing",
        "index": 2, "total": 4, "done": 1, "read": 1, "listed": 5, "ats": "gh", "token": "acme", "company": "Acme"}});
    let board = board(run);
    let page = move |_: &mut Window, cx: &mut App| {
        cx.new(|_| Page {
            board,
            compact: false,
            controls: true,
        })
    };
    let (window, _) = app.window((760., 900.), cx, page).await;
    act(window, cx, |_, _| {});
    assert!(there(window, "pipeline.running", cx) && there(window, "pipeline.board.progress", cx));
    assert!(!there(window, "pipeline.run.stop", cx) && !there(window, "pipeline.run.show_log", cx));
}
