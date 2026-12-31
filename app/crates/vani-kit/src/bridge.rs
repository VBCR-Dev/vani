//! The queues between the window and the Go host that runs it (PORTING.md, "Go and Rust in one process").
//!
//! Each [`ServeLauncher`] call opens a session: the window's end is a [`ServeTransport`], the host's end is the
//! `next_session`, `next_request`, `answer` and `end_session` calls that `app/engine` exposes as gusset opcodes.
//! A session is for one config and state folder, so a changed setting is a new session.
//!
//! What happens when a queue is full: `send_line` waits its `within` and then returns `TimedOut` with nothing
//! queued; the host's `answer` waits until the window's reader makes room, which holds serve back as a full stdout
//! pipe would; and a session past [`MAX_SESSIONS`] is refused, so its client runs the command instead.
//!
//! `close` is the end of serve's input: request lines already queued are still handed to the host, which then
//! sees the end. Answers that arrive after it have no reader and are dropped. A serve in this process cannot be
//! killed, so there is no "stop it after its grace" here: each request ends at serve's own deadline.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// Which `vani jobs serve` a client wants: the same three things tell one resident from another in either form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServeKey {
    pub binary: PathBuf,
    /// The child's whole environment; the bridge reads only `VANI_CONFIG` and `VANI_STATE_DIR` from it.
    pub environment: HashMap<String, String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// Serve is gone: nothing was sent.
    Closed,
    /// Serve did not take the line in time; how much of it arrived is unknown.
    TimedOut,
}

/// One running serve, as lines in and lines out. Lines carry no newline.
pub trait ServeTransport: Send + Sync {
    fn send_line(&self, line: &[u8], within: Duration) -> Result<(), SendError>;
    /// The next response line, blocking; `None` once serve has ended or the transport was closed.
    /// Called from one reader thread. A line over `max` bytes ends the transport.
    fn next_line(&self, max: usize) -> Option<Vec<u8>>;
    /// Asks serve to end (end of input), then stops it if it does not within its grace. Idempotent.
    fn close(&self);
}

/// Starts a serve. It must not block on serve's hello.
pub type ServeLauncher =
    Arc<dyn Fn(&ServeKey) -> io::Result<Arc<dyn ServeTransport>> + Send + Sync>;

/// Sessions open at once, those the host has not finished with included: each holds a ledger in memory and parks
/// a worker. Two are normal for a moment, while a changed setting replaces one. `cmd/vani/app_host.go` sizes its
/// pool from the same number.
pub const MAX_SESSIONS: usize = 4;
const REQUEST_LINES: usize = 32;
const REQUEST_BYTES: usize = 8 << 20;
const ANSWER_LINES: usize = 64;
const ANSWER_BYTES: usize = 64 << 20;
/// `serveMaxLine` (`cmd/vani/jobsserve.go`). Serve refuses a longer line from its head alone, so only enough of
/// one to be too long is copied.
const REQUEST_LINE_MAX: usize = 4 << 20;
/// How often a parked host call looks at its cancellation. Every ordinary wake is a notification.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// What a parked host call asks between waits; an error ends the call with it.
pub type Check<'a> = &'a dyn Fn() -> Result<(), String>;

/// A session the host is to serve. `None` is a variable the client did not set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedSession {
    pub id: u64,
    pub config: Option<String>,
    pub state_dir: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>, within: Option<Duration>) -> MutexGuard<'a, T> {
    match within {
        None => c.wait(g).unwrap_or_else(PoisonError::into_inner),
        Some(d) => {
            c.wait_timeout(g, d)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        }
    }
}

/// Lines bounded by number and by bytes. A line over the byte bound is taken when the queue is empty, or it
/// could never pass.
struct Lines {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    max_lines: usize,
    max_bytes: usize,
}

impl Lines {
    fn new(max_lines: usize, max_bytes: usize) -> Self {
        Lines {
            lines: VecDeque::new(),
            bytes: 0,
            max_lines,
            max_bytes,
        }
    }

    fn has_room(&self, len: usize) -> bool {
        self.lines.is_empty()
            || (self.lines.len() < self.max_lines
                && self.bytes.saturating_add(len) <= self.max_bytes)
    }

    fn push(&mut self, line: Vec<u8>) {
        self.bytes += line.len();
        self.lines.push_back(line);
    }

    fn pop(&mut self) -> Option<Vec<u8>> {
        let line = self.lines.pop_front()?;
        self.bytes -= line.len();
        Some(line)
    }

    fn clear(&mut self) {
        self.lines = VecDeque::new();
        self.bytes = 0;
    }
}

struct Session {
    state: Mutex<SessionState>,
    changed: Condvar,
}

struct SessionState {
    requests: Lines,
    answers: Lines,
    /// The window's end is closed: no more requests, and nobody reads answers.
    closed: bool,
    /// The host's end is done: no more answers.
    ended: bool,
}

impl Session {
    fn new() -> Self {
        Session {
            state: Mutex::new(SessionState {
                requests: Lines::new(REQUEST_LINES, REQUEST_BYTES),
                answers: Lines::new(ANSWER_LINES, ANSWER_BYTES),
                closed: false,
                ended: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn close(&self) {
        let mut s = lock(&self.state);
        s.closed = true;
        s.answers.clear();
        self.changed.notify_all();
    }

    fn end(&self) {
        let mut s = lock(&self.state);
        s.ended = true;
        s.requests.clear();
        self.changed.notify_all();
    }
}

/// The window's end of a session. Dropping it closes the session.
struct BridgeTransport(Arc<Session>);

impl ServeTransport for BridgeTransport {
    fn send_line(&self, line: &[u8], within: Duration) -> Result<(), SendError> {
        let line = &line[..line.len().min(REQUEST_LINE_MAX + 1)];
        let deadline = Instant::now().checked_add(within);
        let mut s = lock(&self.0.state);
        loop {
            if s.closed || s.ended {
                return Err(SendError::Closed);
            }
            if s.requests.has_room(line.len()) {
                s.requests.push(line.to_vec());
                self.0.changed.notify_all();
                return Ok(());
            }
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Err(SendError::TimedOut);
            }
            s = wait(&self.0.changed, s, left);
        }
    }

    fn next_line(&self, max: usize) -> Option<Vec<u8>> {
        let mut s = lock(&self.0.state);
        loop {
            if s.closed {
                return None;
            }
            if let Some(line) = s.answers.pop() {
                if line.len() > max {
                    drop(s);
                    self.0.close();
                    return None;
                }
                self.0.changed.notify_all();
                return Some(line);
            }
            if s.ended {
                return None;
            }
            s = wait(&self.0.changed, s, None);
        }
    }

    fn close(&self) {
        self.0.close();
    }
}

impl Drop for BridgeTransport {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Default)]
struct BridgeState {
    last_id: u64,
    /// Opened and not yet taken by the host.
    opening: VecDeque<OpenedSession>,
    /// Every session the host has not ended.
    sessions: HashMap<u64, Arc<Session>>,
    /// The window is gone: no session opens.
    shut: bool,
    /// The host can answer nothing more: no session opens here, and the window's serve is a child process.
    host_gone: bool,
    quit: bool,
    quit_wakers: Vec<Waker>,
}

#[derive(Default)]
pub struct Bridge {
    state: Mutex<BridgeState>,
    changed: Condvar,
}

impl Bridge {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    #[cfg(test)]
    pub(crate) fn open_sessions(&self) -> usize {
        lock(&self.state).sessions.len()
    }

    // The window's side.

    /// Opens a session per call. It fails when the bridge is shut or [`MAX_SESSIONS`] are open.
    pub fn launcher(self: &Arc<Self>) -> ServeLauncher {
        let bridge = Arc::clone(self);
        Arc::new(move |key| bridge.open(key))
    }

    fn open(&self, key: &ServeKey) -> io::Result<Arc<dyn ServeTransport>> {
        let var = |name: &str| key.environment.get(name).filter(|v| !v.is_empty()).cloned();
        let mut b = lock(&self.state);
        if b.shut || b.host_gone {
            let why = if b.shut {
                "vani is shutting down"
            } else {
                "vani's engine has stopped"
            };
            return Err(io::Error::new(io::ErrorKind::NotConnected, why));
        }
        if b.sessions.len() >= MAX_SESSIONS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{MAX_SESSIONS} vani sessions are already open"),
            ));
        }
        b.last_id += 1;
        let id = b.last_id;
        let session = Arc::new(Session::new());
        b.sessions.insert(id, Arc::clone(&session));
        b.opening.push_back(OpenedSession {
            id,
            config: var("VANI_CONFIG"),
            state_dir: var("VANI_STATE_DIR"),
        });
        self.changed.notify_all();
        Ok(Arc::new(BridgeTransport(session)))
    }

    /// Whether the host stopped serving under a window that goes on.
    pub fn host_is_gone(&self) -> bool {
        let b = lock(&self.state);
        b.host_gone && !b.shut
    }

    /// Resolves when the host wants the window to quit (SIGTERM). The app must await it
    /// on its main thread from start-up and then quit; the host ends the process if it does not.
    pub fn quit_requested(self: &Arc<Self>) -> QuitRequested {
        QuitRequested(Arc::clone(self))
    }

    /// The window is gone: closes every session and refuses new ones. The host still gets what was queued.
    pub fn shut_down(&self) {
        let mut b = lock(&self.state);
        b.shut = true;
        for s in b.sessions.values() {
            s.close();
        }
        self.changed.notify_all();
    }

    /// Waits until the host has ended every session, reporting whether it did in time.
    pub fn wait_idle(&self, within: Duration) -> bool {
        let deadline = Instant::now().checked_add(within);
        let mut b = lock(&self.state);
        while !b.sessions.is_empty() {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return false;
            }
            b = wait(&self.changed, b, left);
        }
        true
    }

    // The host's side.

    /// The next session to serve, blocking; `None` once the window is gone and every session was handed out.
    pub fn next_session(&self, check: Check) -> Result<Option<OpenedSession>, String> {
        let mut b = lock(&self.state);
        loop {
            check()?;
            if let Some(opened) = b.opening.pop_front() {
                return Ok(Some(opened));
            }
            if b.shut || b.host_gone {
                return Ok(None);
            }
            b = wait(&self.changed, b, Some(CHECK_EVERY));
        }
    }

    /// The next request line of session `id`, blocking; `None` at the end of its input.
    pub fn next_request(&self, id: u64, check: Check) -> Result<Option<Vec<u8>>, String> {
        let session = self.session(id)?;
        let mut s = lock(&session.state);
        loop {
            // Before the pop: a line taken by a call that then reports a cancel would be lost.
            check()?;
            if s.ended {
                return Ok(None);
            }
            if let Some(line) = s.requests.pop() {
                session.changed.notify_all();
                return Ok(Some(line));
            }
            if s.closed {
                return Ok(None);
            }
            s = wait(&session.changed, s, Some(CHECK_EVERY));
        }
    }

    /// Hands the window a response line, waiting for room; false when nobody reads the session any more.
    pub fn answer(&self, id: u64, line: &[u8], check: Check) -> Result<bool, String> {
        let session = self.session(id)?;
        let mut s = lock(&session.state);
        loop {
            check()?;
            if s.closed || s.ended {
                return Ok(false);
            }
            if s.answers.has_room(line.len()) {
                s.answers.push(line.to_vec());
                session.changed.notify_all();
                return Ok(true);
            }
            s = wait(&session.changed, s, Some(CHECK_EVERY));
        }
    }

    /// The host is done with session `id`: its reader gets what was answered, then the end. Idempotent.
    pub fn end_session(&self, id: u64) {
        let mut b = lock(&self.state);
        if let Some(s) = b.sessions.remove(&id) {
            s.end();
            self.changed.notify_all();
        }
    }

    pub fn request_quit(&self) {
        let wakers = {
            let mut b = lock(&self.state);
            b.quit = true;
            std::mem::take(&mut b.quit_wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    /// The host can answer nothing more: ends every session at once, so no request waits out its timeout. The window
    /// stays, with what is typed in it.
    pub fn host_gone(&self) {
        let mut b = lock(&self.state);
        b.host_gone = true;
        b.opening.clear();
        for (_, s) in b.sessions.drain() {
            s.end();
        }
        self.changed.notify_all();
    }

    fn session(&self, id: u64) -> Result<Arc<Session>, String> {
        lock(&self.state)
            .sessions
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("no session {id}"))
    }
}

pub struct QuitRequested(Arc<Bridge>);

impl Future for QuitRequested {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut b = lock(&self.0.state);
        if b.quit {
            return Poll::Ready(());
        }
        if !b.quit_wakers.iter().any(|w| w.will_wake(cx.waker())) {
            b.quit_wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

static INSTALLED: Mutex<Option<Arc<Bridge>>> = Mutex::new(None);

/// Makes `bridge` this process's own. Called by the host before the app starts.
pub fn install(bridge: Arc<Bridge>) {
    *lock(&INSTALLED) = Some(bridge);
}

/// The bridge to the Go program this app runs in; `None` when the app is a program of its own and serve is a child.
pub fn installed() -> Option<Arc<Bridge>> {
    lock(&INSTALLED).clone()
}

#[cfg(test)]
mod tests;
