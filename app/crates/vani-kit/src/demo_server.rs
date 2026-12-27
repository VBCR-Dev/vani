//! Port of `macos/Sources/VaniApplyKit/DemoServer.swift`.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
#[cfg(unix)]
use std::{
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::net::{UnixListener, UnixStream},
    },
    sync::{
        MutexGuard, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
};

use crate::demo_wire::{DemoCode, DemoFailure, DemoRequest, DemoValue};
use crate::vani_process::CancelFlag;
#[cfg(unix)]
use crate::{
    demo_mode::{DemoRoot, SOCKET_PATH_LIMIT, current_uid},
    demo_wire::{DemoLineReader, DemoLineReaderItem, line, too_long},
    distribution_channel::MAC_APP_STORE,
    vani_process::{Deadline, os_error_text, wait_ready},
};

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
    /// Between a `start` that bound the socket and its `stop`.
    serving: bool,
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
        #[cfg(not(unix))]
        {
            Err(not_available())
        }
        #[cfg(unix)]
        {
            if MAC_APP_STORE {
                return Err(not_available());
            }
            self.bind_and_serve()
        }
    }

    /// Stops serving, waits (bounded) for the threads, and removes the socket file if it is still ours.
    pub fn stop(&self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let mut state = self.lock();
            state.stopping = true;
            if !std::mem::take(&mut state.serving) {
                return;
            }
            let ours = std::fs::symlink_metadata(&self.path)
                .is_ok_and(|st| st.ino() == state.inode && st.file_type().is_socket());
            if ours {
                let _ = std::fs::remove_file(&self.path);
            }
            drop(
                self.thread_ended
                    .wait_timeout_while(state, Duration::from_secs(2), |s| s.threads > 0)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }
}

fn not_available() -> DemoFailure {
    DemoFailure::new(
        DemoCode::NotAvailable,
        "this build has no demo control socket",
    )
}

#[cfg(unix)]
fn failed(what: &str, e: &io::Error) -> DemoFailure {
    DemoFailure::new(DemoCode::Io, format!("{what}: {}", os_error_text(e)))
}

#[cfg(unix)]
impl DemoServer {
    fn lock(&self) -> MutexGuard<'_, DemoServerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_stopping(&self) -> bool {
        self.lock().stopping
    }

    fn bind_and_serve(self: &Arc<Self>) -> Result<(), DemoFailure> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (path, bytes) = (self.path.display(), self.path.as_os_str().len());
        if bytes > DemoRoot::MAX_SOCKET_PATH_BYTES {
            return Err(DemoFailure::new(
                DemoCode::Io,
                format!(
                    "the control socket path is {bytes} bytes; {SOCKET_PATH_LIMIT} {}",
                    DemoRoot::MAX_SOCKET_PATH_BYTES
                ),
            ));
        }
        self.clear_stale()?;
        let listener =
            UnixListener::bind(&self.path).map_err(|e| failed(&format!("bind {path}"), &e))?;
        let ready = || {
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(std::fs::symlink_metadata(&self.path)?.ino())
        };
        let abandon = |e: io::Error| {
            let _ = std::fs::remove_file(&self.path);
            failed(&format!("listen {path}"), &e)
        };
        let inode = ready().map_err(abandon)?;
        {
            let mut state = self.lock();
            state.serving = true;
            state.inode = inode;
            state.stopping = false;
        }
        let me = Arc::clone(self);
        self.spawn("vani-demo-accept", move || me.accepting(&listener))
            .map_err(|e| {
                self.lock().serving = false;
                abandon(e)
            })
    }

    fn clear_stale(&self) -> Result<(), DemoFailure> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let path = self.path.display();
        let Ok(st) = std::fs::symlink_metadata(&self.path) else {
            return Ok(());
        };
        if !st.file_type().is_socket() || st.uid() != current_uid() {
            return Err(DemoFailure::new(
                DemoCode::Io,
                format!("{path} exists and is not this user's socket"),
            ));
        }
        match UnixStream::connect(&self.path) {
            Ok(_) => Err(DemoFailure::new(
                DemoCode::Busy,
                format!("another demo app is already serving {path}"),
            )),
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file(&self.path).map_err(|e| failed(&format!("unlink {path}"), &e))
            }
            Err(e) => Err(failed(&format!("connect {path}"), &e)),
        }
    }

    /// A thread that `stop` waits for.
    fn spawn(self: &Arc<Self>, name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
        struct Counted(Arc<DemoServer>);
        impl Drop for Counted {
            fn drop(&mut self) {
                self.0.lock().threads -= 1;
                self.0.thread_ended.notify_all();
            }
        }
        self.lock().threads += 1;
        // Dropped with the closure when no thread takes it.
        let counted = Counted(Arc::clone(self));
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _counted = counted;
                body();
            })
            .map(drop)
    }

    fn accepting(self: &Arc<Self>, listener: &UnixListener) {
        while !self.is_stopping() {
            if !matches!(
                wait_ready(listener.as_raw_fd(), libc::POLLIN, Self::POLL_INTERVAL),
                Ok(true)
            ) {
                continue;
            }
            let Ok((client, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            // An accepted socket can inherit O_NONBLOCK, which would make a long reply fail part way.
            let _ = client.set_nonblocking(false);
            let _ = client.set_write_timeout(Some(Duration::from_secs(5)));
            let refuse = |code, why: &str| {
                let failure = DemoFailure::new(code, why);
                let _ = (&client).write_all(&line(&DemoValue::Null, &Err(failure)));
            };
            if peer_uid(&client) != Some(self.uid) {
                refuse(
                    DemoCode::NotAvailable,
                    "this socket serves only its own user",
                );
                continue;
            }
            {
                let mut state = self.lock();
                if state.clients >= Self::MAX_CLIENTS {
                    drop(state);
                    let why = format!("at most {} clients at once", Self::MAX_CLIENTS);
                    refuse(DemoCode::Busy, &why);
                    continue;
                }
                state.clients += 1;
            }
            let seat = Seat(Arc::clone(self));
            let me = Arc::clone(self);
            // With no thread for it, the client is hung up on.
            let _ = self.spawn("vani-demo-client", move || {
                let _seat = seat;
                me.serve(&client);
            });
        }
    }

    fn serve(&self, mut client: &UnixStream) {
        let mut reader = DemoLineReader::new(DemoRequest::MAX_LINE_BYTES);
        let mut chunk = [0; 16 * 1024];
        while !self.is_stopping() {
            match wait_ready(client.as_raw_fd(), libc::POLLIN, Self::POLL_INTERVAL) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => return,
            }
            let n = match client.read(&mut chunk) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            for item in reader.feed(&chunk[..n]) {
                if client.write_all(&self.answer(item)).is_err() {
                    return;
                }
            }
        }
    }

    fn answer(&self, item: DemoLineReaderItem) -> Vec<u8> {
        let bad = |id: &DemoValue, why: String| {
            line(id, &Err(DemoFailure::new(DemoCode::BadRequest, why)))
        };
        let request = match item {
            DemoLineReaderItem::TooLong => return bad(&DemoValue::Null, too_long()),
            DemoLineReaderItem::Line(text) => match DemoRequest::parse(&text) {
                Ok(request) => request,
                Err(refused) => return bad(&refused.id, refused.message),
            },
        };
        let (id, op) = (request.id.clone(), request.op.clone());
        let gave_up = Arc::new(CancelFlag::new());
        let (handler, flag) = (Arc::clone(&self.handler), Arc::clone(&gave_up));
        let (reply, replied) = mpsc::channel();
        let deadline = Deadline::after(self.reply_timeout);
        let asked = std::thread::Builder::new()
            .name("vani-demo-request".into())
            .spawn(move || {
                let _ = reply.send(handler(request, flag));
            });
        if let Err(e) = asked {
            return line(&id, &Err(failed(&op, &e)));
        }
        while !deadline.passed() {
            match replied.recv_timeout(deadline.left().min(Self::POLL_INTERVAL)) {
                Ok(result) => return line(&id, &result),
                Err(RecvTimeoutError::Disconnected) => {
                    let failure = DemoFailure::new(DemoCode::Internal, format!("{op} failed"));
                    return line(&id, &Err(failure));
                }
                Err(RecvTimeoutError::Timeout) if self.is_stopping() => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        gave_up.set();
        let failure = DemoFailure::new(DemoCode::Timeout, format!("{op} did not answer in time"));
        line(&id, &Err(failure))
    }
}

/// One of the `MAX_CLIENTS` places, given back when the client is done with.
#[cfg(unix)]
struct Seat(Arc<DemoServer>);

#[cfg(unix)]
impl Drop for Seat {
    fn drop(&mut self) {
        self.0.lock().clients -= 1;
    }
}

/// The user at the other end of `client`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(client: &UnixStream) -> Option<u32> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the kernel writes at most `size` bytes to `peer`, which is that large.
    let r = unsafe {
        libc::getsockopt(
            client.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    (r == 0).then_some(peer.uid)
}

/// The user at the other end of `client`.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn peer_uid(client: &UnixStream) -> Option<u32> {
    let (mut user, mut group) = (libc::uid_t::MAX, libc::gid_t::MAX);
    // SAFETY: both pointers are valid for the whole call.
    let r = unsafe { libc::getpeereid(client.as_raw_fd(), &mut user, &mut group) };
    (r == 0).then_some(user)
}

#[cfg(all(test, unix))]
mod tests;
