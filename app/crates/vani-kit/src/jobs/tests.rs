//! JobsTests, PayTests, PendingTriageTests, JobStagesTests, JobsExportTests, JobsPatchTests,
//! JobSameCompanyTests, JobApplyFormTests, JobsUnknownEnumTests, RankingTests and
//! AwaitingTriageViewTests, with the helpers the other jobs modules' tests share.
//!
//! Left out: RankingTests' DraftSettings half-life tests, which test `draft_settings`.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;
use tempfile::TempDir;
use time::macros::{datetime, offset};

use super::*;
use crate::job_list_presentation as presentation;
use crate::job_list_presentation::JobScore;
use crate::vani_process::VaniCallCancelled;
use crate::wire::whole_numbers;

// MARK: shared by the jobs modules' tests

/// A posting as most tests need one: scored.
pub(crate) fn new_job(
    key: impl Into<String>,
    company: impl Into<String>,
    title: impl Into<String>,
) -> Job {
    Job::new(key, company, title, "digested")
}

/// The checkout's root: its Go fixtures are read in place.
pub(crate) fn repo_file(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(relative)
}

pub(crate) fn fixture(relative: &str) -> Value {
    let bytes = std::fs::read(repo_file(relative)).expect(relative);
    serde_json::from_slice(&bytes).expect(relative)
}

/// A reply read as `vani_process::decode_reply` reads one.
pub(crate) fn try_decode<T: DeserializeOwned>(reply: &str) -> Result<T, String> {
    let value: Value = serde_json::from_str(reply).map_err(|e| e.to_string())?;
    T::deserialize(whole_numbers(&value).as_ref()).map_err(|e: serde_json::Error| e.to_string())
}

pub(crate) fn decode<T: DeserializeOwned>(reply: &str) -> T {
    try_decode(reply).unwrap_or_else(|e| panic!("{e}: {reply}"))
}

/// A stand-in for `vani` in a folder of its own: a shell script.
pub(crate) struct FakeVani {
    pub(crate) dir: TempDir,
    pub(crate) binary: PathBuf,
}

impl FakeVani {
    /// `body` runs with `$DIR` set to the script's own folder.
    pub(crate) fn script(body: &str) -> FakeVani {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("vani");
        write_script(
            &binary,
            &format!("#!/bin/sh\nDIR='{}'\n{body}\n", dir.path().display()),
        );
        FakeVani { dir, binary }
    }

    /// Records its arguments, one per line, and its stdin, prints `reply` and exits with `status`.
    pub(crate) fn replying(reply: &str, status: i32) -> FakeVani {
        let fake = FakeVani::script(&format!(
            "printf '%s\\n' \"$@\" >> \"$DIR/argv\"\ncat > \"$DIR/stdin\"\ncat \"$DIR/reply\"\nexit {status}"
        ));
        std::fs::write(fake.dir.path().join("reply"), reply).unwrap();
        fake
    }

    /// The arguments of every run, or `None` when it was never started.
    pub(crate) fn argv(&self) -> Option<Vec<String>> {
        let text = std::fs::read_to_string(self.dir.path().join("argv")).ok()?;
        Some(text.lines().map(str::to_owned).collect())
    }

    pub(crate) fn client(&self) -> JobsClient {
        JobsClient::new(&self.binary, JobsClientOptions::default())
    }
}

pub(crate) fn write_script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

pub(crate) fn missing_vani() -> JobsClient {
    JobsClient::new("/nonexistent/vani", JobsClientOptions::default())
}

/// The Go vani of this checkout (`VANI_TEST_BINARY`, else `build/vani`), or `None`, said on stderr: a
/// contract test without it did not run.
pub(crate) fn real_vani() -> Option<PathBuf> {
    let path = std::env::var_os("VANI_TEST_BINARY")
        .filter(|p| !p.is_empty())
        .map_or_else(|| repo_file("build/vani"), PathBuf::from);
    if path.is_file() {
        return Some(path);
    }
    eprintln!(
        "SKIPPED: no Go vani at {}; build it or set VANI_TEST_BINARY to run the contract tests",
        path.display()
    );
    None
}

/// A state folder whose ledger holds `lines`.
pub(crate) fn state_with(lines: &[String]) -> TempDir {
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(state.path().join("ledger")).unwrap();
    write_ledger(state.path(), lines);
    state
}

fn write_ledger(state: &Path, lines: &[String]) {
    std::fs::write(state.join("ledger/events.jsonl"), lines.join("\n") + "\n").unwrap();
}

/// One ledger event; `posting` and `annotations` add to the fields every event has.
pub(crate) fn event(key: &str, title: &str, status: &str, at: &str, extra: Value) -> String {
    let mut posting = json!({
        "key": key, "ats": key.split(':').next(), "company": "Acme", "title": title, "seen_at": at,
    });
    if let Some(Value::Object(more)) = extra.get("posting") {
        posting.as_object_mut().unwrap().extend(more.clone());
    }
    json!({
        "v": 1, "at": at, "key": key, "status": status, "reason": "new", "posting": posting,
        "annotations": extra.get("annotations").cloned().unwrap_or_else(|| json!({})),
    })
    .to_string()
}

pub(crate) fn client_on(vani: &Path, state: &Path) -> JobsClient {
    JobsClient::new(
        vani,
        JobsClientOptions {
            state_dir: Some(state.to_str().unwrap().to_owned()),
            ..JobsClientOptions::default()
        },
    )
}

/// Runs `vani` directly on a state folder: what a contract test uses for the decoding half of the
/// contract, whatever the state of the process layer.
pub(crate) fn run_vani(
    vani: &Path,
    state: &Path,
    args: &[String],
    input: Option<&[u8]>,
) -> Result<String, String> {
    let config = state.join("no-config.json");
    let mut child = Command::new(vani)
        .args(args)
        .env("VANI_STATE_DIR", state)
        .env("VANI_CONFIG", &config)
        .env("VANI_NO_KEYCHAIN", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.unwrap_or_default())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("{text}{}", String::from_utf8_lossy(&out.stderr)))
    }
}

fn keys(jobs: &[Job]) -> Vec<&str> {
    jobs.iter().map(|j| j.key.as_str()).collect()
}

fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

fn page_of(rows: &[&str]) -> String {
    format!(
        r#"{{"view":"new","jobs":[{}],"total":{n},"shown":{n},"counts":{{"new":{n}}}}}"#,
        rows.join(","),
        n = rows.len()
    )
}

fn fail<T>(result: anyhow::Result<T>) -> String {
    match result {
        Ok(_) => panic!("it did not fail"),
        Err(e) => e.to_string(),
    }
}

// MARK: JobsTests

const LIST_REPLY: &str = r#"{"view":"new","jobs":[{"key":"ab:baseten:0d1f","company":"Baseten","title":"Inference Engineer","location":"San Francisco","remote":true,
"url":"https://jobs.ashbyhq.com/baseten/0d1f","apply_url":"javascript:alert(1)","status":"digested","rank":71.5,
"explanation":"Fits: Inference serving and runtimes (88%). Gap: Asks for senior or staff-level experience (40%). Check: Ask about on-call and production support load (70%).",
"triage":{"role_fit":"strong_fit","seniority":"senior","work_mode":"not_stated"},"first_seen":"2026-10-18T21:15:20.122204-05:00",
"posted_at":"2025-04-07T18:41:33.018Z","mark":"saved","marked_at":"2026-10-19T09:00:00Z"}],"total":283,"shown":1,"counts":{"new":283,"saved":1,"all":284}}"#;

/// New leads with the highest priority (the number on each row's badge); the marked
/// views keep the standard order, which lists them by when they were marked.
#[test]
fn default_sort_per_view() {
    for view in JobView::ALL_CASES {
        let want = match view {
            JobView::New => JobSort::Priority,
            // Awaiting triage has no scores: newest first.
            JobView::Pending => JobSort::Fresh,
            _ => JobSort::Standard,
        };
        assert_eq!(JobSort::default_sort(view), want, "{view:?}");
    }
}

#[test]
fn decodes_a_list_with_go_times() {
    let page: JobsPage = decode(LIST_REPLY);
    assert_eq!((page.total, page.shown), (283, 1));
    assert_eq!(page.count(JobView::Saved), 1);
    assert_eq!(page.count(JobView::Hidden), 0);
    let j = &page.jobs[0];
    assert_eq!(j.mark(), Some(JobMark::Saved));
    assert_eq!(j.rank, Some(71.5));
    assert_eq!(j.fit_label().as_deref(), Some("Strong fit"));
    assert_eq!(j.triage_labels(), ["Senior"]);
    assert_eq!(
        j.first_seen,
        Some(datetime!(2026-10-19 02:15:20.122204 UTC))
    );
    assert!(j.posted_at.is_some());
    assert_eq!(
        j.posting_link().as_deref(),
        Some("https://jobs.ashbyhq.com/baseten/0d1f")
    );
    assert_eq!(
        j.apply_link(),
        None,
        "a javascript: link never becomes clickable"
    );
}

/// Vani splits the note (Go owns the parse); the app only decodes it. A note
/// without a split (an older vani) is shown whole.
#[test]
fn reasons_come_from_vani() {
    let j: Job = decode(
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested",
        "explanation":"Fits: Inference serving (88%). Gap: Senior (40%).",
        "reasons":[{"kind":"fits","text":"Inference serving","pct":88},{"kind":"gap","text":"Senior","pct":40},{"kind":"bogus","text":"later kind"}]}"#,
    );
    assert_eq!(
        j.reasons(),
        [
            JobReason::new(JobReasonKind::Fits, "Inference serving", Some(88)),
            JobReason::new(JobReasonKind::Gap, "Senior", Some(40)),
            JobReason::new(JobReasonKind::Other, "later kind", None),
        ]
    );
    let mut old = new_job("gh:a:1", "A", "T");
    old.explanation = Some("Fits: A (1%).".to_owned());
    assert_eq!(
        old.reasons(),
        [JobReason::new(JobReasonKind::Other, "Fits: A (1%).", None)]
    );
    old.explanation = Some("   ".to_owned());
    assert_eq!(old.reasons(), []);
}

#[test]
fn decodes_insight_fields() {
    let j: Job = decode(
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested","fresh_at":"2026-10-17T12:00:00Z",
        "fresh_src":"seen","age_days":40,"relevance":63.8,"relevance_basis":"fit","priority":33.1,
        "keywords":[{"term":"Go","cat":"lang","n":2,"target":true},{"term":"Kubernetes","cat":"infra","n":1,"gap":true}]}"#,
    );
    assert_eq!(j.fresh_source(), Some(JobFreshSource::Seen));
    assert_eq!(j.age_days, Some(40));
    assert_eq!(
        j.age_label().as_deref(),
        Some("~5w"),
        "an age from first sight is marked as approximate"
    );
    assert_eq!((j.relevance, j.priority), (Some(63.8), Some(33.1)));
    let list = j.keyword_list();
    assert_eq!(
        list.iter().map(|k| k.term.as_str()).collect::<Vec<_>>(),
        ["Go", "Kubernetes"]
    );
    assert_eq!((list[0].target, list[1].gap), (Some(true), Some(true)));
    // A vani without the insight fields still decodes.
    let bare: Job = decode(r#"{"key":"k:a:1","company":"A","title":"T","status":"live"}"#);
    assert_eq!(bare.age_label(), None);
    assert!(bare.keyword_list().is_empty());
}

#[test]
fn decodes_category_and_folder() {
    let mut j: Job = decode(
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested","category":"ai-engineer"}"#,
    );
    assert_eq!(j.category_label().as_deref(), Some("AI Engineer"));
    j.category = Some("quantum-TOOLS team's".to_owned());
    assert_eq!(
        j.category_label().as_deref(),
        Some("Quantum Tools Team's"),
        "a track no table knows is capitalized"
    );
    j.category = Some(String::new());
    assert_eq!(j.category_label(), None);

    let mut filter = JobFilter::new();
    assert!(filter.is_empty());
    assert_eq!(filter.active_count(), 0);
    filter.categories = set(&["ai-engineer"]);
    assert!(!filter.is_empty());
    assert_eq!(filter.active_count(), 1);
    assert_eq!(filter.arguments(), ["--category", "ai-engineer"]);
}

#[test]
fn age_labels() {
    let mut j = new_job("gh:a:1", "A", "T");
    j.set_fresh_source(Some(JobFreshSource::Posted));
    for (days, want) in [
        (0, "today"),
        (3, "3d"),
        (13, "13d"),
        (14, "2w"),
        (59, "8w"),
        (60, "2mo"),
        (400, "13mo"),
    ] {
        j.age_days = Some(days);
        assert_eq!(j.age_label().as_deref(), Some(want), "{days} days");
    }
    j.age_days = Some(-1);
    assert_eq!(j.age_label(), None);
}

#[test]
fn filter_arguments() {
    let selection = JobsClient::selection;
    let mut f = JobFilter::new();
    assert!(selection("  ", &f).is_empty());
    f.fits = set(&["strong_fit", "adjacent"]);
    f.work_modes = set(&["remote"]);
    f.max_age_days = Some(14);
    f.open_only = true;
    assert_eq!(f.active_count(), 4);
    assert_eq!(
        selection(" infra ", &f),
        [
            "--q",
            "infra",
            "--fit",
            "adjacent,strong_fit",
            "--work-mode",
            "remote",
            "--max-age",
            "14",
            "--open"
        ]
    );

    let mut loc = JobFilter::new();
    loc.states = set(&["TX", "none", "NM"]);
    loc.areas = set(&["El Paso", "Las Cruces", "Bad, Area", " "]);
    loc.remote_only = true;
    assert!(!loc.is_empty());
    assert_eq!(loc.active_count(), 3);
    assert_eq!(
        selection("", &loc),
        [
            "--state",
            "NM,TX,none",
            "--area",
            "El Paso,Las Cruces",
            "--remote"
        ],
        "an area holding a comma (or nothing) is left out rather than split"
    );
    loc.areas = set(&["Bad, Area"]);
    assert_eq!(selection("", &loc), ["--state", "NM,TX,none", "--remote"]);
}

/// "Remote, or in these places": sent only where Vani accepts it.
#[test]
fn or_remote_widens_only_a_place_filter() {
    let selection = JobsClient::selection;
    let mut or = JobFilter::new();
    or.or_remote = true;
    assert!(!or.widens_to_remote(), "nothing to widen");
    assert_eq!(or.active_count(), 0);
    assert!(or.is_empty(), "an inert or-remote filters nothing");
    assert!(selection("", &or).is_empty());
    or.areas = set(&["Bad, Area", " "]);
    assert!(
        selection("", &or).is_empty(),
        "only unsendable areas: nothing to widen"
    );
    or.states = set(&["TX"]);
    assert_eq!(or.active_count(), 3);
    assert_eq!(selection("", &or), ["--state", "TX", "--or-remote"]);
    or.remote_only = true;
    assert!(
        !or.widens_to_remote(),
        "--remote narrows; never sent with --or-remote"
    );
    assert_eq!(selection("", &or), ["--state", "TX", "--remote"]);

    // The setters keep the two exclusive, whichever control sets them.
    let mut ex = JobFilter::new();
    ex.states = set(&["TX"]);
    ex.set_or_remote(true);
    assert!(ex.widens_to_remote());
    ex.set_remote_only(true);
    assert_eq!((ex.remote_only, ex.or_remote), (true, false));
    ex.set_or_remote(true);
    assert_eq!((ex.remote_only, ex.or_remote), (false, true));
    ex.set_remote_only(false);
    assert_eq!(
        (ex.remote_only, ex.or_remote),
        (false, true),
        "turning one off leaves the other"
    );

    let mut countries = JobFilter::new();
    countries.countries = set(&["United States", "Germany"]);
    assert_eq!(countries.active_count(), 1);
    assert_eq!(
        selection("", &countries),
        ["--country", "Germany,United States"]
    );
    countries.set_or_remote(true);
    assert_eq!(countries.active_count(), 2);
    assert_eq!(
        selection("", &countries),
        ["--country", "Germany,United States", "--or-remote"]
    );
    countries.countries = set(&["Bad, Name"]);
    assert!(
        !countries.widens_to_remote(),
        "a comma would split the flag, so it widens nothing"
    );
    assert!(selection("", &countries).is_empty());
    assert!(countries.export_country_names().is_empty());
    countries.countries = set(&["none", "Germany", "United States"]);
    assert_eq!(
        countries.export_country_names(),
        ["Germany", "United States", "no country listed"]
    );
}

/// The location picker searches the census in memory. A chosen country stays
/// visible when the query would otherwise hide it, and choosing one country
/// does not drop the others from the list.
#[test]
fn place_picker_keeps_a_chosen_country() {
    let ranked: Vec<(String, i64)> = [
        ("United States", 4),
        ("Germany", 2),
        ("United States", 9),
        ("", 1),
        ("none", 3),
    ]
    .map(|(token, n)| (token.to_owned(), n))
    .to_vec();
    let none = Some("No country listed");
    let pick = |selected: &[&str], query: &str, title: Option<&str>| -> Vec<String> {
        rows(&ranked, &set(selected), query, title, None)
            .into_iter()
            .map(|r| r.token)
            .collect()
    };
    let all = rows(&ranked, &set(&["France"]), "  ", none, Some(1));
    assert_eq!(
        all.iter()
            .map(|r| (r.token.as_str(), r.title.as_str(), r.count))
            .collect::<Vec<_>>(),
        [
            ("United States", "United States", Some(4)),
            ("Germany", "Germany", Some(2)),
            ("France", "France", None),
            ("none", "No country listed", Some(1)),
        ]
    );
    assert_eq!(
        pick(&["United States", "France"], "ger", none),
        ["United States", "France", "Germany"],
        "a chosen country stays while the search hides the rest"
    );
    assert_eq!(pick(&[], "united", none), ["United States"]);
    assert_eq!(
        pick(&["none"], "zzz", none),
        ["none"],
        "the selected no-country row stays when nothing else matches"
    );
    assert!(rows(&[], &set(&[]), "zzz", None, None).is_empty());
    assert_eq!(pick(&[], "NO COUNTRY", none), ["none"]);
    let accented = [("Curaçao".to_owned(), 1)];
    assert_eq!(rows(&accented, &set(&[]), "CURACAO", None, None).len(), 1);
}

#[test]
fn decodes_places() {
    let reply = r#"{"view":"all","jobs":[
        {"key":"gh:a:1","company":"A","title":"T","status":"digested","location":"Las Cruces, New Mexico; El Paso, TX",
        "places":[{"area":"Las Cruces","state":"NM"},{"area":"El Paso","state":"TX"}],"first_seen":"2026-10-18T07:00:00Z"},
        {"key":"gh:a:2","company":"A","title":"T","status":"digested","location":"Remote - US","remote_listed":true,"remote_scope":"US"},
        {"key":"gh:a:3","company":"A","title":"T","status":"digested","location":"Austin, TX","remote":true,
        "places":[{"area":"Austin","state":"TX"}],"remote_listed":true},
        {"key":"gh:a:4","company":"A","title":"T","status":"digested","location":"2 Locations"},
        {"key":"gh:a:5","company":"A","title":"T","status":"digested","places":[{"area":"London","region":"United Kingdom"}]}],
        "total":5,"shown":5,"counts":{"all":5}}"#;
    let page: JobsPage = decode(reply);
    let place = |area: &str, state: &str| {
        JobPlace::new(Some(area.to_owned()), Some(state.to_owned()), None)
    };
    assert_eq!(
        page.jobs[0].places,
        Some(vec![place("Las Cruces", "NM"), place("El Paso", "TX")])
    );
    assert_eq!(page.jobs[0].remote_label(), None);
    let wheres: Vec<_> = page.jobs.iter().map(|j| j.where_label().unwrap()).collect();
    assert_eq!(
        wheres,
        [
            "Las Cruces, NM; El Paso, TX",
            "Remote (US)",
            "Austin, TX · Remote",
            "2 Locations",
            "London, United Kingdom",
        ]
    );
    assert_eq!(
        page.place_choices, None,
        "an older vani sends no place menu"
    );
    let located: JobsPage = decode(&reply.replace(
        r#""counts":{"all":5}"#,
        r#""counts":{"all":5},"where":{"state":{"TX":2,"NM":1,"none":2},"country":{"United States":3,"United Kingdom":1,"Germany":2,"none":1},"area":[{"area":"El Paso","state":"TX","n":2}]}"#,
    ));
    let choices = located.place_choices.unwrap();
    assert_eq!(
        names(choices.countries_by_count()),
        ["United States", "Germany", "United Kingdom"]
    );
    assert_eq!(names(choices.states_by_count()), ["TX", "NM"]);
    // An older vani sends no places: the board's text and flag, as before.
    let mut old = new_job("k", "C", "T");
    assert_eq!(old.where_label(), None);
    old.location = Some("Berlin".to_owned());
    old.remote = Some(true);
    assert_eq!(old.where_label().as_deref(), Some("Berlin · Remote"));
}

fn names(ranked: Vec<(String, i64)>) -> Vec<String> {
    ranked.into_iter().map(|(name, _)| name).collect()
}

#[test]
fn list_and_stats_arguments() {
    let mut f = JobFilter::new();
    f.sponsorships = set(&["none"]);
    assert_eq!(
        JobsClient::list_arguments(
            JobView::Saved,
            "",
            JobSort::Standard,
            &JobFilter::new(),
            10,
            None
        ),
        ["jobs", "list", "--json", "--view", "saved", "--limit", "10"],
        "the default order sends no --sort"
    );
    assert_eq!(
        JobsClient::list_arguments(JobView::New, "q", JobSort::Priority, &f, 1000, None).join(" "),
        "jobs list --json --view new --limit 1000 --sort priority --q q --sponsorship none"
    );
    assert_eq!(
        JobsClient::stats_arguments(JobView::All, "", &f, None).join(" "),
        "jobs stats --json --view all --sponsorship none"
    );
    let long = JobsClient::selection(&"é".repeat(300), &JobFilter::new());
    assert_eq!(long[1], "é".repeat(200), "a search is cut, not refused");
}

const STATS_REPLY: &str = r#"{"view":"all","total":3,"fit":{"strong_fit":1,"none":2},"work_mode":{"remote":1},"sponsorship":{},"seniority":{},
"basis":{"fit":1,"none":2},"fresh_source":{"posted":2,"seen":1},
"age":[{"label":"≤1d","max_days":1,"posted":1,"seen":0},{"label":">2mo","max_days":-1,"posted":1,"seen":1}],
"relevance":[0,0,1,0,0,0,2,0,0,0],"priority":[0,1,0,0,2,0,0,0,0,0],
"companies":[{"company":"Acme","n":2,"strong":1,"mean_relevance":55.5}],
"keywords":[{"term":"Go","cat":"lang","n":2,"target":true}],
"insight":{"target":true,"target_terms":4,"half_life_days":14,"vocab":198,"boilerplate":0},"ledger":"/l","records":4}"#;

#[test]
fn decodes_stats() {
    let s: JobsStats = decode(STATS_REPLY);
    assert_eq!(s.total, 3);
    assert_eq!(s.fit["none"], 2);
    assert_eq!(s.age[1].max_days, -1);
    assert_eq!(s.companies[0].mean_relevance, 55.5);
    assert_eq!(s.keywords[0].target, Some(true));
    assert_eq!(s.insight.as_ref().unwrap().target_terms, Some(4));
    assert_eq!(
        s.state, None,
        "a vani from before location parsing still decodes"
    );
    assert_eq!(s.country, None);
    assert!(s.states_by_count().is_empty());
    assert!(s.countries_by_count().is_empty());
}

#[test]
fn decodes_location_stats() {
    let s: JobsStats = decode(
        r#"{"view":"all","total":4,"fit":{},"work_mode":{},"sponsorship":{},"seniority":{},"basis":{},"fresh_source":{},
        "age":[],"relevance":[],"priority":[],"companies":[],"keywords":[],
        "state":{"TX":3,"NM":1,"CA":1,"none":2},"country":{"United States":3,"Germany":2,"United Kingdom":1,"none":1},
        "area":[{"area":"El Paso","state":"TX","n":2},{"area":"London","n":1}],
        "remote_listed":2,"remote_scope":{"US":1,"unstated":1}}"#,
    );
    assert_eq!(
        names(s.states_by_count()),
        ["TX", "CA", "NM"],
        "most first, ties by code, none left out"
    );
    assert_eq!(
        names(s.countries_by_count()),
        ["United States", "Germany", "United Kingdom"]
    );
    let areas: Vec<_> = s.area.iter().flatten().map(|a| a.label()).collect();
    assert_eq!(areas, ["El Paso, TX", "London"]);
    assert_eq!(s.remote_listed, Some(2));
    assert_eq!(s.remote_scope.unwrap()["unstated"], 1);
}

/// The app's option lists are the jdtriage fixture's, read in place.
#[test]
fn option_lists_match_the_fixture() {
    let _table = labels::tests::fallback_table();
    let fixture = fixture("internal/decide/jdtriage/fixture.json");
    let mut options: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for family in fixture["families"].as_array().unwrap() {
        let slot = &family["slot"];
        let values = slot["options"].as_array().unwrap().iter();
        options.insert(
            slot["name"].as_str().unwrap(),
            values
                .map(|o| o["value"].as_str().unwrap().to_owned())
                .collect(),
        );
    }
    assert_eq!(options.len(), 4);
    let shown = |list: Vec<String>| list.into_iter().collect::<BTreeSet<_>>();
    assert_eq!(shown(Job::role_fit_order()), options["role_fit"]);
    assert_eq!(shown(Job::work_mode_options()), options["work_mode"]);
    assert_eq!(shown(Job::sponsorship_options()), options["sponsorship"]);
    assert_eq!(Job::category_options().len(), 8);
    for v in options.values().flatten().filter(|v| *v != "not_stated") {
        assert_ne!(Job::label(v), v.replace('_', " "), "{v} has no words");
    }
}

#[test]
fn only_http_links_open() {
    for bad in [
        "javascript:alert(1)",
        "data:text/html,x",
        "file:///etc/passwd",
        "https://",
        "https:///evil.example/x",
        "https:evil.example",
        "https://?x",
        "notaurl",
        "not a valid url",
        "//x.example",
        "https://x.example\\@evil.example/",
        "https://x.exa\tmple/",
        "",
    ] {
        assert_eq!(Job::http_url(Some(bad)), None, "{bad:?}");
    }
    assert_eq!(Job::http_url(None), None);
    for good in [
        "http://example.com/x",
        "HTTPS://Example.com/a%20b?q=1#top",
        "http://[::1]:8080/x",
    ] {
        assert_eq!(
            Job::http_url(Some(good)).as_deref(),
            Some(good),
            "opened as written"
        );
    }
    assert_eq!(
        Job::http_url(Some("https://x.example/a b/é")).as_deref(),
        Some("https://x.example/a%20b/%C3%A9"),
        "what a URL may not hold is encoded"
    );
}

#[test]
fn share_link_and_subject() {
    let mut j = new_job("gh:a:1", "Anthropic", "Prompt Engineer");
    j.url = Some("https://jobs.lever.co/anthropic/123".to_owned());
    assert_eq!(j.share_link(), j.url);
    assert_eq!(j.share_subject(), "Prompt Engineer at Anthropic");
    // Falls back to the apply link when url is not an http(s) one.
    j.url = Some("javascript:alert(1)".to_owned());
    j.apply_url = Some("https://boards.greenhouse.io/anthropic/jobs/123#apply".to_owned());
    assert_eq!(j.share_link(), j.apply_url);
    j.company = String::new();
    assert_eq!(j.share_subject(), "Prompt Engineer");
    j.apply_url = Some("not a valid url".to_owned());
    assert_eq!(j.share_link(), None);
}

#[test]
#[ignore = "needs vani_process"]
fn passes_arguments_and_state_dir_only() {
    let fake = FakeVani::script(
        r#"printf '{"key":"gh:a:1","company":"%s","title":"%s","status":"live"}\n' "$*" "${VANI_STATE_DIR:-none}""#,
    );
    let c = client_on(&fake.binary, Path::new("/state"));
    let j = c.note("gh:a:1", "echo; rm -rf / $(whoami)").unwrap();
    assert_eq!(
        j.company, "jobs note --json gh:a:1 echo; rm -rf / $(whoami)",
        "arguments reach vani verbatim, never through a shell"
    );
    assert_eq!(j.title, "/state");
}

#[test]
#[ignore = "needs vani_process"]
fn errors_carry_vanis_message() {
    let typo = FakeVani::replying(
        r#"{"error":"jobs: no posting \"gh:a:typo\" in the ledger"}"#,
        1,
    );
    let e = fail(typo.client().mark("gh:a:typo", Some(JobMark::Saved)));
    assert!(e.contains("no posting"), "{e}");
    let old = FakeVani::replying("vani: unknown command", 2);
    let e = fail(old.client().list(JobView::New, JobsListOptions::default()));
    assert!(e.contains("too old"), "{e}");
    fail(missing_vani().list(JobView::New, JobsListOptions::default()));
}

#[test]
fn refuses_an_oversized_note_before_running_vani() {
    let e = fail(missing_vani().note("gh:a:1", &"x".repeat(JobsClient::MAX_NOTE_BYTES + 1)));
    assert_eq!(e, "A note can be at most 2000 bytes.");
}

#[test]
#[ignore = "needs vani_process"]
fn times_out() {
    let slow = FakeVani::script("sleep 5");
    let client = JobsClient::new(
        &slow.binary,
        JobsClientOptions {
            timeout: Duration::from_secs(1),
            ..JobsClientOptions::default()
        },
    );
    let started = Instant::now();
    fail(client.list(JobView::New, JobsListOptions::default()));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn chart_hit_picks_the_nearest_point_within_the_radius() {
    let pts = [Some((0.0, 0.0)), Some((10.0, 0.0)), None, Some((4.0, 3.0))];
    assert_eq!(nearest((9.0, 0.0), &pts, DEFAULT_RADIUS), Some(1));
    assert_eq!(nearest((4.0, 2.0), &pts, DEFAULT_RADIUS), Some(3));
    assert_eq!(
        nearest((5.0, 0.0), &pts[..2], DEFAULT_RADIUS),
        Some(0),
        "equidistant: the earlier point wins"
    );
    // Exactly at the radius is outside it; just inside is a hit.
    assert_eq!(nearest((0.0, 14.0), &pts[..1], DEFAULT_RADIUS), None);
    assert_eq!(nearest((0.0, 13.9), &pts[..1], DEFAULT_RADIUS), Some(0));
    assert_eq!(nearest((0.0, 20.0), &pts[..1], 25.0), Some(0));
}

#[test]
fn chart_hit_refuses_what_it_cannot_place() {
    let zero = (0.0, 0.0);
    let nan = f64::NAN;
    assert_eq!(nearest(zero, &[], DEFAULT_RADIUS), None);
    assert_eq!(nearest(zero, &[None, None], DEFAULT_RADIUS), None);
    let odd = [Some((nan, 0.0)), Some((f64::INFINITY, 0.0))];
    assert_eq!(nearest(zero, &odd, DEFAULT_RADIUS), None);
    assert_eq!(nearest((nan, 0.0), &[Some(zero)], DEFAULT_RADIUS), None);
    for radius in [0.0, -1.0, nan] {
        assert_eq!(nearest(zero, &[Some(zero)], radius), None);
    }
    // A point the chart could not place never shadows one it could.
    assert_eq!(
        nearest(zero, &[None, Some((1.0, 1.0))], DEFAULT_RADIUS),
        Some(1)
    );
}

// MARK: near-duplicates

fn job_with(extra: &str) -> Job {
    decode(&format!(
        r#"{{"key":"k:b:2","company":"B","title":"T","status":"digested"{extra}}}"#
    ))
}

#[test]
fn decodes_duplicate_fields() {
    let j = job_with(
        r#","dup_of":"k:a:1","dup_candidate_of":"k:a:2","dup_sibling_of":"k:a:3","dup_score":0.87"#,
    );
    assert_eq!(j.dup_of().as_deref(), Some("k:a:1"));
    assert_eq!(j.dup_candidate_of().as_deref(), Some("k:a:2"));
    assert_eq!(j.dup_sibling_of().as_deref(), Some("k:a:3"));
    assert_eq!(j.dup_score(), Some(0.87));
    for extra in ["", r#","dup_candidate_of":null,"dup_score":null"#] {
        let none = job_with(extra);
        assert_eq!((none.dup_of(), none.dup_candidate_of()), (None, None));
        assert_eq!((none.dup_sibling_of(), none.dup_score()), (None, None));
        assert!(none.duplicate_badges(&HashMap::new()).is_empty());
    }
}

#[test]
fn wrong_typed_duplicate_fields_decode_as_none_and_keep_the_list() {
    let page: JobsPage = decode(&page_of(&[
        r#"{"key":"k:a:1","company":"A","title":"T","status":"digested","dup_score":"high","dup_candidate_of":7,"dup_sibling_of":{"x":1}}"#,
        r#"{"key":"k:a:2","company":"A","title":"T","status":"digested","dup_score":[0.5],"dup_candidate_of":"k:a:1"}"#,
        r#"{"key":"k:a:3","company":"A","title":"T","status":"digested","dup_score":1.7,"dup_candidate_of":"k:a:1"}"#,
    ]));
    assert_eq!(page.jobs.len(), 3, "a bad dup field never fails the list");
    let [a, b, c] = &page.jobs[..] else { panic!() };
    assert_eq!(
        (a.dup_score(), a.dup_candidate_of(), a.dup_sibling_of()),
        (None, None, None)
    );
    assert_eq!(b.dup_score(), None);
    assert_eq!(b.dup_candidate_of().as_deref(), Some("k:a:1"));
    assert_eq!(c.dup_score(), None, "outside 0...1 is not a score");
}

#[test]
fn decodes_the_cached_logo() {
    for path in [
        "/Users/me/Library/Application Support/Vani/logos/www.acme.com.png",
        "/s/logos/www.acme.com.ico",
        "/s/logos/www.acme.com.jpg",
    ] {
        let j = job_with(&format!(r#","logo":"{path}""#));
        assert_eq!(j.logo_path().as_deref(), Some(path));
    }
    assert_eq!(job_with("").logo_path(), None, "no logo: the monogram");
    assert_eq!(job_with(r#","logo":null"#).logo_path(), None);
}

#[test]
fn unusable_logos_read_as_absent_and_keep_the_list() {
    for bad in [
        "7",
        r#"{"path":"/x.png"}"#,
        r#""logos/www.a.com.png""#,
        r#""/s/logos/../../etc/x.png""#,
        r#""/s/./logos/x.png""#,
        r#""/s/logos/www.a.com.svg""#,
        r#""""#,
        r#""/s//logos/www.a.com.png""#,
        r#""/s/logos/x.png/""#,
        r#""/s/logos/x\u0000.png""#,
        r#""/s/logos/x.PNG""#,
    ] {
        assert_eq!(
            job_with(&format!(r#","logo":{bad}"#)).logo_path(),
            None,
            "{bad} must draw the monogram"
        );
    }
    let long = format!("/{}.png", "a".repeat(1100));
    assert_eq!(Job::usable_logo_path(&long), None, "oversized path");
}

#[test]
fn duplicate_badges_name_the_target_or_fall_back_to_the_key() {
    let j = job_with(r#","dup_candidate_of":"k:a:1","dup_sibling_of":"k:a:1","dup_score":0.874"#);
    let loaded = HashMap::from([(
        "k:a:1".to_owned(),
        Arc::new(new_job("k:a:1", "Acme", "Engineer")),
    )]);
    let known = j.duplicate_badges(&loaded);
    assert_eq!(
        known
            .iter()
            .map(|b| (b.kind, b.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (
                DuplicateBadgeKind::Candidate,
                "Possible duplicate of Acme — Engineer (87%)"
            ),
            (DuplicateBadgeKind::Sibling, "Same role, other location"),
        ]
    );
    let none = HashMap::new();
    assert_eq!(
        j.duplicate_badges(&none)[0].text,
        "Possible duplicate of k:a:1 (87%)",
        "a target not in the list shows its key"
    );
    let no_score = job_with(r#","dup_candidate_of":"k:zz:9""#);
    assert_eq!(
        no_score.duplicate_badges(&none)[0].text,
        "Possible duplicate of k:zz:9"
    );
    let long = job_with(&format!(r#","dup_candidate_of":"{}""#, "x".repeat(500)));
    let text = &long.duplicate_badges(&none)[0].text;
    assert_eq!(
        *text,
        format!("Possible duplicate of {}…", "x".repeat(80)),
        "an oversized key is cut"
    );
}

#[test]
fn hiding_possible_duplicates_keeps_everything_else() {
    let plain = job_with("");
    let mut dupe = plain.clone();
    dupe.key = "k:b:3".to_owned();
    dupe.set_dup_candidate_of(Some("k:b:2".to_owned()));
    let mut sibling = plain.clone();
    sibling.key = "k:b:4".to_owned();
    sibling.set_dup_sibling_of(Some("k:b:2".to_owned()));
    assert_eq!(
        keys(&Job::hiding_possible_duplicates(&[
            plain,
            dupe.clone(),
            sibling
        ])),
        ["k:b:2", "k:b:4"]
    );
    assert!(Job::hiding_possible_duplicates(&[]).is_empty());

    dupe.set_dup_score(Some(0.5));
    let back: Job = decode(&serde_json::to_string(&dupe).unwrap());
    assert_eq!(back.dup_candidate_of().as_deref(), Some("k:b:2"));
    assert_eq!(back.dup_score(), Some(0.5));
}

// MARK: PayTests

#[test]
fn pay_filter_arguments() {
    let mut f = JobFilter::new();
    f.currency = "EUR".to_owned();
    assert!(f.is_empty(), "a currency alone filters nothing");
    assert_eq!(f.active_count(), 0);
    assert_eq!(
        JobsClient::selection("", &f),
        ["--currency", "EUR"],
        "the currency still steers the salary sort and stats"
    );
    f.min_salary = Some(150_000);
    f.salary_listed = true;
    f.seniorities = set(&["senior", "none", "mid"]);
    f.min_relevance = Some(50);
    assert!(!f.is_empty());
    assert_eq!(f.active_count(), 4);
    assert_eq!(
        JobsClient::selection("", &f).join(" "),
        "--min-salary 150000 --salary-listed --currency EUR --seniority mid,none,senior --min-relevance 50"
    );
    // Zero floors send nothing; USD is the default and is not sent.
    let mut z = JobFilter::new();
    z.min_salary = Some(0);
    z.min_relevance = Some(0);
    assert!(JobsClient::selection("", &z).is_empty());

    f.clear();
    assert!(f.is_empty());
    assert_eq!(
        f.currency, "EUR",
        "clearing filters keeps the chosen currency"
    );
}

#[test]
fn decodes_pay() {
    let page: JobsPage = decode(&page_of(&[
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested",
        "pay":[{"currency":"USD","period":"year","min":120000,"max":160000,"annual_min":120000,"annual_max":160000,"text":"$120,000 – $160,000 USD"},
        {"currency":"GBP","period":"year","min":95000,"max":120000,"annual_min":95000,"annual_max":120000,"text":"£95,000 - £120,000"}]}"#,
        r#"{"key":"gh:a:2","company":"A","title":"T","status":"digested",
        "pay":[{"currency":"USD","period":"hour","min":70,"max":90.5,"annual_min":145600,"annual_max":188240,"text":"$70–$90.50/hr"}]}"#,
        r#"{"key":"gh:a:3","company":"A","title":"T","status":"digested"}"#,
    ]));
    let label = |i: usize, currency: &str| page.jobs[i].pay_label(currency);
    assert_eq!(label(0, "USD").as_deref(), Some("USD 120k–160k/yr"));
    assert_eq!(label(0, "GBP").as_deref(), Some("GBP 95k–120k/yr"));
    assert_eq!(
        label(0, "EUR").as_deref(),
        Some("USD 120k–160k/yr"),
        "no pay in EUR: the first stated"
    );
    assert_eq!(label(1, "USD").as_deref(), Some("USD 70–90.5/hr"));
    assert_eq!(page.jobs[2].pay, None);
    assert_eq!(label(2, "USD"), None);
}

#[test]
fn short_amounts() {
    for (v, want) in [
        (0.0, "0"),
        (52.5, "52.5"),
        (999.0, "999"),
        (1000.0, "1k"),
        (153_200.0, "153.2k"),
        (1_000_000.0, "1M"),
        (2_500_000.0, "2.5M"),
    ] {
        assert_eq!(JobPay::short(v), want, "{v}");
    }
    let pay = |json: &str| decode::<JobPay>(json).label();
    assert_eq!(
        pay(
            r#"{"currency":"EUR","period":"month","min":4000,"max":4000,"annual_min":48000,"annual_max":48000}"#
        ),
        "EUR 4k/mo"
    );
    assert_eq!(
        pay(r#"{"currency":"USD","period":"","min":1,"max":2,"annual_min":1,"annual_max":2}"#),
        "USD 1–2",
        "an unknown period shows no unit"
    );
}

/// `%g`, whose words the old app put in its labels and its `--half-life`.
#[test]
fn numbers_print_as_c_prints_them() {
    for (v, want) in [
        (0.0, "0"),
        (2.5, "2.5"),
        (365.0, "365"),
        (0.1, "0.1"),
        (1.0 / 3.0, "0.333333"),
        (123_456.7, "123457"),
        (1_234_567.0, "1.23457e+06"),
        (0.000_012_5, "1.25e-05"),
        (999_999.5, "1e+06"),
        (f64::NAN, "nan"),
    ] {
        assert_eq!(general(v), want);
    }
}

#[test]
fn decodes_salary_stats() {
    let salary = r#""salary":{"currency":"USD","listed":1,"other":0,"unlisted":1,"median":140000,"buckets":[{"label":"<100k","min":0,"max":100000,"n":0},{"label":"≥400k","min":400000,"max":-1,"n":1}]},"#;
    let s: JobsStats = decode(&STATS_REPLY.replace(r#""ledger""#, &format!(r#"{salary}"ledger""#)));
    let salary = s.salary.unwrap();
    assert_eq!((salary.currency.as_str(), salary.listed), ("USD", 1));
    assert_eq!(salary.median, 140_000.0);
    assert_eq!(salary.buckets[1].max, -1.0);
    // A vani from before pay reading sends no salary.
    assert_eq!(decode::<JobsStats>(STATS_REPLY).salary, None);
}

// MARK: PendingTriageTests and the words of AwaitingTriageViewTests

fn waiting(total: i64, matching: i64, companies: &[(&str, i64)]) -> PendingTriage {
    let companies = companies.iter().map(|(company, n)| PendingTriageCompany {
        company: (*company).to_owned(),
        n: *n,
    });
    PendingTriage::new(total, matching, companies.collect())
}

/// Postings awaiting triage are not listed; the Jobs tab must still say they
/// exist, or a company whose postings all wait reads as a company with none.
#[test]
fn decodes_the_pending_summary() {
    // The shape `vani jobs list --json` writes (cmd/vani/jobspending.go).
    let page: JobsPage = decode(
        r#"{"view":"new","query":"anthropic","jobs":[],"total":0,"shown":0,"counts":{"new":283},
        "ledger":"/x/ledger","records":3027,"sort":"default",
        "pending":{"total":2639,"matching":656,"companies":[{"company":"Databricks","n":895},{"company":"Anthropic","n":656}]}}"#,
    );
    let p = page.pending.unwrap();
    assert_eq!(
        p,
        waiting(2639, 656, &[("Databricks", 895), ("Anthropic", 656)])
    );
    assert_eq!(
        p.footer_note().as_deref(),
        Some("· 2639 awaiting triage (see the Awaiting triage view)")
    );
    assert_eq!(
        p.footer_help(),
        "2639 postings were read from their boards but not triaged yet, so the ranked views do not list them (Databricks 895, Anthropic 656). The Awaiting triage view lists them, unranked. Each run advances at most the config's advance_per_run postings. That cap also scores and explains postings already past triage."
    );
    assert_eq!(
        p.empty_search_note("anthropic", JobView::New).as_deref(),
        Some(
            "656 postings matching “anthropic” are awaiting triage; see them, unranked, in the Awaiting triage view."
        )
    );
    let old: JobsPage = decode(r#"{"view":"new","jobs":[],"total":0,"shown":0,"counts":{}}"#);
    assert_eq!(
        old.pending, None,
        "a vani from before pending must still decode"
    );
}

#[test]
fn nothing_waiting_says_nothing_and_one_is_singular() {
    let none = waiting(0, 0, &[]);
    assert_eq!(none.footer_note(), None);
    assert_eq!(none.empty_search_note("anthropic", JobView::New), None);
    assert_eq!(none.empty_list_note(JobView::New), None);
    let elsewhere = waiting(5, 0, &[("Acme", 5)]);
    assert_eq!(
        elsewhere.empty_search_note("anthropic", JobView::New),
        None,
        "the search names none of the waiting postings"
    );
    let one = waiting(1, 1, &[("Acme", 1)]);
    assert_eq!(
        one.empty_search_note("   ", JobView::New),
        None,
        "no search, no search note"
    );
    assert_eq!(
        one.empty_search_note("acme", JobView::New).as_deref(),
        Some(
            "1 posting matching “acme” is awaiting triage; see it, unranked, in the Awaiting triage view."
        )
    );
    assert_eq!(
        one.empty_list_note(JobView::New).as_deref(),
        Some("1 posting is awaiting triage; see it, unranked, in the Awaiting triage view.")
    );
    let help = one.footer_help();
    assert!(help.contains("1 posting was read from its board"), "{help}");
    assert!(
        help.contains("The Awaiting triage view lists it, unranked."),
        "{help}"
    );
    let five = waiting(5, 2, &[("Acme", 5)]);
    assert_eq!(
        five.empty_list_note(JobView::New).as_deref(),
        Some("5 postings are awaiting triage; see them, unranked, in the Awaiting triage view.")
    );
    assert_eq!(
        five.empty_list_note(JobView::Pending),
        None,
        "the view does not point at itself"
    );
    assert_eq!(five.empty_search_note("acme", JobView::Pending), None);
    assert!(five.empty_search_note("acme", JobView::Saved).is_some());
}

/// What `vani jobs list --json --view pending` writes: no relevance, priority,
/// row or triage, an `untriaged` flag, and the prefilter's kind (never its rule).
#[test]
fn decodes_untriaged_rows_without_any_score() {
    let page: JobsPage = decode(
        r#"{"view":"pending","jobs":[
        {"key":"gh:acme:1","company":"Acme","title":"Inference Engineer","status":"live","first_seen":"2026-10-20T12:00:00Z",
        "fresh_at":"2026-10-20T12:00:00Z","fresh_src":"seen","age_days":2,"untriaged":true,"logo":"/s/logos/acme.png"},
        {"key":"gh:acme:2","company":"Acme","title":"Engineering Manager","status":"live","untriaged":true,"prefilter_drop":"title"}],
        "total":2,"shown":2,"counts":{"new":4,"saved":1,"applied":0,"hidden":0,"all":5,"pending":2},
        "ledger":"/s/ledger","records":7,"sort":"fresh","pending":{"total":2,"matching":2,"companies":[{"company":"Acme","n":2}]}}"#,
    );
    assert_eq!(page.count(JobView::Pending), 2);
    assert_eq!(presentation::count(Some(&page), JobView::Pending), Some(2));
    assert_eq!(page.sort.as_deref(), Some("fresh"));
    let a = &page.jobs[0];
    assert!(a.is_untriaged());
    assert_eq!(
        (a.relevance, a.priority),
        (None, None),
        "absent is unknown, not 0"
    );
    assert!(a.row.is_none() && a.ranking_breakdown().is_none() && a.keyword_list().is_empty());
    assert_eq!((a.fit_label(), a.category_label()), (None, None));
    assert_eq!(
        a.age_label().as_deref(),
        Some("~2d"),
        "the age falls back to the row's own fields without a row"
    );
    assert_eq!(a.logo_path().as_deref(), Some("/s/logos/acme.png"));
    assert_eq!(JobScore::for_row(a, JobSort::Fresh), None);
    assert_eq!(a.prefilter_note(), None);
    assert_eq!(page.jobs[1].prefilter_drop().as_deref(), Some("title"));
}

/// `untriaged` and `prefilter_drop` are display-only like the duplicate and logo
/// fields: a value of the wrong type reads as absent, and one odd row never
/// fails the whole list.
#[test]
fn wrong_typed_untriaged_fields_decode_as_none_and_keep_the_list() {
    let row = |extra: &str| {
        format!(r#"{{"key":"gh:a:1","company":"A","title":"T","status":"live"{extra}}}"#)
    };
    let odd = [
        row(r#","untriaged":"yes","prefilter_drop":7"#),
        row(r#","untriaged":1,"prefilter_drop":{"kind":"title"}"#),
        row(r#","untriaged":[true],"prefilter_drop":["title"]"#),
        row(r#","untriaged":null,"prefilter_drop":null"#),
        row(""),
        row(r#","untriaged":true,"prefilter_drop":"title""#),
    ];
    let page: JobsPage = decode(&page_of(&odd.each_ref().map(String::as_str)));
    assert_eq!(page.jobs.len(), 6, "a bad field never fails the list");
    for j in &page.jobs[..5] {
        assert_eq!((j.untriaged(), j.prefilter_drop()), (None, None));
        assert!(!j.is_untriaged());
        assert_eq!(j.prefilter_note(), None);
    }
    let read = &page.jobs[5];
    assert!(read.is_untriaged(), "a well-typed row is still read");
    let mut back: Job = decode(&serde_json::to_string(read).unwrap());
    assert_eq!(back.untriaged(), Some(true));
    assert_eq!(back.prefilter_drop().as_deref(), Some("title"));
    back.set_untriaged(None);
    back.set_prefilter_drop(None);
    assert_eq!((back.untriaged(), back.prefilter_drop()), (None, None));
}

/// Even a reply that carried a score for an untriaged row (an odd or newer vani)
/// is not drawn as a ranking.
#[test]
fn an_untriaged_row_never_draws_a_score() {
    let mut j = new_job("gh:acme:1", "Acme", "Engineer");
    j.relevance = Some(38.1);
    j.priority = Some(31.1);
    assert!(
        JobScore::for_row(&j, JobSort::Priority).is_some(),
        "a triaged row still shows its score"
    );
    j.set_untriaged(Some(true));
    assert_eq!(JobScore::for_row(&j, JobSort::Priority), None);
    assert_eq!(JobScore::for_row(&j, JobSort::Relevance), None);
}

#[test]
fn an_older_reply_decodes_as_triaged() {
    let page: JobsPage = decode(&page_of(&[
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested","relevance":50}"#,
    ]));
    assert!(!page.jobs[0].is_untriaged());
    assert_eq!(
        page.count(JobView::Pending),
        0,
        "a count vani did not send reads 0 here; the tab uses the optional"
    );
    assert_eq!(
        presentation::count(Some(&page), JobView::Pending),
        None,
        "unknown is not zero"
    );
}

#[test]
fn the_prefilter_note_names_the_kind_never_the_rule() {
    let mut j = new_job("gh:a:1", "A", "T");
    j.set_prefilter_drop(Some("title".to_owned()));
    assert_eq!(j.prefilter_note(), None, "a triaged row is never flagged");
    j.set_untriaged(Some(true));
    for kind in ["title", "excluded", "something-newer"] {
        j.set_prefilter_drop(Some(kind.to_owned()));
        let note = j.prefilter_note().unwrap();
        assert!(note.starts_with("The next run would drop this"), "{note}");
        assert!(!note.contains("something"), "{note}");
    }
    j.set_prefilter_drop(Some(String::new()));
    assert_eq!(j.prefilter_note(), None);
    j.set_prefilter_drop(None);
    assert_eq!(j.prefilter_note(), None);
}

#[test]
fn the_pending_view_its_words_and_its_sorts() {
    let v = JobView::Pending;
    assert_eq!(v.raw_value(), "pending", "the Go flag value");
    assert_eq!(
        JobView::ALL_CASES.last(),
        Some(&v),
        "the tab sits after the ranked views"
    );
    assert_eq!(v.label(Some(8525)), "Awaiting triage (8,525)");
    assert_eq!(v.label(Some(0)), "Awaiting triage (0)");
    assert_eq!(v.label(None), "Awaiting triage", "no count is not 0");
    for view in JobView::ALL_CASES {
        assert_eq!(view.is_ranked(), view != v, "{view:?}");
    }
    assert_eq!(JobSort::options(v), [JobSort::Fresh, JobSort::Company]);
    assert_eq!(JobSort::options(JobView::New), JobSort::ALL_CASES);
    let args = JobsClient::list_arguments(
        v,
        "acme",
        JobSort::default_sort(v),
        &JobFilter::new(),
        1000,
        None,
    );
    assert_eq!(
        args.join(" "),
        "jobs list --json --view pending --limit 1000 --sort fresh --q acme"
    );
}

// MARK: JobStagesTests

fn applied_job(extra: &str) -> String {
    format!(
        r#"{{"key":"gh:acme:1","company":"Acme","title":"Inference Engineer","status":"digested","mark":"applied","marked_at":"2026-10-01T09:00:00Z"{extra}}}"#
    )
}

/// Post-apply stages (internal/marks stages.go) as the app reads them. The mark stays "applied" at every
/// stage, so a stage is an extra field beside it: an older app ignores it, and this one must read both an
/// older vani's reply (no stage) and a newer vani's stage it does not know.
#[test]
fn decodes_every_stage_beside_the_applied_mark() {
    for stage in JobStage::ALL_CASES {
        let j: Job = decode(&applied_job(&format!(
            r#","stage":"{}","stage_at":"2026-10-05T10:00:00Z","furthest_stage":"interview""#,
            stage.raw_value()
        )));
        assert_eq!(j.mark(), Some(JobMark::Applied), "at {stage:?}");
        assert_eq!(j.stage(), Some(stage));
        assert_eq!(j.furthest_stage(), Some(JobStage::Interview));
        assert!(j.stage_at.is_some());
        assert_ne!(
            j.marked_at, j.stage_at,
            "the date first applied is not the stage's date"
        );
    }
}

/// A stage this app does not know (a later vani added one), or one of the wrong type, reads as no stage:
/// it never fails the job, and so never the whole list.
#[test]
fn an_unknown_or_malformed_stage_does_not_fail_the_job() {
    let bad = [r#""ghosted""#, "42", "null", "[]", "{}", r#""""#];
    let mut extras: Vec<String> = bad
        .iter()
        .map(|b| format!(r#","stage":{b},"furthest_stage":{b}"#))
        .collect();
    extras.push(String::new()); // an older vani
    for extra in extras {
        let j: Job = decode(&applied_job(&extra));
        assert_eq!(j.mark(), Some(JobMark::Applied), "{extra}");
        assert_eq!((j.stage(), j.furthest_stage()), (None, None), "{extra}");
        assert_eq!(j.stage_at, None);
    }
}

#[test]
fn a_list_without_its_counts_is_refused() {
    let list = format!(
        r#"{{"view":"applied","jobs":[{}],"total":1,"shown":1}}"#,
        applied_job("")
    );
    assert!(try_decode::<JobsPage>(&list).is_err());
}

#[test]
fn stages_are_the_ones_vani_accepts() {
    assert_eq!(
        JobStage::ALL_CASES.map(JobStage::raw_value),
        ["screening", "interview", "offer", "rejected", "withdrawn"]
    );
    for s in JobStage::ALL_CASES {
        let ends = matches!(s, JobStage::Rejected | JobStage::Withdrawn);
        assert_eq!(s.is_terminal(), ends);
        assert_eq!(
            JobMark::from_raw_value(s.raw_value()),
            None,
            "{s:?} is a stage, never a mark"
        );
    }
    assert_eq!(JobStage::Interview.title(), "Interview");
}

/// One command sets the marks and the stages: `jobs mark KEY WORD`.
#[test]
#[ignore = "needs vani_process"]
fn the_client_sets_a_stage_with_the_mark_command() {
    let fake = FakeVani::replying(
        &applied_job(r#","stage":"interview","furthest_stage":"interview""#),
        0,
    );
    let c = fake.client();
    let j = c.stage("gh:acme:1", Some(JobStage::Interview)).unwrap();
    assert_eq!(
        (j.stage(), j.mark()),
        (Some(JobStage::Interview), Some(JobMark::Applied))
    );
    c.stage("gh:acme:1", None).unwrap();
    c.mark("gh:acme:1", Some(JobMark::Applied)).unwrap();
    c.mark("gh:acme:1", None).unwrap();
    let argv = fake.argv().unwrap();
    let runs: Vec<&[String]> = argv.chunks(5).collect();
    for (run, word) in runs
        .iter()
        .zip(["interview", "unstage", "applied", "clear"])
    {
        assert_eq!(run.join(" "), format!("jobs mark --json gh:acme:1 {word}"));
    }
    assert_eq!(runs.len(), 4);
}

/// An older vani refuses a stage word it does not know; the error reaches the caller, not a silent success.
#[test]
#[ignore = "needs vani_process"]
fn a_refused_stage_is_an_error() {
    let old = FakeVani::replying(
        r#"{"error":"jobs mark: \"interview\" is not saved, applied, hidden or clear"}"#,
        2,
    );
    fail(old.client().stage("gh:acme:1", Some(JobStage::Interview)));
}

// MARK: JobSameCompanyTests, JobApplyFormTests, JobsUnknownEnumTests

const REPEAT_NOTE: &str = r#"{"count":2,"window_days":60,"latest_key":"gh:acme:9","latest_title":"Platform Engineer","latest_at":"2026-10-20T00:00:00Z","text":"You applied to 2 other roles at Acme in the last 60 days (most recent: Platform Engineer, 2026-10-20). Some application systems silently reject a repeat application to one company."}"#;
const REPOST_NOTE: &str = r#"{"of_key":"gh:acme:3","title":"Inference Engineer","first_seen":"2026-08-01T00:00:00Z","text":"likely repost of Inference Engineer first seen 2026-08-01"}"#;

fn note_kinds(j: &Job) -> Vec<SameCompanyNoteKind> {
    j.same_company_notes().iter().map(|n| n.kind).collect()
}

/// The same-company notes (`repeat_apply`, `repost`; internal/jobview/same.go) as the Jobs detail reads them:
/// display only, so a note this app cannot read is no note and never fails the job, and with it the list.
#[test]
fn decodes_both_notes_and_orders_repeat_apply_first() {
    use SameCompanyNoteKind::{RepeatApply, Repost};
    let j = job_with(&format!(
        r#","repost":{REPOST_NOTE},"repeat_apply":{REPEAT_NOTE}"#
    ));
    let repeat = j.repeat_apply().unwrap();
    assert_eq!(
        (repeat.count, repeat.latest_title.as_str()),
        (2, "Platform Engineer")
    );
    assert_eq!(repeat.latest_at, "2026-10-20T00:00:00Z");
    assert_eq!(j.repost().unwrap().of_key, "gh:acme:3");
    assert_eq!(note_kinds(&j), [RepeatApply, Repost]);
    let notes = j.same_company_notes();
    assert!(
        notes[0]
            .text
            .starts_with("You applied to 2 other roles at Acme")
    );
    assert_eq!(
        notes[1].text,
        "likely repost of Inference Engineer first seen 2026-08-01"
    );
    let back: Job = decode(&serde_json::to_string(&j).unwrap());
    assert_eq!(back, j);

    let alone = |extra: String| note_kinds(&job_with(&extra));
    assert_eq!(
        alone(format!(r#","repeat_apply":{REPEAT_NOTE}"#)),
        [RepeatApply]
    );
    assert_eq!(
        alone(format!(r#","repeat_apply":"junk","repost":{REPOST_NOTE}"#)),
        [Repost],
        "one malformed note leaves the other readable"
    );
    assert!(
        alone(String::new()).is_empty(),
        "an older vani sends neither"
    );
}

#[test]
fn a_malformed_note_is_none_and_never_fails_the_job() {
    for bad in [
        "42",
        r#""text""#,
        "null",
        "[]",
        "{}",
        r#"{"count":"two","text":"x"}"#,
        r#"{"text":5}"#,
    ] {
        let j = job_with(&format!(r#","repeat_apply":{bad},"repost":{bad}"#));
        assert_eq!((j.repeat_apply(), j.repost()), (None, None), "{bad}");
        assert!(j.same_company_notes().is_empty(), "{bad}");
    }
}

#[test]
fn a_blank_or_oversized_sentence_is_bounded_or_dropped() {
    let note = |text: &str| {
        let note = json!({"of_key": "k", "title": "t", "first_seen": "2026-08-01T00:00:00Z", "text": text});
        job_with(&format!(r#","repost":{note}"#)).same_company_notes()
    };
    assert!(note("  \n ").is_empty());
    let long = note(&"é".repeat(5000));
    assert_eq!(long[0].text, "é".repeat(SameCompanyNote::MAX_RUNES) + "…");
}

/// The application-form note of `vani jobs list|show --json` (`apply_form_note`, worded by vani).
/// The app shows the line and decodes nothing else of the form.
#[test]
fn decodes_the_apply_form_note_and_nothing_else_of_the_form() {
    let j = job_with(
        r#","apply_form_note":"Application form: 4 of 6 questions required; you must be in one of: Portugal, Spain.",
        "apply_flags":["places"],"apply_form":{"v":1,"questions":6,"gates":[{"kind":"place"}]}"#,
    );
    assert_eq!(
        j.apply_form_note().as_deref(),
        Some(
            "Application form: 4 of 6 questions required; you must be in one of: Portugal, Spain."
        )
    );
    let back: Job = decode(&serde_json::to_string(&j).unwrap());
    assert_eq!(back.apply_form_note(), j.apply_form_note());
    for bad in ["7", r#"["x"]"#, r#"{"text":"x"}"#, "null"] {
        let j = job_with(&format!(r#","apply_form_note":{bad}"#));
        assert_eq!(j.apply_form_note(), None, "{bad}");
    }
    assert_eq!(job_with("").apply_form_note(), None);
}

/// One value this app does not know (a mark or an age source from a newer vani) degrades that field of
/// that row to none; it never fails the row's neighbours or the whole list.
#[test]
fn an_unknown_mark_or_fresh_source_degrades_only_that_field() {
    let p: JobsPage = decode(&page_of(&[
        r#"{"key":"gh:a:1","company":"A","title":"T","status":"digested","mark":"saved","fresh_src":"posted"}"#,
        r#"{"key":"gh:b:2","company":"B","title":"U","status":"digested","mark":"starred","fresh_src":"seen"}"#,
        r#"{"key":"gh:c:3","company":"C","title":"V","status":"digested","mark":"applied","fresh_src":"guessed"}"#,
        r#"{"key":"k:a:1","company":"A","title":"T","status":"live","mark":7,"fresh_src":{"x":1}}"#,
        r#"{"key":"k:b:2","company":"B","title":"T","status":"live","mark":null,"fresh_src":null}"#,
    ]));
    let read: Vec<_> = p
        .jobs
        .iter()
        .map(|j| (j.mark(), j.fresh_source()))
        .collect();
    assert_eq!(
        read,
        [
            (Some(JobMark::Saved), Some(JobFreshSource::Posted)),
            (None, Some(JobFreshSource::Seen)),
            (Some(JobMark::Applied), None),
            (None, None),
            (None, None),
        ]
    );
    assert_eq!(p.jobs[1].company, "B", "the rest of the row survives");
    let mut j = new_job("gh:a:1", "A", "T");
    j.set_mark(Some(JobMark::Hidden));
    j.set_fresh_source(Some(JobFreshSource::Seen));
    let back: Job = decode(&serde_json::to_string(&j).unwrap());
    assert_eq!(
        (back.mark(), back.fresh_source()),
        (Some(JobMark::Hidden), Some(JobFreshSource::Seen))
    );
}

// MARK: JobsExportTests

fn top(n: usize) -> JobsExportScope {
    JobsExportScope::Top(n)
}

fn picked(keys: &[&str]) -> JobsExportScope {
    JobsExportScope::Keys(strings(keys))
}

fn exported(extra: &str) -> JobsExport {
    decode(&format!(
        r#"{{"path":"/x/Top.xlsx","rows":100,"total":5961,"view":"new","sort":"default","missing":[]{extra}}}"#
    ))
}

#[test]
fn export_arguments() {
    let plain = JobsExportOptions::default();
    let args = |view, scope: &JobsExportScope, out: Option<&str>, options: &_, half, dry| {
        JobsClient::export_arguments(view, scope, out, options, half, dry).join(" ")
    };
    assert_eq!(
        args(
            JobView::New,
            &top(100),
            Some("/tmp/a.xlsx"),
            &plain,
            None,
            false
        ),
        "jobs export --json --view new --out=/tmp/a.xlsx --top 100"
    );
    let mut f = JobFilter::new();
    f.sponsorships = set(&["none"]);
    let chosen = JobsExportOptions {
        query: "q".to_owned(),
        sort: JobSort::Priority,
        filter: f,
        already: None,
    };
    assert_eq!(
        args(
            JobView::Saved,
            &picked(&["gh:a:1"]),
            Some("/tmp/-b.xlsx"),
            &chosen,
            Some(20.0),
            false
        ),
        "jobs export --json --view saved --out=/tmp/-b.xlsx --keys-stdin --sort priority --half-life 20 --q q --sponsorship none",
        "keys go on stdin, never in the arguments; the list's own selection flags follow"
    );
    let skip = JobsExportOptions {
        already: Some(JobsAlreadyExported::Skip),
        ..JobsExportOptions::default()
    };
    assert_eq!(
        args(
            JobView::New,
            &top(100),
            Some("/tmp/a.xlsx"),
            &skip,
            None,
            false
        ),
        "jobs export --json --view new --out=/tmp/a.xlsx --top 100 --already-exported skip"
    );
    assert_eq!(
        args(JobView::New, &picked(&["gh:a:1"]), None, &plain, None, true),
        "jobs export --json --view new --keys-stdin --dry-run",
        "a dry run names no file and says nothing about exported roles, so it reports them all"
    );
    assert_eq!(
        JobsClient::MAX_EXPORT_ROWS,
        5000,
        "vani's --top ceiling (maxJobsLimit)"
    );
}

#[test]
fn export_summary() {
    let make = |path: &str, rows, total| JobsExport::new(path, rows, total, "new", "default");
    assert_eq!(
        make("/x/Top.xlsx", 100, 5961).summary(&top(100)),
        "Saved the first 100 of 5,961 roles to Top.xlsx."
    );
    assert_eq!(
        make("/x/All.xlsx", 12, 12).summary(&top(5000)),
        "Saved 12 roles to All.xlsx."
    );
    let mut sel = make("/x/Sel.xlsx", 2, 3);
    sel.missing = strings(&["gh:a:9"]);
    assert_eq!(
        sel.summary(&picked(&["gh:a:1", "gh:a:2", "gh:a:9"])),
        "Saved 2 selected roles to Sel.xlsx. 1 is no longer in this list and was left out."
    );
    sel.missing.push("gh:a:8".to_owned());
    assert!(
        sel.summary(&picked(&["x"]))
            .ends_with("2 are no longer in this list and were left out.")
    );
    assert_eq!(
        make("/x/One.xlsx", 1, 1).summary(&picked(&["gh:a:1"])),
        "Saved 1 selected role to One.xlsx."
    );
    let mut next = make("/x/Next.xlsx", 100, 5961);
    next.already_exported = 100;
    next.skipped = 100;
    assert_eq!(
        next.summary(&top(100)),
        "Saved 100 roles to Next.xlsx. Left out 100 roles exported before.",
        "skipped rows were filled from further down, so they are not the list's first 100"
    );
    let mut fresh = make("/名前/S.xlsx", 1, 2);
    fresh.skipped = 1;
    assert_eq!(
        fresh.summary(&picked(&["gh:a:1", "gh:a:2"])),
        "Saved 1 selected role to S.xlsx. Left out 1 role exported before.",
        "the file name is the last path component, not the directory"
    );
}

/// After the export record hits its cap, the success line must say the oldest keys now read
/// as never exported, the same fact the CLI warns about. Zero, absent, and a negative count do not.
#[test]
fn forgotten_in_summary() {
    let base = "Saved the first 100 of 5,961 roles to Top.xlsx.";
    let cap = "The export record keeps at most 50,000 roles; the";
    for (extra, forgotten, tail) in [
        (
            r#","skipped":0,"forgotten":12"#,
            12,
            format!(" {cap} 12 roles exported longest ago now read as never exported."),
        ),
        (
            r#","forgotten":1"#,
            1,
            format!(" {cap} 1 role exported longest ago now reads as never exported."),
        ),
        (r#","forgotten":0"#, 0, String::new()),
        ("", 0, String::new()),
        (r#","forgotten":null"#, 0, String::new()),
        (r#","forgotten":-4"#, -4, String::new()),
        (
            r#","forgotten":9223372036854775807"#,
            i64::MAX,
            format!(
                " {cap} 9,223,372,036,854,775,807 roles exported longest ago now read as never exported."
            ),
        ),
    ] {
        let e = exported(extra);
        assert_eq!(e.forgotten, forgotten);
        assert_eq!(e.summary(&top(100)), format!("{base}{tail}"));
    }
    let mut both = exported(r#","skipped":4,"forgotten":7"#);
    both.missing = strings(&["gh:a:9"]);
    let seven = format!("{cap} 7 roles exported longest ago now read as never exported.");
    assert_eq!(
        both.summary(&top(100)),
        format!("Saved 100 roles to Top.xlsx. Left out 4 roles exported before. {seven}")
    );
    assert_eq!(
        both.summary(&picked(&["gh:a:1", "gh:a:9"])),
        format!(
            "Saved 100 selected roles to Top.xlsx. 1 is no longer in this list and was left out. Left out 4 roles exported before. {seven}"
        )
    );
}

/// A forgotten count that is not an integer must not decode into a success line: a fraction or a
/// value past Int is refused, not truncated or wrapped.
#[test]
fn forgotten_decode_rejects_malformed() {
    for bad in [
        r#""12""#,
        r#"{"n":1}"#,
        "[12]",
        "true",
        "false",
        "1.5",
        "9223372036854775808",
    ] {
        let reply = format!(
            r#"{{"path":"/x/Top.xlsx","rows":100,"total":5961,"view":"new","sort":"default","missing":[],"skipped":0,"forgotten":{bad}}}"#
        );
        assert!(try_decode::<JobsExport>(&reply).is_err(), "{bad}");
    }
}

#[test]
fn repeat_prompt() {
    let at = datetime!(2026-10-27 14:05:00 UTC);
    let make = |rows, already| {
        let mut e = JobsExport::new("/x", rows, 200, "new", "default");
        e.already_exported = already;
        e.last_exported_at = Some(at);
        e
    };
    assert_eq!(
        make(100, 0).repeat_prompt(&top(100), UtcOffset::UTC),
        None,
        "nothing exported before: nothing to ask"
    );
    let mut some = make(100, 37);
    some.last_file = Some("/Users/o/Vani jobs (new, top 100) 2026-10-27.xlsx".to_owned());
    let p = some.repeat_prompt(&top(100), UtcOffset::UTC).unwrap();
    assert_eq!(p.title, "37 of these 100 roles were exported before");
    assert_eq!(
        p.message,
        "Last exported Oct 27, 2026 at 2:05 PM to Vani jobs (new, top 100) 2026-10-27.xlsx. Skip them to export only roles not yet exported; the next roles in the list take their place."
    );
    let all = make(2, 2)
        .repeat_prompt(&picked(&["a", "b"]), offset!(+10))
        .unwrap();
    assert_eq!(all.title, "All 2 of these roles were exported before");
    assert_eq!(
        all.message,
        "Last exported Oct 28, 2026 at 12:05 AM. Skip them to export only the selected roles not yet exported."
    );
    let mut one = make(1, 1);
    one.last_exported_at = None;
    let q = one.repeat_prompt(&picked(&["a"]), UtcOffset::UTC).unwrap();
    assert_eq!(q.title, "This role was exported before");
    assert!(q.message.starts_with("Skip them"), "{}", q.message);
    assert_eq!(
        make(3, 1)
            .repeat_prompt(&top(3), UtcOffset::UTC)
            .unwrap()
            .title,
        "1 of these 3 roles was exported before"
    );
}

#[test]
fn suggested_and_available_names() {
    let day = datetime!(2026-10-27 23:30:00 UTC);
    assert_eq!(
        JobsExport::suggested_name(JobView::New, &top(250), day, UtcOffset::UTC),
        "Vani jobs (new, top 250) 2026-10-27.xlsx"
    );
    assert_eq!(
        JobsExport::suggested_name(JobView::Saved, &picked(&["a", "b"]), day, offset!(+9)),
        "Vani jobs (saved, 2 selected) 2026-10-28.xlsx",
        "the owner's own day"
    );
    // The counter goes before `.xlsx`, and a free base name stays the base name even if a later copy exists.
    let base = "Vani jobs (new, top 250) 2026-11-11.xlsx";
    let second = "Vani jobs (new, top 250) 2026-11-11 2.xlsx";
    let third = "Vani jobs (new, top 250) 2026-11-11 3.xlsx";
    let free = |existing: &[&str]| JobsExport::available_name(base, existing.iter());
    assert_eq!(free(&[]), base);
    assert_eq!(free(&[second]), base);
    assert_eq!(free(&[base]), second);
    assert_eq!(free(&[base, second]), third);
    assert_eq!(
        free(&[&base.to_uppercase()]),
        second,
        "Downloads is case-insensitive, and so is the save panel"
    );
    assert_eq!(
        free(&[base, "Vani jobs 1(new, top 250) 2026-11-11.xlsx"]),
        second
    );
    assert_eq!(JobsExport::available_name("notes", ["notes"]), "notes 2");
    assert_eq!(JobsExport::available_name(".xlsx", [".xlsx"]), ".xlsx 2");
}

#[test]
fn decodes_the_export_reply() {
    let r: JobsExport = decode(
        r#"{"path":"/x/a.xlsx","rows":2,"total":3,"view":"new","sort":"priority","missing":["gh:a:9"],"ledger":"/s/ledger","records":9}"#,
    );
    let mut want = JobsExport::new("/x/a.xlsx", 2, 3, "new", "priority");
    want.missing = strings(&["gh:a:9"]);
    assert_eq!(
        r, want,
        "a vani that keeps no export record: nothing exported before"
    );
    let c = exported(
        r#","already_exported":1,"last_exported_at":"2026-10-27T14:05:00.123456789Z","last_file":"/x/old.xlsx","skipped":0,"dry_run":true"#,
    );
    assert_eq!(c.already_exported, 1);
    assert_eq!(c.last_file.as_deref(), Some("/x/old.xlsx"));
    assert!(
        c.last_exported_at.is_some(),
        "Go's nanosecond RFC 3339 time"
    );
    assert_eq!(exported(r#","last_file":"""#).last_file, None);
}

#[test]
fn refuses_no_keys_and_too_many_without_running_vani() {
    let export = |scope: &JobsExportScope| {
        fail(missing_vani().export(
            JobView::New,
            scope,
            Path::new("/tmp/never.xlsx"),
            &JobsExportOptions::default(),
        ))
    };
    assert_eq!(export(&picked(&[])), "Select at least one role to export.");
    let many = (0..=JobsClient::MAX_EXPORT_ROWS)
        .map(|n| format!("gh:a:{n}"))
        .collect();
    assert_eq!(
        export(&JobsExportScope::Keys(many)),
        "At most 5,000 roles can be exported at once."
    );
}

// MARK: JobsPatchTests

/// A row of the page `patched` is tried on.
#[derive(Clone)]
struct Row {
    key: &'static str,
    company: &'static str,
    status: &'static str,
    mark: Option<JobMark>,
    note: Option<&'static str>,
    relevance: Option<f64>,
}

const ROW: Row = Row {
    key: "k:1",
    company: "Acme",
    status: "digested",
    mark: None,
    note: None,
    relevance: Some(50.0),
};

impl Row {
    fn job(&self) -> Job {
        let mut j = new_job(self.key, self.company, format!("Engineer {}", self.key));
        j.status = self.status.to_owned();
        j.set_mark(self.mark);
        j.note = self.note.map(str::to_owned);
        j.relevance = self.relevance;
        j
    }
}

fn row(key: &'static str, company: &'static str, mark: Option<JobMark>) -> Job {
    Row {
        key,
        company,
        mark,
        ..ROW
    }
    .job()
}

fn counts(of: &[(&str, i64)]) -> BTreeMap<String, i64> {
    of.iter().map(|(v, n)| ((*v).to_owned(), *n)).collect()
}

fn page(view: JobView, jobs: Vec<Job>, of: &[(&str, i64)]) -> JobsPage {
    let n = jobs.len() as i64;
    JobsPage::new(view.raw_value(), jobs, n, n, counts(of), None)
}

/// vani's InView, every view against every mark, for a kept, a live and a dead posting.
#[test]
fn view_membership_is_vanis_in_view() {
    for status in JobView::KEPT_STATUSES {
        assert!(JobView::New.contains(status, None), "{status}");
        assert!(JobView::All.contains(status, None), "{status}");
        assert!(!JobView::Pending.contains(status, None), "{status}");
    }
    for status in ["live", "dead", "dropped", "duplicate", "discovered", ""] {
        assert!(!JobView::New.contains(status, None), "{status}");
        assert!(!JobView::All.contains(status, None), "{status}");
        assert_eq!(JobView::Pending.contains(status, None), status == "live");
    }
    for mark in JobMark::ALL_CASES {
        for status in ["digested", "live", "dead"] {
            assert!(!JobView::New.contains(status, Some(mark)));
            assert!(!JobView::Pending.contains(status, Some(mark)));
            assert!(
                JobView::All.contains(status, Some(mark)),
                "a marked posting is in All whatever its status"
            );
            for v in [JobView::Saved, JobView::Applied, JobView::Hidden] {
                assert_eq!(
                    v.contains(status, Some(mark)),
                    v.raw_value() == mark.raw_value()
                );
            }
        }
    }
}

#[test]
fn a_mark_leaving_new_removes_the_row_and_moves_every_count() {
    let rows = vec![
        row("k:1", "Acme", None),
        row("k:2", "Beta", None),
        row("k:3", "Gamma", None),
    ];
    let p = page(JobView::New, rows, &[("new", 3), ("saved", 1), ("all", 4)]);
    let next = p
        .patched(&row("k:2", "Beta", Some(JobMark::Saved)), None)
        .unwrap();
    assert_eq!(keys(&next.jobs), ["k:1", "k:3"]);
    assert_eq!((next.total, next.shown), (2, 2));
    assert_eq!(next.counts, counts(&[("new", 2), ("saved", 2), ("all", 4)]));
}

/// The last posting of a view leaves it: vani writes no count for an empty view, nor does the patch.
#[test]
fn a_count_that_reaches_zero_is_dropped() {
    let p = page(
        JobView::Saved,
        vec![row("k:1", "Acme", Some(JobMark::Saved))],
        &[("saved", 1), ("all", 1)],
    );
    let next = p
        .patched(&row("k:1", "Acme", Some(JobMark::Hidden)), None)
        .unwrap();
    assert!(next.jobs.is_empty());
    assert_eq!(next.counts, counts(&[("hidden", 1), ("all", 1)]));
}

/// In All a mark keeps a kept row; a closed posting is there only while marked.
#[test]
fn marks_in_all() {
    let p = page(
        JobView::All,
        vec![row("k:1", "Acme", None), row("k:2", "Acme", None)],
        &[("new", 2), ("all", 2)],
    );
    let next = p
        .patched(&row("k:1", "Acme", Some(JobMark::Hidden)), None)
        .unwrap();
    assert_eq!(keys(&next.jobs), ["k:1", "k:2"]);
    assert_eq!(next.jobs[0].mark(), Some(JobMark::Hidden));
    assert_eq!(
        next.counts,
        counts(&[("new", 1), ("hidden", 1), ("all", 2)])
    );
    assert_eq!(next.total, 2);

    let dead = Row {
        status: "dead",
        ..ROW
    };
    let marked = Row {
        mark: Some(JobMark::Saved),
        ..dead.clone()
    };
    let p = page(
        JobView::All,
        vec![marked.job(), row("k:2", "Acme", None)],
        &[("new", 1), ("saved", 1), ("all", 2)],
    );
    let next = p.patched(&dead.job(), None).unwrap();
    assert_eq!(keys(&next.jobs), ["k:2"]);
    assert_eq!(next.counts, counts(&[("new", 1), ("all", 1)]));
}

/// Only the write's own fields come from the reply (it is enriched for `jobs show`, not the list):
/// ranking and everything else stay as listed, and a cleared note stays cleared.
#[test]
fn only_the_writes_fields_come_from_the_reply() {
    let applied = Row {
        mark: Some(JobMark::Applied),
        ..ROW
    };
    let mut listed = Row {
        note: Some("old note"),
        relevance: Some(61.0),
        ..applied.clone()
    }
    .job();
    listed.rank = Some(70.0);
    listed.keywords = Some(vec![JobKeyword::new("go", "lang", 2, None, None)]);
    let mut reply = Row {
        relevance: Some(55.0),
        ..applied
    }
    .job();
    reply.rank = Some(12.0);
    reply.keywords = Some(Vec::new());
    reply.description = Some("a description the list never carries".to_owned());
    reply.set_stage(Some(JobStage::Interview));
    let p = page(
        JobView::Applied,
        vec![listed.clone()],
        &[("applied", 1), ("all", 1)],
    );
    let next = p.patched(&reply, None).unwrap();
    let row = &next.jobs[0];
    assert_eq!(
        row.note, None,
        "a cleared note is cleared, never refilled from the list"
    );
    assert_eq!(row.stage(), Some(JobStage::Interview));
    assert_eq!((row.rank, row.relevance), (Some(70.0), Some(61.0)));
    assert_eq!(row.keywords, listed.keywords);
    assert_eq!(row.description, None);
    assert_eq!(next.counts, p.counts);
}

/// The search reads the note: clearing the note it matched takes the row out; one that still
/// matches by title stays. Case and surrounding space are ignored, as vani does.
#[test]
fn a_note_that_no_longer_matches_the_search_leaves() {
    let saved = Row {
        mark: Some(JobMark::Saved),
        ..ROW
    };
    let first = Row {
        note: Some("Kubernetes heavy"),
        ..saved.clone()
    };
    let second = Row {
        key: "k:2",
        note: Some("kubernetes"),
        ..saved.clone()
    };
    let mut titled = second.job();
    titled.title = "Kubernetes Engineer".to_owned();
    let mut p = page(
        JobView::Saved,
        vec![first.job(), titled],
        &[("saved", 2), ("all", 2)],
    );
    p.query = Some("  KUBERNETES ".to_owned());
    let call = Row {
        note: Some("call Tue"),
        ..saved.clone()
    };
    let out = p.patched(&call.job(), None).unwrap();
    assert_eq!(keys(&out.jobs), ["k:2"]);
    assert_eq!(out.total, 1);
    assert_eq!(out.counts, p.counts, "per-view counts ignore the search");
    let cleared = Row {
        key: "k:2",
        ..saved
    };
    let kept = p.patched(&cleared.job(), None).unwrap();
    assert_eq!(
        keys(&kept.jobs),
        ["k:1", "k:2"],
        "still matched by its title"
    );
}

/// Go lower-cases differently outside ASCII, so a search there is left to vani.
#[test]
fn a_non_ascii_search_is_left_to_a_relist() {
    let city = Row {
        mark: Some(JobMark::Saved),
        note: Some("Zürich"),
        ..ROW
    };
    let plain = Row {
        note: Some("x"),
        ..city.clone()
    };
    let mut p = page(JobView::Saved, vec![city.job()], &[("saved", 1)]);
    assert!(
        p.patched(&plain.job(), None).is_some(),
        "no search, nothing to compare"
    );
    p.query = Some("zür".to_owned());
    assert_eq!(p.patched(&plain.job(), None), None);
}

/// The reply's relevance is the list's (company factor included): a mark that moves it under the
/// relevance floor takes the row out.
#[test]
fn the_relevance_floor_reads_the_replies_relevance() {
    let listed = Row {
        relevance: Some(41.0),
        ..ROW
    };
    let reply = Row {
        relevance: Some(39.0),
        mark: Some(JobMark::Hidden),
        ..ROW
    }
    .job();
    let p = page(JobView::All, vec![listed.job()], &[("new", 1), ("all", 1)]);
    let out = p.patched(&reply, Some(40)).unwrap();
    assert!(out.jobs.is_empty());
    assert_eq!(out.counts, counts(&[("hidden", 1), ("all", 1)]));
    assert_eq!(p.patched(&reply, None).unwrap().jobs.len(), 1);
}

#[test]
fn what_only_a_relist_can_say() {
    let mut p = page(
        JobView::Saved,
        vec![row("k:1", "Acme", Some(JobMark::Saved))],
        &[("saved", 1), ("new", 5), ("all", 6)],
    );
    let elsewhere = row("k:9", "Acme", Some(JobMark::Saved));
    assert_eq!(p.patched(&elsewhere, None), None, "a key it does not hold");
    p.view = "someday".to_owned();
    let hidden = row("k:1", "Acme", Some(JobMark::Hidden));
    assert_eq!(p.patched(&hidden, None), None, "a view it does not know");

    // A New row that carried folded duplicates leaves: a re-list shows one of them in its place.
    let mut lead = row("k:1", "Acme", None);
    lead.similar = Some(2);
    let mut p = page(
        JobView::New,
        vec![lead, row("k:2", "Beta", None)],
        &[("new", 2), ("all", 2)],
    );
    p.sort = Some("priority".to_owned());
    assert_eq!(p.patched(&hidden, None), None);
    p.sort = Some("fresh".to_owned()); // vani does not fold this order
    assert!(p.patched(&hidden, None).is_some());
}

/// In the first 50 rows of a diversified New, a company that already leads three of them may have
/// had rows moved below: a removal there is left to vani. Below the window, or with no company at
/// the cap, removing the row is what vani would do.
#[test]
fn a_window_row_with_a_company_at_the_cap_is_left_to_a_relist() {
    let job = |key: &str, company: &str| new_job(key, company, "Engineer");
    let mut jobs = vec![job("a:1", "Acme"), job("a:2", " acme "), job("a:3", "ACME")];
    jobs.extend((0..60).map(|n| job(&format!("o:{n}"), &format!("Other {n}"))));
    let saved = |n: usize| {
        let mut j = job(&format!("o:{n}"), &format!("Other {n}"));
        j.set_mark(Some(JobMark::Saved));
        j
    };
    let mut p = page(JobView::New, jobs, &[("new", 63), ("all", 63)]);
    p.sort = Some("default".to_owned());
    assert_eq!(p.patched(&saved(5), None), None);
    let below = p.patched(&saved(55), None).unwrap();
    assert!(!keys(&below.jobs).contains(&"o:55"));
    p.jobs.remove(0);
    assert!(p.patched(&saved(5), None).is_some());
    p.jobs[0].company = "Ácme".to_owned();
    assert_eq!(
        p.patched(&saved(5), None),
        None,
        "a name this app folds differently"
    );
}

/// Marking a posting awaiting triage takes it out of Pending and its summary: the total, the
/// matching count and its company's count, re-sorted as vani sorts them (most first, then name).
#[test]
fn marking_a_pending_posting_moves_the_pending_summary() {
    let live = |key, company, mark| {
        Row {
            key,
            company,
            mark,
            status: "live",
            relevance: None,
            ..ROW
        }
        .job()
    };
    let mut p = page(
        JobView::Pending,
        vec![
            live("p:1", "Beta", None),
            live("p:2", "Beta", None),
            live("p:3", "Acme", None),
        ],
        &[("pending", 3), ("new", 7), ("all", 7)],
    );
    p.pending = Some(waiting(3, 3, &[("Beta", 2), ("Acme", 1)]));
    let out = p
        .patched(&live("p:1", "Beta", Some(JobMark::Hidden)), None)
        .unwrap();
    assert_eq!(keys(&out.jobs), ["p:2", "p:3"]);
    assert_eq!(
        out.counts,
        counts(&[("pending", 2), ("new", 7), ("hidden", 1), ("all", 8)]),
        "a marked live posting is in All"
    );
    assert_eq!(
        out.pending,
        Some(waiting(2, 2, &[("Acme", 1), ("Beta", 1)]))
    );
    let gone = p
        .patched(&live("p:3", "Acme", Some(JobMark::Saved)), None)
        .unwrap();
    assert_eq!(
        gone.pending,
        Some(waiting(2, 2, &[("Beta", 2)])),
        "a company with none left is dropped"
    );

    // Clearing the mark of a live posting in Saved puts it back among those awaiting triage.
    let mut p = page(
        JobView::Saved,
        vec![live("p:1", "Zeta", Some(JobMark::Saved))],
        &[("saved", 1), ("all", 1), ("pending", 1)],
    );
    p.pending = Some(waiting(1, 1, &[("Acme", 1)]));
    let out = p.patched(&live("p:1", "Zeta", None), None).unwrap();
    assert!(out.jobs.is_empty());
    assert_eq!(out.counts, counts(&[("pending", 2)]));
    assert_eq!(
        out.pending,
        Some(waiting(2, 2, &[("Acme", 1), ("Zeta", 1)]))
    );
}

/// A cancelled list stops its child and fails as `VaniCallCancelled`, not as a timeout.
#[test]
#[ignore = "needs vani_process"]
fn a_cancelled_list_fails_as_cancelled_promptly() {
    let slow = FakeVani::script("trap 'kill $! 2>/dev/null; exit 143' TERM\nsleep 30 &\nwait");
    let flag = Arc::new(CancelFlag::new());
    let options = JobsListOptions {
        cancellation: Some(flag.clone()),
        ..JobsListOptions::default()
    };
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        flag.set();
    });
    let started = Instant::now();
    let e = slow.client().list(JobView::New, options).unwrap_err();
    assert_eq!(
        e.downcast_ref::<VaniCallCancelled>(),
        Some(&VaniCallCancelled {
            command: "vani jobs list".to_owned()
        })
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    stopper.join().unwrap();
}

// MARK: RankingTests

/// The ranking fields `vani jobs` adds (score_factors, semantic): decoded
/// additively and leniently, because they only explain the order. Fixtures are
/// synthetic postings; no personal data.
fn ranked(extra: &str) -> Job {
    decode(&format!(
        r#"{{"key":"gh:a:1","company":"Acme","title":"Inference Engineer","status":"digested","relevance":72.5,"priority":61.2,"relevance_basis":"rank",{extra}}}"#
    ))
}

const ALL_FACTORS: &str = r#""score_factors":[
{"name":"fit","value":0.9,"weight":0.3,"known":true},
{"name":"coverage","value":0.5,"weight":0.2,"known":false},
{"name":"semantic","value":0.7,"weight":0.2,"known":true},
{"name":"keyword","value":0.4,"weight":0.15,"known":true},
{"name":"title","value":0.66,"weight":0.1,"known":true},
{"name":"employer","value":0,"weight":0.05,"known":true},
{"name":"gate","value":0.85,"weight":0,"known":true},
{"name":"fresh","value":0.6,"weight":0,"known":true},
{"name":"company","value":1.02,"weight":0,"known":true}]"#;

fn factor_names(factors: &[ScoreFactor]) -> Vec<&str> {
    factors.iter().map(|f| f.name.as_str()).collect()
}

fn unjudged_names() -> Vec<&'static str> {
    // kb_match appears only on a posting the language model was asked about.
    let known = ScoreFactor::KNOWN_NAMES;
    known.into_iter().filter(|n| *n != "kb_match").collect()
}

#[test]
fn decodes_factors_and_semantic_evidence() {
    let j = ranked(&format!(
        r#"{ALL_FACTORS},"semantic":{{"score":0.74,"evidence":[
        {{"snippet":"Build low-latency model serving","label":"ML platform engineer","cosine":0.61}},
        {{"snippet":"Own GPU kernels","label":"skills","cosine":0.72}}]}}"#
    ));
    assert_eq!((j.priority, j.relevance), (Some(61.2), Some(72.5)));
    assert_eq!(j.relevance_basis.as_deref(), Some("rank"));
    let b = j.ranking_breakdown().unwrap();
    assert_eq!(factor_names(&b.factors), unjudged_names());
    assert_eq!(b.semantic_score, Some(0.74));
    let labels: Vec<_> = b.evidence.iter().map(|e| e.label.as_str()).collect();
    assert_eq!(
        labels,
        ["skills", "ML platform engineer"],
        "strongest match first"
    );
    assert!(!b.age_known);
    let mut aged = ranked(ALL_FACTORS);
    assert_eq!(aged.ranking_breakdown().unwrap().semantic_score, None);
    aged.age_days = Some(3);
    assert!(aged.ranking_breakdown().unwrap().age_known);
    let items = j.score_factors.unwrap();
    let back: ScoreFactors = decode(&serde_json::to_string(&items).unwrap());
    assert_eq!(back, items);
}

#[test]
fn unknown_factors_read_as_not_known_never_as_zero() {
    let b = ranked(ALL_FACTORS).ranking_breakdown().unwrap();
    let of = |name: &str| b.factors.iter().find(|f| f.name == name).unwrap();
    let coverage = of("coverage");
    assert!(!coverage.known);
    assert_eq!(
        coverage.value, 0.5,
        "the prior is kept, but never shown as a score"
    );
    assert_eq!(coverage.value_label(), "not known");
    assert_eq!(of("fit").value_label(), "90");
    assert_eq!(
        of("fit").weight_label().as_deref(),
        Some("30% of the blend")
    );
    assert_eq!(
        of("employer").value_label(),
        "0",
        "a known zero is a score, not unknown"
    );
    assert_eq!(of("gate").value_label(), "×0.85");
    assert_eq!(of("gate").weight_label(), None);
    assert_eq!(of("company").fraction(), 1.0, "clamped for display");
}

#[test]
fn the_words_of_a_factor() {
    let mut semantic = ScoreFactor::new("semantic", 0.74);
    semantic.weight = 0.35;
    semantic.known = true;
    assert_eq!(semantic.value_label(), "74");
    assert_eq!(semantic.weight_label().as_deref(), Some("35% of the blend"));
    semantic.known = false;
    assert_eq!(semantic.value_label(), "not known");
    for words in [
        "not scored yet",
        "knowledge base",
        "poor match",
        "vani semantic warm",
    ] {
        assert!(semantic.unknown_note().contains(words), "{words}");
    }
    for name in [
        "coverage", "keyword", "title", "employer", "kb_match", "new",
    ] {
        assert_eq!(
            ScoreFactor::new(name, 0.4).unknown_note(),
            "no signal: a neutral prior stands in"
        );
    }
    let mut fit = ScoreFactor::new("fit", 1.0);
    assert_eq!(fit.source_note(), None);
    fit.backend = Some("manual".to_owned());
    assert_eq!(fit.source_note().as_deref(), Some("read by Manual triage"));
    fit.backend = Some("escalate".to_owned());
    assert_eq!(
        fit.source_note().as_deref(),
        Some("read by the escalation model")
    );
    fit.backend = Some("other".to_owned());
    assert_eq!(fit.source_note(), None);
}

#[test]
fn a_factor_order_and_names() {
    let j = ranked(
        r#""score_factors":[{"name":"vibes","value":0.3,"weight":0.1,"known":true},
        {"name":"gate","value":1,"weight":0,"known":true},
        {"name":"kb_match","value":0.65,"weight":0.12,"known":true},
        {"name":"employer","value":0,"weight":0.04,"known":true},
        {"name":"fit","value":0.8,"weight":0.3,"known":true},
        {"name":"zeta_signal","value":0.2,"known":true}]"#,
    );
    let ordered = j.ranking_breakdown().unwrap().ordered();
    assert_eq!(
        factor_names(&ordered),
        [
            "fit",
            "employer",
            "kb_match",
            "gate",
            "vibes",
            "zeta_signal"
        ]
    );
    assert_eq!(ordered[2].title(), "Language-model read");
    assert!(ordered[2].explanation().contains("language model"));
    assert_eq!(ordered[2].value_label(), "65");
    assert_eq!(ordered[4].title(), "Vibes");
    assert_eq!(ordered[5].title(), "Zeta Signal");
    assert_eq!(
        ordered[5].weight, 0.0,
        "a missing weight reads as a multiplier"
    );
}

#[test]
fn malformed_factors_are_skipped_not_fatal() {
    let j = ranked(
        r#""score_factors":[{"name":"fit","value":0.8,"weight":0.3,"known":true},
        "oops", 7, null, {"name":"keyword"}, {"value":0.5,"known":true}, {"name":"","value":0.5},
        {"name":"title","value":"high","weight":0.1,"known":true},
        {"name":"fit","value":0.1,"weight":0.3,"known":true},
        {"name":"fresh","value":0.78,"weight":0,"known":false,"note":"age_neutral"},
        {"name":"gate","value":0.9,"weight":0,"known":true,"note":7,"backend":7,"reading":null},
        {"name":"company","value":1}]"#,
    );
    let items = j.score_factors.as_ref().unwrap().items.clone();
    assert_eq!(
        factor_names(&items),
        ["fit", "fresh", "gate", "company"],
        "bad elements are skipped and a repeated name keeps its first"
    );
    assert_eq!(items[0].value, 0.8);
    assert_eq!(items[1].note.as_deref(), Some("age_neutral"));
    assert_eq!(items[2].note, None, "a bad note does not drop its factor");
    assert!(!items[3].known, "a factor without known is not known");
    assert_eq!(j.priority, Some(61.2), "the rest of the job still decodes");
    for extra in [
        r#""score_factors":"nope","semantic":"nope""#,
        r#""score_factors":{"name":"fit"},"semantic":42"#,
        r#""score_factors":null,"semantic":null"#,
        r#""score_factors":[],"semantic":{}"#,
        r#""keywords":[]"#, // an older vani sends neither
    ] {
        let j = ranked(extra);
        assert_eq!(j.priority, Some(61.2), "{extra}");
        assert!(j.ranking_breakdown().is_none(), "{extra}");
    }
}

#[test]
fn malformed_evidence_is_skipped() {
    let semantic = |json: &str| ranked(&format!(r#""semantic":{json}"#)).semantic.unwrap();
    let s = semantic(
        r#"{"score":0.5,"evidence":[
        {"snippet":"Serve models at scale","label":"ML engineer","cosine":0.6},
        {"snippet":"no cosine","label":"x"},
        {"snippet":"","label":"empty snippet","cosine":0.9},
        {"snippet":"   ","label":"blank snippet","cosine":0.9},
        {"snippet":7,"label":"x","cosine":0.5},
        "text", null,
        {"snippet":"Debug distributed training","cosine":"high","label":"y"},
        {"snippet":"Optimise kernels","label":"skills","cosine":0.6}]}"#,
    );
    let shown: Vec<_> = s.top_evidence().into_iter().map(|e| e.snippet).collect();
    assert_eq!(
        shown,
        ["Serve models at scale", "Optimise kernels"],
        "a tie keeps Vani's order"
    );
    let a =
        semantic(r#"{"score":"high","evidence":[{"snippet":"A line","label":"r","cosine":0.5}]}"#);
    assert_eq!((a.score, a.evidence.len()), (None, 1));
    let b = semantic(r#"{"score":0.4,"evidence":"none"}"#);
    assert_eq!((b.score, b.evidence.len()), (Some(0.4), 0));
    let only = ranked(r#""semantic":{"score":0.8}"#)
        .ranking_breakdown()
        .unwrap();
    assert_eq!((only.semantic_score, only.factors.len()), (Some(0.8), 0));

    let lines: Vec<_> = (1..=6)
        .map(|n| format!(r#"{{"snippet":"line {n}","label":"role","cosine":0.{n}}}"#))
        .collect();
    let many = semantic(&format!(
        r#"{{"score":0.9,"evidence":[{}]}}"#,
        lines.join(",")
    ));
    assert_eq!(many.evidence.len(), 6);
    let shown: Vec<_> = many.top_evidence().into_iter().map(|e| e.snippet).collect();
    assert_eq!(shown, ["line 6", "line 5", "line 4"]);
}

#[test]
fn half_life_is_sent_only_when_usable_and_not_the_default() {
    let f = JobFilter::new();
    let list = |days| {
        JobsClient::list_arguments(JobView::New, "", JobSort::Standard, &f, 5, days).join(" ")
    };
    assert!(!list(None).contains("--half-life"));
    assert!(!list(Some(10.0)).contains("--half-life"));
    assert!(list(Some(7.0)).contains("--half-life 7"));
    let stats = JobsClient::stats_arguments(JobView::All, "", &f, Some(2.5)).join(" ");
    assert!(stats.contains("--half-life 2.5"), "{stats}");
    for bad in [0.0, -3.0, 366.0, f64::INFINITY, f64::NAN] {
        assert!(JobsClient::half_life_arguments(Some(bad)).is_empty());
    }
    assert_eq!(
        JobsClient::half_life_arguments(Some(365.0)),
        ["--half-life", "365"]
    );
}

// MARK: against the real vani (skipped, and said, when it is not built)

fn strong(description: &str) -> Value {
    json!({
        "posting": {"url": "https://boards.example.com/1", "description": description},
        "annotations": {"explanation": "Fits: Inference serving and runtimes (88%).", "triage.role_fit": "strong_fit"},
    })
}

const DAY: &str = "2026-10-18T12:00:00Z";

/// The decoding half of the contract: what the real vani prints for this crate's own argument lists.
#[test]
fn the_real_vanis_replies_decode() {
    let Some(vani) = real_vani() else { return };
    let state = state_with(&[
        event(
            "gh:acme:0",
            "Old Role",
            "dead",
            "2026-10-17T12:00:00Z",
            json!({}),
        ),
        event(
            "gh:acme:1",
            "Inference Engineer",
            "digested",
            DAY,
            strong("Salary: $180,000 - $220,000"),
        ),
        event(
            "gh:acme:2",
            "Platform Engineer",
            "live",
            DAY,
            json!({"posting": {"location": "El Paso, TX"}}),
        ),
    ]);
    let run = |args: &[String]| run_vani(&vani, state.path(), args, None).unwrap();
    let mut filter = JobFilter::new();
    filter.min_salary = Some(1000);
    filter.min_relevance = Some(1);
    for view in JobView::ALL_CASES {
        for f in [&JobFilter::new(), &filter] {
            let sort = JobSort::default_sort(view);
            let page: JobsPage = decode(&run(&JobsClient::list_arguments(
                view,
                "engineer",
                sort,
                f,
                10,
                Some(3.0),
            )));
            assert_eq!(page.view, view.raw_value());
            assert_eq!(page.records, Some(3));
            if view == JobView::New {
                let j = &page.jobs[0];
                assert_eq!(j.key, "gh:acme:1");
                assert_eq!(j.pay_label("USD").as_deref(), Some("USD 180k–220k/yr"));
                assert_eq!(j.fit_label().as_deref(), Some("Strong fit"));
                assert_eq!(j.fresh_source(), Some(JobFreshSource::Seen));
                assert!(j.row.is_some() && j.priority.is_some());
                assert_eq!(
                    j.reasons(),
                    [JobReason::new(
                        JobReasonKind::Fits,
                        "Inference serving and runtimes",
                        Some(88)
                    )]
                );
                let factors = &j.score_factors.as_ref().unwrap().items;
                assert_eq!(factor_names(factors), unjudged_names());
                assert_eq!(page.insight.unwrap().half_life_days, Some(3.0));
            }
        }
        if view.is_ranked() {
            let args = JobsClient::stats_arguments(view, "", &JobFilter::new(), None);
            assert_eq!(decode::<JobsStats>(&run(&args)).view, view.raw_value());
        }
    }
    let show: Job = decode(&run(&strings(&["jobs", "show", "--json", "gh:acme:1"])));
    assert_eq!(
        show.description.as_deref(),
        Some("Salary: $180,000 - $220,000")
    );
    for word in [
        "saved",
        "applied",
        "interview",
        "unstage",
        "hidden",
        "clear",
    ] {
        let args = strings(&["jobs", "mark", "--json", "gh:acme:1", word]);
        let j: Job = decode(&run(&args));
        assert_eq!(j.mark().is_none(), word == "clear", "{word}");
        assert_eq!(j.stage() == Some(JobStage::Interview), word == "interview");
    }
    let out = state.path().join("roles.xlsx");
    let plan = JobsClient::export_arguments(
        JobView::New,
        &picked(&["gh:acme:1", "gh:acme:9"]),
        out.to_str(),
        &JobsExportOptions::default(),
        None,
        true,
    );
    let plan = run_vani(&vani, state.path(), &plan, Some(b"gh:acme:1\ngh:acme:9\n")).unwrap();
    let plan: JobsExport = decode(&plan);
    assert_eq!((plan.rows, plan.already_exported), (1, 0));
    assert_eq!(plan.missing, ["gh:acme:9"]);
}

#[test]
#[ignore = "needs vani_process"]
fn against_the_real_vani() {
    let Some(vani) = real_vani() else { return };
    let line = event(
        "gh:acme:1",
        "Inference Engineer",
        "digested",
        DAY,
        strong("Serve models."),
    );
    let state = state_with(std::slice::from_ref(&line));
    let c = client_on(&vani, state.path());
    let list = |view| c.list(view, JobsListOptions::default()).unwrap();
    // Alone, the posting was listed in its board's first crawl: with no
    // posted date its age is unknown, and vani sends no fresh_src.
    assert_eq!(list(JobView::New).jobs[0].fresh_source(), None);
    // An earlier crawl of the board (a posting since gone) makes the
    // first-seen time a real upper bound on the age.
    let earlier = event(
        "gh:acme:0",
        "Old Role",
        "dead",
        "2026-10-17T12:00:00Z",
        json!({}),
    );
    write_ledger(state.path(), &[earlier, line]);
    let page = list(JobView::New);
    assert_eq!(page.jobs.len(), 1);
    assert_eq!(page.records, Some(2));
    assert_eq!(page.jobs[0].fresh_source(), Some(JobFreshSource::Seen));
    assert!(page.insight.is_some());
    let mut filter = JobFilter::new();
    filter.fits = set(&["strong_fit"]);
    let sorted = c
        .list(
            JobView::New,
            JobsListOptions {
                sort: JobSort::Fresh,
                filter,
                ..JobsListOptions::default()
            },
        )
        .unwrap();
    assert_eq!(keys(&sorted.jobs), ["gh:acme:1"]);
    assert_eq!(sorted.sort.as_deref(), Some("fresh"));
    let stats = c.stats(JobView::New, "", &JobFilter::new(), None).unwrap();
    assert_eq!((stats.total, stats.fit["strong_fit"]), (1, 1));
    let j = c.mark("gh:acme:1", Some(JobMark::Saved)).unwrap();
    assert_eq!(j.mark(), Some(JobMark::Saved));
    assert!(j.marked_at.is_some());
    let j = c.note("gh:acme:1", "ask about on-call").unwrap();
    assert_eq!(j.note.as_deref(), Some("ask about on-call"));
    let page = list(JobView::New);
    assert!(page.jobs.is_empty());
    assert_eq!(page.count(JobView::Saved), 1);
    assert_eq!(
        c.show("gh:acme:1").unwrap().description.as_deref(),
        Some("Serve models.")
    );
    fail(c.mark("gh:acme:typo", Some(JobMark::Saved)));
    c.mark("gh:acme:1", None).unwrap();
    assert_eq!(list(JobView::New).jobs.len(), 1);
}

/// The location and pay contracts end to end: what Go reads decodes here, and the filters the app
/// sends are flags the real vani accepts.
#[test]
#[ignore = "needs vani_process"]
fn filters_against_the_real_vani() {
    let Some(vani) = real_vani() else { return };
    // Titles differ by key: vani folds exact company+title duplicates into one row
    // in the ranked "new" view, so a shared title would hide two.
    let line = |key: &str, location: &str, pay: &str| {
        let extra = json!({
            "posting": {"location": location, "description": pay}, "annotations": {"triage.seniority": "senior"},
        });
        event(key, &format!("Engineer {key}"), "digested", DAY, extra)
    };
    let state = state_with(&[
        line(
            "gh:acme:1",
            "Las Cruces, New Mexico; El Paso, TX",
            "Salary: $180,000 - $220,000",
        ),
        line("gh:acme:2", "Remote - US", "Salary: $90,000 - $110,000"),
        line("gh:acme:3", "London, United Kingdom", "Competitive pay."),
    ]);
    let c = client_on(&vani, state.path());
    let list = |edit: &dyn Fn(&mut JobFilter)| {
        let mut filter = JobFilter::new();
        edit(&mut filter);
        let options = JobsListOptions {
            filter,
            ..JobsListOptions::default()
        };
        let mut jobs = c.list(JobView::New, options).unwrap().jobs;
        jobs.sort_by(|a, b| a.key.cmp(&b.key));
        jobs
    };
    let all = list(&|_| {});
    let wheres: Vec<_> = all.iter().map(|j| j.where_label().unwrap()).collect();
    assert_eq!(
        wheres,
        [
            "Las Cruces, NM; El Paso, TX",
            "Remote (US)",
            "London, United Kingdom"
        ]
    );
    type Edit = fn(&mut JobFilter);
    let cases: [(Edit, &[&str]); 9] = [
        (|f| f.states = set(&["NM"]), &["gh:acme:1"]),
        (|f| f.remote_only = true, &["gh:acme:2"]),
        (
            |f| {
                f.areas = set(&["El Paso"]);
                f.states = set(&["TX"]);
            },
            &["gh:acme:1"],
        ),
        (|f| f.states = set(&["none"]), &["gh:acme:2", "gh:acme:3"]),
        (
            |f| {
                f.states = set(&["NM"]);
                f.or_remote = true;
            },
            &["gh:acme:1", "gh:acme:2"],
        ),
        (
            |f| {
                f.states = set(&["NM"]);
                f.or_remote = true;
                f.remote_only = true; // the app drops --or-remote rather than send both
            },
            &[],
        ),
        (|f| f.countries = set(&["United Kingdom"]), &["gh:acme:3"]),
        // Below the floor goes; no stated pay stays.
        (
            |f| f.min_salary = Some(150_000),
            &["gh:acme:1", "gh:acme:3"],
        ),
        (
            |f| {
                f.min_salary = Some(150_000);
                f.salary_listed = true;
                f.seniorities = set(&["senior"]);
            },
            &["gh:acme:1"],
        ),
    ];
    for (i, (edit, want)) in cases.iter().enumerate() {
        assert_eq!(keys(&list(edit)), *want, "case {i}");
    }
    let stats = c.stats(JobView::New, "", &JobFilter::new(), None).unwrap();
    let states = stats.state.as_ref().unwrap();
    assert_eq!((states["TX"], states["none"]), (1, 2));
    assert_eq!(stats.remote_listed, Some(1));
    let salary = stats.salary.unwrap();
    assert_eq!((salary.listed, salary.unlisted), (2, 1));
    assert_eq!(salary.median, 150_000.0);
}

#[test]
#[ignore = "needs vani_process"]
fn awaiting_triage_against_the_real_vani() {
    let Some(vani) = real_vani() else { return };
    let fit = json!({"annotations": {"triage.role_fit": "strong_fit"}});
    let none = || json!({});
    let state = state_with(&[
        event(
            "gh:acme:0",
            "Old Engineer",
            "dead",
            "2026-09-01T12:00:00Z",
            none(),
        ),
        event(
            "gh:acme:1",
            "Inference Engineer",
            "live",
            "2026-10-20T12:00:00Z",
            none(),
        ),
        event(
            "gh:acme:2",
            "Platform Engineer",
            "live",
            "2026-10-10T12:00:00Z",
            none(),
        ),
        event("gh:acme:3", "ML Engineer", "digested", DAY, fit),
    ]);
    let c = client_on(&vani, state.path());
    let list = |view, query: &str| {
        let options = JobsListOptions {
            sort: JobSort::default_sort(view),
            query: query.to_owned(),
            ..JobsListOptions::default()
        };
        c.list(view, options).unwrap()
    };
    let page = list(JobView::Pending, "");
    assert_eq!(
        keys(&page.jobs),
        ["gh:acme:1", "gh:acme:2"],
        "untriaged only, freshest first"
    );
    assert_eq!(page.counts["pending"], 2);
    assert_eq!(page.pending, Some(waiting(2, 2, &[("Acme", 2)])));
    for j in &page.jobs {
        assert!(j.is_untriaged() && j.row.is_none());
        assert_eq!((j.relevance, j.priority), (None, None), "absent, not 0");
        assert_eq!(JobScore::for_row(j, JobSort::Fresh), None);
    }
    let searched = list(JobView::New, "platform");
    assert!(searched.jobs.is_empty(), "awaiting triage is not listed");
    let note = searched.pending.unwrap();
    assert!(note.empty_search_note("platform", JobView::New).is_some());
    for view in [JobView::New, JobView::All] {
        assert_eq!(keys(&list(view, "").jobs), ["gh:acme:3"]);
    }
    // A usage error, which the client words as a too-old vani; the app never asks (is_ranked).
    fail(c.stats(JobView::Pending, "", &JobFilter::new(), None));

    // Saving one moves it to Saved, still unranked, and the counts follow.
    let saved = c.mark("gh:acme:1", Some(JobMark::Saved)).unwrap();
    assert!(saved.is_untriaged() && saved.priority.is_none());
    let after = list(JobView::Pending, "");
    assert_eq!(keys(&after.jobs), ["gh:acme:2"]);
    assert_eq!(after.counts["pending"], 1);
    assert_eq!(after.pending.unwrap().total, 1);
    assert_eq!(keys(&list(JobView::Saved, "").jobs), ["gh:acme:1"]);
}

#[test]
#[ignore = "needs vani_process"]
fn exports_against_the_real_vani() {
    let Some(vani) = real_vani() else { return };
    let line = |n: u8, fit: &str| {
        event(
            &format!("gh:acme:{n}"),
            &format!("Engineer {n}"),
            "digested",
            &format!("2026-10-2{n}T12:00:00Z"),
            json!({"annotations": {"triage.role_fit": fit}}),
        )
    };
    let state = state_with(&[
        line(1, "strong_fit"),
        line(2, "partial_fit"),
        line(3, "adjacent"),
    ]);
    let c = client_on(&vani, state.path());
    let out = tempfile::tempdir().unwrap();
    let export = |scope: &JobsExportScope, name: &str, already| {
        let options = JobsExportOptions {
            already,
            ..JobsExportOptions::default()
        };
        c.export(JobView::New, scope, &out.path().join(name), &options)
    };
    let first = export(&top(2), "top.xlsx", None).unwrap();
    assert_eq!((first.rows, first.total), (2, 3));
    assert!(first.missing.is_empty());
    assert!(Path::new(&first.path).is_file());

    // gh:acme:1 or 2 went out in the top 2: unasked, the export refuses and writes nothing.
    let selected = picked(&["gh:acme:3", "gh:acme:9", "gh:acme:1"]);
    let check = c
        .export_check(
            JobView::New,
            "",
            JobSort::Standard,
            &JobFilter::new(),
            &selected,
        )
        .unwrap();
    assert_eq!(check.rows, 2);
    assert!(check.already_exported >= 1);
    assert_eq!(check.last_file.as_ref(), Some(&first.path));
    assert!(check.repeat_prompt(&selected, UtcOffset::UTC).is_some());
    let e = fail(export(&selected, "refused.xlsx", None));
    assert!(e.contains("exported before"), "{e}");
    assert!(!out.path().join("refused.xlsx").exists());
    let next = export(&top(2), "next.xlsx", Some(JobsAlreadyExported::Skip)).unwrap();
    assert_eq!(
        (next.rows, next.skipped),
        (1, 2),
        "one role was never exported"
    );
    let sel = export(&selected, "sel.xlsx", Some(JobsAlreadyExported::Include)).unwrap();
    assert_eq!((sel.rows, sel.total), (2, 3));
    assert_eq!(
        sel.missing,
        ["gh:acme:9"],
        "a key the list lacks is named, not dropped silently"
    );
    let bytes = std::fs::read(&sel.path).unwrap();
    assert!(bytes.starts_with(b"PK"), "an .xlsx is a zip package");
    let e = fail(export(&top(1), "no/such/dir/x.xlsx", None));
    assert!(e.contains("does not exist"), "{e}");
}
