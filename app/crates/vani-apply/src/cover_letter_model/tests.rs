//! The cover letter flow in this process against a fake `vani jobs cover`: what Use binds and logs, the order of
//! the bank lookup, hostile letter files, a hung child, held locks and models that go away.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::time::Duration;

use gpui_kit::{AppContext as _, TestAppContext};
use serde_json::{Value, json};
use vani_kit::native_protocol::{self, OpenResume};
use vani_kit::resume_page_key::posting_key;

use super::*;
use crate::accessibility_controls::AccessibilityAnnouncer;
use crate::jobs_fixture::*;
use crate::model_work::Completion;

const BODY: &str = "Dear team, a short synthetic letter.";
const POSTING: &str = "https://boards.greenhouse.io/acme/jobs/1";
const APPLY: &str = "https://jobs.lever.co/acme/role-1";
const USED: &str = "v1 is the letter the browser may attach.";
const UNREADABLE: &str = "The used letter could not be read.";
const PDF: &[u8] = b"%PDF-1.4\ncover-letter\n";

/// The fake's folder holds the app's bank in bank/ and vani's state in state/; `use.wait` and `build.wait` hold a
/// call for that many seconds.
struct Rig(FakeVani);

impl Rig {
    fn new() -> Self {
        Self::with(Some(BODY.as_bytes()), None)
    }

    fn with(text: Option<&[u8]>, pdf: Option<&[u8]>) -> Self {
        let r = Self(FakeVani::new(
            r#"
case " $* " in
*" build "*) [ -f "$d/build.wait" ] && sleep "$(cat "$d/build.wait")"; cat "$d/build.json" ;;
*" use "*) [ -f "$d/use.wait" ] && exec sleep "$(cat "$d/use.wait")"; [ -f "$d/use.slow" ] && sleep 0.5; cat "$d/use.json" ;;
esac
"#,
        ));
        std::fs::create_dir_all(r.letters_of_vani()).unwrap();
        std::fs::create_dir(r.0.path("bank")).unwrap();
        r.0.put("build.json", r#"{"version":1,"pdf":false}"#);
        let mut used = json!({"version": 1, "pdf": pdf.is_some(), "text_path": r.letters_of_vani().join("v1.txt")});
        if let Some(text) = text {
            std::fs::write(r.letters_of_vani().join("v1.txt"), text).unwrap();
        }
        if let Some(pdf) = pdf {
            std::fs::write(r.letters_of_vani().join("v1.pdf"), pdf).unwrap();
            used["pdf_path"] = json!(r.letters_of_vani().join("v1.pdf"));
        }
        r.0.write("use.json", &used);
        r
    }

    fn letters_of_vani(&self) -> PathBuf {
        self.0.path("state/letters")
    }

    fn says_text_is(&self, path: &Path) {
        self.0.write(
            "use.json",
            &json!({"version": 1, "pdf": false, "text_path": path}),
        );
    }

    fn store(&self) -> Arc<BankStore> {
        self.store_waiting(Duration::from_secs(5))
    }

    fn store_waiting(&self, wait: Duration) -> Arc<BankStore> {
        Arc::new(BankStore::new(
            self.0.path("bank"),
            BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
            wait,
        ))
    }

    /// What the browsers' copies are kept in.
    fn letters(&self) -> CoverStore {
        CoverStore::new(self.0.path("bank/letters"), CoverStore::DEFAULT_LOCK_WAIT)
    }

    fn body_for(&self, key: &str) -> Option<String> {
        self.letters().get(key).unwrap().map(|(_, _, body)| body)
    }

    /// How many letters were recorded as chosen.
    fn chosen(&self) -> usize {
        let activity = self
            .store()
            .recent_activity(BankStore::DEFAULT_ACTIVITY_LIMIT)
            .unwrap();
        let chosen = Some([("chosen".to_owned(), 1)].into());
        activity
            .iter()
            .filter(|e| e.event == ActivityEntryEvent::Cover && e.counts == chosen)
            .count()
    }

    fn client(&self, timeout: Duration) -> CoverLetterClient {
        let mut runner = self.0.runner();
        runner.state_dir = Some(self.0.path("state").to_string_lossy().into_owned());
        CoverLetterClient::new(runner, timeout)
    }

    fn model(&self, cx: &TestAppContext) -> Letter {
        let store = self.store();
        self.model_over(Rc::new(move |_| Some(Arc::clone(&store))), cx)
    }

    fn model_over(
        &self,
        bank: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
        cx: &TestAppContext,
    ) -> Letter {
        self.model_with(
            bank,
            CoverLetterClient::TIMEOUT,
            Rc::new(|_, _| Completion::ready(None)),
            cx,
        )
    }

    fn model_with(
        &self,
        bank: Rc<dyn Fn(&App) -> Option<Arc<BankStore>>>,
        timeout: Duration,
        panel: SavePanel,
        cx: &TestAppContext,
    ) -> Letter {
        let client = self.client(timeout);
        Letter::new(cx, |_| {
            CoverLetterModel::new(Some(Rc::new(move |_| client.clone())), bank, panel, None)
        })
    }
}

type Letter = Driven<CoverLetterModel>;

impl Letter {
    fn using(&mut self, job: &Job) {
        self.update(|m, cx| m.r#use(job, cx));
    }

    async fn ended(&mut self) -> String {
        self.eventually("the end", |m| !m.busy()).await;
        self.status()
    }

    async fn used(&mut self, job: &Job) -> String {
        self.using(job);
        self.ended().await
    }

    fn status(&self) -> String {
        self.read(|m| m.status().to_owned())
    }

    fn busy(&self) -> bool {
        self.read(CoverLetterModel::busy)
    }

    /// Runs until `m` is busy no more, having seen that the UI thread goes on while the work waits.
    async fn still_waiting(&self) {
        self.pause(600).await;
        assert!(
            self.busy(),
            "the use finished while the lock was still held"
        );
        assert_eq!(self.status(), "Using the letter\u{2026}");
    }
}

fn job_at(key: &str, url: Option<&str>, apply_url: Option<&str>) -> Job {
    let job = json!({"key": key, "company": "Acme", "title": "Engineer", "status": "digested", "url": url,
        "apply_url": apply_url});
    serde_json::from_value(job).unwrap()
}

fn job() -> Job {
    job_at(A, Some(POSTING), None)
}

/// Any change will do: it writes the bank, and its lock with it.
fn ask_self_id(bank: &mut vani_kit::bank::Bank) -> anyhow::Result<()> {
    bank.settings.capture_self_id = true;
    Ok(())
}

fn lock(path: &Path) -> std::fs::File {
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path)
        .unwrap();
    file.lock().unwrap();
    file
}

// MARK: Build and Use

#[gpui_kit::test]
async fn build_reports_the_saved_version(cx: &mut TestAppContext) {
    let r = Rig::new();
    let mut m = r.model(cx);
    m.update(|m, cx| m.build(&job(), cx));
    assert!(m.busy());
    assert_eq!(m.status(), "Building the letter\u{2026}");
    assert_eq!(
        m.ended().await,
        "Saved the text of v1. The PDF could not be drawn."
    );
    assert!(m.read(CoverLetterModel::status_is_warning));
    assert_eq!(
        m.read(|m| m.status_key().map(str::to_owned)).as_deref(),
        Some(A)
    );
    r.0.put(
        "build.json",
        r#"{"error":"the model refused","code":"refused"}"#,
    );
    m.update(|m, cx| m.build(&job(), cx));
    assert!(
        m.ended().await.contains("the model refused") || m.status().contains("The model refused")
    );
}

/// One activity entry for one choice, whichever addresses it was saved under, and the browser is served it at both.
#[gpui_kit::test]
async fn use_binds_the_posting_and_apply_addresses_and_the_browser_is_served_both(
    cx: &mut TestAppContext,
) {
    let r = Rig::with(Some(BODY.as_bytes()), Some(PDF));
    let mut m = r.model(cx);
    let (url, apply) = (
        "https://job-boards.greenhouse.io/acme/jobs/42?utm_source=vani",
        "https://jobs.lever.co/acme/role-42?ref=careers",
    );
    let keys = [
        "https://boards.greenhouse.io/acme/jobs/42",
        "https://jobs.lever.co/acme/role-42",
    ];
    assert_eq!([url, apply].map(|u| posting_key(u).unwrap()), keys);
    m.using(&job_at(A, Some(url), Some(apply)));
    assert_eq!(m.status(), "Using the letter\u{2026}");
    assert_eq!(m.ended().await, USED);

    let letters = r.letters();
    assert!(
        letters.info(A).unwrap().is_none(),
        "vani's own key must not be written"
    );
    let entries = keys.map(|k| letters.info(k).unwrap().expect("bound"));
    assert_eq!(
        (&entries[0].text_file, &entries[0].file),
        (&entries[1].text_file, &entries[1].file),
        "kept once"
    );
    assert_eq!(r.chosen(), 1, "two addresses are one choice");

    let opened = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let open: OpenResume = Arc::new(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    });
    let ask = |op: &str, key: &str| {
        let request = json!({"op": op, "key": key});
        Value::Object(native_protocol::handle(
            &request,
            &r.store(),
            Source::Chrome,
            &Default::default(),
            Some(&open),
        ))
    };
    for key in keys {
        let info = ask("coverInfo", key);
        assert_eq!(
            (&info["found"], &info["name"]),
            (&json!(true), &json!("Cover_Letter.pdf")),
            "{key}"
        );
        assert_eq!(
            (&info["bytes"], &info["textBytes"]),
            (&json!(PDF.len()), &json!(BODY.len()))
        );
        assert!(info["body"].is_null() && info["pdf"].is_null());
        let full = ask("coverGet", key);
        assert_eq!(
            (&full["found"], &full["body"]),
            (&json!(true), &json!(BODY)),
            "{key}"
        );
        assert_eq!(full["pdf"], json!("JVBERi0xLjQKY292ZXItbGV0dGVyCg=="));
        assert_eq!(ask("coverOpen", key)["ok"], json!(true), "{key}");
    }
    assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[gpui_kit::test]
async fn use_saves_two_spellings_of_one_address_once(cx: &mut TestAppContext) {
    let r = Rig::new();
    let same = job_at(
        A,
        Some("https://job-boards.greenhouse.io/acme/jobs/77?utm_source=a"),
        Some("https://boards.greenhouse.io/acme/jobs/77?utm_source=b"),
    );
    assert_eq!(r.model(cx).used(&same).await, USED);
    assert_eq!(
        r.body_for("https://boards.greenhouse.io/acme/jobs/77")
            .as_deref(),
        Some(BODY)
    );
    assert_eq!(r.chosen(), 1);
}

/// A job with no http(s) address is refused before vani marks a version used: the browser could never
/// fetch it, and nothing is written or logged.
#[gpui_kit::test]
async fn use_without_a_valid_address_is_refused_before_vani_runs(cx: &mut TestAppContext) {
    let r = Rig::new();
    let mut m = r.model(cx);
    let status = m.used(&job_at(A, None, None)).await;
    assert!(
        status.contains("no http(s) address a browser cover letter can be saved under"),
        "{status}"
    );
    assert!(m.read(CoverLetterModel::status_is_warning));
    let status = m
        .used(&job_at(
            A,
            Some("mailto:jobs@example.invalid"),
            Some("not-a-url"),
        ))
        .await;
    assert!(
        status.contains("posting page has no address a browser cover letter can be saved under"),
        "{status}"
    );
    assert!(r.letters().info(A).unwrap().is_none());
    assert_eq!(r.chosen(), 0);
    assert!(r.0.calls().is_empty());
}

#[gpui_kit::test]
async fn use_with_one_invalid_address_binds_the_other_and_says_so(cx: &mut TestAppContext) {
    let r = Rig::new();
    let mut m = r.model(cx);
    let status = m
        .used(&job_at(
            A,
            Some(POSTING),
            Some("mailto:jobs@example.invalid"),
        ))
        .await;
    for part in ["1 address", "application page", "browser cover letter"] {
        assert!(status.contains(part), "{status}");
    }
    assert!(m.read(CoverLetterModel::status_is_warning));
    assert!(r.body_for(POSTING).is_some());
    assert_eq!(r.chosen(), 1);
}

#[gpui_kit::test]
async fn a_store_that_fills_after_the_first_address_reports_the_other_and_logs_once(
    cx: &mut TestAppContext,
) {
    let r = Rig::new();
    let letters = r.letters();
    for i in 1..CoverStore::MAX_ENTRIES {
        letters
            .put(
                &format!("https://example.invalid/job/{i}"),
                "Cover_Letter.pdf",
                None,
                "filler",
            )
            .unwrap();
    }
    let status = r
        .model(cx)
        .used(&job_at(A, Some(POSTING), Some(APPLY)))
        .await;
    assert!(
        status.contains("1 address") && status.contains("One address was not saved"),
        "{status}"
    );
    assert!(r.body_for(POSTING).is_some() && r.body_for(APPLY).is_none());
    assert_eq!(r.chosen(), 1);
}

#[gpui_kit::test]
async fn a_bad_key_is_refused_before_any_child_runs(cx: &mut TestAppContext) {
    let r = Rig::new();
    let status = r
        .model(cx)
        .used(&job_at("--flag", Some(POSTING), None))
        .await;
    assert_eq!(status, "this posting's key is not one Vani issued");
    assert!(r.0.calls().is_empty());
}

// MARK: The bank's lookup

#[gpui_kit::test]
async fn the_bank_is_looked_up_once_when_use_starts_and_never_for_build(cx: &mut TestAppContext) {
    let r = Rig::new();
    let (asked, store) = (Rc::<Cell<usize>>::default(), r.store());
    let count = Rc::clone(&asked);
    let mut m = r.model_over(
        Rc::new(move |_| {
            count.set(count.get() + 1);
            Some(Arc::clone(&store))
        }),
        cx,
    );
    m.update(|m, cx| m.build(&job(), cx));
    m.ended().await;
    assert_eq!(asked.get(), 0, "build must not look the bank up");
    m.using(&job());
    assert_eq!(
        asked.get(),
        1,
        "use looks it up at once, before the child runs"
    );
    m.ended().await;
    assert_eq!(asked.get(), 1);
}

/// One that only appears while the child runs is not seen, and one that goes away then is still used.
#[gpui_kit::test]
async fn the_bank_found_at_the_start_is_the_one_used(cx: &mut TestAppContext) {
    let nowhere = "The letter was marked used, but this app cannot hand it to the browser.";
    for (at_first, status) in [(false, nowhere), (true, USED)] {
        let r = Rig::new();
        let (asked, store) = (Cell::new(false), r.store());
        let bank = move |_: &App| (asked.replace(true) != at_first).then(|| Arc::clone(&store));
        assert_eq!(r.model_over(Rc::new(bank), cx).used(&job()).await, status);
        assert_eq!(r.body_for(POSTING).is_some(), at_first);
    }
}

// MARK: One at a time

#[gpui_kit::test]
async fn a_second_action_while_one_runs_is_refused_and_starts_no_child(cx: &mut TestAppContext) {
    let r = Rig::new();
    r.0.put("build.wait", "0.4");
    r.0.put("build.json", r#"{"version":1,"pdf":true}"#);
    let mut m = r.model(cx);
    m.update(|m, cx| m.build(&job(), cx));
    m.using(&job());
    m.update(|m, cx| m.delete(&job(), cx));
    m.update(|m, cx| m.export(&job(), cx));
    assert_eq!(m.status(), "Building the letter\u{2026}");
    assert_eq!(m.ended().await, "Saved v1.");
    assert!(!m.read(CoverLetterModel::status_is_warning));
    assert_eq!(r.0.calls().len(), 1, "only the build child may have run");
    m.using(&job());
    m.using(&job());
    m.ended().await;
    assert_eq!(r.0.calls().len(), 2);
}

/// The model goes away mid-call; the letter is still bound and logged.
#[gpui_kit::test]
async fn a_use_ends_even_when_its_model_is_gone(cx: &mut TestAppContext) {
    let r = Rig::new();
    r.0.put("use.slow", "");
    let mut m = r.model(cx);
    m.using(&job());
    let (weak, mut cx) = (m.m.downgrade(), m.cx.clone());
    drop(m);
    eventually(&mut cx, "the letter to be bound", |_| r.chosen() == 1).await;
    assert_eq!(r.body_for(POSTING).as_deref(), Some(BODY));
    eventually(&mut cx, "the model to be released", |_| {
        weak.upgrade().is_none()
    })
    .await;
}

#[gpui_kit::test]
async fn a_hung_child_times_out_off_the_ui_thread_and_frees_the_model(cx: &mut TestAppContext) {
    let r = Rig::new();
    r.0.put("use.wait", "30");
    let store = r.store();
    let bank = Rc::new(move |_: &App| Some(Arc::clone(&store)));
    let panel: SavePanel = Rc::new(|_, _| Completion::ready(None));
    let mut m = r.model_with(bank, Duration::from_secs(1), panel, cx);
    m.using(&job());
    m.pause(500).await;
    assert!(m.busy());
    let status = m.ended().await;
    assert!(status.contains("did not finish"), "{status}");
    assert!(r.body_for(POSTING).is_none());
    m.update(|m, cx| m.build(&job(), cx));
    assert_eq!(
        m.status(),
        "Building the letter\u{2026}",
        "the model is usable again"
    );
    m.ended().await;
}

/// Use logs to the bank, and keeps the letter in a store, each behind a lock. Held by someone else, the wait is off
/// the UI thread, and the use finishes on release.
#[gpui_kit::test]
async fn a_held_lock_does_not_block_the_ui_thread_during_use(cx: &mut TestAppContext) {
    for held in ["bank/bank.lock", "bank/letters/index.lock"] {
        let r = Rig::new();
        r.store().update(ask_self_id).unwrap();
        std::fs::create_dir_all(r.0.path("bank/letters")).unwrap();
        let mut m = r.model(cx);
        let lock = lock(&r.0.path(held));
        m.using(&job());
        m.still_waiting().await;
        drop(lock);
        assert_eq!(m.ended().await, USED, "{held}");
        assert_eq!(r.chosen(), 1);
    }
}

#[gpui_kit::test]
async fn models_using_letters_at_once_leave_a_consistent_store(cx: &mut TestAppContext) {
    let r = Rig::new();
    let key = |i: usize| format!("https://boards.greenhouse.io/acme/jobs/{}", i / 2);
    let mut models: Vec<Letter> = (0..12).map(|_| r.model(cx)).collect();
    for (i, m) in models.iter_mut().enumerate() {
        m.using(&job_at(&format!("fx:k:{i}"), Some(&key(i)), None));
    }
    for (i, m) in models.iter_mut().enumerate() {
        assert_eq!(m.ended().await, USED, "model {i}");
        assert_eq!(r.body_for(&key(i)).as_deref(), Some(BODY));
    }
    assert_eq!(r.chosen(), 12);
}

// MARK: Hostile letter files

#[gpui_kit::test]
async fn unreadable_text_is_never_bound(cx: &mut TestAppContext) {
    let over = vec![b'a'; CoverStore::MAX_TEXT_BYTES + 1];
    let cases: [(&str, Option<&[u8]>); 4] = [
        ("oversized", Some(&over)),
        ("not UTF-8", Some(&[0xff, 0xfe, 0xfd, 0x80])),
        ("empty", Some(b"")),
        ("missing", None),
    ];
    for (what, text) in cases {
        let r = Rig::with(text, None);
        assert_eq!(r.model(cx).used(&job()).await, UNREADABLE, "{what}");
        assert!(r.body_for(POSTING).is_none(), "{what}");
        assert_eq!(r.chosen(), 0, "{what}");
    }
}

#[gpui_kit::test]
async fn text_at_the_cap_and_odd_unicode_round_trip(cx: &mut TestAppContext) {
    let full = "a".repeat(CoverStore::MAX_TEXT_BYTES);
    for body in [
        full.as_str(),
        "Dear team \u{1F600} \u{202E}fdp.exe\u{0301} \u{0000} end",
    ] {
        let r = Rig::with(Some(body.as_bytes()), None);
        assert_eq!(r.model(cx).used(&job()).await, USED);
        assert_eq!(r.body_for(POSTING).as_deref(), Some(body));
    }
}

#[cfg(unix)] // it makes a symbolic link
#[gpui_kit::test]
async fn a_text_outside_vanis_letters_is_refused(cx: &mut TestAppContext) {
    let r = Rig::new();
    let link = r.letters_of_vani().join("link.txt");
    std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
    for path in [
        PathBuf::from("/etc/hosts"),
        r.letters_of_vani().join("../../vani"),
        link,
    ] {
        r.says_text_is(&path);
        assert_eq!(
            r.model(cx).used(&job()).await,
            UNREADABLE,
            "{}",
            path.display()
        );
    }
    assert!(r.body_for(POSTING).is_none());
}

/// Too large a PDF is left out and the text still bound; a PDF that is none refuses the whole letter, text included.
#[gpui_kit::test]
async fn an_oversized_pdf_is_dropped_and_a_fake_one_refuses_the_letter(cx: &mut TestAppContext) {
    let mut big = b"%PDF-".to_vec();
    big.resize(CoverStore::MAX_BYTES + 5, b' ');
    let r = Rig::with(Some(BODY.as_bytes()), Some(&big));
    assert_eq!(r.model(cx).used(&job()).await, USED);
    assert!(
        r.letters()
            .get(POSTING)
            .unwrap()
            .is_some_and(|(_, pdf, _)| pdf.is_none())
    );

    let r = Rig::with(Some(BODY.as_bytes()), Some(b"not a pdf"));
    let status = r.model(cx).used(&job()).await;
    assert!(status.contains("not a PDF"), "{status}");
    assert!(r.body_for(POSTING).is_none());
}

// MARK: Store failures

#[gpui_kit::test]
async fn a_letter_that_cannot_be_kept_is_reported_and_not_logged(cx: &mut TestAppContext) {
    let r = Rig::new();
    // The letters folder is a file, so the store cannot create it.
    r.0.put("bank/letters", "x");
    let mut m = r.model(cx);
    let status = m.used(&job()).await;
    assert!(
        !status.is_empty() && status != USED && status != "Using the letter\u{2026}",
        "{status}"
    );
    assert!(m.read(CoverLetterModel::status_is_warning));
    assert_eq!(r.chosen(), 0, "a failed bind must not log a chosen letter");
}

/// The letter is bound and the status says so; only the activity entry is lost.
#[gpui_kit::test]
async fn a_failed_log_does_not_undo_the_use(cx: &mut TestAppContext) {
    let r = Rig::new();
    let store = r.store_waiting(Duration::from_millis(200));
    store.update(ask_self_id).unwrap();
    let lock = lock(&r.0.path("bank/bank.lock"));
    let status = r
        .model_over(Rc::new(move |_| Some(Arc::clone(&store))), cx)
        .used(&job())
        .await;
    assert_eq!(status, USED);
    drop(lock);
    assert_eq!(r.chosen(), 0);
}

// MARK: Export and Delete

#[gpui_kit::test]
async fn a_stored_letter_is_exported_as_its_pdf_or_its_text(cx: &mut TestAppContext) {
    let r = Rig::new();
    let asked = Rc::<RefCell<Vec<String>>>::default();
    let (names, folder) = (Rc::clone(&asked), r.0.dir().to_owned());
    let panel: SavePanel = Rc::new(move |name, _| {
        names.borrow_mut().push(name.to_owned());
        // The third time, Cancel.
        Completion::ready((names.borrow().len() < 3).then(|| folder.join(format!("out-{name}"))))
    });
    let store = r.store();
    let mut m = r.model_with(
        Rc::new(move |_| Some(Arc::clone(&store))),
        CoverLetterClient::TIMEOUT,
        panel,
        cx,
    );
    m.update(|m, cx| m.export(&job(), cx));
    assert_eq!(
        m.ended().await,
        "No stored cover letter to export for this job."
    );

    r.letters().put(A, "Cover_Letter.pdf", None, BODY).unwrap();
    m.update(|m, cx| m.export(&job(), cx));
    m.eventually("the text", |m| {
        m.status() == "Exported out-Cover_Letter.txt."
    })
    .await;
    let text = r.0.path("out-Cover_Letter.txt");
    assert_eq!(std::fs::read_to_string(&text).unwrap(), BODY);
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&text).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
    }

    r.letters()
        .put(A, "Cover_Letter.pdf", Some(PDF), BODY)
        .unwrap();
    m.update(|m, cx| m.export(&job(), cx));
    m.eventually("the PDF", |m| {
        m.status() == "Exported out-Cover_Letter.pdf."
    })
    .await;
    assert_eq!(
        std::fs::read(r.0.path("out-Cover_Letter.pdf")).unwrap(),
        PDF
    );

    m.update(|m, cx| m.export(&job(), cx));
    m.pause(200).await;
    assert_eq!(asked.borrow().len(), 3);
    assert_eq!(
        m.status(),
        "Exported out-Cover_Letter.pdf.",
        "a cancelled panel says nothing"
    );
    assert!(!m.busy());
}

#[gpui_kit::test]
async fn without_a_bank_there_is_nothing_to_export_or_delete(cx: &mut TestAppContext) {
    let r = Rig::new();
    let mut m = r.model_over(Rc::new(|_| None), cx);
    for step in [CoverLetterModel::export, CoverLetterModel::delete] {
        m.update(|m, cx| step(m, &job(), cx));
        assert_eq!(m.status(), "The cover letter store is unavailable.");
        assert!(!m.busy());
    }
}

#[gpui_kit::test]
async fn each_step_is_announced(cx: &mut TestAppContext) {
    let r = Rig::new();
    let mut m = r.model(cx);
    let said = Rc::<RefCell<Vec<String>>>::default();
    let heard = Rc::clone(&said);
    let feedback = m.cx.new(|_| {
        let announcer =
            AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned()));
        FeedbackCoordinator::with(FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT, announcer)
    });
    m.update(|m, _| m.feedback = Some(feedback));
    m.update(|m, cx| m.build(&job(), cx));
    m.ended().await;
    assert_eq!(
        said.take(),
        [
            "Building the letter\u{2026}",
            "Saved the text of v1. The PDF could not be drawn."
        ]
    );
    m.used(&job()).await;
    assert_eq!(said.take(), ["Using the letter\u{2026}", USED]);
    m.update(|m, cx| m.delete(&job(), cx));
    m.ended().await;
    assert_eq!(
        said.take(),
        [
            "Deleting the letter\u{2026}",
            "No stored cover letter to delete for this job."
        ]
    );
    r.letters().put(A, "Cover_Letter.pdf", None, BODY).unwrap();
    m.update(|m, cx| m.delete(&job(), cx));
    m.ended().await;
    assert_eq!(
        said.take(),
        [
            "Deleting the letter\u{2026}",
            "Deleted the stored cover letter for this job."
        ]
    );
}
