//! PipelineBoardTests. The board the Pipeline and Home views draw: counts that were not reported
//! stay unavailable, and a rate-limited board is not also a broken one.

use super::*;
use crate::pipeline::{
    PipelineStatusLastRunAdvance as Advance, PipelineStatusLastRunBoardsItem as Item,
};
use PipelineBoardCountValue::{Number, Unavailable};
use PipelineBoardSegmentKind as Segment;
use PipelineBoardStepKind as Kind;
use PipelineBoardStepPhase::{Current, Done, Failed, Later};

type Run = PipelineStatusLastRun;

fn present(run: &Run) -> PipelineBoard {
    PipelineBoard::present(run).expect("a board")
}

fn with_progress(state: State, progress: Progress) -> PipelineBoard {
    present(&Run {
        progress: Some(progress),
        ..Run::new(state)
    })
}

fn progress(stage: &str) -> Progress {
    Progress {
        stage: stage.to_owned(),
        ..Progress::new(true)
    }
}

/// Board 12 of 48: 9 read, and 2 failed of which 1 by a rate limit.
fn twelve_of_forty_eight() -> Progress {
    Progress {
        phase: "listing".to_owned(),
        index: 12,
        total: 48,
        done: 11,
        read: 9,
        failed: 2,
        rate_limited: 1,
        listed: 100,
        added: Some(8),
        ats: "gh".to_owned(),
        token: "acme".to_owned(),
        company: "Acme".to_owned(),
        ..progress("listing")
    }
}

fn value(board: &PipelineBoard, id: &str) -> PipelineBoardCountValue {
    board.counts.iter().find(|c| c.id == id).unwrap().value
}

fn phases(board: &PipelineBoard) -> Vec<PipelineBoardStepPhase> {
    board.steps.iter().map(|s| s.phase).collect()
}

fn step_in(board: &PipelineBoard, phase: PipelineBoardStepPhase) -> Option<Kind> {
    board
        .steps
        .iter()
        .find(|s| s.phase == phase)
        .map(|s| s.kind)
}

fn drawn(board: &PipelineBoard) -> Vec<(Segment, i64)> {
    board.segments.iter().map(|s| (s.kind, s.count)).collect()
}

#[test]
fn listing_twelve_of_forty_eight() {
    let board = with_progress(State::Running, twelve_of_forty_eight());
    assert_eq!(board.mark.title, "Running");
    assert_eq!(board.mark.tone, PipelineBoardMarkTone::Running);
    let titles: Vec<_> = board.steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["Start", "Boards", "Triage", "Digest"]);
    assert_eq!(phases(&board), [Done, Current, Later, Later]);
    assert!(
        !board.steps[1].spinner,
        "a real fraction is a bar, not a spinner"
    );
    assert_eq!(board.stage_line, "Reading Acme");
    let fraction = board.fraction.as_ref().unwrap();
    assert_eq!(fraction.caption, "board 12 of 48");
    assert_eq!((fraction.done, fraction.total), (12, 48));
    assert_eq!(board.place_caption, "board 12 of 48");
    // Rate-limited is part of failed, not an extra board: these add up to 48.
    assert_eq!(
        drawn(&board),
        [
            (Segment::Scraped, 9),
            (Segment::Broken, 1),
            (Segment::Limited, 1),
            (Segment::Left, 37)
        ]
    );
    assert_eq!(value(&board, "scraped"), Number(9));
    assert_eq!(value(&board, "left"), Number(37));
    assert_eq!(value(&board, "listed"), Number(100));
    assert_eq!(value(&board, "added"), Number(8));
    let current = board.current.unwrap();
    assert_eq!(current.title, "Acme");
    assert_eq!(current.token, "gh:acme");
    assert_eq!(current.note, "");
}

#[test]
fn each_rail_step() {
    for (stage, kind) in [
        ("starting", Kind::Start),
        ("preparing", Kind::Start),
        ("inbox", Kind::Start),
        ("listing", Kind::Boards),
        ("near_dup", Kind::Triage),
        ("exclusions", Kind::Triage),
        ("logos", Kind::Triage),
        ("warm", Kind::Triage),
        ("advance", Kind::Triage),
        ("backfill", Kind::Triage),
        ("digest", Kind::Digest),
    ] {
        let board = with_progress(State::Running, progress(stage));
        assert_eq!(step_in(&board, Current), Some(kind), "{stage}");
        assert_eq!(board.steps.len(), 4, "{stage}");
    }
    let unknown = with_progress(State::Running, progress("teleporting"));
    assert_eq!(unknown.mark.title, "teleporting");
    assert_eq!(
        phases(&unknown),
        [Later; 4],
        "an unknown stage is not a fifth step"
    );
}

#[test]
fn a_later_stage_keeps_the_listing_totals() {
    let board = with_progress(
        State::Running,
        Progress {
            total: 48,
            done: 11,
            read: 9,
            failed: 2,
            rate_limited: 1,
            listed: 100,
            added: Some(8),
            ..progress("near_dup")
        },
    );
    assert_eq!(phases(&board), [Done, Done, Current, Later]);
    assert_eq!(board.stage_line, "Checking near-duplicates");
    assert_eq!(board.fraction, None, "triage has a bar only during advance");
    assert_eq!(board.place_caption, "");
    assert!(board.steps[2].spinner);
    assert_eq!(value(&board, "scraped"), Number(9));
    assert_eq!(value(&board, "left"), Number(37));
    assert_eq!(value(&board, "added"), Number(8));
    assert_eq!(board.current, None);
}

#[test]
fn advance_fraction_while_running_and_caption_after_it_stops() {
    let advance = Progress {
        attempted: 40,
        limit: 300,
        ..progress("advance")
    };
    let live = with_progress(
        State::Running,
        Progress {
            total: 48,
            done: 48,
            read: 48,
            added: Some(3),
            ..advance.clone()
        },
    );
    assert_eq!(live.fraction.as_ref().unwrap().caption, "40 of 300");
    assert_eq!(live.place_caption, "40 of 300");
    assert_eq!(step_in(&live, Current), Some(Kind::Triage));
    assert!(!live.steps[2].spinner);

    let stopped = with_progress(State::Interrupted, advance);
    assert_eq!(
        stopped.fraction, None,
        "a stopped run does not animate the bar"
    );
    assert_eq!(stopped.place_caption, "40 of 300");
    assert!(!stopped.steps.iter().any(|s| s.spinner));
}

#[test]
fn did_not_finish_with_a_snapshot_uses_those_counts() {
    let board = with_progress(State::Interrupted, twelve_of_forty_eight());
    assert_eq!(board.mark.title, "Did not finish");
    assert_eq!(board.mark.tone, PipelineBoardMarkTone::Failed);
    assert!(board.mark.detail.contains("crash"));
    assert_eq!(phases(&board), [Done, Current, Later, Later]);
    assert_eq!(board.fraction, None);
    assert_eq!(board.place_caption, "board 12 of 48");
    assert_eq!(value(&board, "left"), Number(37));
    assert_eq!(value(&board, "added"), Number(8));
    assert!(board.rows.is_empty());
    assert!(!board.list_note.is_empty());
    assert!(!board.list_note.to_lowercase().contains("no boards"));
    assert_eq!(board.ledger_line, None);
}

#[test]
fn did_not_finish_with_no_snapshot_is_not_a_zero_report() {
    let board = present(&Run::new(State::Interrupted));
    assert_eq!(board.mark.title, "Did not finish");
    assert!(!board.shows_counts);
    assert!(board.counts.is_empty());
    assert!(board.segments.is_empty());
    assert_eq!(phases(&board), [Later; 4]);
    assert_eq!(board.list_note, "");
    assert_eq!(board.ledger_line, None);
}

#[test]
fn a_clean_failure_uses_the_boards_report() {
    let read = Item {
        company: Some("NVIDIA".to_owned()),
        listed: Some(35),
        reconcile_new: Some(35),
        ..Item::new("gh", "nvidia", Outcome::Read)
    };
    let missed = Item {
        company: Some("Intel".to_owned()),
        error: Some("http 500".to_owned()),
        ..Item::new("wd", "intel", Outcome::Failed)
    };
    let board = present(&Run {
        stage: Some("pipeline".to_owned()),
        boards: Some(Boards {
            failed: 1,
            skipped: 1,
            items: vec![read, missed],
            added: Some(35),
            ..Boards::new(4, 2, 35)
        }),
        ..Run::new(State::Failed)
    });
    assert_eq!(board.mark.title, "Failed");
    assert_eq!(phases(&board), [Done, Failed, Later, Later]);
    assert_eq!(value(&board, "scraped"), Number(2));
    assert_eq!(value(&board, "left"), Number(0));
    assert_eq!(value(&board, "added"), Number(35));
    let rows: Vec<_> = board
        .rows
        .iter()
        .map(|r| (r.title.as_str(), r.added))
        .collect();
    assert_eq!(rows, [("NVIDIA", Number(35)), ("Intel", Unavailable)]);
    assert!(board.problems_default);
    assert_eq!(board.list_note, "");
}

#[test]
fn a_succeeded_run_checks_every_step() {
    let board = present(&Run {
        boards: Some(Boards {
            added: Some(1),
            ..Boards::new(2, 2, 4)
        }),
        ..Run::new(State::Ok)
    });
    assert_eq!(board.mark.symbol, "checkmark.circle.fill");
    assert_eq!(phases(&board), [Done; 4]);
    assert!(!board.steps.iter().any(|s| s.spinner));
}

#[test]
fn an_unreadable_snapshot_omits_the_visuals() {
    let board = with_progress(
        State::Running,
        Progress {
            ok: false,
            reason: Some("live progress is from another run".to_owned()),
            total: 5,
            read: 9,
            company: "OtherCo".to_owned(),
            ..progress("listing")
        },
    );
    assert_eq!(board.mark.tone, PipelineBoardMarkTone::Failed);
    assert_eq!(board.mark.title, "Live progress could not be read");
    assert!(board.mark.detail.contains("another run"));
    assert!(!board.shows_visuals);
    assert!(board.steps.is_empty());
    assert!(board.segments.is_empty());
    assert!(!board.shows_counts);
    assert_eq!(board.current, None);
}

/// A run that never was, or that could not be read, has no board at all.
#[test]
fn no_run_and_an_unreadable_one_have_no_board() {
    let unreadable = Run {
        ok: false,
        ..Run::new(State::Ok)
    };
    for run in [Run::new(State::Never), Run::new(State::Unknown), unreadable] {
        assert_eq!(PipelineBoard::present(&run), None, "{:?}", run.state);
    }
}

#[test]
fn a_missing_added_key_is_not_reported() {
    let run: Run = serde_json::from_str(
        r#"{"ok":true,"state":"running","progress":{"ok":true,"stage":"listing","index":2,"total":5,"done":1,"read":1,"listed":10,"company":"Acme"}}"#,
    )
    .unwrap();
    assert_eq!(run.progress.as_ref().unwrap().added, None);
    let board = present(&run);
    assert_eq!(value(&board, "scraped"), Number(1));
    assert_eq!(value(&board, "listed"), Number(10));
    assert_eq!(value(&board, "added"), Unavailable);

    let zero: Run = serde_json::from_str(
        r#"{"ok":true,"state":"running","progress":{"ok":true,"stage":"listing","total":5,"added":0}}"#,
    )
    .unwrap();
    assert_eq!(zero.progress.as_ref().unwrap().added, Some(0));
    assert_eq!(value(&present(&zero), "added"), Number(0));
}

#[test]
fn rate_limited_is_not_added_on_top_of_failed() {
    let board = with_progress(
        State::Running,
        Progress {
            index: 1,
            total: 5,
            done: 1,
            failed: 1,
            rate_limited: 1,
            added: Some(0),
            ..progress("listing")
        },
    );
    assert_eq!(drawn(&board), [(Segment::Limited, 1), (Segment::Left, 4)]);
}

#[test]
fn before_listing_draws_no_tiles() {
    let board = with_progress(State::Running, progress("preparing"));
    assert_eq!(step_in(&board, Current), Some(Kind::Start));
    assert!(board.steps[0].spinner);
    assert_eq!(board.fraction, None);
    assert!(!board.shows_counts);
    assert!(board.segments.is_empty());
    assert_eq!(board.current, None);
}

#[test]
fn saving_names_the_board_in_hand() {
    let board = with_progress(
        State::Running,
        Progress {
            phase: "reconciling".to_owned(),
            ..twelve_of_forty_eight()
        },
    );
    let current = board.current.unwrap();
    assert_eq!(current.note, "saving the listing");
    assert_eq!(current.symbol, "arrow.down.circle");
}

#[test]
fn a_cut_list_keeps_the_footer() {
    let items = ["0", "1"].map(|token| Item {
        error: Some("http 500".to_owned()),
        ..Item::new("gh", token, Outcome::Failed)
    });
    let board = present(&Run {
        boards: Some(Boards {
            failed: 20,
            not_reached: 9,
            items: items.to_vec(),
            unrecorded: 19,
            added: Some(3),
            ..Boards::new(30, 1, 3)
        }),
        ..Run::new(State::Cancelled)
    });
    assert!(board.problems_default);
    assert_eq!(
        board.footer,
        "18 more boards not read · 19 boards not recorded"
    );
    assert_eq!(board.list_note, "");
    assert_eq!(board.mark.title, "Cancelled");
    assert_eq!(board.mark.tone, PipelineBoardMarkTone::Cancelled);
}

#[test]
fn parallel_badge_for_in_flight_boards_and_workers() {
    let listing = with_progress(
        State::Running,
        Progress {
            in_flight: 6,
            ..twelve_of_forty_eight()
        },
    );
    assert_eq!(
        listing.parallel_badge.as_deref(),
        Some("6 boards in flight")
    );

    let triage = with_progress(
        State::Running,
        Progress {
            attempted: 40,
            limit: 300,
            workers: 4,
            ..progress("advance")
        },
    );
    assert_eq!(triage.parallel_badge.as_deref(), Some("4 parallel workers"));

    for (workers, want) in [(8, Some("8 parallel workers")), (1, None)] {
        let finished = present(&Run {
            advance: Some(Advance {
                workers: Some(workers),
                ..Advance::new(100, 50, 50, 50)
            }),
            ..Run::new(State::Ok)
        });
        assert_eq!(finished.parallel_badge.as_deref(), want);
    }
}
