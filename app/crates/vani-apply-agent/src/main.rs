//! Ports `macos/Sources/vani-apply-agent/main.swift`.
//!
//! The Vani Apply agent. launchd starts it on demand when a browser connects to its Mach service (the app registers it
//! with SMAppService), and it exits after five idle minutes with no job running and no result waiting. It runs the
//! `vani` binary bundled beside it with the paths and workspace the app saved, and reads the Anthropic key from the
//! login Keychain per job, as the Chrome host does. Nothing is logged but job counts.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use vani_kit::agent::{self, AgentDataReply, AgentJobs, AgentJobsResult, AgentXPC};
use vani_kit::diagnostic_bundle::DiagnosticBundleClient;
use vani_kit::draft_settings::DraftSettings;
use vani_kit::drafting::{DraftRunner, DraftRunnerKeySource, candidates, locate};
use vani_kit::job_applied::AgentJobsBackends;
use vani_kit::preferences::Preferences;
use vani_kit::similar_resident::SimilarResident;
use vani_kit::{app_group, contacts, native_protocol, similar_labels, vani_process};

const IDLE_LIMIT: Duration = Duration::from_secs(300);
const SWEEP: Duration = Duration::from_secs(15);

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("vani-apply-agent protocol {}", native_protocol::VERSION);
        return ExitCode::SUCCESS;
    }
    match serve() {
        Ok(never) => match never {},
        Err(error) => {
            eprintln!("vani-apply-agent: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> anyhow::Result<std::convert::Infallible> {
    let argv0 = std::env::args().next().unwrap_or_default();
    let vani = vani_process::helpers_directory(&argv0, std::env::current_exe().ok().as_deref())
        .join("vani");
    let service = Arc::new(Service::new(app_group::store_directory()?, vani));
    agent::listen(
        &agent::mach_service(),
        Arc::clone(&service) as Arc<dyn AgentXPC>,
    )?;

    // Exiting alone does not end serve: the kernel's closing of this process's end of serve's stdin
    // would, but only if no other process held a copy. Serve is asked to exit (stdin closed), waited
    // for, then terminated and waited for again, before the agent goes; from then on no serve starts.
    // The resident `vani answers serve` is stopped the same way (and killed if it ignores both), and
    // each check stops one whose vani binary was replaced.
    loop {
        std::thread::sleep(SWEEP);
        SimilarResident::sweep_shared();
        if service.idle() > IDLE_LIMIT && !service.jobs.has_work() {
            AgentJobsBackends::stop_serve(vani_process::TERMINATION_GRACE);
            SimilarResident::stop_shared(true, true);
            std::process::exit(0);
        }
    }
}

/// The runner for the settings saved in `store`, read again for each job, so a change in the app applies to the next
/// one. An unreadable settings file makes it refuse the job with code "settings".
fn runner(store: &Path, vani: &Path) -> DraftRunner {
    DraftSettings::runner_loading_from(
        store,
        vani,
        DraftRunnerKeySource::AnthropicAccount(locate(&candidates())),
    )
}

struct Service {
    store: PathBuf,
    vani: PathBuf,
    jobs: AgentJobs,
    backends: AgentJobsBackends,
    last: Mutex<Instant>,
}

impl Service {
    fn new(store: PathBuf, vani: PathBuf) -> Service {
        let (settings, binary) = (store.clone(), vani.clone());
        let run =
            Arc::new(move |kind, request: &[u8]| runner(&settings, &binary).run_job(kind, request));
        Service {
            jobs: AgentJobs::live(run),
            backends: AgentJobsBackends::new(&store, &vani, AgentJobsBackends::FIND_TIMEOUT),
            last: Mutex::new(Instant::now()),
            store,
            vani,
        }
    }

    fn touch(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn idle(&self) -> Duration {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    /// Every call but `identity` and `contacts` warms `vani jobs serve` (a find by asking it); the app's own launch-time
    /// `identity` call and contacts probes must not make this agent hold serve's gigabyte for its 300 idle seconds.
    fn warm(&self) {
        self.touch();
        self.backends.warm();
    }

    /// The app's saved "keep the model loaded" setting: `None` when it was never set, or cannot be read.
    fn similar_resident(&self) -> Option<Value> {
        Preferences::in_store(&self.store).value(SimilarResident::DEFAULTS_KEY)
    }
}

/// A data reply from a result.
fn answer(reply: AgentDataReply, result: Result<Vec<u8>, String>) {
    match result {
        Ok(data) => reply(Some(data), None),
        Err(error) => reply(None, Some(error)),
    }
}

impl AgentXPC for Service {
    fn start(
        &self,
        kind: &str,
        request: &[u8],
        reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>,
    ) {
        self.warm();
        match self.jobs.start(kind, request) {
            Ok(job) => reply(Some(job), None),
            Err(error) => reply(None, Some(error)),
        }
    }

    fn result(
        &self,
        job: &str,
        reply: Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>,
    ) {
        self.warm();
        match self.jobs.result(job) {
            AgentJobsResult::Data(data) => reply(Some(data), false, None),
            AgentJobsResult::Pending => reply(None, true, None),
            AgentJobsResult::Error(error) => reply(None, false, Some(error)),
        }
    }

    // Safari's route to the Jobs tab's marks. `vani jobs` reads local files and spends nothing, so these run at once
    // beside a draft. Settings are re-read per call, and a find's or mark's timeout stays under the client's call
    // timeout so a hung vani is an error, not silence.
    fn find(&self, url: &str, reply: AgentDataReply) {
        self.touch();
        answer(reply, self.backends.find().find(url));
    }

    fn mark_applied(&self, key: &str, reply: Box<dyn FnOnce(Option<String>) + Send>) {
        self.warm();
        reply(self.backends.mark_applied().mark_applied(key).err());
    }

    fn ingest(&self, payload: &[u8], reply: AgentDataReply) {
        self.warm();
        answer(reply, self.backends.ingest().ingest(payload));
    }

    // Tessl embeddings (`vani answers similar`). The request is checked again here (the agent trusts no caller), and
    // vani's deadline is under the client's wait. The agent's resident `vani answers serve` answers first, so the model
    // stays loaded between a Fill's checks.
    fn similar(&self, request: &[u8], reply: AgentDataReply) {
        self.warm();
        let stored = self.similar_resident();
        let backend = DraftSettings::similar(&self.store, &self.vani, true, stored.as_ref());
        answer(reply, similar_labels::agent_reply(request, &*backend));
    }

    // Jarvis contacts (`vani contacts`). The payload is validated here, the location is loaded from the store folder
    // per call, and contact values are never logged.
    fn contacts(&self, request: &[u8], reply: AgentDataReply) {
        self.touch();
        let environment = vani_process::process_environment();
        answer(
            reply,
            contacts::agent_reply(request, &self.store, &environment, || {
                runner(&self.store, &self.vani)
            }),
        );
    }

    fn export_diagnostic_bundle(&self, payload: &[u8], reply: AgentDataReply) {
        self.touch();
        let backend = DraftSettings::diagnostic_bundle_backend(
            &self.store,
            &self.vani,
            DiagnosticBundleClient::TIMEOUT,
        );
        answer(
            reply,
            backend
                .export_diagnostic_bundle(payload)
                .map_err(|error| error.to_string()),
        );
    }

    // Lets the app see whose copy of `vani` this agent runs, and take the job back.
    fn identity(&self, reply: Box<dyn FnOnce(String) + Send>) {
        self.touch();
        reply(agent::bundle_path(self.vani.parent().unwrap_or(&self.vani)));
    }
}
