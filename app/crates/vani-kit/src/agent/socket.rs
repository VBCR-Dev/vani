//! The agent's transport off macOS: a Unix socket in `$XDG_RUNTIME_DIR`, one call to a connection. A message is a
//! little-endian `u32` length and one JSON object, `MAX_MESSAGE_BYTES` at most, each way.
//!
//! A request is `{"call": <method>, ...}` with the method's arguments by name; the reply holds the method's reply values
//! by name, absent ones left out. A payload that is JSON travels as that JSON, so the kinds' own byte caps (the largest
//! is 900 KiB) always fit; any other payload travels as a string and is refused where its shape is checked.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use super::{AgentDataReply, AgentXPC, ReplyBox, object};

pub(super) const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// Calls served at once. A connection past it is closed unanswered, which its caller reads as an agent not answering.
const MAX_CONNECTIONS: usize = 32;
/// How long an accepted caller has to send its request, or to take its reply.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

type Reply = Box<dyn FnOnce(Map<String, Value>) + Send>;

/// `$XDG_RUNTIME_DIR/<service_name>.sock`. The system makes that folder for this user alone.
pub(super) fn path(service_name: &str) -> Result<PathBuf> {
    #[cfg(test)]
    let dir = super::tests::RUNTIME_DIR.with_borrow(Clone::clone);
    #[cfg(not(test))]
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let dir = dir.filter(|dir| dir.is_absolute()).ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            "XDG_RUNTIME_DIR does not name a folder",
        )
    })?;
    if service_name.is_empty() || service_name.contains(['/', '\0']) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "the agent's service name is not a file name",
        ));
    }
    Ok(dir.join(format!("{service_name}.sock")))
}

// MARK: The agent's side

pub(super) fn listen(path: &Path, service: Arc<dyn AgentXPC>) -> anyhow::Result<()> {
    // Held for as long as this process listens, so a second agent cannot take the socket from a running one.
    let lock = only_agent(&path.with_extension("lock"))?;
    match path.symlink_metadata() {
        Ok(left) if left.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => anyhow::bail!("{} is not a socket", path.display()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new()
        .name("vani-agent-listen".to_owned())
        .spawn(move || {
            let _lock = lock;
            let open = Arc::new(AtomicUsize::new(0));
            loop {
                match listener.accept() {
                    Ok((stream, _)) => admit(stream, &service, &open),
                    // Out of descriptors, say: the callers waiting are answered once some are free.
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
    Ok(())
}

fn only_agent(path: &Path) -> anyhow::Result<File> {
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    // SAFETY: the descriptor is open for as long as `lock` lives.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = Error::last_os_error();
        anyhow::ensure!(
            error.kind() != ErrorKind::WouldBlock,
            "another agent is already running"
        );
        return Err(error.into());
    }
    Ok(lock)
}

/// One of `MAX_CONNECTIONS`, given back when the call it serves is answered or dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn admit(stream: UnixStream, service: &Arc<dyn AgentXPC>, open: &Arc<AtomicUsize>) {
    // Only this user may start jobs: anything else could spend the owner's model budget.
    if !same_user(&stream) {
        return;
    }
    let slot = Slot(Arc::clone(open));
    if open.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
        return;
    }
    let service = Arc::clone(service);
    // A thread that cannot be started drops the connection, and the caller reads that as no answer.
    let _ = std::thread::Builder::new()
        .name("vani-agent-call".to_owned())
        .spawn(move || serve(stream, slot, &*service));
}

fn serve(mut stream: UnixStream, slot: Slot, service: &dyn AgentXPC) {
    let Ok(request) = receive(&mut stream, IO_TIMEOUT) else {
        return;
    };
    let respond: Reply = Box::new(move |reply| {
        let _slot = slot;
        let _ = send(&mut stream, &reply, IO_TIMEOUT);
    });
    dispatch(&request, service, respond);
}

/// A call this agent does not know is dropped unanswered, as XPC drops an unknown selector.
fn dispatch(request: &Map<String, Value>, service: &dyn AgentXPC, respond: Reply) {
    let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or_default();
    let bytes = |key: &str| request.get(key).map(bytes_of).unwrap_or_default();
    let data = |name: &'static str, respond: Reply| -> AgentDataReply {
        Box::new(move |data, error| {
            respond(fields([
                (name, data.as_deref().map(value_of)),
                ("error", error.map(Value::from)),
            ]))
        })
    };
    match text("call") {
        "start" => service.start(
            text("kind"),
            &bytes("request"),
            Box::new(move |id, error| {
                respond(fields([
                    ("id", id.map(Value::from)),
                    ("error", error.map(Value::from)),
                ]))
            }),
        ),
        "result" => service.result(
            text("job"),
            Box::new(move |data, pending, error| {
                respond(fields([
                    ("data", data.as_deref().map(value_of)),
                    ("pending", Some(pending.into())),
                    ("error", error.map(Value::from)),
                ]));
            }),
        ),
        "find" => service.find(text("url"), data("data", respond)),
        "markApplied" => service.mark_applied(
            text("key"),
            Box::new(move |error| respond(fields([("error", error.map(Value::from))]))),
        ),
        "ingest" => service.ingest(&bytes("payload"), data("data", respond)),
        "similar" => service.similar(&bytes("request"), data("data", respond)),
        "contacts" => service.contacts(&bytes("request"), data("data", respond)),
        "exportDiagnosticBundle" => {
            service.export_diagnostic_bundle(&bytes("payload"), data("data", respond))
        }
        "identity" => service.identity(Box::new(move |path| {
            respond(object([("bundle", path.into())]))
        })),
        _ => {}
    }
}

fn fields<const N: usize>(fields: [(&str, Option<Value>); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect()
}

fn value_of(data: &[u8]) -> Value {
    match serde_json::from_slice(data) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => value,
        _ => Value::String(String::from_utf8_lossy(data).into_owned()),
    }
}

fn bytes_of(value: &Value) -> Vec<u8> {
    match value {
        Value::String(text) => text.clone().into_bytes(),
        value => value.to_string().into_bytes(),
    }
}

// MARK: The caller's side

pub(super) fn call<T: Send + 'static>(
    path: &Path,
    timeout: Duration,
    reply: ReplyBox<T>,
    body: impl FnOnce(&dyn AgentXPC, ReplyBox<T>),
) -> Option<T> {
    let failed = reply.clone();
    let agent = Agent {
        path: path.to_owned(),
        timeout,
        failed: Arc::new(move || failed.close()),
    };
    body(&agent, reply.clone());
    reply.wait(timeout)
}

/// Whether an agent of this user's takes connections there. The connection is closed with nothing asked.
pub(super) fn is_listening(path: &Path) -> bool {
    UnixStream::connect(path).is_ok_and(|stream| same_user(&stream))
}

struct Agent {
    path: PathBuf,
    timeout: Duration,
    /// Ends the caller's wait when no reply will come.
    failed: Arc<dyn Fn() + Send + Sync>,
}

impl Agent {
    /// Sends one request on a thread of its own, and hands `answer` the reply.
    fn send(
        &self,
        request: Map<String, Value>,
        answer: impl FnOnce(Map<String, Value>) + Send + 'static,
    ) {
        let (path, timeout, failed) = (self.path.clone(), self.timeout, Arc::clone(&self.failed));
        let asked = std::thread::Builder::new()
            .name("vani-agent-ask".to_owned())
            .spawn(move || match ask(&path, &request, timeout) {
                Ok(reply) => answer(reply),
                Err(_) => failed(),
            });
        if asked.is_err() {
            (self.failed)();
        }
    }

    fn send_for_data(&self, request: Map<String, Value>, reply: AgentDataReply) {
        self.send(request, |answer| {
            reply(answer.get("data").map(bytes_of), text_of(&answer, "error"))
        });
    }
}

fn text_of(reply: &Map<String, Value>, key: &str) -> Option<String> {
    reply.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn ask(path: &Path, request: &Map<String, Value>, timeout: Duration) -> Result<Map<String, Value>> {
    let mut stream = UnixStream::connect(path)?;
    if !same_user(&stream) {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "the agent's socket belongs to another user",
        ));
    }
    send(&mut stream, request, timeout)?;
    receive(&mut stream, timeout)
}

impl AgentXPC for Agent {
    fn start(
        &self,
        kind: &str,
        request: &[u8],
        reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>,
    ) {
        self.send(
            object([
                ("call", "start".into()),
                ("kind", kind.into()),
                ("request", value_of(request)),
            ]),
            |answer| reply(text_of(&answer, "id"), text_of(&answer, "error")),
        );
    }

    fn result(
        &self,
        job: &str,
        reply: Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>,
    ) {
        self.send(
            object([("call", "result".into()), ("job", job.into())]),
            |answer| {
                let pending = answer
                    .get("pending")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                reply(
                    answer.get("data").map(bytes_of),
                    pending,
                    text_of(&answer, "error"),
                );
            },
        );
    }

    fn find(&self, url: &str, reply: AgentDataReply) {
        self.send_for_data(
            object([("call", "find".into()), ("url", url.into())]),
            reply,
        );
    }

    fn mark_applied(&self, key: &str, reply: Box<dyn FnOnce(Option<String>) + Send>) {
        self.send(
            object([("call", "markApplied".into()), ("key", key.into())]),
            |answer| {
                reply(text_of(&answer, "error"));
            },
        );
    }

    fn ingest(&self, payload: &[u8], reply: AgentDataReply) {
        self.send_for_data(
            object([("call", "ingest".into()), ("payload", value_of(payload))]),
            reply,
        );
    }

    fn similar(&self, request: &[u8], reply: AgentDataReply) {
        self.send_for_data(
            object([("call", "similar".into()), ("request", value_of(request))]),
            reply,
        );
    }

    fn contacts(&self, request: &[u8], reply: AgentDataReply) {
        self.send_for_data(
            object([("call", "contacts".into()), ("request", value_of(request))]),
            reply,
        );
    }

    fn export_diagnostic_bundle(&self, payload: &[u8], reply: AgentDataReply) {
        self.send_for_data(
            object([
                ("call", "exportDiagnosticBundle".into()),
                ("payload", value_of(payload)),
            ]),
            reply,
        );
    }

    fn identity(&self, reply: Box<dyn FnOnce(String) + Send>) {
        let failed = Arc::clone(&self.failed);
        self.send(
            object([("call", "identity".into())]),
            move |answer| match text_of(&answer, "bundle") {
                Some(path) => reply(path),
                None => failed(),
            },
        );
    }
}

// MARK: The wire

/// Whether the other end runs as this user.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn same_user(stream: &UnixStream) -> bool {
    let mut peer = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    let fd = stream.as_raw_fd();
    // SAFETY: SO_PEERCRED writes at most `size` bytes, one `ucred`, into `peer`.
    let got = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut size,
        )
    };
    // SAFETY: getuid has no preconditions.
    got == 0 && size as usize == size_of::<libc::ucred>() && peer.uid == unsafe { libc::getuid() }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn same_user(stream: &UnixStream) -> bool {
    let (mut uid, mut gid) = (libc::uid_t::MAX, libc::gid_t::MAX);
    // SAFETY: getpeereid writes the two ids it is given; getuid has no preconditions.
    unsafe {
        libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) == 0
            && uid == libc::getuid()
    }
}

/// What is left until `deadline`, or an error once it has passed. A socket reads a timeout of zero as none.
fn left(deadline: Instant) -> Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(ErrorKind::TimedOut.into())
    } else {
        Ok(left)
    }
}

fn send(stream: &mut UnixStream, message: &Map<String, Value>, timeout: Duration) -> Result<()> {
    let body = serde_json::to_vec(message)?;
    let length = u32::try_from(body.len())
        .ok()
        .filter(|_| body.len() <= MAX_MESSAGE_BYTES);
    let length =
        length.ok_or_else(|| Error::new(ErrorKind::InvalidData, "the message is too large"))?;
    let framed = [&length.to_le_bytes(), body.as_slice()].concat();
    let deadline = Instant::now() + timeout;
    let mut rest = framed.as_slice();
    while !rest.is_empty() {
        stream.set_write_timeout(Some(left(deadline)?))?;
        match stream.write(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => rest = &rest[count..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn receive(stream: &mut UnixStream, timeout: Duration) -> Result<Map<String, Value>> {
    let deadline = Instant::now() + timeout;
    let mut length = [0; 4];
    fill(stream, &mut length, deadline)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE_BYTES {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the message is too large",
        ));
    }
    let mut body = vec![0; length];
    fill(stream, &mut body, deadline)?;
    Ok(serde_json::from_slice(&body)?)
}

/// `read_exact` within one deadline, however slowly the bytes come.
fn fill(stream: &mut UnixStream, mut buffer: &mut [u8], deadline: Instant) -> Result<()> {
    while !buffer.is_empty() {
        stream.set_read_timeout(Some(left(deadline)?))?;
        match stream.read(buffer) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => buffer = &mut buffer[count..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
