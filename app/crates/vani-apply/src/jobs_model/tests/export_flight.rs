//! Hide-duplicates is client-side. The export must send the rows on screen, and
//! the flight flag must stay set through the alert and the save panel. Then hostile paths around the flight:
//! cancel, a save that writes nothing, an empty key list, a second call queued before the first panel, and
//! duplicate keys.

use super::*;

fn list(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

fn some(keys: &[&str]) -> JobsExportScope {
    JobsExportScope::Keys(list(keys))
}

fn writes(f: &JobsFixture) -> Vec<String> {
    f.calls_to("jobs export")
        .into_iter()
        .filter(|c| c.contains("--out="))
        .collect()
}

type Flag = Rc<Cell<usize>>;

fn count(flag: &Flag) {
    flag.set(flag.get() + 1);
}

/// Panels that answer `ask` and `save`, count that they were asked, and check that no second export starts
/// while they are open.
fn panels(
    m: &Entity<JobsModel>,
    answer: Option<JobsAlreadyExported>,
    path: Option<PathBuf>,
) -> (
    ExportPanels,
    Flag,
    Flag,
    Rc<std::cell::RefCell<Vec<JobsExportScope>>>,
) {
    let (asked, saved, scopes) = (
        Flag::default(),
        Flag::default(),
        Rc::<std::cell::RefCell<Vec<_>>>::default(),
    );
    let busy = |m: &Entity<JobsModel>, cx: &mut App| {
        assert!(m.read(cx).exporting());
        assert!(
            !m.update(cx, |m, cx| m.begin_export(cx)),
            "a second export started while a panel was open"
        );
    };
    let made = ExportPanels {
        ask: Rc::new({
            let (m, asked) = (m.clone(), Rc::clone(&asked));
            move |prompt, cx| {
                count(&asked);
                busy(&m, cx);
                assert!(prompt.title.contains("exported before"), "{}", prompt.title);
                Completion::ready(answer)
            }
        }),
        save: Rc::new({
            let (m, saved, scopes) = (m.clone(), Rc::clone(&saved), Rc::clone(&scopes));
            move |scope, cx| {
                count(&saved);
                busy(&m, cx);
                scopes.borrow_mut().push(scope.clone());
                Completion::ready(path.clone())
            }
        }),
    };
    (made, asked, saved, scopes)
}

impl Jobs {
    fn fly(&mut self, scope: JobsExportScope, panels: &ExportPanels) -> Completion<()> {
        let (m, panels) = (self.m.clone(), panels.clone());
        self.cx.update(|cx| export_jobs(&m, scope, panels, cx))
    }

    /// The flight is over: another may start.
    fn assert_landed(&mut self) {
        assert!(!self.read(JobsModel::exporting));
        assert!(
            self.update(|m, cx| m.begin_export(cx)),
            "the flight was left set"
        );
        self.update(|m, cx| m.end_export(cx));
    }
}

#[test]
fn hide_duplicates_exports_the_keys_on_screen_not_the_servers_total() {
    let keys = list(&["fx:alpha:1", "fx:beta:2", "名前/odd"]);
    let scope = |hide, choice| OnScreenExport::scope(hide, &keys, choice);
    assert_eq!(
        scope(true, ExportMenuChoice::Top(2)),
        some(&["fx:alpha:1", "fx:beta:2"])
    );
    assert_eq!(
        scope(true, ExportMenuChoice::All),
        JobsExportScope::Keys(keys.clone())
    );
    assert_eq!(
        OnScreenExport::menu_total(true, keys.len(), 4000),
        keys.len()
    );
    assert_eq!(
        scope(false, ExportMenuChoice::Top(100)),
        JobsExportScope::Top(100)
    );
    assert_eq!(
        scope(false, ExportMenuChoice::All),
        JobsExportScope::Top(JobsClient::MAX_EXPORT_ROWS)
    );
    assert_eq!(OnScreenExport::menu_total(false, 3, 4000), 4000);
    let selected = ExportMenuChoice::Selected(list(&["fx:beta:2"]));
    assert_eq!(scope(true, selected), some(&["fx:beta:2"]));
}

#[test]
fn on_screen_export_bounds() {
    assert_eq!(
        OnScreenExport::scope(true, &[], ExportMenuChoice::All),
        some(&[])
    );
    assert_eq!(
        OnScreenExport::scope(true, &list(&["a"]), ExportMenuChoice::Top(0)),
        some(&[])
    );
    let many: Vec<_> = (0..JobsClient::MAX_EXPORT_ROWS + 3)
        .map(|i| format!("k:{i}"))
        .collect();
    let all = OnScreenExport::scope(true, &many, ExportMenuChoice::All);
    assert_eq!(
        all,
        JobsExportScope::Keys(many[..JobsClient::MAX_EXPORT_ROWS].to_vec())
    );
    assert_eq!(OnScreenExport::menu_total(true, 0, 10), 0);
}

#[test]
fn duplicate_and_odd_keys_are_sent_as_given() {
    let keys = ["fx:alpha:1", "fx:alpha:1", "a/../../b", "名前/odd", ""];
    let selected = ExportMenuChoice::Selected(list(&keys));
    assert_eq!(
        OnScreenExport::scope(true, &list(&keys), selected),
        some(&keys)
    );
    let top = OnScreenExport::scope(false, &list(&["only"]), ExportMenuChoice::Top(100));
    assert_eq!(top, JobsExportScope::Top(100));
}

#[gpui_kit::test]
async fn the_check_does_not_release_a_flag_it_did_not_take(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    assert!(jobs.update(|m, cx| m.begin_export(cx)));
    let reply = jobs
        .update(|m, cx| m.check_export(&some(&[A]), None, cx))
        .await;
    assert!(reply.is_some(), "the check ran");
    assert!(
        jobs.read(JobsModel::exporting),
        "the check cleared the flight before the panel"
    );
    let calls = f.calls_to("jobs export");
    assert_eq!(calls.len(), 1, "{:?}", f.calls());
    assert!(
        calls[0].contains("--keys-stdin") && calls[0].contains("--dry-run"),
        "{}",
        calls[0]
    );
    jobs.update(|m, cx| m.end_export(cx));
    jobs.assert_landed();
}

#[gpui_kit::test]
async fn exporting_stays_set_through_the_panels_and_a_second_export_does_not_start(
    cx: &mut TestAppContext,
) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let path = f.path("名前 export.xlsx");
    let (panels, asked, saved, scopes) =
        panels(&jobs.m, Some(JobsAlreadyExported::Skip), Some(path));
    jobs.fly(some(&[A, "名前/odd"]), &panels).await;
    assert_eq!((asked.get(), saved.get()), (1, 1));
    assert_eq!(*scopes.borrow(), [some(&[A, "名前/odd"])]);
    assert_eq!(jobs.action_error(), None);
    let writes = writes(&f);
    assert_eq!(writes.len(), 1, "{:?}", f.calls());
    assert!(writes[0].contains("名前 export.xlsx"), "{}", writes[0]);
    assert!(
        writes[0].contains("--already-exported skip"),
        "{}",
        writes[0]
    );
    assert_eq!(
        jobs.read(|m| m.exported().map(|e| e.0.clone())),
        Some(PathBuf::from("/x/a.xlsx"))
    );
    jobs.assert_landed();
}

#[gpui_kit::test]
async fn a_direct_export_does_not_release_a_flight_it_did_not_begin(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    assert!(jobs.update(|m, cx| m.begin_export(cx)));
    let to = f.path("a.xlsx");
    jobs.update(|m, cx| m.export(&some(&[A]), to, Some(JobsAlreadyExported::Include), cx))
        .await;
    assert!(
        jobs.read(JobsModel::exporting),
        "export cleared a flag it did not take"
    );
    assert!(!jobs.update(|m, cx| m.begin_export(cx)));
    jobs.update(|m, cx| m.end_export(cx));
}

#[gpui_kit::test]
async fn cancel_releases_the_flag_and_writes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let (panels, asked, saved, _) = panels(&jobs.m, None, None);
    jobs.fly(some(&[A, "名前/odd"]), &panels).await;
    assert_eq!(
        (asked.get(), saved.get()),
        (1, 0),
        "the save panel ran after cancel"
    );
    assert_eq!(jobs.action_error(), None);
    assert!(writes(&f).is_empty(), "{:?}", f.calls());
    jobs.assert_landed();
}

#[gpui_kit::test]
async fn a_cancelled_save_releases_the_flag_and_writes_nothing(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let (panels, _, saved, scopes) = panels(&jobs.m, Some(JobsAlreadyExported::Include), None);
    jobs.fly(some(&["名前/odd"]), &panels).await;
    assert_eq!(saved.get(), 1);
    assert_eq!(*scopes.borrow(), [some(&["名前/odd"])]);
    assert_eq!(jobs.action_error(), None);
    assert!(writes(&f).is_empty(), "{:?}", f.calls());
    jobs.assert_landed();
}

#[gpui_kit::test]
async fn an_empty_key_list_fails_and_releases_the_flag(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let (panels, asked, saved, _) = panels(&jobs.m, Some(JobsAlreadyExported::Skip), None);
    jobs.fly(some(&[]), &panels).await;
    assert_eq!((asked.get(), saved.get()), (0, 0));
    let error = jobs.action_error().unwrap_or_default();
    assert!(
        error.starts_with("Export failed: ") && error.contains("Select at least one"),
        "{error}"
    );
    assert!(f.calls_to("jobs export").is_empty(), "{:?}", f.calls());
    jobs.assert_landed();
}

#[gpui_kit::test]
async fn a_second_export_queued_before_the_panel_does_not_start(cx: &mut TestAppContext) {
    let f = JobsFixture::new();
    let mut jobs = Jobs::plain(&f, cx);
    let (panels, asked, _, _) = panels(
        &jobs.m,
        Some(JobsAlreadyExported::Skip),
        Some(f.path("one.xlsx")),
    );
    let first = jobs.fly(some(&[A]), &panels);
    let second = jobs.fly(some(&["fx:beta:2"]), &panels);
    first.await;
    second.await;
    assert_eq!(asked.get(), 1);
    let writes = writes(&f);
    assert_eq!(writes.len(), 1, "{:?}", f.calls());
    assert!(
        writes[0].contains("one.xlsx") && !writes[0].contains("fx:beta:2"),
        "{}",
        writes[0]
    );
    jobs.assert_landed();
}
