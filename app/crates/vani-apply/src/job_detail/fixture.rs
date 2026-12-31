//! The detail pane in a window over a fake `vani`, for the tests of the views in it. Every name in it is made up.

use std::time::Duration;

use gpui_kit::base::test_support::texts;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ElementId, Entity, IntoElement,
    ParentElement as _, Render, ScrollDelta, Styled as _, TestAppContext, Window, div, point, px,
};
use serde_json::{Value, json};

use super::{JobDetail, jobs};
use crate::feedback_coordinator::FeedbackHost;
use crate::jobs_fixture::{FakeVani, JobsFixture, ROLES, eventually, job, script};
use crate::test_app::{TestApp, act, shows};

pub(crate) const POSTING: &str = "https://boards.greenhouse.io/acme/jobs/123";
pub(crate) const APPLY: &str = "https://jobs.lever.co/acme/abc-def";

/// The pane and the feedback over it, as the main window has them.
struct Page {
    detail: Entity<JobDetail>,
    feedback: Entity<FeedbackHost>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.detail.clone())
            .child(self.feedback.clone())
    }
}

pub(crate) struct Detail {
    pub app: TestApp,
    pub list: JobsFixture,
    /// Answers `jobs retriage`, `jobs resume`, `jobs cover` and `draft`: each from the file of its last word, and
    /// each with exit status 1 when `<file>.fail` is there.
    pub other: FakeVani,
    pub window: AnyWindowHandle,
}

const OTHER: &str = r#"
name="$2-$3"
case "$1" in draft) name=draft; cat > "$d/draft.in" ;; esac
case " $* " in *" --dry-run "*) name="$name-dry" ;; *" --clear "*) name=clear ;; esac
case "$2" in retriage) [ "$name" = clear ] || case "$name" in *-dry) name=retriage-dry ;; *) name=retriage ;; esac ;; esac
if [ -f "$d/$name.wait" ]; then i=0; while [ ! -f "$d/go" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; fi
if [ -f "$d/$name.json" ]; then cat "$d/$name.json"; else printf '{"error":"fake vani: no reply for %s"}\n' "$name"; exit 1; fi
[ -f "$d/$name.fail" ] && exit 1
exit 0
"#;

/// The first role with `fields` over it.
pub(crate) fn first(fields: &Value) -> Value {
    let mut first = job(&ROLES[0]);
    for (key, value) in fields.as_object().unwrap() {
        first[key] = value.clone();
    }
    first
}

/// The first role, with its two addresses and a description, and `fields` over it.
pub(crate) fn posted(fields: &Value) -> Value {
    let mut posted =
        first(&json!({"url": POSTING, "apply_url": APPLY, "description": "A made-up posting."}));
    for (key, value) in fields.as_object().unwrap() {
        posted[key] = value.clone();
    }
    posted
}

/// What `jobs list` answers with these rows.
pub(crate) fn page(rows: &[Value]) -> Value {
    json!({"view": "new", "total": rows.len(), "shown": rows.len(), "jobs": rows, "records": rows.len(),
        "counts": {"new": rows.len(), "all": rows.len()}})
}

impl Detail {
    /// A tall window, so all of the detail is on the screen, on the first role of `rows`.
    pub async fn new(rows: &[Value], cx: &mut TestAppContext) -> Self {
        Self::sized((1000., 3200.), rows, cx).await
    }

    pub async fn sized(size: (f32, f32), rows: &[Value], cx: &mut TestAppContext) -> Self {
        let this = Self::unselected(size, rows, cx).await;
        let key = rows[0]["key"].as_str().unwrap().to_owned();
        this.select(Some(&key), cx).await;
        this
    }

    pub async fn unselected(size: (f32, f32), rows: &[Value], cx: &mut TestAppContext) -> Self {
        let app = TestApp::new(cx).await;
        let (list, other) = (JobsFixture::new(), FakeVani::new(OTHER));
        list.write("list.json", &page(rows));
        for row in rows {
            list.write(&format!("show-{}.json", row["key"].as_str().unwrap()), row);
        }
        let (rest, listed) = (other.vani(), list.vani());
        let body = format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n'jobs retriage'|'jobs resume'|'jobs cover'|draft*) exec '{}' \"$@\" ;;\nesac\nexec '{}' \"$@\"\n",
            rest.display(),
            listed.display()
        );
        script(&app.path("vani"), &body);
        let feedback = app.models.feedback.clone();
        let (window, _) = app
            .window(size, cx, move |window, cx| {
                let detail = cx.new(|cx| JobDetail::new(window, cx));
                let feedback = cx.new(|cx| FeedbackHost::new(feedback, window, cx));
                cx.new(|_| Page { detail, feedback })
            })
            .await;
        let read = app.models.jobs.update(cx, |m, cx| m.refresh(false, cx));
        read.await;
        app.models.jobs.read_with(cx, |m, _| {
            assert_eq!((m.error(), m.jobs().len()), (None, rows.len()))
        });
        let this = Self {
            app,
            list,
            other,
            window,
        };
        this.act(cx, |_, _| {});
        this
    }

    /// Selects a job and waits for its details, or for why they could not be read.
    pub async fn select(&self, key: Option<&str>, cx: &mut TestAppContext) {
        let key = key.map(str::to_owned);
        let selected = key.clone();
        self.app
            .models
            .jobs
            .update(cx, |m, cx| m.set_selection(selected, cx));
        if key.is_some() {
            eventually(cx, "the details", |cx| {
                let m = jobs(cx).read(cx);
                m.detail().is_some_and(|d| Some(&d.key) == key.as_ref())
                    || m.detail_error().is_some()
            })
            .await;
        }
        self.act(cx, |_, _| {});
    }

    pub fn act<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        act(self.window, cx, f)
    }

    /// Clicks it, scrolled into view first when the detail holds it.
    pub fn click(&self, id: &'static str, cx: &mut TestAppContext) {
        self.reveal(id, cx);
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn reveal(&self, id: &'static str, cx: &mut TestAppContext) {
        const PANE: &str = "jobs.detail.content";
        self.act(cx, |window, cx| {
            let (at, height) = (window.find(id).bounds(), window.viewport_size().height);
            let (margin, held) = (px(60.), window.try_find(PANE).is_some());
            let is_in_pane = window
                .find(id)
                .path()
                .iter()
                .any(|part| *part == ElementId::from(PANE));
            if held && is_in_pane && (at.top() < margin || at.bottom() > height - margin) {
                let by = ScrollDelta::Pixels(point(px(0.), height / 2. - at.center().y));
                window.scroll(PANE, by, cx);
            }
        });
    }

    /// Waits until it is not on the screen: a sheet closes on the frame after its work ends.
    pub async fn until_gone(&self, id: &'static str, cx: &mut TestAppContext) {
        for _ in 0..200 {
            if !self.shows(id, cx) {
                return;
            }
            cx.executor().timer(Duration::from_millis(20)).await;
            self.act(cx, |_, _| {});
        }
        panic!("{id} is still there");
    }

    pub fn press(&self, keys: &str, cx: &mut TestAppContext) {
        self.act(cx, |window, cx| window.press(keys, cx));
    }

    pub fn shows(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        shows(self.window, id, cx)
    }

    pub fn is_disabled(&self, id: &'static str, cx: &mut TestAppContext) -> bool {
        self.act(cx, |window, _| window.find(id).disabled() == Some(true))
    }

    /// Every text of the window, and the name of every control when the test runs `in_own_process!()`; what is below
    /// the fold too.
    pub fn texts(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.act(cx, |window, _| said(window))
    }

    /// Each of these is on the screen, word for word.
    #[track_caller]
    pub fn says(&self, wanted: &[&str], cx: &mut TestAppContext) {
        let texts = self.texts(cx);
        for wanted in wanted {
            assert!(
                texts.iter().any(|t| t == wanted),
                "{wanted:?} is not among {texts:#?}"
            );
        }
    }

    /// None of these is anywhere on the screen.
    #[track_caller]
    pub fn never_says(&self, unwanted: &[&str], cx: &mut TestAppContext) {
        let texts = self.texts(cx);
        for unwanted in unwanted {
            assert!(
                !texts.iter().any(|t| t.contains(unwanted)),
                "{unwanted:?} is among {texts:#?}"
            );
        }
    }

    /// Waits for a text that holds `part`, and returns it.
    pub async fn until_says(&self, part: &str, cx: &mut TestAppContext) -> String {
        let window = self.window;
        let mut found = None;
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while found.is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "{part:?} is not among {seen:#?}"
            );
            cx.executor().timer(Duration::from_millis(20)).await;
            act(window, cx, |window, _| {
                seen = said(window);
                found = seen.iter().find(|t| t.contains(part)).cloned();
            });
        }
        found.unwrap()
    }

    pub async fn until(&self, what: &str, cx: &mut TestAppContext, done: impl Fn(&App) -> bool) {
        eventually(cx, what, |cx| done(cx)).await;
        self.act(cx, |_, _| {});
    }
}

fn said(window: &Window) -> Vec<String> {
    let shown = texts(window).into_iter().map(|t| t.text().to_owned());
    let named = window
        .elements()
        .into_iter()
        .filter_map(|e| e.label().map(str::to_owned));
    shown.chain(named).collect()
}

/// Runs the rest of the test in a process of its own, where every control has the name assistive technology reads.
macro_rules! in_own_process {
    () => {{
        fn here() {}
        let path = std::any::type_name_of_val(&here);
        let rest = path
            .strip_prefix(module_path!())
            .unwrap()
            .trim_start_matches("::");
        let test = rest.split("::").next().unwrap();
        let name = format!("{}::{test}", module_path!().split_once("::").unwrap().1);
        if !crate::test_app::alone_with_a11y_tree(&name) {
            return;
        }
    }};
}
pub(crate) use in_own_process;
