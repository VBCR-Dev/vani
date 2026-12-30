//! Ports `macos/Sources/vani-apply-host/main.swift`.

// Chrome native messaging host for Vani Apply. Chrome starts it with the
// calling extension's origin as the first argument, writes framed requests
// to stdin and reads framed replies from stdout. It answers until stdin
// closes, and exits after 60 seconds without a request. Nothing is written
// to stdout except replies; diagnostics go to stderr, never answer values.

mod system;

use std::fmt::Display;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use vani_kit::agent::{AgentClient, OnDemandAgent};
use vani_kit::app_group;
use vani_kit::bank_store::{BankStore, Source};
use vani_kit::contacts;
use vani_kit::credential_store::KeychainCredentialStore;
use vani_kit::diagnostic_bundle::DiagnosticBundleClient;
use vani_kit::draft_settings::DraftSettings;
use vani_kit::drafting::{DraftRunnerKeySource, candidates, locate};
use vani_kit::native_messaging::{
    NativeMessagingReadError, encode_reply, read_message, reply_frame,
};
use vani_kit::native_protocol::{self, NativeProtocolOptions, OpenResume};
use vani_kit::vani_process::{helpers_directory, process_environment};

const IDLE: Duration = Duration::from_secs(60);
const IDLE_CHECK: Duration = Duration::from_secs(5);
const JOBS_TIMEOUT: Duration = Duration::from_secs(8);

fn fail(message: impl Display) -> ! {
    // A closed stderr must not turn this into a panic.
    let _ = writeln!(std::io::stderr(), "vani-apply-host: {message}");
    exit(1)
}

/// The value after `flag`, which must be an absolute path.
fn path_after(args: &[String], flag: &str) -> Option<PathBuf> {
    let value = args.get(args.iter().position(|a| a == flag)? + 1)?;
    if !Path::new(value).is_absolute() {
        fail(format!("{flag} needs an absolute path"));
    }
    Some(value.into())
}

/// When the last request came or was answered, and whether one is being answered now.
struct Activity {
    last_request: Instant,
    busy: bool,
}

fn locked(activity: &Mutex<Activity>) -> MutexGuard<'_, Activity> {
    activity.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.get(1).is_some_and(|a| a == "--version") {
        println!("vani-apply-host protocol {}", native_protocol::VERSION);
        return;
    }
    // Chrome passes "chrome-extension://<id>/"; anything else is not Chrome.
    // This check only turns away a hand-run host. The boundary is Chrome's own:
    // it starts this host only for an extension id listed in allowed_origins of
    // the manifest chrome_connector writes on Connect. The argument comes from
    // whoever launched the process, so matching the id here would add no
    // protection (a same-user process can pass any id), and the id the user
    // chose lives in the app's defaults, which this host cannot read. A 2026-10
    // audit's exact-id check was declined on that ground (Fable D18).
    if !args
        .get(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        fail(
            "started without a chrome-extension:// origin; this binary is run by Chrome, not by hand",
        );
    }

    // `--store-dir <absolute path>` (after the origin) points the host at another
    // store; the process tests use it so they never touch the real App Group
    // container. Chrome never passes it.
    let store = match path_after(&args, "--store-dir") {
        Some(dir) => BankStore::new(
            dir,
            BankStore::DEFAULT_MAX_ACTIVITY_BYTES,
            BankStore::DEFAULT_LOCK_WAIT,
        ),
        None => BankStore::shared().unwrap_or_else(|e| fail(e)),
    };

    // Drafting runs the vani binary bundled beside this host, with the paths the
    // app saved in the group folder. `--vani <absolute path>` overrides the binary
    // (the process tests use it); Chrome never passes it.
    let helpers = helpers_directory(&args[0], std::env::current_exe().ok().as_deref());
    let vani = path_after(&args, "--vani")
        .unwrap_or_else(|| helpers.join(format!("vani{}", std::env::consts::EXE_SUFFIX)));
    // An anthropic draft starts vani through anthropic-account, found where it is
    // installed; `--anthropic-account <absolute path>` overrides it (the process
    // tests use it). `--no-keychain` (tests only) supplies no key at all: vani
    // starts directly, without the launcher. Chrome passes neither.
    let launcher = path_after(&args, "--anthropic-account").or_else(|| locate(&candidates()));
    let keys = if args.iter().any(|a| a == "--no-keychain") {
        DraftRunnerKeySource::NoKey
    } else {
        DraftRunnerKeySource::AnthropicAccount(launcher)
    };

    let (mut input, mut output) = match system::pipes() {
        Ok(pipes) => pipes,
        Err(e) => fail(e),
    };
    let activity = Arc::new(Mutex::new(Activity {
        last_request: Instant::now(),
        busy: false,
    }));
    exit_when_idle(Arc::clone(&activity));

    let host = Host {
        diagnostic_bundle: DraftSettings::diagnostic_bundle_backend(
            &store.directory,
            &vani,
            DiagnosticBundleClient::TIMEOUT,
        ),
        open: Arc::new(system::open),
        store,
        agent: Arc::new(OnDemandAgent::new(&helpers)),
        vani,
        keys,
    };
    loop {
        let reply = match read_message(&mut input) {
            Ok(None) => return,
            Ok(Some(request)) => {
                *locked(&activity) = Activity {
                    last_request: Instant::now(),
                    busy: true,
                };
                let reply = reply_frame(&request, |obj| host.answer(obj));
                *locked(&activity) = Activity {
                    last_request: Instant::now(),
                    busy: false,
                };
                reply
            }
            Err(e) => match e.downcast_ref() {
                Some(NativeMessagingReadError::TooLarge(n)) => {
                    let error = Value::from(format!("request of {n} bytes is over the limit"));
                    encode_reply(&Map::from_iter([("error".to_owned(), error)]), None)
                }
                _ => fail("input ended mid-message"),
            },
        };
        if output.write_all(&reply).is_err() {
            fail("the browser closed its end");
        }
    }
}

/// Exit after 60 s with no request, but never while one is being answered: a
/// draft can take up to `DraftRunner::TIMEOUT`.
fn exit_when_idle(activity: Arc<Mutex<Activity>>) {
    thread::spawn(move || {
        loop {
            thread::sleep(IDLE_CHECK);
            let idle = {
                let now = locked(&activity);
                !now.busy && now.last_request.elapsed() > IDLE
            };
            // A persistent port (Chrome's connectNative) can send a request at the moment the idle
            // time runs out: a frame already waiting on stdin is not idle, so it is answered first.
            if idle && !system::input_pending() {
                exit(0);
            }
        }
    });
}

struct Host {
    store: BankStore,
    agent: Arc<OnDemandAgent>,
    vani: PathBuf,
    keys: DraftRunnerKeySource,
    diagnostic_bundle: Arc<dyn vani_kit::diagnostic_bundle::DiagnosticBundleBackend>,
    open: OpenResume,
}

impl Host {
    /// Loads `DraftSettings` for each request so changes saved in Vani Apply take effect
    /// immediately without waiting for the 60-second idle exit. A draft-settings.json that is
    /// present but unreadable still refuses drafts and jobs rather than falling back to defaults.
    fn answer(&self, request: &Value) -> Map<String, Value> {
        let dir = &self.store.directory;
        let drafter = DraftSettings::runner_loading_from(dir, &self.vani, self.keys.clone());
        let options = NativeProtocolOptions {
            agent: Some(Arc::clone(&self.agent) as Arc<dyn AgentClient>),
            jobs: Some(DraftSettings::jobs_backend(
                dir,
                &self.vani,
                JOBS_TIMEOUT,
                false,
                false,
            )),
            similar: Some(DraftSettings::similar(dir, &self.vani, false, None)),
            contacts: contacts::client(dir, drafter.clone(), &process_environment()),
            credentials: Some(Arc::new(KeychainCredentialStore::new(
                KeychainCredentialStore::SERVICE_IDENTIFIER,
                app_group::identifier(),
            ))),
            diagnostic_bundle: Some(Arc::clone(&self.diagnostic_bundle)),
            drafter: Some(drafter),
        };
        native_protocol::handle(
            request,
            &self.store,
            Source::Chrome,
            &options,
            Some(&self.open),
        )
    }
}
