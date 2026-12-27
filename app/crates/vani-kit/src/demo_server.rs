//! Port of `macos/Sources/VaniApplyKit/DemoServer.swift`.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::demo_wire::{DemoFailure, DemoRequest, DemoValue};
use crate::vani_process::CancelFlag;

/// Answers one request. It is called on a thread of its own and may block; the flag is set when the
/// server has stopped waiting for it (its reply timed out, or the server is stopping).
pub type DemoServerHandler =
    Arc<dyn Fn(DemoRequest, Arc<CancelFlag>) -> Result<DemoValue, DemoFailure> + Send + Sync>;

/// The demo app's control socket: newline-delimited JSON over a Unix stream socket that only this user can
/// open. One thread accepts, one per client reads a line, waits for its reply and writes it, so a client's
/// replies keep the order of its requests.
///
/// Unix only: elsewhere `start` fails as not available. The Mac App Store build never starts one.
pub struct DemoServer {
    path: PathBuf,
    uid: u32,
    reply_timeout: Duration,
    handler: DemoServerHandler,
    state: Mutex<DemoServerState>,
    /// Signalled whenever `DemoServerState::threads` falls, for a stop that waits for them.
    thread_ended: Condvar,
}

#[derive(Default)]
struct DemoServerState {
    #[cfg(unix)]
    listener: Option<std::os::unix::net::UnixListener>,
    /// The inode of the socket file bound here, so `stop` removes only its own.
    inode: u64,
    clients: usize,
    stopping: bool,
    /// Accept and client threads still running.
    threads: usize,
}

impl DemoServer {
    pub const MAX_CLIENTS: usize = 4;
    /// The last resort for a handler that never answers (a wedged main thread); every op has its own, shorter limit.
    pub const REPLY_TIMEOUT: Duration = Duration::from_secs(180);
    const POLL_INTERVAL: Duration = Duration::from_millis(100);

    /// `uid` is the only peer served (`demo_mode::current_uid`); tests pass another to see one refused.
    pub fn new(
        path: PathBuf,
        uid: u32,
        reply_timeout: Duration,
        handler: DemoServerHandler,
    ) -> Arc<Self> {
        Arc::new(Self {
            path,
            uid,
            reply_timeout,
            handler,
            state: Mutex::new(DemoServerState::default()),
            thread_ended: Condvar::new(),
        })
    }

    /// Binds and serves. A socket file nobody answers on is a crashed run's and is replaced; one that answers
    /// belongs to a live demo, and anything that is not a socket is left alone.
    pub fn start(self: &Arc<Self>) -> Result<(), DemoFailure> {
        todo!()
    }

    /// Stops serving, waits (bounded) for the threads, and removes the socket file if it is still ours.
    pub fn stop(&self) {
        todo!()
    }
}
