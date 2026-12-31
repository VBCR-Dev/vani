//! A fake `vani jobs resume` and the replies it gives, shared by the tests of the Studio window's model and views.
//! It records each argument list in calls.log and each render's stdin, and replies from files beside it. Every id,
//! company and sentence is made up; the PDFs are generated and carry no name.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{AnyWindowHandle, App, AppContext as _, Context, Entity, TestAppContext};
use serde_json::{Value, json};
use vani_kit::bank_store::BankStore;
use vani_kit::jobs::Job;
use vani_kit::resume_draft_store::ResumeDraftStore;
use vani_kit::resume_edit::ResumeDraftPlace;
use vani_kit::resume_studio::{ResumeFailure, ResumeStudioClient, ResumeStudioClientTimeouts};

use super::ResumeStudioEditor;
use crate::jobs_fixture::{A, FakeVani, eventually, wait_for_processes};
use crate::resume_studio_model::ResumeStudioModel;
use crate::resume_studio_views::ResumeStudioWindow;
use crate::test_app::{self, TestApp};

// argv is always `jobs resume VERB ...`: dispatch on the verb, never on text an owner typed (an instruction that
// says "show" or "v2" must not look like a verb or a version).
const VANI: &str = r#"
v=''
for a in "$@"; do case "$a" in v[0-9]*) v="$a" ;; esac; done
case "$3" in
show)
    f="$d/show-$v.json"; [ -n "$v" ] && [ -f "$f" ] || f="$d/show.json"
    cat "$f"; [ -f "$d/show.fail" ] && exit 1; [ -f "$d/show-$v.fail" ] && exit 1; exit 0 ;;
use) cat "$d/use.json"; exit 0 ;;
revalidate) cat "$d/revalidate.json"; exit 0 ;;
render)
    case " $* " in *" --fit "*) kind=fit ;; *) kind=preview ;; esac
    cat > "$d/stdin-$kind.json"
    if [ -f "$d/slow" ]; then echo $$ > "$d/pid"; exec sleep 30; fi
    cat "$d/$kind.json"
    [ -f "$d/$kind.fail" ] && exit 1
    exit 0 ;;
build)
    case " $* " in
    *" --dry-run "*) cat "$d/dry.json"; [ -f "$d/dry.fail" ] && exit 1; exit 0 ;;
    esac
    if [ -f "$d/slowbuild" ]; then echo $$ > "$d/pid"; exec sleep 30; fi
    cat "$d/build.json"; [ -f "$d/build.fail" ] && exit 1; exit 0 ;;
diff) cat "$d/diff.json"; [ -f "$d/diff.fail" ] && exit 1; exit 0 ;;
current) cat "$d/current.json"; [ -f "$d/current.fail" ] && exit 1; exit 0 ;;
coverage) cat "$d/coverage.json"; [ -f "$d/coverage.fail" ] && exit 1; exit 0 ;;
gaps)
    case " $* " in
    *" --dry-run "*) cat "$d/gaps-dry.json" ;;
    *) cat "$d/gaps.json" ;;
    esac
    [ -f "$d/gaps.fail" ] && exit 1
    exit 0 ;;
esac
exit 2
"#;

pub(crate) fn pool() -> Value {
    json!({"summary": [{"id": "s1", "text": "Builds data pipelines.", "text_hash": "aaaaaaaaaaaa"},
            {"id": "s2", "text": "Keeps them fast.", "text_hash": "bbbbbbbbbbbb", "follows": "s1"},
            {"id": "s3", "text": "Writes Kubernetes operators.", "text_hash": "cccccccccccc"}],
        "summary_sections": ["Summary"],
        "reorderable_sections": ["Projects", "Open Source"],
        "headings": [{"section": "Experience", "entry": "job1"}, {"section": "Education", "entry": "edu"}],
        "entries": [
            {"id": "job1", "title": "ML Engineer", "org": "Acme", "dates": "2022 – 2024", "sections": ["Experience"],
                "bullets": [{"id": "j1", "text": "Trained models.", "text_hash": "111111111111"},
                    {"id": "j2", "text": "Shipped them.", "text_hash": "222222222222", "follows": "j1"},
                    {"id": "j3", "text": "Watched them.", "text_hash": "333333333333", "follows": "j2"},
                    {"id": "j4", "text": "Used CUDA kernels.", "text_hash": "444444444444"}]},
            {"id": "projA", "title": "Project A", "sections": ["Projects", "Open Source"],
                "bullets": [{"id": "p1", "text": "Built a compiler.", "text_hash": "555555555555"},
                    {"id": "p2", "text": "Wrote docs.", "text_hash": "666666666666"}]},
            {"id": "projB", "title": "Project B", "sections": ["Projects", "Open Source"],
                "bullets": [{"id": "q1", "text": "Built a router.", "text_hash": "777777777777"}]},
            {"id": "edu", "title": "BS Computer Science", "sections": ["Education"],
                "bullets": [{"id": "e1", "text": "Graduated.", "text_hash": "888888888888"}]}],
        "base": {"sections": [
                {"title": "Summary", "bullets": ["s1"]},
                {"title": "Experience", "entries": [{"entry": "job1", "bullets": ["j1", "j2"]}]},
                {"title": "Projects", "entries": [{"entry": "projA", "bullets": ["p1"]}]},
                {"title": "Open Source"},
                {"title": "Education", "entries": [{"entry": "edu", "bullets": []}]}],
            "jd_keywords": ["CUDA"]}})
}

pub(crate) fn selection() -> Value {
    json!({"sections": [
            {"title": "Summary", "bullets": ["s1", "s2"]},
            {"title": "Experience", "entries": [{"entry": "job1", "bullets": ["j1", "j2", "j3"]}]},
            {"title": "Projects", "entries": [{"entry": "projA", "bullets": ["p1"], "title": "Compiler"}]},
            {"title": "Education", "entries": [{"entry": "edu", "bullets": []}]}],
        "jd_keywords": ["Kubernetes", "CUDA"]})
}

pub(crate) fn selection2() -> Value {
    json!({"sections": [
            {"title": "Summary", "bullets": ["s3"]},
            {"title": "Experience", "entries": [{"entry": "job1", "bullets": ["j1", "j2"]}]},
            {"title": "Education", "entries": [{"entry": "edu", "bullets": []}]}],
        "jd_keywords": ["Kubernetes"]})
}

/// Of `pdf(b'A')`, v3's.
pub(crate) const SHA3: &str = "d4ea4f45f3e8a4abfe61478ac2db625e1e2111c1e81551b90dab051fbd57d0ff";
/// Of `pdf(b'B')`, v4's.
const SHA4: &str = "6479d6a5f513b23f115434e856d3f5542ed2c5ad62bf1c31e6a2a8e7f9fbc1a0";

pub(crate) fn pdf(fill: u8) -> Vec<u8> {
    let mut data = b"%PDF-1.4\n".to_vec();
    data.resize(data.len() + 1500, fill);
    data
}

/// `fields` over `value`, a null taking a field out.
pub(crate) fn with(mut value: Value, fields: &Value) -> Value {
    for (key, field) in fields.as_object().unwrap() {
        if field.is_null() {
            value.as_object_mut().unwrap().remove(key);
        } else {
            value[key] = field.clone();
        }
    }
    value
}

/// A tailored version that fits and was vouched for afresh, with these fields over it.
pub(crate) fn version(n: i64, fields: &Value) -> Value {
    let usual = json!({"schema": 2, "key": A, "version": n, "source": "tailored",
        "cost": {"usd": 0.031, "complete": false, "turns": 2},
        "checks": {"eligibility": "current", "lint": "passed", "fit": "passed", "figures": "verified"}, "pages": 2,
        "created": "2026-10-25T12:00:00Z", "current": false, "used": false, "eligibility": {"state": "current"}});
    with(usual, fields)
}

/// `show`'s reply for these versions, with the fields over it: v3 is current and v2 in use.
pub(crate) fn shown(version: i64, versions: &[Value], fields: &Value) -> Value {
    let usual = json!({"key": A, "eligibility_checked": true, "current": 3, "used": 2, "version": version,
        "versions": versions,
        "keywords": [{"term": "Kubernetes", "n": 3, "target": true}, {"term": "CUDA", "n": 1, "gap": true}],
        "pool": pool()});
    with(usual, fields)
}

pub(crate) fn job() -> Job {
    let job = json!({"key": A, "company": "Alpha Labs", "title": "Platform Engineer", "status": "digested",
        "url": "https://boards.greenhouse.io/acme/jobs/123"});
    serde_json::from_value(job).unwrap()
}

pub(crate) fn place(entry: &str) -> ResumeDraftPlace {
    ResumeDraftPlace::Entry(entry.into())
}

pub(crate) struct Rig {
    pub f: FakeVani,
    _bank: tempfile::TempDir,
    pub resume: Entity<ResumeStudioModel>,
    pub e: Entity<ResumeStudioEditor>,
    pub cx: TestAppContext,
}

pub(crate) struct Setup {
    pub job: bool,
    pub versions: bool,
    pub pool: bool,
    pub check_error: Option<&'static str>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            job: true,
            versions: true,
            pool: true,
            check_error: None,
        }
    }
}

impl Rig {
    pub fn new(cx: &TestAppContext) -> Self {
        Self::with(Setup::default(), cx)
    }

    pub fn with(setup: Setup, cx: &TestAppContext) -> Self {
        let mut cx = cx.clone();
        wait_for_processes(&mut cx);
        let f = FakeVani::new(VANI);
        std::fs::create_dir_all(f.path("resumes/.tmp")).unwrap();
        std::fs::write(f.path("v3.pdf"), pdf(b'A')).unwrap();
        std::fs::write(f.path("v4.pdf"), pdf(b'B')).unwrap();
        f.put("preview.json", "");

        let bank = tempfile::tempdir().unwrap();
        let store = Arc::new(BankStore::new(
            bank.path(),
            BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
            BankStore::DEFAULT_LOCK_WAIT,
        ));
        let runner = f.runner();
        let client: Rc<dyn Fn(&App) -> ResumeStudioClient> = Rc::new(move |_| {
            ResumeStudioClient::new(runner.clone(), ResumeStudioClientTimeouts::STANDARD)
        });
        let resume = cx.new(|_| {
            let mut m =
                ResumeStudioModel::new(Some(client), Rc::new(move |_| Some(Arc::clone(&store))));
            m.candidate = Rc::new(|_, _| Some(job()));
            m
        });
        let e = cx.new(|_| ResumeStudioEditor::new(A, resume.clone(), setup.job.then(job)));
        let r = Self {
            f,
            _bank: bank,
            resume,
            e,
            cx,
        };

        let known = json!({"pool": setup.pool.then(pool), "check_error": setup.check_error});
        let show = if setup.versions {
            shown(3, &[r.v3(&json!({})), r.v2()], &known)
        } else {
            shown(0, &[], &with(json!({"current": 0, "used": 0}), &known))
        };
        r.f.write(
            "show.json",
            &with(show, &json!({"check_error": setup.check_error})),
        );
        let stored = json!({"selection": null, "eligibility": null});
        let v2 = with(
            r.v2(),
            &json!({"selection": selection2(), "eligibility": null}),
        );
        let v2 = shown(
            2,
            &[r.v3(&stored), v2],
            &json!({"pool": null, "eligibility_checked": false}),
        );
        r.f.write("show-v2.json", &v2);
        r
    }

    /// v3: fitted, current, with a PDF and its choice.
    pub fn v3(&self, fields: &Value) -> Value {
        self.fitted(
            3,
            "v3.pdf",
            &with(json!({"selection": selection(), "current": true}), fields),
        )
    }

    /// v2: an edit in use whose bullets changed since, never fitted.
    pub fn v2(&self) -> Value {
        version(
            2,
            &json!({"source": "edited", "used": true, "eligibility": {"state": "stale"}}),
        )
    }

    pub fn fitted(&self, n: i64, file: &str, fields: &Value) -> Value {
        let sha = if file == "v3.pdf" { SHA3 } else { SHA4 };
        let pdf = json!({"pdf_path": self.f.path(file), "pdf_sha256": sha, "fit_lines": {"j1": 2, "p1": 3}});
        version(n, &with(pdf, fields))
    }

    /// What a fit that saved v4 says, with these fields over it.
    pub fn saved4(&self, fields: &Value) -> Value {
        let path = self.f.path("v4.pdf");
        let saved = json!({"schema": 1, "key": A, "version": 4, "parent": 3, "source": "edited",
            "checks": {"eligibility": "current", "lint": "passed", "fit": "passed", "figures": "verified"}, "pages": 2,
            "pdf_sha256": SHA4, "created": "2026-10-25T12:30:00Z", "current_moved": true,
            "pdf_path": path});
        with(saved, fields)
    }

    /// After a fit, `show` names v4 (and its choice) first.
    pub fn show_after_fit(&self) {
        let v4 = self.fitted(
            4,
            "v4.pdf",
            &json!({"source": "edited", "selection": selection2(), "current": true}),
        );
        let v3 = self.v3(&json!({"selection": null, "current": false}));
        self.f
            .write("show-v4.json", &shown(4, &[v4, v3], &json!({"current": 4})));
    }

    /// An unfitted render that left its page at `path`.
    pub fn rendered(&self, path: &std::path::Path) {
        let reply = json!({"key": A, "saved": false, "html_path": path,
            "checks": {"eligibility": "current", "lint": "passed", "fit": "not_run", "figures": "verified"},
            "notes": ["layout not measured"], "keywords": ["kubernetes"],
            "bullets": [{"id": "j1", "text_hash": "111111111111"}]});
        self.f.write("preview.json", &reply);
    }

    /// Another window for the same job, the first gone without a word, as after a crash.
    pub fn reopen(&mut self) {
        let resume = self.resume.clone();
        self.e = self
            .cx
            .new(|_| ResumeStudioEditor::new(A, resume, Some(job())));
    }

    pub fn drafts(&self) -> ResumeDraftStore {
        ResumeDraftStore::beside(self._bank.path())
    }

    /// Has every write of a draft fail, until `path` is deleted.
    pub fn block_drafts(&self) -> PathBuf {
        let folder = self.drafts().path(A).parent().unwrap().to_owned();
        std::fs::write(&folder, "in the way").unwrap();
        folder
    }

    /// Until the draft file holds what the window does.
    pub async fn kept(&mut self) {
        self.until("the draft file", |e, _| e.is_kept()).await;
    }

    pub fn preview_file(&self, body: &str) -> PathBuf {
        let path = self.f.path("resumes/.tmp/preview-424242.html");
        std::fs::write(&path, body).unwrap();
        path
    }

    pub fn fails(&self, step: &str, code: &str, message: &str) {
        self.f.write(
            &format!("{step}.json"),
            &json!({"error": message, "code": code}),
        );
        self.f.put(&format!("{step}.fail"), "");
    }

    pub fn stdin(&self, kind: &str) -> Value {
        crate::jobs_fixture::read_json(&self.f.path(&format!("stdin-{kind}.json")))
    }

    pub fn calls(&self) -> Vec<String> {
        self.f.calls()
    }

    pub fn last_call(&self) -> String {
        self.calls().pop().unwrap_or_default()
    }

    pub fn calls_with(&self, part: &str) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c.contains(part))
            .collect()
    }

    pub fn update<R>(
        &mut self,
        change: impl FnOnce(&mut ResumeStudioEditor, &mut Context<ResumeStudioEditor>) -> R,
    ) -> R {
        self.e.update(&mut self.cx, change)
    }

    pub fn read<R>(&self, look: impl FnOnce(&ResumeStudioEditor) -> R) -> R {
        self.e.read_with(&self.cx, |e, _| look(e))
    }

    /// The same, for what also reads the app.
    pub fn ask<R>(&self, look: impl FnOnce(&ResumeStudioEditor, &App) -> R) -> R {
        self.e.read_with(&self.cx, look)
    }

    pub async fn open(&mut self) {
        self.update(|e, cx| e.open(cx)).await;
    }

    /// Switches j3 off: the smallest edit.
    pub fn edit(&mut self) {
        self.update(|e, cx| e.set_included("j3", false, &place("job1"), cx));
    }

    pub fn is_busy(&self) -> bool {
        self.resume.read_with(&self.cx, |m, _| m.is_busy())
    }

    pub fn failure(&self) -> Option<ResumeFailure> {
        self.read(|e| e.failure().cloned())
    }

    /// The Studio window on this editor.
    pub async fn studio(&mut self, app: &TestApp, size: (f32, f32)) -> Shown {
        let (e, mut cx) = (self.e.clone(), self.cx.clone());
        Shown::new(app, size, &mut cx, |window, cx| {
            cx.new(|cx| ResumeStudioWindow::over(e, window, cx))
        })
        .await
    }

    pub async fn until(&mut self, what: &str, done: impl Fn(&ResumeStudioEditor, &App) -> bool) {
        let e = self.e.clone();
        eventually(&mut self.cx, what, |cx| done(e.read(cx), cx)).await;
    }

    pub async fn until_file(&mut self, name: &str) {
        let path = self.f.path(name);
        eventually(&mut self.cx, name, |_| path.exists()).await;
    }
}

/// The words on the window's last frame, a line for each: the texts it painted, then what its headings, buttons and
/// fields are called or hold.
pub(crate) fn words(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    use gpui_kit::base::test_support::{ElementSnapshot, TextSnapshot, texts};
    use gpui_kit::test::TestQueryExt as _;
    let (texts, elements) = cx
        .update_window(window, |_, window, _| (texts(window), window.elements()))
        .unwrap();
    let said = |e: &ElementSnapshot| {
        [
            e.label().map(ToOwned::to_owned),
            e.value().map(ToOwned::to_owned),
        ]
    };
    let texts = texts.iter().map(TextSnapshot::text).map(ToOwned::to_owned);
    let named = elements
        .iter()
        .flat_map(said)
        .flatten()
        .filter(|s| !s.is_empty());
    texts.chain(named).collect::<Vec<_>>().join("\n")
}

/// A window under test, with what the tests do to it over and over.
pub(crate) struct Shown {
    pub window: AnyWindowHandle,
    pub cx: TestAppContext,
}

impl Shown {
    pub async fn new<V: gpui_kit::Render>(
        app: &TestApp,
        size: (f32, f32),
        cx: &mut TestAppContext,
        build: impl FnOnce(&mut gpui_kit::Window, &mut App) -> Entity<V> + 'static,
    ) -> Self {
        let (window, _) = app.window(size, cx, build).await;
        Self {
            window,
            cx: cx.clone(),
        }
    }

    pub fn act<R>(&mut self, f: impl FnOnce(&mut gpui_kit::Window, &mut App) -> R) -> R {
        test_app::act(self.window, &mut self.cx, f)
    }

    pub fn click(&mut self, id: impl Into<gpui_kit::ElementId>) {
        use gpui_kit::test::TestWindowExt as _;
        self.act(|window, cx| window.click(id, cx));
    }

    pub fn find(
        &mut self,
        id: impl Into<gpui_kit::ElementId>,
    ) -> Option<gpui_kit::base::test_support::ElementSnapshot> {
        use gpui_kit::test::TestWindowExt as _;
        self.act(|window, _| window.try_find(id))
    }

    /// The accessible name of the element, which is a button's words.
    #[track_caller]
    pub fn label(&mut self, id: impl Into<gpui_kit::ElementId>) -> String {
        self.find(id)
            .and_then(|e| e.label().map(ToString::to_string))
            .unwrap_or_default()
    }

    /// Whether the element is there and takes a click.
    pub fn enabled(&mut self, id: impl Into<gpui_kit::ElementId>) -> bool {
        self.find(id).is_some_and(|e| e.disabled() != Some(true))
    }

    pub fn words(&mut self) -> String {
        self.act(|_, _| ());
        words(self.window, &mut self.cx)
    }

    #[track_caller]
    pub fn says(&mut self, texts: &[&str]) {
        let words = self.words();
        for text in texts {
            assert!(words.contains(text), "{text:?} is not in:\n{words}");
        }
    }

    #[track_caller]
    pub fn does_not_say(&mut self, texts: &[&str]) {
        let words = self.words();
        for text in texts {
            assert!(!words.contains(text), "{text:?} is in:\n{words}");
        }
    }

    pub fn is_open(&mut self) -> bool {
        self.cx.update_window(self.window, |_, _, _| ()).is_ok()
    }
}
