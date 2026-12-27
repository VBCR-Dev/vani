use super::*;

/// Replays rows coming on screen (`+a`) and leaving it (`-a`), in order.
fn rows(events: &str) -> VisibleRows {
    let mut r = VisibleRows::new();
    for e in events.split_whitespace() {
        match e.split_at(1) {
            ("+", key) => r.appeared(key),
            (_, key) => r.disappeared(key),
        }
    }
    r
}

#[test]
fn nothing_shown_yet_is_not_scrolled() {
    assert!(!rows("").scrolled_past(Some("a")), "no button flash");
    assert!(!rows("").scrolled_past(None));
}

#[test]
fn scrolled_only_while_the_first_row_is_off_screen() {
    assert!(!rows("+a +b +c").scrolled_past(Some("a")));
    assert!(rows("+a +b +c -a +d").scrolled_past(Some("a")));
    assert!(!rows("+a +b -a +c +a -c").scrolled_past(Some("a")));
}

/// A new tab or filter swaps the rows: the new first row can report before
/// the old one leaves. Whatever the order, the list is at its top.
#[test]
fn a_swapped_list_is_at_its_top_in_either_order() {
    assert!(!rows("+a +b +x +y -a -b").scrolled_past(Some("x")));
    assert!(!rows("+a +b -a -b +x +y").scrolled_past(Some("x")));
}

/// A swap while scrolled down keeps the scroll: the new first row is off screen, so the button stays.
#[test]
fn a_swapped_list_is_still_scrolled_when_its_first_row_is_off_screen() {
    assert!(!rows("+a +m -a +n +x -m").scrolled_past(Some("x")));
    assert!(rows("+a +m -a +p +q -m").scrolled_past(Some("x")));
}

/// The first row is asked about with the list as it is now, so a stale one cannot pin the answer.
#[test]
fn the_answer_follows_the_current_first_row() {
    let r = rows("+a +b");
    assert!(!r.scrolled_past(Some("a")));
    assert!(r.scrolled_past(Some("z")));
    assert!(!r.scrolled_past(Some("b")));
}

#[test]
fn an_empty_list_is_not_scrolled() {
    assert!(!rows("+a -a").scrolled_past(None));
    assert!(
        !rows("+a -a").scrolled_past(Some("a")),
        "the list is gone, not scrolled"
    );
}

#[test]
fn duplicate_and_unmatched_reports() {
    let r = rows("+a +a +b -a -zz +b");
    assert!(
        r.scrolled_past(Some("a")),
        "one report removes a twice-reported row"
    );
    assert!(!rows("-q +a").scrolled_past(Some("a")));
}

/// A list that never says a row left must not grow without bound.
#[test]
fn bounded_when_leaving_is_never_reported() {
    let mut r = VisibleRows::new();
    for i in 0..10_000 {
        r.appeared(&format!("k{i}"));
    }
    assert!(r.count() <= VisibleRows::MAX_TRACKED);
    r.appeared("k0");
    assert!(
        !r.scrolled_past(Some("k0")),
        "the most recent report wins over evicted ones"
    );
}
