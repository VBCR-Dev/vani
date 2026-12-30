//! The bank's tick, the values views ask for on every render, edits, imports and the draft settings, on temporary
//! folders only. A read of the store is always in the background here, so each Swift case that blocked the main
//! actor to measure its stall is a call that must return at once while the lock is held.
//!
//! Left out: Swift's cancelled edit, since a `Completion` that is dropped does not stop its work (model_work tests).

use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use gpui_kit::{AppContext as _, TestAppContext};
use tempfile::TempDir;
use vani_kit::bank::Sensitivity;
use vani_kit::bank_store::{PathProbeLeaf, leaf};

use super::*;
use crate::jobs_fixture::{eventually, pause, wait_for_processes};

/// Far less than the five seconds a caller waiting for the lock would stand still.
const STALL_LIMIT: Duration = Duration::from_millis(500);

struct Fixture {
    folder: TempDir,
    dir: PathBuf,
    reads: Arc<AtomicUsize>,
    drafts: Rc<Cell<usize>>,
    encodes: Rc<Cell<usize>>,
}

struct Model<'a> {
    m: Entity<AppModel>,
    cx: &'a mut TestAppContext,
}

fn open_store(dir: &Path) -> BankStore {
    BankStore::new(
        dir,
        BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
        BankStore::DEFAULT_LOCK_WAIT,
    )
}

fn capture(dir: &Path, on: bool) {
    open_store(dir)
        .update(|bank| {
            bank.settings.capture_self_id = on;
            Ok(())
        })
        .unwrap();
}

fn answer(key: &str, value: &str) -> Answer {
    Answer {
        key: key.into(),
        labels: vec![key.into()],
        kind: FieldKind::Text,
        value: vec![value.into()],
        sensitivity: Sensitivity::Standard,
        signatures: Vec::new(),
        uses: 1,
        fills: 0,
        updated_at: "2026-10-18T00:00:00.000Z".into(),
        review: false,
        posting_key: None,
    }
}

fn put(dir: &Path, a: Answer) {
    open_store(dir)
        .update(|bank| {
            bank.answers.insert(a.key.clone(), a);
            Ok(())
        })
        .unwrap();
}

fn export(path: &Path, answers: &[Answer]) {
    let bank = Bank::new(
        answers.iter().map(|a| (a.key.clone(), a.clone())).collect(),
        Settings::default(),
    );
    fs::write(path, editing::export_data(&bank).unwrap()).unwrap();
}

fn lock_bank(dir: &Path) -> File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("bank.lock"))
        .unwrap();
    file.lock().unwrap();
    file
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("bänk α");
        fs::create_dir(&dir).unwrap();
        Self {
            folder,
            dir,
            reads: Arc::default(),
            drafts: Rc::default(),
            encodes: Rc::default(),
        }
    }

    fn options(&self) -> AppModelOptions {
        let (reads, drafts, encodes) = (
            Arc::clone(&self.reads),
            Rc::clone(&self.drafts),
            Rc::clone(&self.encodes),
        );
        AppModelOptions {
            feedback: None,
            auto_start_timer: false,
            seams: AppModelSeams {
                read_bank: Arc::new(move |store| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    store.read()
                }),
                load_draft_settings: Rc::new(move |dir| {
                    drafts.set(drafts.get() + 1);
                    Ok(DraftSettings::load(dir)?)
                }),
                measure_bank: Rc::new(move |bank| {
                    encodes.set(encodes.get() + 1);
                    bank.encoded().map_or(0, |data| data.len())
                }),
                ..AppModelSeams::default()
            },
            ..AppModelOptions::default()
        }
    }

    async fn model<'a>(&self, cx: &'a mut TestAppContext) -> Model<'a> {
        self.model_with(open_store(&self.dir), self.options(), cx)
            .await
    }

    /// A model whose first read is over.
    async fn model_with<'a>(
        &self,
        store: BankStore,
        options: AppModelOptions,
        cx: &'a mut TestAppContext,
    ) -> Model<'a> {
        let m = self.unread(store, options, cx);
        eventually(m.cx, "the first read", |cx| {
            let m = m.m.read(cx);
            m.bank_stamp_seen.is_some() || m.store_failure.is_some()
        })
        .await;
        m
    }

    fn unread<'a>(
        &self,
        store: BankStore,
        options: AppModelOptions,
        cx: &'a mut TestAppContext,
    ) -> Model<'a> {
        wait_for_processes(cx);
        let m = cx.new(|cx| AppModel::with_store(Some(Arc::new(store)), options, cx));
        Model { m, cx }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn bank(&self) -> Vec<u8> {
        fs::read(self.dir.join("bank.json")).unwrap()
    }

    fn write_settings(&self, text: &str) {
        fs::write(self.dir.join("draft-settings.json"), text).unwrap();
    }

    fn save_settings(&self, config: &str, state: &str) {
        settings(config, state).save(&self.dir).unwrap();
    }
}

fn settings(config: &str, state: &str) -> DraftSettings {
    DraftSettings {
        vani_config: config.into(),
        vani_state_dir: state.into(),
        ..DraftSettings::default()
    }
}

impl Model<'_> {
    /// A call, which must come back at once whatever its work waits for.
    fn call<R>(&mut self, f: impl FnOnce(&mut AppModel, &mut Context<AppModel>) -> R) -> R {
        let started = Instant::now();
        let r = self.m.update(self.cx, f);
        assert!(
            started.elapsed() < STALL_LIMIT,
            "the UI thread stood still for {:?}",
            started.elapsed()
        );
        r
    }

    fn see<R>(&self, f: impl FnOnce(&AppModel) -> R) -> R {
        self.m.read_with(self.cx, |m, _| f(m))
    }

    async fn tick(&mut self) {
        self.call(AppModel::reload_if_changed).await;
    }

    async fn capture(&mut self, on: bool) -> bool {
        self.call(|m, cx| m.set_capture_self_id(on, cx)).await
    }

    async fn import(&mut self, path: &Path) -> bool {
        let checked = self
            .call(|m, cx| m.prepare_import(path.to_owned(), cx))
            .await;
        match checked {
            Some(pending) => self.call(|m, cx| m.commit_import(pending, cx)).await,
            None => false,
        }
    }

    fn rev(&self) -> i64 {
        self.see(|m| m.snapshot.rev)
    }

    fn captures(&self) -> bool {
        self.see(|m| m.settings().capture_self_id)
    }

    fn error(&self) -> Option<String> {
        self.see(|m| m.action_error.clone())
    }

    fn notice(&self) -> Option<String> {
        self.see(|m| m.notice.clone())
    }

    fn value(&self, key: &str) -> Option<String> {
        self.see(|m| m.snapshot.bank.answers.get(key).map(|a| a.value.join("|")))
    }
}

// MARK: The tick

#[gpui_kit::test]
async fn an_unchanged_bank_is_not_read_by_the_tick(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let mut m = f.model(cx).await;
    assert_eq!(f.reads(), 1);
    for _ in 0..50 {
        m.tick().await;
    }
    assert_eq!(f.reads(), 1);
    assert_eq!(m.rev(), 1);

    // Another process writes: the next tick reads once, applies it, and the ticks after are quiet again.
    capture(&f.dir, false);
    m.tick().await;
    assert_eq!(f.reads(), 2);
    assert_eq!(m.rev(), 2);
    for _ in 0..50 {
        m.tick().await;
    }
    assert_eq!(f.reads(), 2);
}

#[gpui_kit::test]
async fn the_timer_ticks_by_itself(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let options = AppModelOptions {
        auto_start_timer: true,
        ..f.options()
    };
    let m = f.model_with(open_store(&f.dir), options, cx).await;
    capture(&f.dir, false);
    m.cx.executor().advance_clock(AppModel::TICK);
    let model = m.m.clone();
    eventually(m.cx, "the tick", |cx| model.read(cx).snapshot.rev == 2).await;
}

#[gpui_kit::test]
async fn a_failed_read_is_retried_until_it_works(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let fails = Arc::new(AtomicBool::new(false));
    let mut options = f.options();
    let (read, failing) = (Arc::clone(&options.seams.read_bank), Arc::clone(&fails));
    options.seams.read_bank = Arc::new(move |store| {
        let snapshot = read(store)?;
        if failing.load(Ordering::SeqCst) {
            Err(refused("locked"))
        } else {
            Ok(snapshot)
        }
    });
    let mut m = f.model_with(open_store(&f.dir), options, cx).await;
    fails.store(true, Ordering::SeqCst);
    capture(&f.dir, false);
    m.tick().await;
    assert!(m.see(|m| m.store_error().is_some()));
    let failed = f.reads();
    m.tick().await;
    assert_eq!(
        f.reads(),
        failed + 1,
        "a store in error is read again on the next tick"
    );
    fails.store(false, Ordering::SeqCst);
    m.tick().await;
    assert!(m.see(|m| m.store_error().is_none()));
    assert_eq!(m.rev(), 2);
}

#[gpui_kit::test]
async fn a_locked_bank_stops_neither_the_tick_nor_an_edit_nor_the_window(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let mut m = f.model(cx).await;
    let lock = lock_bank(&f.dir);
    let first = m.call(|m, cx| m.set_capture_self_id(false, cx));
    let second = m.call(|m, cx| m.set_capture_self_id(true, cx));
    let reload = m.call(AppModel::reload);
    pause(m.cx, 300).await;
    std::thread::sleep(Duration::from_millis(100));
    m.cx.run_until_parked();
    assert_eq!(m.rev(), 1, "an edit ended while the lock was still held");
    assert!(m.captures());
    lock.unlock().unwrap();
    assert!(first.await);
    assert!(second.await);
    reload.await;
    // Whichever came second is what is on disk and on screen.
    let disk = open_store(&f.dir).read().unwrap();
    assert_eq!(disk.rev, 3);
    assert_eq!(m.rev(), 3);
    assert_eq!(m.captures(), disk.bank.settings.capture_self_id);
    assert_eq!(m.error(), None);
}

/// Parks one read after it has read, until it is let go.
#[derive(Default)]
struct Held {
    armed: AtomicBool,
    state: Mutex<(bool, bool)>,
    moved: Condvar,
}

impl Held {
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    fn park(&self) {
        if self.armed.swap(false, Ordering::SeqCst) {
            let mut state = self.state.lock().unwrap();
            state.0 = true;
            while !state.1 {
                let (next, late) = self
                    .moved
                    .wait_timeout(state, Duration::from_secs(20))
                    .unwrap();
                state = next;
                assert!(!late.timed_out(), "a parked read was never let go");
            }
        }
    }

    async fn entered(&self, cx: &mut TestAppContext) {
        eventually(cx, "the read to park", |_| self.state.lock().unwrap().0).await;
    }

    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.moved.notify_all();
    }
}

impl Fixture {
    async fn held<'a>(&self, cx: &'a mut TestAppContext) -> (Arc<Held>, Model<'a>) {
        let held = Arc::<Held>::default();
        let mut options = self.options();
        let (read, parked) = (Arc::clone(&options.seams.read_bank), Arc::clone(&held));
        options.seams.read_bank = Arc::new(move |store| {
            let snapshot = read(store);
            parked.park();
            snapshot
        });
        (
            held,
            self.model_with(open_store(&self.dir), options, cx).await,
        )
    }
}

/// The tick's read has the bank an external write just made; a user edit lands before the read returns. The old
/// result must not overwrite the edit, and the next tick must converge on the newest bank.
#[gpui_kit::test]
async fn an_edit_during_a_ticks_read_wins(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let (held, mut m) = f.held(cx).await;
    held.arm();
    capture(&f.dir, false);
    let tick = m.call(AppModel::reload_if_changed);
    held.entered(m.cx).await;
    assert_eq!(m.rev(), 1);
    assert!(m.capture(true).await);
    assert_eq!(m.rev(), 3);
    held.release();
    tick.await;
    assert_eq!(m.rev(), 3, "the tick's older result overwrote the edit");
    assert!(m.captures());
    capture(&f.dir, false);
    m.tick().await;
    assert_eq!(m.rev(), 4);
    assert!(!m.captures());
}

#[gpui_kit::test]
async fn a_reload_during_a_ticks_read_supersedes_it(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let (held, mut m) = f.held(cx).await;
    held.arm();
    capture(&f.dir, false);
    let tick = m.call(AppModel::reload_if_changed);
    held.entered(m.cx).await;
    capture(&f.dir, true);
    m.call(AppModel::reload).await;
    assert_eq!(m.rev(), 3);
    held.release();
    tick.await;
    assert_eq!(m.rev(), 3, "the parked tick overwrote the newer reload");
    let settled = f.reads();
    m.tick().await;
    assert_eq!(
        f.reads(),
        settled,
        "a settled app still reads the bank again"
    );
}

/// An edit that lands while a Retry reads must not lose what only the Retry reads: the log and the backup.
#[gpui_kit::test]
async fn an_edit_during_a_reload_does_not_lose_the_reload(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let (held, mut m) = f.held(cx).await;
    fs::copy(
        f.dir.join("bank.json"),
        open_store(&f.dir).pre_import_backup_url(),
    )
    .unwrap();
    held.arm();
    let reload = m.call(AppModel::reload);
    held.entered(m.cx).await;
    assert!(m.capture(false).await);
    held.release();
    reload.await;
    assert_eq!(m.rev(), 2);
    assert!(m.see(AppModel::has_pre_import_backup));
    assert_eq!(m.see(|m| m.activity.len()), 1);
}

#[gpui_kit::test]
async fn ticks_that_overlap_share_one_read(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let (held, mut m) = f.held(cx).await;
    held.arm();
    capture(&f.dir, false);
    let before = f.reads();
    let tick = m.call(AppModel::reload_if_changed);
    held.entered(m.cx).await;
    m.tick().await;
    m.tick().await;
    assert_eq!(f.reads(), before + 1);
    held.release();
    tick.await;
    assert_eq!(m.rev(), 2);
}

/// The same size and the same modification time, but another file.
#[cfg(unix)]
#[gpui_kit::test]
async fn an_atomic_replace_with_the_same_size_and_time_is_seen(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let mut m = f.model(cx).await;
    let bank = f.dir.join("bank.json");
    let text = String::from_utf8(f.bank()).unwrap();
    let next = text
        .replacen("\"rev\":1", "\"rev\":2", 1)
        .replacen("\"rev\": 1", "\"rev\": 2", 1);
    assert_ne!(text, next, "{text}");
    let temp = f.dir.join("bank.tmp");
    fs::write(&temp, next).unwrap();
    let modified = fs::metadata(&bank).unwrap().modified().unwrap();
    File::options()
        .write(true)
        .open(&temp)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    fs::rename(&temp, &bank).unwrap();
    m.tick().await;
    assert_eq!(m.rev(), 2);
}

#[gpui_kit::test]
async fn a_bank_made_after_launch_is_picked_up(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    assert_eq!(m.rev(), 0);
    for _ in 0..3 {
        m.tick().await;
    }
    capture(&f.dir, true);
    m.tick().await;
    assert_eq!(m.rev(), 1);
    assert!(m.see(|m| m.store_error().is_none()));
}

#[cfg(unix)]
#[gpui_kit::test]
async fn a_store_folder_behind_a_link_ticks(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let link = f.folder.path().join("link");
    std::os::unix::fs::symlink(&f.dir, &link).unwrap();
    let mut m = f.model_with(open_store(&link), f.options(), cx).await;
    capture(&f.dir, true);
    m.tick().await;
    assert_eq!(m.rev(), 1);
}

#[gpui_kit::test]
async fn a_corrupt_bank_shows_an_error_until_it_is_fixed_or_moved_aside(cx: &mut TestAppContext) {
    let f = Fixture::new();
    capture(&f.dir, true);
    let mut m = f.model(cx).await;
    let good = f.bank();
    fs::write(f.dir.join("bank.json"), "{broken").unwrap();
    m.tick().await;
    assert!(m.see(|m| m.store_error().is_some()));
    assert_eq!(m.rev(), 1, "the last good bank stays on screen");
    assert!(
        !m.capture(false).await,
        "no edit while the store is in error"
    );
    assert_eq!(m.error(), m.see(|m| m.store_error().map(str::to_owned)));
    // The same revision as on screen: the error must still go.
    fs::write(f.dir.join("bank.json"), good).unwrap();
    m.tick().await;
    assert!(m.see(|m| m.store_error().is_none()));

    fs::write(f.dir.join("bank.json"), "{broken").unwrap();
    m.tick().await;
    m.call(AppModel::quarantine_corrupt_bank).await;
    assert!(m.see(|m| m.store_error().is_none()));
    assert_eq!(m.rev(), 0);
    let notice = m.notice().unwrap();
    assert!(
        notice.starts_with("The unreadable bank was moved to "),
        "{notice}"
    );
}

/// A failure the mapper words generically can still be diagnosed.
#[gpui_kit::test]
async fn a_read_failure_keeps_its_bounded_technical_detail(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut options = f.options();
    options.seams.read_bank =
        Arc::new(|_| Err(anyhow!("disk said: {}", "sector 7 unreadable; ".repeat(40))));
    let mut m = f.model_with(open_store(&f.dir), options, cx).await;
    for _ in 0..2 {
        let failure = m.see(|m| m.store_failure.clone()).unwrap();
        assert_eq!(
            m.see(|m| m.store_error().map(str::to_owned)),
            Some(failure.message)
        );
        let detail = failure
            .technical_detail
            .expect("the banner lost the technical detail");
        assert!(detail.contains("sector 7 unreadable"), "{detail}");
        assert!(detail.chars().count() <= UserFacingError::MAX_TECHNICAL_DETAIL_LENGTH);
        m.tick().await;
    }
}

#[gpui_kit::test]
async fn without_a_store_nothing_is_written_and_every_write_says_why(cx: &mut TestAppContext) {
    wait_for_processes(cx);
    let options = AppModelOptions {
        auto_start_timer: false,
        ..AppModelOptions::default()
    };
    let m = cx.new(|cx| AppModel::with_store(None, options, cx));
    assert!(!m.update(cx, |m, cx| m.set_capture_self_id(true, cx)).await);
    assert_eq!(
        m.read_with(cx, |m, _| m.action_error.clone()).as_deref(),
        Some(BANK_UNAVAILABLE)
    );
    m.update(cx, |m, cx| {
        m.save_draft_settings(settings("/tmp/c.json", ""), cx)
    });
    let error = m.read_with(cx, |m, _| m.action_error.clone()).unwrap();
    assert_eq!(
        error,
        "Settings were not saved: Vani Apply's folder is unavailable."
    );
}

// MARK: What views ask for on every render

#[gpui_kit::test]
async fn the_bank_is_measured_once_for_each_content(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    assert!(m.capture(true).await);
    let small = m.see(AppModel::bank_bytes);
    assert_eq!(
        (0..100).map(|_| m.see(AppModel::bank_bytes)).max(),
        Some(small)
    );
    assert_eq!(f.encodes.get(), 1);
    assert!(m.capture(false).await);
    assert_ne!(m.see(AppModel::bank_bytes), small);
    assert_eq!(f.encodes.get(), 2);
    capture(&f.dir, true);
    m.tick().await;
    assert_eq!(
        m.see(AppModel::bank_bytes),
        small,
        "an external write was not measured again"
    );
}

#[gpui_kit::test]
async fn draft_settings_are_read_at_load_on_a_save_and_on_activation(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    let launched = f.drafts.get();
    for _ in 0..100 {
        m.see(|m| {
            (
                m.draft_settings().clone(),
                m.draft_settings_problem().is_some(),
            )
        });
    }
    assert_eq!(f.drafts.get(), launched);
    m.call(|m, cx| m.save_draft_settings(settings("/tmp/c.json", "/tmp/s"), cx));
    assert_eq!(f.drafts.get(), launched + 1);
    assert_eq!(
        m.see(|m| m.draft_settings.vani_config.clone()),
        "/tmp/c.json"
    );

    f.save_settings("/tmp/external.json", "");
    assert_eq!(
        m.see(|m| m.draft_settings.vani_config.clone()),
        "/tmp/c.json",
        "not read on every access"
    );
    m.call(AppModel::refresh_draft_settings);
    assert_eq!(f.drafts.get(), launched + 2);
    assert_eq!(
        m.see(|m| m.draft_settings.vani_config.clone()),
        "/tmp/external.json"
    );
    f.save_settings("/tmp/third.json", "");
    m.call(AppModel::reload).await;
    assert_eq!(
        m.see(|m| m.draft_settings.vani_config.clone()),
        "/tmp/third.json"
    );
}

#[gpui_kit::test]
async fn a_bad_settings_file_is_a_problem_until_it_is_fixed(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    f.write_settings("{not json");
    m.call(AppModel::refresh_draft_settings);
    assert!(m.see(|m| m.draft_settings_problem.is_some()));
    assert_eq!(
        m.see(|m| m.draft_settings.clone()),
        DraftSettings::default(),
        "a corrupt file shows as defaults"
    );
    f.write_settings("{}");
    m.call(AppModel::refresh_draft_settings);
    assert!(m.see(|m| m.draft_settings_problem.is_none()));
}

/// Written through the displayed settings, a corrupt file's defaults would send the wizard's writes to the default
/// Vani config.
#[gpui_kit::test]
async fn setup_writes_are_refused_when_the_settings_cannot_be_read(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    assert_eq!(
        m.see(AppModel::target_summary_client).refusal,
        None,
        "a missing file is the defaults"
    );
    assert!(m.see(AppModel::board_write_client).is_ok());

    f.save_settings("/tmp/custom-vani.json", "/tmp/custom-state");
    let client = m.see(AppModel::target_summary_client);
    assert_eq!(
        client.config_path.as_deref(),
        Some("/tmp/custom-vani.json"),
        "read now, not at the last refresh"
    );
    assert_eq!(client.state_dir.as_deref(), Some("/tmp/custom-state"));
    let board = m.see(AppModel::board_write_client).unwrap();
    assert_eq!(board.config_path.as_deref(), Some("/tmp/custom-vani.json"));

    f.write_settings("{bad");
    m.call(AppModel::refresh_draft_settings);
    let client = m.see(AppModel::target_summary_client);
    assert!(client.refusal.is_some());
    assert!(client.save("A synthetic summary.").is_err());
    assert!(client.save_identifying_words("synthetic-term").is_err());
    assert!(client.load().is_err());
    assert!(m.see(AppModel::board_write_client).is_err());
}

// MARK: Edits and the log

#[gpui_kit::test]
async fn the_first_edit_makes_the_bank(cx: &mut TestAppContext) {
    let f = Fixture::new();
    assert_eq!(leaf(&f.dir.join("bank.json")), PathProbeLeaf::Absent);
    let mut m = f.model(cx).await;
    assert!(!m.captures());
    assert!(m.capture(true).await);
    assert_eq!(m.error(), None);
    let disk = open_store(&f.dir).read().unwrap();
    assert_eq!((disk.rev, m.rev()), (1, 1));
    assert!(disk.bank.settings.capture_self_id && m.captures());
    assert!(disk.bank.answers.is_empty());
}

#[gpui_kit::test]
async fn an_answer_in_any_script_is_kept_as_it_was_typed(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    let value = "Ångströmstraße — 東京 «café» \u{1F9EA}\u{200D}\u{1F9EA} مرحبا \u{2028}e\u{0301}";
    assert!(
        m.call(|m, cx| m.add("Preferred city", FieldKind::Text, value, cx))
            .await
    );
    let key = m.see(|m| m.answers().next().unwrap().key.clone());
    assert_eq!(m.value(&key).as_deref(), Some(value));
    let longer = format!("{value} {value}");
    assert!(m.call(|m, cx| m.edit(&key, &longer, cx)).await);
    assert_eq!(m.value(&key), Some(longer.clone()));
    assert_eq!(
        open_store(&f.dir).read().unwrap().bank.answers[&key].value,
        [longer]
    );
    assert_eq!(m.error(), None);

    assert!(
        m.call(|m, cx| m.add_wording("City you prefer", &key, cx))
            .await
    );
    assert!(
        m.call(|m, cx| m.delete(HashSet::from([key.clone()]), cx))
            .await
    );
    assert_eq!(m.value(&key), None);
    assert!(!m.call(|m, cx| m.edit(&key, "late", cx)).await);
    assert!(m.error().is_some());
}

#[gpui_kit::test]
async fn a_site_is_disabled_once_and_enabled_again(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let mut m = f.model(cx).await;
    for _ in 0..2 {
        assert!(
            m.call(|m, cx| m.disable("https://jobs.lever.co/x", cx))
                .await
        );
    }
    assert_eq!(
        m.see(|m| m.settings().disabled_hosts.clone()),
        ["jobs.lever.co"]
    );
    assert!(m.call(|m, cx| m.enable("jobs.lever.co", cx)).await);
    assert!(m.see(|m| m.settings().disabled_hosts.is_empty()));
    assert!(!m.call(|m, cx| m.disable("not a host", cx)).await);
    assert_eq!(
        m.error().as_deref(),
        Some("“not a host” is not a hostname (for example jobs.lever.co).")
    );
}

/// An activity file over the store's cap: the edit still lands, and the log already on screen stays.
#[gpui_kit::test]
async fn an_oversized_log_keeps_the_previous_list_and_the_edit(cx: &mut TestAppContext) {
    const CAP: usize = 4096;
    let f = Fixture::new();
    let store = || BankStore::new(&f.dir, CAP, BankStore::DEFAULT_LOCK_WAIT);
    capture(&f.dir, true);
    for event in [ActivityEntryEvent::Edit, ActivityEntryEvent::Settings] {
        store().log(&app_entry(event, &[("added", 1)])).unwrap();
    }
    let mut m = f.model_with(store(), f.options(), cx).await;
    m.tick().await;
    let kept = m.see(|m| m.activity.clone());
    assert_eq!(
        kept.iter().map(|e| e.event).collect::<Vec<_>>(),
        [ActivityEntryEvent::Settings, ActivityEntryEvent::Edit]
    );
    let log = f.dir.join("activity.jsonl");
    let mut over = fs::read(&log).unwrap();
    over.resize(CAP + 1, b'\n');
    fs::write(&log, over).unwrap();
    assert!(store().recent_activity(10).is_err());
    assert!(m.capture(false).await);
    let disk = store().read().unwrap();
    assert_eq!((disk.rev, m.rev()), (2, 2));
    assert!(!m.captures());
    assert_eq!(m.see(|m| m.activity.clone()), kept);
}

/// A refresh whose read started before Clear must not put the cleared entries back when it lands after it.
#[gpui_kit::test]
async fn a_log_read_from_before_a_clear_does_not_restore_it(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let store = open_store(&f.dir);
    let log = |event| store.log(&app_entry(event, &[])).unwrap();
    log(ActivityEntryEvent::Edit);
    log(ActivityEntryEvent::Settings);
    let held = Arc::<Held>::default();
    let mut options = f.options();
    let parked = Arc::clone(&held);
    options.seams.read_activity = Arc::new(move |store| {
        let entries = recent_activity(store);
        parked.park();
        entries
    });
    let mut m = f.model_with(open_store(&f.dir), options, cx).await;
    m.tick().await;
    assert_eq!(m.see(|m| m.activity.len()), 2);

    log(ActivityEntryEvent::Export);
    held.arm();
    let refresh = m.call(AppModel::reload_if_changed);
    held.entered(m.cx).await;
    m.call(AppModel::clear_activity).await;
    assert_eq!(m.see(|m| m.activity.len()), 0);
    assert_eq!(m.notice().as_deref(), Some("Cleared the activity log."));
    held.release();
    refresh.await;
    assert_eq!(
        m.see(|m| m.activity.len()),
        0,
        "the read from before the clear restored the cleared entries"
    );
    log(ActivityEntryEvent::Edit);
    m.tick().await;
    assert_eq!(m.see(|m| m.activity.len()), 1);
}

// MARK: Import, restore and export

/// A model over a bank with one answer, "kept".
async fn kept<'a>(f: &Fixture, cx: &'a mut TestAppContext) -> (Model<'a>, Vec<u8>) {
    put(&f.dir, answer("kept", "stored"));
    let m = f.model(cx).await;
    assert_eq!(m.value("kept").as_deref(), Some("stored"));
    (m, f.bank())
}

fn sparse(path: &Path) -> u64 {
    let bytes = vani_kit::bank::MAX_BANK_BYTES as u64 + 1;
    File::create(path).unwrap().set_len(bytes).unwrap();
    bytes
}

#[gpui_kit::test]
async fn an_import_over_the_cap_is_refused_unread_also_behind_a_link(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, before) = kept(&f, cx).await;
    let huge = f.dir.join("huge.json");
    let bytes = sparse(&huge);
    let mut paths = vec![huge.clone()];
    #[cfg(unix)]
    {
        paths.push(f.dir.join("link.json"));
        std::os::unix::fs::symlink("huge.json", &paths[1]).unwrap();
    }
    for path in paths {
        let started = Instant::now();
        assert!(!m.import(&path).await);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the import read the body"
        );
        assert_eq!(
            m.error().as_deref(),
            Some("Import refused: bank file is larger than 50000000 bytes")
        );
        assert_eq!(m.notice(), None);
        assert_eq!(m.value("kept").as_deref(), Some("stored"));
        assert_eq!(f.bank(), before);
        assert_eq!(fs::metadata(&huge).unwrap().len(), bytes);
    }
}

#[cfg(unix)]
#[gpui_kit::test]
async fn an_import_of_a_pipe_or_a_link_loop_neither_waits_nor_replaces(cx: &mut TestAppContext) {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let (mut m, before) = kept(&f, cx).await;
    let pipe = f.dir.join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    symlink("pipe", f.dir.join("to-pipe.json")).unwrap();
    symlink("b.json", f.dir.join("a.json")).unwrap();
    symlink("a.json", f.dir.join("b.json")).unwrap();
    for name in ["to-pipe.json", "a.json", "missing.json"] {
        let started = Instant::now();
        assert!(!m.import(&f.dir.join(name)).await);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the import waited on {name}"
        );
        let error = m.error().unwrap();
        assert!(error.starts_with("Import refused: "), "{error}");
        assert!(!error.contains("50000000"), "{error}");
        assert_eq!(m.notice(), None);
        assert_eq!(f.bank(), before);
    }
}

#[cfg(unix)]
#[gpui_kit::test]
async fn an_import_follows_a_link_to_a_small_bank(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, _) = kept(&f, cx).await;
    export(&f.dir.join("incoming.json"), &[answer("aa", "v")]);
    let link = f.dir.join("link.json");
    std::os::unix::fs::symlink("incoming.json", &link).unwrap();
    assert!(m.import(&link).await);
    assert_eq!(m.error(), None);
    assert_eq!(m.value("aa").as_deref(), Some("v"));
    assert_eq!(m.value("kept"), None);
    assert_eq!(m.notice().as_deref(), Some("Imported 1 answers."));
}

#[gpui_kit::test]
async fn a_checked_import_changes_nothing_until_it_is_confirmed(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, before) = kept(&f, cx).await;
    let incoming = f.dir.join("backup-2026.json");
    export(
        &incoming,
        &[
            answer("city", "Paris"),
            answer("passport number", "X1234567"),
        ],
    );
    let p = m
        .call(|m, cx| m.prepare_import(incoming, cx))
        .await
        .unwrap();
    assert_eq!(m.error(), None);
    assert_eq!(p.file_name, "backup-2026.json");
    assert_eq!(
        (
            p.current_answer_count,
            p.incoming_answer_count,
            p.dropped_secret_count,
            p.base_rev
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(m.rev(), 1);
    assert_eq!(f.bank(), before);
    assert!(open_store(&f.dir).recent_activity(10).unwrap().is_empty());
    assert!(!m.see(AppModel::has_pre_import_backup));
}

#[gpui_kit::test]
async fn an_import_keeps_a_backup_that_can_be_restored(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, _) = kept(&f, cx).await;
    let incoming = f.dir.join("incoming.json");
    export(&incoming, &[answer("city", "Paris")]);
    assert!(m.import(&incoming).await);
    assert!(m.see(AppModel::has_pre_import_backup));
    assert_eq!(m.rev(), 2);
    assert_eq!(
        (m.value("city").as_deref(), m.value("kept")),
        (Some("Paris"), None)
    );

    assert!(m.call(AppModel::restore_pre_import_backup).await);
    assert!(!m.see(AppModel::has_pre_import_backup));
    assert_eq!(m.rev(), 3);
    assert_eq!(
        (m.value("kept").as_deref(), m.value("city")),
        (Some("stored"), None)
    );
    assert_eq!(
        m.notice().as_deref(),
        Some("Restored 1 answer from the previous bank.")
    );
}

/// Another browser writes while the question is open.
#[gpui_kit::test]
async fn an_import_is_refused_when_the_bank_changed_meanwhile(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, _) = kept(&f, cx).await;
    let incoming = f.dir.join("incoming.json");
    export(&incoming, &[answer("city", "Paris")]);
    let pending = m
        .call(|m, cx| m.prepare_import(incoming, cx))
        .await
        .unwrap();
    put(&f.dir, answer("other", "yes"));
    assert!(!m.call(|m, cx| m.commit_import(pending, cx)).await);
    assert!(m.error().is_some());
    assert!(!m.see(AppModel::has_pre_import_backup));
    assert_eq!(m.rev(), 2);
    assert_eq!(
        (m.value("other").as_deref(), m.value("city")),
        (Some("yes"), None)
    );
}

/// An export asked for while the first read still waits for the lock has the answers, or fails: never an empty bank.
#[gpui_kit::test]
async fn an_export_before_the_first_read_ends_has_the_answers(cx: &mut TestAppContext) {
    let f = Fixture::new();
    put(&f.dir, answer("city", "Paris"));
    let held = lock_bank(&f.dir);
    let mut m = f.unread(open_store(&f.dir), f.options(), cx);
    let exporting = m.call(|m, cx| m.export_data(false, cx));
    drop(held);
    let (data, _) = exporting.await.unwrap();
    assert!(String::from_utf8(data).unwrap().contains("Paris"));

    let f = Fixture::new();
    fs::write(f.dir.join("bank.json"), "{torn").unwrap();
    let held = lock_bank(&f.dir);
    let mut m = f.unread(open_store(&f.dir), f.options(), m.cx);
    let exporting = m.call(|m, cx| m.export_data(false, cx));
    drop(held);
    assert_eq!(exporting.await, None);
    assert!(m.error().unwrap().starts_with("Export failed: "));
}

/// With the contacts moved to Jarvis, an export that could not get them from it must not fall back to the contact
/// answers an older import left in the bank.
#[gpui_kit::test]
async fn an_export_leaves_out_stale_contacts_when_jarvis_gives_none(cx: &mut TestAppContext) {
    let f = Fixture::new();
    put(&f.dir, answer("email", "stale-contact@example.invalid"));
    put(&f.dir, answer("why this team", "A synthetic answer."));
    contacts::write(&f.dir);
    let mut m = f.model(cx).await;
    let (data, warning) = m.call(|m, cx| m.export_data(true, cx)).await.unwrap();
    assert!(
        warning.is_some(),
        "Jarvis is not configured: the export says so"
    );
    let exported = String::from_utf8(data).unwrap();
    assert!(!exported.contains("stale-contact"), "{exported}");
    assert!(exported.contains("A synthetic answer."));
}

#[gpui_kit::test]
async fn a_cleared_bank_is_empty_and_its_backup_is_gone(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let (mut m, _) = kept(&f, cx).await;
    m.call(AppModel::clear_bank).await;
    assert_eq!(m.see(|m| m.answers().count()), 0);
    assert_eq!(
        m.notice().as_deref(),
        Some("Cleared all saved answers from the bank.")
    );
    assert!(open_store(&f.dir).read().unwrap().bank.answers.is_empty());
}

// MARK: Errors in the window

fn coordinator(cx: &mut TestAppContext) -> Entity<FeedbackCoordinator> {
    cx.new(|_| {
        FeedbackCoordinator::with(
            FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT,
            crate::accessibility_controls::AccessibilityAnnouncer::new(|_, _| {}),
        )
    })
}

#[gpui_kit::test]
async fn a_failed_edit_goes_to_the_sheet_that_is_up_else_to_the_window(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let feedback = coordinator(cx);
    let options = AppModelOptions {
        feedback: Some(feedback.clone()),
        ..f.options()
    };
    let mut m = f.model_with(open_store(&f.dir), options, cx).await;
    let sheet = Rc::<std::cell::RefCell<Option<String>>>::default();
    let slot = Rc::clone(&sheet);
    let scope = feedback.update(m.cx, |c, _| {
        c.push_error_scope(move |message, _| {
            *slot.borrow_mut() = Some(message.to_owned());
            true
        })
    });
    assert!(!m.call(|m, cx| m.edit("does not exist", "value", cx)).await);
    assert!(sheet.borrow().is_some());
    assert_eq!(
        m.error(),
        None,
        "the sheet that shows it keeps the window's alert away"
    );

    feedback.update(m.cx, |c, _| c.pop_error_scope(scope));
    *sheet.borrow_mut() = None;
    assert!(!m.call(|m, cx| m.edit("does not exist", "value", cx)).await);
    assert!(sheet.borrow().is_none());
    let error = m.error().unwrap();
    assert_eq!(
        feedback.read_with(m.cx, |c, _| c.current_alert().map(|a| a.message.clone())),
        Some(error)
    );
    // The alert's end is the error's.
    feedback.update(m.cx, |c, cx| c.dismiss_alert(None, cx));
    m.cx.run_until_parked();
    assert_eq!(m.error(), None);
}

#[gpui_kit::test]
async fn a_problem_that_repeats_with_every_reload_is_one_alert(cx: &mut TestAppContext) {
    let f = Fixture::new();
    f.write_settings("{bad");
    let feedback = coordinator(cx);
    let options = AppModelOptions {
        feedback: Some(feedback.clone()),
        ..f.options()
    };
    let mut m = f.model_with(open_store(&f.dir), options, cx).await;
    for _ in 0..10 {
        m.call(AppModel::reload).await;
    }
    let raised = feedback.read_with(m.cx, |c, _| {
        c.current_alert().iter().len() + c.pending_alerts().len()
    });
    assert_eq!(raised, 1);
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn the_agent_summary_promises_only_what_the_host_can_start(cx: &mut TestAppContext) {
    let f = Fixture::new();
    let options = AppModelOptions {
        vani: Some(f.dir.join("vani")),
        ..f.options()
    };
    let m = f.model_with(open_store(&f.dir), options, cx).await.m;
    m.update(cx, |m, _| m.agent_answers = Some(false));
    let summary = |cx: &mut TestAppContext| m.read_with(cx, |m, _| m.agent_summary());
    assert!(
        summary(cx).contains("browsers cannot ask"),
        "{}",
        summary(cx)
    );
    fs::write(f.dir.join(agent::HELPER_NAME), "").unwrap();
    assert!(
        summary(cx).contains("starts when Chrome asks"),
        "{}",
        summary(cx)
    );
}
