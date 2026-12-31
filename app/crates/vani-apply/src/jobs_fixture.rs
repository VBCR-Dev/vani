//! A fake `vani jobs` for the model tests, and what those tests share. No test here reads a key or the owner's
//! state, and none starts the real vani.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _, Context, Entity, TestAppContext};
use serde_json::{Value, json};
use vani_kit::drafting::{DraftRunner, DraftRunnerOptions};
use vani_kit::exclusions::ExclusionsClient;
use vani_kit::jobs::{JobsClient, JobsClientOptions};

use crate::jobs_model::{JobsModel, JobsModelOptions};
use crate::model_work::Completion;

/// Lets real threads and processes finish the test's work: without it the scheduler refuses to wait for them.
pub(crate) fn wait_for_processes(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
}

/// Waits, at most ten seconds, for work a setter started.
pub(crate) async fn eventually(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut App) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cx.update(&mut done) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        pause(cx, 10).await;
    }
}

pub(crate) async fn pause(cx: &TestAppContext, milliseconds: u64) {
    cx.executor()
        .timer(Duration::from_millis(milliseconds))
        .await;
}

/// Writes an executable shell script, or replaces one. A child does the writing, so no other test's fork can hold
/// the file open for writing when it is run ("text file busy"), and one that is running keeps the old text.
pub(crate) fn script(path: &Path, body: &str) {
    let mut child = Command::new("/bin/sh")
        .args([
            "-c",
            "cat > \"$1.new\" && chmod 700 \"$1.new\" && mv \"$1.new\" \"$1\"",
            "sh",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(body.as_bytes())
        .expect("write the script");
    assert!(child.wait().expect("wait").success());
}

/// Runs the test that calls it again, in a process of its own, for what the whole process shares (the label
/// table). True in that process; the caller returns at once on false.
pub(crate) fn alone(test: &str) -> bool {
    const ALONE: &str = "VANI_APPLY_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let out = Command::new(std::env::current_exe().expect("the test program"))
        .args([test, "--exact", "--nocapture"])
        .env(ALONE, "1")
        .output()
        .expect("run the test");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

pub(crate) fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("read")).expect("json")
}

pub(crate) fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, value.to_string()).expect("write");
}

/// A shell script standing in for `vani`, in a folder of its own. It writes each argument list to calls.log and
/// then does what `body` says, with `$d` the folder.
pub(crate) struct FakeVani {
    folder: tempfile::TempDir,
}

impl FakeVani {
    pub fn new(body: &str) -> Self {
        let f = Self {
            folder: tempfile::tempdir().expect("a folder"),
        };
        script(
            &f.vani(),
            &format!(
                "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '%s\\n' \"$*\" >> \"$d/calls.log\"\n{body}"
            ),
        );
        f
    }

    pub fn dir(&self) -> &Path {
        self.folder.path()
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    pub fn vani(&self) -> PathBuf {
        self.path("vani")
    }

    pub fn put(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).expect("write");
    }

    pub fn write(&self, name: &str, value: &Value) {
        write_json(&self.path(name), value);
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    pub fn remove(&self, name: &str) {
        std::fs::remove_file(self.path(name)).expect("remove");
    }

    /// A runner that finds no key anywhere.
    pub fn runner(&self) -> DraftRunner {
        let none = || Arc::new(|| Ok(None));
        let options = DraftRunnerOptions {
            key: none(),
            decision_key: Some(none()),
            ai_studio_key: none(),
            adzuna_key: none(),
            workflow_key: Arc::new(|_| Ok(None)),
            ..Default::default()
        };
        DraftRunner::new(self.vani(), options)
    }

    pub fn calls(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.path("calls.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    /// The calls that begin with `verb`.
    pub fn calls_to(&self, verb: &str) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c.starts_with(verb))
            .collect()
    }
}

/// A model and the app it lives in.
pub(crate) struct Driven<M: 'static> {
    pub m: Entity<M>,
    pub cx: TestAppContext,
}

impl<M: 'static> Driven<M> {
    pub fn new(cx: &TestAppContext, model: impl FnOnce(&mut Context<M>) -> M) -> Self {
        let mut cx = cx.clone();
        wait_for_processes(&mut cx);
        let m = cx.new(model);
        Self { m, cx }
    }

    pub fn update<R>(&mut self, change: impl FnOnce(&mut M, &mut Context<M>) -> R) -> R {
        self.m.update(&mut self.cx, change)
    }

    pub fn read<R>(&self, look: impl FnOnce(&M) -> R) -> R {
        self.m.read_with(&self.cx, |m, _| look(m))
    }

    pub async fn eventually(&mut self, what: &str, done: impl Fn(&M) -> bool) {
        let m = self.m.clone();
        eventually(&mut self.cx, what, |cx| done(m.read(cx))).await;
    }

    pub async fn pause(&self, milliseconds: u64) {
        pause(&self.cx, milliseconds).await;
    }
}

pub(crate) type Jobs = Driven<JobsModel>;

impl Jobs {
    pub fn over(
        client: Rc<dyn Fn(&App) -> JobsClient>,
        options: JobsModelOptions,
        cx: &TestAppContext,
    ) -> Self {
        Self::new(cx, |cx| JobsModel::new(client, options, cx))
    }

    pub fn refresh(&mut self) -> Completion<()> {
        self.update(|m, cx| m.refresh(false, cx))
    }

    pub fn select(&mut self, key: Option<&str>) {
        self.update(|m, cx| m.set_selection(key.map(str::to_owned), cx));
    }

    pub fn selection(&self) -> Option<String> {
        self.read(|m| m.selection().map(str::to_owned))
    }

    pub fn action_error(&self) -> Option<String> {
        self.read(|m| m.action_error().map(str::to_owned))
    }
}

#[derive(Clone)]
pub(crate) struct Role {
    pub key: &'static str,
    pub company: &'static str,
    pub title: &'static str,
    pub fit: &'static str,
    pub fresh_at: &'static str,
    pub age_days: i64,
    pub relevance: f64,
}

/// In the standard order (rank, then fit). The scatter places them apart
/// (age on a square-root axis, relevance 0-100), so a click on one dot is
/// never within reach of another.
pub(crate) const ROLES: [Role; 4] = [
    Role {
        key: "fx:alpha:1",
        company: "Alpha Labs",
        title: "Platform Engineer",
        fit: "strong_fit",
        fresh_at: "2026-10-10T12:00:00Z",
        age_days: 9,
        relevance: 85.,
    },
    Role {
        key: "fx:delta:4",
        company: "Delta Tools",
        title: "Backend Engineer",
        fit: "strong_fit",
        fresh_at: "2026-10-15T12:00:00Z",
        age_days: 4,
        relevance: 20.,
    },
    Role {
        key: "fx:gamma:3",
        company: "Gamma Works",
        title: "Site Reliability Engineer",
        fit: "adjacent",
        fresh_at: "2026-08-01T12:00:00Z",
        age_days: 79,
        relevance: 60.,
    },
    Role {
        key: "fx:beta:2",
        company: "Beta Systems",
        title: "Data Engineer",
        fit: "partial_fit",
        fresh_at: "2026-10-18T12:00:00Z",
        age_days: 1,
        relevance: 40.,
    },
];

pub(crate) const A: &str = ROLES[0].key;
pub(crate) const B: &str = ROLES[1].key;

pub(crate) fn standard_order() -> Vec<&'static str> {
    ROLES.iter().map(|r| r.key).collect()
}

/// fresh_at descending (RFC 3339 UTC strings order as their times do).
pub(crate) fn fresh_order() -> Vec<&'static str> {
    let mut roles = ROLES.to_vec();
    roles.sort_by(|a, b| b.fresh_at.cmp(a.fresh_at));
    roles.iter().map(|r| r.key).collect()
}

pub(crate) fn strong_order() -> Vec<&'static str> {
    ROLES
        .iter()
        .filter(|r| r.fit == "strong_fit")
        .map(|r| r.key)
        .collect()
}

/// What the app shows for `strong_fit` over this fixture: the labels reply (Go's golden table)
/// with this one word changed, so a test can tell vani's words from the built-in fallback's.
pub(crate) const STRONG_FIT_LABEL: &str = "Best fit";

const VANI: &str = r#"
case "$1 $2" in
"jobs list")
    # One slow list, armed by slow_next_list(): it logs a SIGTERM, and runs until stopped, or for
    # the seconds the file names and then prints the list as it was when it started.
    if [ -f "$d/slow" ]; then
        t=$(cat "$d/slow")
        rm -f "$d/slow"
        cp "$d/list.json" "$d/slow.snap"
        trap 'echo term >> "$d/term.log"; kill $! 2>/dev/null; exit 143' TERM
        sleep "${t:-30}" &
        echo started >> "$d/slow.started"
        wait
        exec cat "$d/slow.snap"
    fi
    case " $* " in
    *" --fit strong_fit "*) exec cat "$d/list-strong.json" ;;
    *" --sort fresh "*) exec cat "$d/list-fresh.json" ;;
    *) exec cat "$d/list.json" ;;
    esac ;;
"labels --json") exec cat "$d/labels.json" ;;
"config exclude")
    # Keeps the lists it is sent, and replies with them; with a refuse file it refuses either.
    if [ -f "$d/refuse" ]; then echo '{"error":"refused by the fake"}'; exit 1; fi
    if [ "$3" = --set ]; then cat > "$d/excluded.json"; fi
    printf '{"exclude":%s,"max_entries":128,"max_descriptions":32,"max_entry_bytes":100}\n' "$(cat "$d/excluded.json")"
    exit 0 ;;
"impressions log") cat >> "$d/impressions.in"; printf '\n' >> "$d/impressions.in"; printf '{"logged":1}\n'; exit 0 ;;
"jobs stats") exec cat "$d/stats.json" ;;
"jobs gaps") exec cat "$d/gaps.json" ;;
"jobs show")
    for last; do :; done
    case "$last" in fx:*) exec cat "$d/show-$last.json" ;; esac ;;
"jobs export") exec cat "$d/export.json" ;;
"audit answer") printf '{"key":"k","verdict":"no","stratum":"manual","p_select":1}\n'; exit 0 ;;
"jobs mark"|"jobs note")
    # Answers only a key set_write_reply gave a reply; any other falls through to the error.
    # With an echo-note file, a note write answers with the text it was given in place of @NOTE@
    # (see echo_note_writes), as vani does; otherwise the reply is fixed.
    case "$4" in fx:*)
        if [ "$2" = note ] && [ -f "$d/echo-note" ] && [ -f "$d/write-$4.json" ]; then exec sed "s/@NOTE@/$5/" "$d/write-$4.json"; fi
        [ -f "$d/write-$4.json" ] && exec cat "$d/write-$4.json" ;; esac ;;
esac
printf '{"error":"fake vani: no reply for %s"}\n' "$1 $2"
exit 1
"#;

/// A fake `vani jobs` over four made-up roles. It records each argument list
/// in calls.log and replies from the JSON files beside it: the list in
/// standard order, by freshness for `--sort fresh`, strong fits only for
/// `--fit strong_fit`; the stats; and each job for `jobs show`.
pub(crate) struct JobsFixture(FakeVani);

impl Deref for JobsFixture {
    type Target = FakeVani;

    fn deref(&self) -> &FakeVani {
        &self.0
    }
}

impl JobsFixture {
    pub fn new() -> Self {
        let f = Self(FakeVani::new(VANI));
        f.write(
            "list.json",
            &page(
                &standard_order(),
                &BTreeMap::new(),
                &json!({"new": 4, "all": 4}),
            ),
        );
        f.write(
            "list-fresh.json",
            &page(
                &fresh_order(),
                &BTreeMap::new(),
                &json!({"new": 4, "all": 4}),
            ),
        );
        f.write(
            "list-strong.json",
            &page(
                &strong_order(),
                &BTreeMap::new(),
                &json!({"new": 4, "all": 4}),
            ),
        );
        f.write("stats.json", &stats());
        f.write("gaps.json", &gaps());
        f.write("excluded.json", &exclusions(&[]));
        // One dry-run export: one role, already exported, so the app asks before saving.
        f.write(
            "export.json",
            &json!({"path": "/x/a.xlsx", "rows": 1, "total": 1, "view": "new", "sort": "default", "missing": [],
                "already_exported": 1, "last_exported_at": "2026-10-27T14:05:00Z", "last_file": "/x/old.xlsx",
                "skipped": 0}),
        );
        // Go's own table, with one word changed so a test can tell it from the built-in one.
        let golden = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../internal/jobview/testdata/labels.golden.json");
        let text = std::fs::read_to_string(golden).expect("the labels");
        let text = text.replace("\"Strong fit\"", &format!("\"{STRONG_FIT_LABEL}\""));
        f.put("labels.json", &text);
        for role in &ROLES {
            f.write(&format!("show-{}.json", role.key), &job(role));
        }
        f
    }

    /// The client the app would make for this `vani`.
    pub fn client(&self) -> Rc<dyn Fn(&App) -> JobsClient> {
        let vani = self.vani();
        Rc::new(move |_| {
            JobsClient::new(
                &vani,
                JobsClientOptions {
                    timeout: Duration::from_secs(10),
                    ..Default::default()
                },
            )
        })
    }

    pub fn exclusions_client(&self) -> Rc<dyn Fn(&App) -> ExclusionsClient> {
        let vani = self.vani();
        Rc::new(move |_| ExclusionsClient::new(&vani, None, None, ExclusionsClient::TIMEOUT))
    }

    /// Makes `vani config exclude` refuse.
    pub fn refuse(&self) {
        self.put("refuse", "");
    }

    /// Puts `extra` after `hook` in the script.
    pub fn hook(&self, hook: &str, extra: &str) {
        let text = std::fs::read_to_string(self.vani()).expect("the script");
        assert!(text.contains(hook), "{hook}");
        script(&self.vani(), &text.replace(hook, &format!("{hook}{extra}")));
    }

    /// What the fake `vani jobs mark` and `jobs note` answer for `key`: the role as `jobs show`
    /// has it, with `fields` over it. Without one, a write to that key fails.
    pub fn set_write_reply(&self, key: &str, fields: &Value) {
        let role = ROLES.iter().find(|r| r.key == key).expect("a role");
        let mut j = job(role);
        merge(&mut j, fields);
        self.write(&format!("write-{key}.json"), &j);
    }

    /// Makes the fake `jobs note` answer for `key` with the note it was given, as vani does, instead of a fixed
    /// reply. The notes a test sends must be plain words (they are substituted into a sed script).
    pub fn echo_note_writes(&self, key: &str) {
        self.set_write_reply(key, &json!({"note": "@NOTE@"}));
        self.put("echo-note", "");
    }

    /// The next `jobs list` runs until it is stopped (SIGTERM), which it records in term.log, or with
    /// `seconds`, for that long, and then prints the standard list as it was when it started; it
    /// writes slow.started once it is waiting.
    pub fn slow_next_list(&self, seconds: Option<f64>) {
        self.put("slow", &seconds.map_or(String::new(), |s| s.to_string()));
    }

    /// Replaces what the fake `vani jobs list` (the standard order) answers, standing in for vani's
    /// list after a write: these roles in this order, `notes` on them, and these per-view counts.
    pub fn set_list_reply(&self, keys: &[&str], counts: &Value, notes: &[(&str, &str)]) {
        self.write(
            "list.json",
            &page(keys, &notes.iter().copied().collect(), counts),
        );
    }

    /// The four roles, with these notes.
    pub fn list_notes(&self, notes: &[(&str, &str)]) {
        self.set_list_reply(&standard_order(), &json!({"new": 4, "all": 4}), notes);
    }

    /// The four roles but `key`.
    pub fn list_without(&self, key: &str) {
        let keys: Vec<_> = standard_order().into_iter().filter(|k| *k != key).collect();
        self.set_list_reply(&keys, &json!({"new": 3, "all": 4}), &[]);
    }

    /// The fake `vani jobs list` (the standard order) prints something that is not a list.
    pub fn break_list_reply(&self) {
        self.put("list.json", "not json\n");
    }
}

fn merge(into: &mut Value, fields: &Value) {
    for (key, value) in fields.as_object().expect("an object") {
        into[key] = value.clone();
    }
}

pub(crate) fn job(r: &Role) -> Value {
    json!({"key": r.key, "company": r.company, "title": r.title, "status": "digested",
        "triage": {"role_fit": r.fit}, "fresh_at": r.fresh_at, "fresh_src": "posted",
        "age_days": r.age_days, "relevance": r.relevance, "relevance_basis": "fit"})
}

fn page(keys: &[&str], notes: &BTreeMap<&str, &str>, counts: &Value) -> Value {
    let jobs: Vec<Value> = keys
        .iter()
        .map(|key| {
            let mut j = job(ROLES.iter().find(|r| r.key == *key).expect("a role"));
            if let Some(note) = notes.get(key) {
                j["note"] = json!(note);
            }
            j
        })
        .collect();
    json!({"view": "new", "total": jobs.len(), "shown": jobs.len(), "jobs": jobs, "counts": counts,
        "records": ROLES.len()})
}

fn stats() -> Value {
    let companies: Vec<Value> = ROLES
        .iter()
        .map(|r| {
            json!({"company": r.company, "n": 1, "strong": i64::from(r.fit == "strong_fit"),
                "mean_relevance": r.relevance})
        })
        .collect();
    json!({"view": "new", "total": 4, "fit": {"strong_fit": 2, "adjacent": 1, "partial_fit": 1},
        "work_mode": {}, "sponsorship": {}, "seniority": {}, "basis": {"fit": 4}, "fresh_source": {"posted": 4},
        "age": [{"label": "this week", "max_days": 7, "posted": 2, "seen": 0},
            {"label": "this month", "max_days": 30, "posted": 1, "seen": 0},
            {"label": "older", "max_days": -1, "posted": 1, "seen": 0}],
        "relevance": [0, 1, 1, 1, 1], "priority": [], "companies": companies, "keywords": []})
}

/// The exclusion lists as vani writes them, with these companies.
pub(crate) fn exclusions(companies: &[&str]) -> Value {
    json!({"titles": [], "title_unless": [], "companies": companies, "locations": [], "only_locations": [],
        "descriptions": []})
}

/// `vani jobs gaps --json` over the four roles: DevPrism-found gaps first.
fn gaps() -> Value {
    json!({"view": "new", "roles": 4, "with_missing": 2, "target_known": true, "total_gaps": 3, "gaps": [
        {"term": "Kubernetes", "cat": "infra", "roles": 2, "missing": 2, "weight": 90.5, "missing_weight": 90.5,
            "companies": 2, "examples": [
                {"key": "fx:alpha:1", "company": "Alpha Labs", "title": "Platform Engineer"},
                {"key": "fx:gamma:3", "company": "Gamma Works", "title": "Site Reliability Engineer"}]},
        {"term": "Terraform", "cat": "infra", "roles": 1, "missing": 0, "weight": 30, "missing_weight": 0,
            "companies": 1, "examples": [{"key": "fx:delta:4", "company": "Delta Tools", "title": "Backend Engineer"}]}],
        "insight": {"target": true, "target_terms": 5}, "ledger": "/l", "records": 4})
}
