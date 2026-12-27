use std::cell::Cell;

use super::*;

/// The outcome of one reveal, and how often it opened a window and looked for one.
fn reveal(opener: bool, window: bool) -> (MainWindowRevealOutcome, usize, usize) {
    let (opened, searched) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (o, s) = (opened.clone(), searched.clone());
    let open: Rc<dyn Fn()> = Rc::new(move || o.set(o.get() + 1));
    let reveal = MainWindowReveal::new(
        opener.then_some(open),
        Rc::new(move || {
            s.set(s.get() + 1);
            window
        }),
    );
    (reveal.reveal(), opened.get(), searched.get())
}

/// A notification click with the window closed must reopen it, not look for one to bring forward.
#[test]
fn a_closed_window_is_reopened_through_the_opener() {
    assert_eq!(reveal(true, false), (MainWindowRevealOutcome::Opened, 1, 0));
}

#[test]
fn an_open_window_still_goes_through_the_opener() {
    assert_eq!(reveal(true, true), (MainWindowRevealOutcome::Opened, 1, 0));
}

#[test]
fn without_an_opener_an_open_window_is_brought_forward() {
    assert_eq!(
        reveal(false, true),
        (MainWindowRevealOutcome::BroughtForward, 0, 1)
    );
}

#[test]
fn without_an_opener_or_a_window_it_says_so() {
    assert_eq!(
        reveal(false, false).0,
        MainWindowRevealOutcome::NoWindow,
        "a click that shows nothing must not read as handled"
    );
}

#[test]
fn each_reveal_opens_once() {
    let opened = Rc::new(Cell::new(0));
    let o = opened.clone();
    let reveal =
        MainWindowReveal::new(Some(Rc::new(move || o.set(o.get() + 1))), Rc::new(|| false));
    reveal.reveal();
    reveal.reveal();
    assert_eq!(opened.get(), 2);
}
