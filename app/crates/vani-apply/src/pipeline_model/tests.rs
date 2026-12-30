//! PipelineModel in this process against a fake `vani` that keeps a status and acts out runs.

use std::cell::RefCell;

use gpui_kit::{AppContext as _, TestAppContext};
use serde_json::{Value, json};
use vani_kit::manual_run::RunSheetPresentation;

use super::*;
use crate::accessibility_controls::AccessibilityAnnouncer;
use crate::jobs_fixture::*;

/// `status --json` prints status.json, and
/// `run-once` acts out the run named in the file `mode`, rewriting status.json
/// the way a real run rewrites its record. `run-request` acts out a daemon that
/// picks the request up (`daemon-picks`), drops it (`daemon-drops`), or stops
/// and comes back (`daemon-restarts`), in the background as the real daemon
/// would. A file `holdnext` holds the next status call until `release` exists.
/// `daemon` is the status's daemon facet (none: an older vani).
const VANI: &str = r#"
D=$d
# status LAST_RUN [RUN_REQUEST]: rewrite status.json, with the daemon facet from the file daemon.
status() {
  extra=""
  [ -f "$D/daemon" ] && extra=",\"daemon\":$(cat "$D/daemon")"
  [ -n "$2" ] && extra="$extra,\"run_request\":$2"
  printf '{"version":1,"generated_at":"2026-10-20T00:00:00Z","state_dir":"%s","config":{"ok":true,"boards":1},"ledger":{"ok":true,"exists":true,"path":"/l","total":0,"by_status":{}},"last_run":%s,"schedule":{"ok":true,"daily_at":"08:30","timezone":"UTC"},"backends":{"ok":true,"day":"2026-10-20","items":[]},"decide":{"ok":true,"local_configured":false,"lappi_configured":false}%s}' "$D" "$1" "$extra" > "$D/status.tmp" && mv "$D/status.tmp" "$D/status.json"
}
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
running="{\"ok\":true,\"state\":\"running\",\"trigger\":\"manual\",\"started_at\":\"$now\"}"
case "$1" in
set-status) status "$(cat "$D/lastrun")"; exit 0 ;;
status)
  if mv "$D/holdnext" "$D/held" 2>/dev/null; then
    i=0; while [ ! -f "$D/release" ] && [ $i -lt 80 ]; do sleep 0.1; i=$((i+1)); done
  fi
  if [ -f "$D/statusdown" ]; then echo 'vani: status: timed out reading the ledger' >&2; exit 1; fi
  cat "$D/status.json"; exit 0 ;;
runs)
  if [ -f "$D/report.fail" ]; then echo '{"error":"no run has failed"}'; exit 1; fi
  sleep 0.2; cat "$D/report.json"; exit 0 ;;
run-once) ;;
run-request)
  old=$(cat "$D/lastrun")
  status "$old" "{\"ok\":true,\"pending\":true,\"requested_at\":\"$now\",\"claimed\":false}"
  case "$(cat "$D/mode")" in
  daemon-picks)
    ( sleep 1
      status "$running" "{\"ok\":true,\"pending\":false,\"claimed\":true,\"claimed_requested_at\":\"$now\"}"
      sleep 1
      status "{\"ok\":true,\"state\":\"ok\",\"trigger\":\"manual\",\"options\":{\"advance\":9},\"started_at\":\"$now\",\"finished_at\":\"$now\"}" "{\"ok\":true,\"pending\":false,\"claimed\":false}"
    ) >/dev/null 2>&1 &
    ;;
  daemon-drops)
    ( sleep 1; status "$old" "{\"ok\":true,\"pending\":false,\"claimed\":false}" ) >/dev/null 2>&1 &
    ;;
  daemon-restarts)
    # The daemon is gone while the request is still pending, then a new
    # one starts and runs it. The request's time stays the one just filed.
    printf '%s\n' '{"ok":true,"running":false,"reason":"no daemon has announced itself"}' > "$D/daemon"
    status "$old" "{\"ok\":true,\"pending\":true,\"requested_at\":\"$now\",\"claimed\":false}"
    ( sleep 3
      printf '%s\n' '{"ok":true,"running":true,"pid":4242}' > "$D/daemon"
      status "$running" "{\"ok\":true,\"pending\":false,\"claimed\":true,\"claimed_requested_at\":\"$now\"}"
      sleep 1
      status "{\"ok\":true,\"state\":\"ok\",\"trigger\":\"manual\",\"options\":{\"advance\":9},\"started_at\":\"$now\",\"finished_at\":\"$now\"}" "{\"ok\":true,\"pending\":false,\"claimed\":false}"
    ) >/dev/null 2>&1 &
    ;;
  esac
  printf '{"requested_at":"%s","options":{"advance":9},"daemon_pid":4242}\n' "$now"
  exit 0 ;;
*) exit 2 ;;
esac
case "$(cat "$D/mode")" in
norecord-status-down)
  touch "$D/statusdown"
  echo 'vani: ledger: directory is locked by another process: another vani holds it (the daemon)' >&2
  exit 1 ;;
recorded-then-status-down)
  # vani records the run, then fails it; every status read from then on fails (a loaded host).
  status "$running"
  touch "$D/statusdown"
  sleep 0.3
  echo 'vani: run failed: the decision backend refused the request' >&2
  exit 1 ;;
refused)
  echo 'vani: ledger: directory is locked by another process: another vani holds it (the daemon)' >&2
  exit 1 ;;
recorded)
  status "$running"
  sleep 1
  status "{\"ok\":true,\"state\":\"ok\",\"trigger\":\"manual\",\"options\":{\"no_digest\":true},\"started_at\":\"$now\",\"finished_at\":\"$now\"}"
  exit 0 ;;
stoppable)
  trap 'status "{\"ok\":true,\"state\":\"cancelled\",\"trigger\":\"manual\",\"started_at\":\"$now\",\"finished_at\":\"$now\"}"; echo "vani: run cancelled" >&2; exit 1' TERM
  status "$running"
  while :; do sleep 0.1; done ;;
esac
exit 3
"#;

const OLD_RUN: &str = r#"{"ok":true,"state":"ok","trigger":"schedule","started_at":"2026-10-14T08:30:00Z","finished_at":"2026-10-14T08:35:00Z"}"#;
const DAILY_RUN: &str =
    r#"{"ok":true,"state":"running","trigger":"schedule","started_at":"2026-10-20T00:00:00Z"}"#;
const DAEMON_UP: &str = r#"{"ok":true,"running":true,"pid":4242,"since":"2026-10-19T08:00:00Z"}"#;
const DAEMON_DOWN: &str =
    r#"{"ok":true,"running":false,"reason":"no daemon has announced itself"}"#;
const HOLDS_IT: &str = "another vani holds it";

fn fake(mode: &str, last_run: &str, daemon: Option<&str>) -> FakeVani {
    let f = FakeVani::new(VANI);
    f.put("mode", mode);
    f.put("lastrun", last_run);
    set_daemon(&f, daemon);
    f
}

/// The daemon facet as vani would report it now: a daemon that announced
/// itself (or went away) after the app last read the status.
fn set_daemon(f: &FakeVani, daemon: Option<&str>) {
    if let Some(daemon) = daemon {
        f.put("daemon", daemon);
    }
    assert!(
        std::process::Command::new(f.vani())
            .arg("set-status")
            .status()
            .unwrap()
            .success()
    );
    f.remove("calls.log");
}

fn options(f: impl FnOnce(&mut ManualRunOptions)) -> ManualRunOptions {
    let mut options = ManualRunOptions::default();
    f(&mut options);
    options
}

fn no_digest() -> ManualRunOptions {
    options(|o| o.no_digest = true)
}

fn advance(n: i64) -> ManualRunOptions {
    options(|o| o.advance = n)
}

fn kept_options() -> ManualRunOptions {
    options(|o| {
        o.advance = 12;
        o.boards = vec!["gh:acme".to_owned()];
    })
}

type Pipeline = Driven<PipelineModel>;

impl Pipeline {
    fn over(f: &FakeVani, cx: &TestAppContext) -> Self {
        Self::with(f, None, cx)
    }

    fn with(f: &FakeVani, announcer: Option<RunAnnouncer>, cx: &TestAppContext) -> Self {
        let (vani, runner) = (f.vani(), f.runner());
        let client =
            move |_: &App| PipelineClient::new(vani.clone(), None, None, Duration::from_secs(10));
        let launcher = move |_: &App| Some(ManualRunLauncher::new(runner.clone()));
        let options = PipelineModelOptions {
            launcher: Rc::new(launcher),
            announcer,
            feedback: None,
        };
        let defaults = Preferences::new(f.path("settings.json"));
        Self::new(cx, |_| {
            PipelineModel::new(Rc::new(client), defaults, options)
        })
    }

    async fn read_status(&mut self) -> PipelineModelReadOutcome {
        self.update(|m, cx| m.refresh(false, cx)).await
    }

    fn start(&mut self, options: ManualRunOptions, remember: bool) -> Completion<()> {
        self.update(|m, cx| m.start_run(options, remember, cx))
    }

    fn run_error(&self) -> Option<String> {
        self.read(|m| m.run_error().map(str::to_owned))
    }

    fn unverified(&self) -> Option<String> {
        self.read(|m| m.run_unverified().map(str::to_owned))
    }

    fn in_progress(&self) -> bool {
        self.read(PipelineModel::run_in_progress)
    }

    fn waiting(&self) -> bool {
        self.read(PipelineModel::waiting_for_daemon)
    }

    fn daemon_running(&self) -> bool {
        self.read(PipelineModel::daemon_running)
    }

    fn blocked(&self) -> bool {
        self.read(|m| m.run_blocker().is_some())
    }

    fn has_job(&self) -> bool {
        self.read(|m| m.manual_run().is_some())
    }

    fn saved(&self) -> ManualRunOptions {
        self.read(|m| m.saved_options().clone())
    }

    fn sheet(&self) -> Option<RunSheet> {
        self.read(|m| m.run_sheet().cloned())
    }

    fn assert_last_run(
        &self,
        state: PipelineStatusLastRunState,
        trigger: PipelineStatusLastRunTrigger,
    ) {
        let last = self.read(|m| m.status().unwrap().last_run.clone());
        assert_eq!((last.state, last.trigger), (state, Some(trigger)));
    }

    /// The run's process is over and what it came to was read.
    async fn settled(&mut self) {
        self.eventually("the run's end", |m| {
            m.manual_run().is_none() && !m.starting_run()
        })
        .await;
    }

    /// Refreshes back to back until `on` is false, as the poll timer and Refresh clicks would.
    fn hammer(&mut self, on: &Rc<std::cell::Cell<bool>>) -> Task<()> {
        on.set(true);
        let (on, m) = (Rc::clone(on), self.m.clone());
        self.cx.update(|cx| {
            cx.spawn(async move |cx| {
                while on.get() {
                    m.update(cx, |m, cx| m.refresh(false, cx)).await;
                }
            })
        })
    }
}

fn record(m: &PipelineModel) -> Option<PipelineStatusLastRunState> {
    m.status().map(|s| s.last_run.state)
}

fn called(f: &FakeVani, call: &str) -> bool {
    f.calls().iter().any(|c| c == call)
}

// MARK: Reading

/// A daily run this app did not start is still re-read every few seconds.
/// The minute poll is only for a quiet app.
#[gpui_kit::test]
async fn a_daemon_run_is_reread_within_a_few_seconds(cx: &mut TestAppContext) {
    let gap = PipelineModel::status_poll_interval;
    assert_eq!(gap(false, false, false), PipelineModel::POLL_INTERVAL);
    for (running, waiting, starting) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        assert_eq!(
            gap(running, waiting, starting),
            PipelineModel::RUNNING_POLL_INTERVAL
        );
    }

    let f = fake("refused", DAILY_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    let poll = m.update(|m, cx| m.poll(cx));
    m.eventually("a second status read", |_| f.calls_to("status").len() >= 2)
        .await;
    drop(poll);
}

#[gpui_kit::test]
async fn a_failed_read_keeps_the_last_good_status(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    assert_eq!(m.read_status().await, PipelineModelReadOutcome::Applied);
    f.put("statusdown", "");
    assert_eq!(m.read_status().await, PipelineModelReadOutcome::Failed);
    m.read(|m| {
        assert!(m.error().is_some_and(|e| !e.is_empty()));
        assert!(m.status().is_some());
        assert_eq!(m.health(), Some(PipelineHealth::Problem));
    });
    f.remove("statusdown");
    let (older, newer) = m.update(|m, cx| (m.refresh(true, cx), m.refresh(true, cx)));
    assert!(m.read(PipelineModel::loading));
    assert_eq!(
        (older.await, newer.await),
        (
            PipelineModelReadOutcome::Superseded,
            PipelineModelReadOutcome::Applied
        )
    );
    assert!(m.read(|m| m.error().is_none() && !m.loading()));
}

// MARK: Runs this app starts

/// vani refuses the run before it records anything (the daemon holds the
/// ledger): the tab says why, from the log, and the old record stays.
#[gpui_kit::test]
async fn a_run_refused_before_it_starts_says_why(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(!m.blocked());
    let options = options(|o| (o.advance, o.no_digest) = (9, true));
    m.start(options.clone(), true).await;
    m.settled().await;
    assert!(
        m.run_error().is_some_and(|e| e.contains(HOLDS_IT)),
        "{:?}",
        m.run_error()
    );
    assert!(!m.in_progress());
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Schedule,
    );
    assert!(
        called(&f, "run-once --advance 9 --no-digest"),
        "{:?}",
        f.calls()
    );
    assert_eq!(m.saved(), options);
    let settings = Preferences::new(f.path("settings.json"));
    m.eventually("the choices to be kept", |_| {
        settings.value(PipelineModel::OPTIONS_KEY).is_some()
    })
    .await;
    assert_eq!(
        Pipeline::over(&f, cx).saved(),
        options,
        "the choices are remembered for next time"
    );
}

/// A run vani records is followed to its end, and its own record reports it:
/// no error banner, whatever the record's outcome.
#[gpui_kit::test]
async fn a_recorded_run_is_followed_to_its_end(cx: &mut TestAppContext) {
    let f = fake("recorded", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(no_digest(), true).await;
    assert!(m.in_progress());
    assert!(m.blocked(), "a second run cannot start while one is going");
    assert!(m.read(|m| m.last_log().is_some()));
    m.settled().await;
    assert!(!m.in_progress());
    // The handle is let go only after the run's own record was read.
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Manual,
    );
    assert_eq!(m.run_error(), None);
    assert_eq!(
        m.read(|m| m.status().unwrap().last_run.options.clone()),
        Some(no_digest())
    );
    assert!(!m.blocked());
}

/// Stop ends the run this app started; vani records it cancelled, which is
/// the record's to report, not an error banner.
#[gpui_kit::test]
async fn stop_cancels_the_run_this_app_started(cx: &mut TestAppContext) {
    let f = fake("stoppable", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(ManualRunOptions::default(), true).await;
    m.eventually("the run's record", |m| {
        record(m) == Some(PipelineStatusLastRunState::Running)
    })
    .await;
    m.read(PipelineModel::stop_run);
    m.settled().await;
    assert_eq!(m.read(record), Some(PipelineStatusLastRunState::Cancelled));
    assert_eq!(m.run_error(), None);
    assert!(!m.in_progress());
}

/// A run the record shows going (the daemon's) blocks Run Now, and this app
/// never starts a second one or signals the first.
#[gpui_kit::test]
async fn a_run_going_elsewhere_blocks_run_now(cx: &mut TestAppContext) {
    let f = fake("refused", DAILY_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    assert!(m.blocked(), "no status yet");
    m.read_status().await;
    assert!(m.in_progress() && m.blocked());
    m.start(advance(9), true).await;
    assert_eq!(m.run_error().as_deref(), Some("A run is going."));
    assert!(!m.has_job());
    assert_eq!(
        m.saved(),
        ManualRunOptions::default(),
        "a blocked start keeps nothing"
    );
    m.read(PipelineModel::stop_run); // nothing of this app's to stop
    m.update(|m, cx| m.propose_run(ManualRunOptions::BACKLOG, cx));
    m.update(|m, cx| m.open_run_now(cx));
    assert!(
        m.sheet().is_none(),
        "a run that cannot start is not offered"
    );
    assert_eq!(
        f.calls().len(),
        f.calls_to("status").len(),
        "{:?}",
        f.calls()
    );
}

/// Start pressed before status has arrived says why, and starts nothing.
#[gpui_kit::test]
async fn start_before_status_says_why(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.start(ManualRunOptions::BACKLOG, true).await;
    assert_eq!(
        m.run_error().as_deref(),
        Some("Vani has not reported its status yet.")
    );
    assert!(!m.has_job());
    assert_eq!(m.saved(), ManualRunOptions::default());
    assert!(f.calls().is_empty());
}

/// A status with no state folder is named, and vani is not started.
#[gpui_kit::test]
async fn start_with_no_state_folder_says_why(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut status = read_json(&f.path("status.json"));
    status["state_dir"] = json!("");
    f.write("status.json", &status);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(!m.blocked());
    m.start(ManualRunOptions::BACKLOG, true).await;
    assert_eq!(
        m.run_error().as_deref(),
        Some("Vani has not reported its state folder yet.")
    );
    assert!(!m.has_job());
    assert_eq!(m.saved(), ManualRunOptions::default());
    assert_eq!(
        f.calls().len(),
        f.calls_to("status").len(),
        "{:?}",
        f.calls()
    );
}

/// Options vani would refuse never start a process.
#[gpui_kit::test]
async fn refused_options_start_nothing(cx: &mut TestAppContext) {
    let f = fake("recorded", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(options(|o| (o.advance, o.list_only) = (3, true)), true)
        .await;
    assert!(m.run_error().is_some());
    assert!(!m.has_job());
    assert!(f.calls_to("run-once").is_empty());
}

// MARK: Runs asked of the daemon

/// With the daemon running, Run Now asks it (`run-request`) instead of
/// starting run-once, waits while the request is pending, and follows the
/// daemon's run once it starts. Nothing of the daemon's is ever signalled.
#[gpui_kit::test]
async fn with_the_daemon_running_the_run_is_asked_of_it(cx: &mut TestAppContext) {
    let f = fake("daemon-picks", OLD_RUN, Some(DAEMON_UP));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(m.daemon_running());
    m.start(advance(9), true).await;
    assert_eq!(m.run_error(), None);
    assert!(m.waiting(), "the daemon has not picked it up yet");
    assert!(
        m.blocked(),
        "a second run cannot be asked for while one waits"
    );
    assert!(!m.has_job(), "no process of this app's own");
    m.read(PipelineModel::stop_run); // nothing of this app's to stop
    m.eventually("the daemon's run to end", |m| {
        !m.waiting_for_daemon() && !m.run_in_progress()
    })
    .await;
    assert_eq!(m.run_error(), None);
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Manual,
    );
    assert_eq!(
        m.read(|m| m.status().unwrap().last_run.options.clone()),
        Some(advance(9))
    );
    assert_eq!(m.saved(), advance(9));
    assert!(
        called(&f, "run-request --advance 9 --json"),
        "{:?}",
        f.calls()
    );
    assert!(f.calls_to("run-once").is_empty(), "{:?}", f.calls());
    assert!(!m.blocked());
}

/// A daemon that stops after the request is filed, and starts again, still
/// runs it. The gap is not a failed start: the request stays, and the tab
/// follows the run once the new daemon records it.
#[gpui_kit::test]
async fn a_restarted_daemon_still_runs_the_waiting_request(cx: &mut TestAppContext) {
    let f = fake("daemon-restarts", OLD_RUN, Some(DAEMON_UP));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(advance(9), true).await;
    assert_eq!(m.run_error(), None);
    assert!(m.waiting());
    m.eventually("the daemon to be down while the request still waits", |m| {
        m.waiting_for_daemon() && !m.daemon_running() && m.run_error().is_none()
    })
    .await;
    m.eventually("the restarted daemon to start it", |m| {
        !m.waiting_for_daemon()
    })
    .await;
    m.eventually("its run to end", |m| !m.run_in_progress())
        .await;
    assert_eq!(m.run_error(), None);
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Manual,
    );
}

/// A request the daemon drops without a run (stale, invalid) is reported,
/// rather than waited on for ever.
#[gpui_kit::test]
async fn a_request_the_daemon_drops_says_so(cx: &mut TestAppContext) {
    let f = fake("daemon-drops", OLD_RUN, Some(DAEMON_UP));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(advance(9), true).await;
    assert!(m.waiting());
    m.eventually("the dropped request", |m| !m.waiting_for_daemon())
        .await;
    assert!(
        m.run_error().is_some_and(|e| e.contains("dropped")),
        "{:?}",
        m.run_error()
    );
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Schedule,
    );
}

/// A daemon facet saying no daemon runs (or none at all, from an older vani)
/// keeps the run-once path.
#[gpui_kit::test]
async fn without_a_running_daemon_run_once_is_started(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, Some(DAEMON_DOWN));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(!m.daemon_running());
    m.start(no_digest(), true).await;
    m.settled().await;
    assert!(m.run_error().is_some());
    assert!(called(&f, "run-once --no-digest"), "{:?}", f.calls());
    assert!(f.calls_to("run-request").is_empty(), "{:?}", f.calls());
}

/// The status the app holds predates a daemon that has since announced
/// itself (the app was relaunched with the schedule agent, 2026-11-22: Run
/// Now chose run-once and vani refused it, "directory is locked by another
/// process"). Run Now reads the status again and asks the daemon.
#[gpui_kit::test]
async fn run_now_asks_a_daemon_that_started_after_the_last_read(cx: &mut TestAppContext) {
    let f = fake("daemon-picks", OLD_RUN, Some(DAEMON_DOWN));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(!m.daemon_running());
    set_daemon(&f, Some(DAEMON_UP));
    m.start(advance(9), true).await;
    assert_eq!(m.run_error(), None);
    assert!(
        called(&f, "run-request --advance 9 --json"),
        "{:?}",
        f.calls()
    );
    assert!(f.calls_to("run-once").is_empty(), "{:?}", f.calls());
}

/// The other way round: the held status shows a daemon that has gone since.
/// Run Now reads again and starts run-once instead of asking nobody.
#[gpui_kit::test]
async fn run_now_starts_run_once_when_the_daemon_went_away_since_the_last_read(
    cx: &mut TestAppContext,
) {
    let f = fake("recorded", OLD_RUN, Some(DAEMON_UP));
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert!(m.daemon_running());
    set_daemon(&f, Some(DAEMON_DOWN));
    m.start(no_digest(), true).await;
    m.settled().await;
    m.assert_last_run(
        PipelineStatusLastRunState::Ok,
        PipelineStatusLastRunTrigger::Manual,
    );
    assert!(called(&f, "run-once --no-digest"), "{:?}", f.calls());
    assert!(f.calls_to("run-request").is_empty(), "{:?}", f.calls());
}

// MARK: The sheet, and what it remembers

fn presented(m: &Pipeline) -> RunSheetPresentation {
    m.sheet().expect("a sheet").presentation(m.daemon_running())
}

/// Triage now only proposes options. It writes nothing and remembers
/// nothing, and a run that cannot start is not offered a sheet.
#[gpui_kit::test]
async fn propose_run_does_not_start_or_remember(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.update(|m, cx| m.propose_run(ManualRunOptions::BACKLOG, cx));
    m.update(|m, cx| m.open_run_now(cx));
    assert!(m.sheet().is_none(), "no status yet");
    assert!(f.calls().is_empty());
    m.read_status().await;
    m.update(|m, cx| m.propose_run(ManualRunOptions::BACKLOG, cx));
    let sheet = m.sheet().unwrap();
    assert_eq!(
        (sheet.source, &sheet.options),
        (RunSheetSource::TriageNow, &ManualRunOptions::BACKLOG)
    );
    assert!(!sheet.remembers());
    assert_eq!(
        sheet.banner().as_deref(),
        Some(ManualRunOptions::TRIAGE_NOW_BANNER)
    );
    assert_eq!(
        presented(&m).footnote,
        ManualRunOptions::run_footnote(false)
    );
    assert_eq!(
        m.saved(),
        ManualRunOptions::default(),
        "remembered only when Start Run is pressed"
    );
    assert_eq!(
        f.calls().len(),
        f.calls_to("status").len(),
        "{:?}",
        f.calls()
    );
    m.update(|m, cx| m.dismiss_run_sheet(cx));
    assert!(m.sheet().is_none());
}

/// Run Now opens the sheet on the remembered options, and a Triage now confirmation does not replace them,
/// including when vani refuses the run before it records anything.
#[gpui_kit::test]
async fn run_now_remembers_its_options_and_triage_now_does_not_replace_them(
    cx: &mut TestAppContext,
) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(kept_options(), true).await;
    m.settled().await;
    assert_eq!(m.saved(), kept_options());
    m.update(|m, cx| m.open_run_now(cx));
    let sheet = m.sheet().unwrap();
    assert_eq!(
        (sheet.source, &sheet.options),
        (RunSheetSource::RunNow, &kept_options())
    );
    assert!(sheet.remembers());
    let shown = presented(&m);
    assert_eq!(shown.banner, None);
    assert!(shown.remembers);
    assert_eq!(shown.footnote, ManualRunOptions::run_footnote(false));

    m.start(ManualRunOptions::BACKLOG, false).await;
    m.settled().await;
    assert_eq!(m.saved(), kept_options());
    assert!(
        called(&f, "run-once --advance 12 --board gh:acme"),
        "{:?}",
        f.calls()
    );
    assert!(called(&f, "run-once --no-digest"), "{:?}", f.calls());
}

/// The same holds when the daemon makes the run: the request is filed and
/// the remembered options stay.
#[gpui_kit::test]
async fn a_triage_now_request_does_not_replace_remembered_options(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, Some(DAEMON_UP));
    let settings = Preferences::new(f.path("settings.json"));
    settings
        .set(
            PipelineModel::OPTIONS_KEY,
            Some(serde_json::to_value(kept_options()).unwrap()),
        )
        .unwrap();
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    assert_eq!(m.saved(), kept_options());
    m.start(ManualRunOptions::BACKLOG, false).await;
    assert_eq!(m.run_error(), None);
    assert!(m.waiting());
    assert_eq!(m.saved(), kept_options());
    assert!(
        called(&f, "run-request --no-digest --json"),
        "{:?}",
        f.calls()
    );
    assert!(
        !f.calls().iter().any(|c| c.contains("--advance")),
        "{:?}",
        f.calls()
    );
}

/// Options an older app or a hand left unreadable are none, not a failure to start.
#[gpui_kit::test]
async fn unreadable_saved_options_are_the_defaults(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let settings = Preferences::new(f.path("settings.json"));
    for kept in [json!("advance"), json!({"advance": "many"}), Value::Null] {
        settings
            .set(PipelineModel::OPTIONS_KEY, Some(kept))
            .unwrap();
        assert_eq!(Pipeline::over(&f, cx).saved(), ManualRunOptions::default());
    }
}

// MARK: A run whose record cannot be read

/// vani recorded the run and then failed it, but the status read after the exit fails: the old
/// record says nothing about this run, so the tab must not claim it "could not start".
#[gpui_kit::test]
async fn a_failed_run_whose_record_cannot_be_read_is_not_reported_as_not_started(
    cx: &mut TestAppContext,
) {
    let f = fake("recorded-then-status-down", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(no_digest(), true).await;
    m.settled().await;
    assert_eq!(m.run_error(), None, "the run started: vani recorded it");
    let why = m.unverified().expect("a note");
    assert!(why.contains("the decision backend refused"), "{why}");
    // Once the record can be read the note goes: the Last run section reports the run.
    f.remove("statusdown");
    m.read_status().await;
    assert_eq!(m.read(record), Some(PipelineStatusLastRunState::Running));
    assert_eq!(m.unverified(), None);
}

/// A run that never started, with a status read that keeps failing, cannot be told from one
/// that did: unverified, not "could not start". The next run clears the note.
#[gpui_kit::test]
async fn a_never_recorded_run_with_a_failing_status_is_unverified_and_the_next_run_clears_it(
    cx: &mut TestAppContext,
) {
    let f = fake("norecord-status-down", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(no_digest(), true).await;
    m.settled().await;
    assert_eq!(m.run_error(), None);
    assert!(m.unverified().is_some());
    // The host recovers and vani refuses plainly: that is a verified "could not start".
    f.remove("statusdown");
    f.put("mode", "refused");
    m.read_status().await;
    assert!(
        m.unverified().is_some(),
        "the old record says nothing about it"
    );
    m.start(no_digest(), true).await;
    m.settled().await;
    assert_eq!(
        m.unverified(),
        None,
        "the next run clears the unverified note"
    );
    assert!(
        m.run_error().is_some_and(|e| e.contains(HOLDS_IT)),
        "{:?}",
        m.run_error()
    );
}

/// A run vani refused, with a healthy status, is "could not start" even while other reads
/// (the poll timer, Refresh clicks) keep superseding the exit's re-read.
#[gpui_kit::test]
async fn a_refused_run_stays_could_not_start_while_other_reads_supersede_the_exits_read(
    cx: &mut TestAppContext,
) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    let on = Rc::default();
    let hammer = m.hammer(&on);
    m.start(no_digest(), true).await;
    m.settled().await;
    on.set(false);
    hammer.await;
    assert_eq!(
        m.unverified(),
        None,
        "the status was readable the whole time: this run never started"
    );
    assert!(m.run_error().is_some(), "a failed run is never silent");
}

/// Reads can land out of order: a newer one that is already in when the older one lands is the
/// answer. Waiting for yet another read would hang the start, as none is coming.
#[gpui_kit::test]
async fn a_read_that_lands_after_the_newer_one_does_not_wait_for_another(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    f.put("holdnext", "");
    let start = m.start(no_digest(), true);
    m.eventually("the start's own read to be held", |_| f.exists("held"))
        .await;
    assert_eq!(m.read_status().await, PipelineModelReadOutcome::Applied);
    assert!(
        m.read(PipelineModel::starting_run),
        "the older read is still out"
    );
    f.put("release", "");
    start.await;
    m.settled().await;
    assert!(m.run_error().is_some());
    assert!(called(&f, "run-once --no-digest"), "{:?}", f.calls());
}

/// Stop during the exit's re-read loop: a cancelled run with reads being superseded settles.
#[gpui_kit::test]
async fn stop_while_reads_are_superseded_settles(cx: &mut TestAppContext) {
    let f = fake("stoppable", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    m.read_status().await;
    m.start(ManualRunOptions::default(), true).await;
    m.eventually("the run's record", |m| {
        record(m) == Some(PipelineStatusLastRunState::Running)
    })
    .await;
    let on = Rc::default();
    let hammer = m.hammer(&on);
    m.read(PipelineModel::stop_run);
    m.read(PipelineModel::stop_run);
    m.settled().await;
    on.set(false);
    hammer.await;
    assert_eq!(m.run_error(), None);
    assert!(!m.in_progress());
}

// MARK: Copying the failures, and what is said

#[gpui_kit::test]
async fn failures_are_copied_once_and_a_failed_copy_writes_nothing(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    f.put(
        "report.json",
        r#"{"id":"r","has_failures":true,"text":"two boards failed"}"#,
    );
    let mut m = Pipeline::over(&f, cx);
    let copied = Rc::<RefCell<Vec<String>>>::default();
    let copy = |m: &mut Pipeline| {
        let into = Rc::clone(&copied);
        m.update(|m, cx| {
            m.copy_failures(move |text, _| into.borrow_mut().push(text.to_owned()), cx)
        })
    };
    let (first, second) = (copy(&mut m), copy(&mut m));
    assert_eq!(
        m.read(|m| m.failure_copy().clone()),
        PipelineModelFailureCopy::Copying
    );
    m.update(|m, cx| m.reset_failure_copy(cx));
    assert_eq!(
        m.read(|m| m.failure_copy().clone()),
        PipelineModelFailureCopy::Copying,
        "still going"
    );
    first.await;
    second.await;
    assert_eq!(
        m.read(|m| m.failure_copy().clone()),
        PipelineModelFailureCopy::Copied
    );
    m.update(|m, cx| m.reset_failure_copy(cx));
    assert_eq!(
        m.read(|m| m.failure_copy().clone()),
        PipelineModelFailureCopy::Idle
    );

    f.put("report.fail", "");
    copy(&mut m).await;
    let PipelineModelFailureCopy::Failed(why) = m.read(|m| m.failure_copy().clone()) else {
        panic!("it failed")
    };
    assert!(
        why.starts_with("Could not copy the failures: ") && why.contains("no run has failed"),
        "{why}"
    );
    assert_eq!(*copied.borrow(), ["two boards failed"]);
}

#[gpui_kit::test]
async fn background_reads_are_silent_and_the_rest_is_announced(cx: &mut TestAppContext) {
    let f = fake("refused", OLD_RUN, None);
    let mut m = Pipeline::over(&f, cx);
    let said = Rc::<RefCell<Vec<String>>>::default();
    let heard = Rc::clone(&said);
    let feedback = m.cx.new(|_| {
        let announcer =
            AccessibilityAnnouncer::new(move |m, _| heard.borrow_mut().push(m.to_owned()));
        FeedbackCoordinator::with(FeedbackCoordinator::DEFAULT_UNDO_TIMEOUT, announcer)
    });
    m.update(|m, _| m.feedback = Some(feedback));
    m.read_status().await;
    assert!(
        said.borrow().is_empty(),
        "a background read must not interrupt a screen reader: {:?}",
        said.borrow()
    );
    m.update(|m, cx| m.refresh(true, cx)).await;
    assert_eq!(said.take(), ["Pipeline status refreshed."]);
    m.start(no_digest(), true).await;
    m.settled().await;
    let said = said.take();
    assert_eq!(
        said.iter().filter(|s| s.contains(HOLDS_IT)).count(),
        1,
        "{said:?}"
    );
}
