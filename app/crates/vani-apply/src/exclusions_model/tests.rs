//! The rules of the lists are tested in the kit; here, what the model adds: nothing blocks the UI thread, the views
//! are told, and `on_saved` and the announcements arrive on it.

use std::cell::{Cell, RefCell};

use gpui_kit::{AppContext as _, TestAppContext};

use super::*;
use crate::accessibility_controls::AccessibilityAnnouncer;
use crate::jobs_fixture::*;

struct Fixture {
    m: Entity<ExclusionsModel>,
    saves: Rc<Cell<usize>>,
    said: Rc<RefCell<Vec<String>>>,
    cx: TestAppContext,
}

impl Fixture {
    fn new(f: &JobsFixture, cx: &TestAppContext) -> Self {
        let mut cx = cx.clone();
        wait_for_processes(&mut cx);
        let (saves, said) = (
            Rc::<Cell<usize>>::default(),
            Rc::<RefCell<Vec<String>>>::default(),
        );
        let heard = Rc::clone(&said);
        let feedback = cx.new(|_| {
            let announcer =
                AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned()));
            FeedbackCoordinator::with(FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT, announcer)
        });
        let (client, saved) = (f.exclusions_client(), Rc::clone(&saves));
        let on_saved = Rc::new(move |_: &mut App| saved.set(saved.get() + 1));
        let m = cx.new(|cx| ExclusionsModel::new(client, on_saved, Some(feedback), cx));
        Self { m, saves, said, cx }
    }

    fn update<R>(
        &mut self,
        change: impl FnOnce(&mut ExclusionsModel, &mut Context<ExclusionsModel>) -> R,
    ) -> R {
        self.m.update(&mut self.cx, change)
    }

    fn companies(&self) -> Vec<String> {
        self.m.read_with(&self.cx, |m, _| m.lists().companies)
    }
}

#[gpui_kit::test]
async fn an_added_company_is_saved_told_and_removed_again(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut t = Fixture::new(&f, cx);
    let told = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&told);
    let model = t.m.clone();
    let _seen =
        t.cx.update(|cx| cx.observe(&model, move |_, _| count.set(count.get() + 1)));

    let refused = t
        .update(|m, cx| m.add("Alpha\n Labs", ExclusionListsField::Companies, cx))
        .await;
    assert_eq!(refused, None);
    assert_eq!(t.companies(), ["Alpha Labs"]);
    assert_eq!(
        read_json(&f.path("excluded.json")),
        exclusions(&["Alpha Labs"])
    );
    let saves = Rc::clone(&t.saves);
    eventually(&mut t.cx, "the save to be told", |_| saves.get() == 1).await;
    assert!(told.get() > 0, "a view is told");
    assert!(
        t.said.borrow().contains(&"Exclusions saved.".to_owned()),
        "{:?}",
        t.said.borrow()
    );

    assert_eq!(
        t.update(|m, cx| m.remove("alpha labs", ExclusionListsField::Companies, cx))
            .await,
        None
    );
    assert_eq!(read_json(&f.path("excluded.json")), exclusions(&[]));
    eventually(&mut t.cx, "the second save to be told", |_| {
        saves.get() == 2
    })
    .await;
}

#[gpui_kit::test]
async fn an_edit_is_saved_without_waiting_and_a_refused_one_can_be_retried(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    f.write("excluded.json", &exclusions(&["Beta Systems"]));
    let mut t = Fixture::new(&f, cx);
    t.update(|m, cx| m.load(cx)).await;
    assert_eq!(t.companies(), ["Beta Systems"]);

    f.refuse();
    let mut lists = t.m.read_with(&t.cx, |m, _| m.lists());
    lists.companies.push("Acme".to_owned());
    t.update(|m, cx| m.set_lists(lists, cx));
    t.update(|m, cx| m.settled(cx)).await;
    t.m.read_with(&t.cx, |m, _| {
        assert_eq!(m.problem().as_deref(), Some("refused by the fake"));
        assert!(m.unsaved() && !m.busy());
    });
    // Opening Settings again reads nothing over the edit.
    t.update(|m, cx| m.refresh(cx)).await;
    assert_eq!(t.companies(), ["Beta Systems", "Acme"]);
    assert_eq!(t.saves.get(), 0);

    f.remove("refuse");
    t.update(|m, cx| m.retry(cx));
    t.update(|m, cx| m.settled(cx)).await;
    assert!(t.m.read_with(&t.cx, |m, _| !m.unsaved() && m.problem().is_none()));
    assert_eq!(
        read_json(&f.path("excluded.json")),
        exclusions(&["Beta Systems", "Acme"])
    );
}

/// The client is asked for again at each call, so a changed setting is used.
#[gpui_kit::test]
async fn a_changed_client_is_used_by_the_next_call(cx: &mut TestAppContext) {
    let (first, second) = (JobsFixture::new(), JobsFixture::new());
    second.write("excluded.json", &exclusions(&["Delta Tools"]));
    let mut cx = cx.clone();
    wait_for_processes(&mut cx);
    let moved = Rc::<Cell<bool>>::default();
    let (at, one, two) = (
        Rc::clone(&moved),
        first.exclusions_client(),
        second.exclusions_client(),
    );
    let client = Rc::new(move |cx: &App| if at.get() { two(cx) } else { one(cx) });
    let m = cx.new(|cx| ExclusionsModel::new(client, Rc::new(|_| ()), None, cx));
    m.update(&mut cx, |m, cx| m.load(cx)).await;
    assert!(m.read_with(&cx, |m, _| m.lists().companies.is_empty()));
    moved.set(true);
    m.update(&mut cx, |m, cx| m.load(cx)).await;
    assert_eq!(
        m.read_with(&cx, |m, _| m.lists().companies),
        ["Delta Tools"]
    );
}
