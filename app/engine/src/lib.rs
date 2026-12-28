//! gusset's half of the bridge: the opcodes the Go host pulls the window's requests through, and the four C
//! functions it calls directly. `cmd/vani/app_host.go` is the only caller and names the same numbers.
//!
//! Replies start with one byte: 1 and the value, or 0 for the end (of sessions, of a session's input, of a
//! session's reader).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use gusset_core::{JobContext, register_engine};
use serde::Deserialize;
use vani_kit::bridge::{self, Bridge, ServeKey};

/// Blocks until the window opens a session: JSON `{"session","config","state_dir"}`, a path null when not set.
const OP_ACCEPT: u32 = 0x5641_0000;
/// Session id (u64, little endian). Blocks until the window sends that session a request line.
const OP_NEXT: u32 = 0x5641_0001;
/// Session id and a response line. Blocks while the window has too many unread.
const OP_ANSWER: u32 = 0x5641_0002;
/// Session id: serve is done with it.
const OP_END: u32 = 0x5641_0003;
/// Panics, so the Go tests can prove what a poisoned handle does.
const OP_SELF_TEST_PANIC: u32 = 0x5641_7001;
/// Plays the window for the Go tests: see [`SelfTest`].
const OP_SELF_TEST_CLIENT: u32 = 0x5641_7002;
/// Feeds a child process that reads nothing, for the Go tests: see [`self_test_pipe`].
const OP_SELF_TEST_PIPE: u32 = 0x5641_7003;

/// `exitCrash` in `cmd/vani/main.go`.
const EXIT_CRASH: i32 = 70;
/// How long a process that AppKit is ending waits for the requests it still owes; `appDrainGrace` in Go.
const DRAIN_GRACE: Duration = Duration::from_secs(10);

type Reply = Result<Vec<u8>, String>;

fn some(value: &[u8]) -> Vec<u8> {
    let mut reply = Vec::with_capacity(value.len() + 1);
    reply.push(1);
    reply.extend_from_slice(value);
    reply
}

const NONE: [u8; 1] = [0];

fn host() -> Result<Arc<Bridge>, String> {
    bridge::installed().ok_or_else(|| "vani_app_init has not run".into())
}

fn session_and_rest(input: &[u8]) -> Result<(u64, &[u8]), String> {
    let (id, rest) = input
        .split_first_chunk::<8>()
        .ok_or("the call names no session")?;
    Ok((u64::from_le_bytes(*id), rest))
}

fn session_only(input: &[u8]) -> Result<u64, String> {
    match session_and_rest(input)? {
        (id, []) => Ok(id),
        (_, rest) => Err(format!("{} bytes after the session", rest.len())),
    }
}

fn accept(ctx: &JobContext, _: &[u8]) -> Reply {
    let Some(opened) = host()?.next_session(&|| ctx.check().map_err(String::from))? else {
        return Ok(NONE.into());
    };
    let value = serde_json::json!({"session": opened.id, "config": opened.config, "state_dir": opened.state_dir});
    Ok(some(value.to_string().as_bytes()))
}

fn next(ctx: &JobContext, input: &[u8]) -> Reply {
    let line = host()?.next_request(session_only(input)?, &|| ctx.check().map_err(String::from))?;
    Ok(line.map_or_else(|| NONE.into(), |l| some(&l)))
}

fn answer(ctx: &JobContext, input: &[u8]) -> Reply {
    let (id, line) = session_and_rest(input)?;
    let read = host()?.answer(id, line, &|| ctx.check().map_err(String::from))?;
    Ok(vec![u8::from(read)])
}

fn end(_: &JobContext, input: &[u8]) -> Reply {
    host()?.end_session(session_only(input)?);
    Ok(NONE.into())
}

/// Opens a session as the window's client does, sends every line, and gives as many answers, one per line.
#[derive(Deserialize)]
struct SelfTest {
    config: String,
    state_dir: String,
    lines: Vec<String>,
}

fn self_test_client(_: &JobContext, input: &[u8]) -> Reply {
    let test: SelfTest = serde_json::from_slice(input).map_err(|e| e.to_string())?;
    let environment = [
        ("VANI_CONFIG", test.config),
        ("VANI_STATE_DIR", test.state_dir),
    ];
    let key = ServeKey {
        binary: "vani".into(),
        environment: environment.map(|(k, v)| (k.to_string(), v)).into(),
    };
    let serve = host()?.launcher()(&key).map_err(|e| e.to_string())?;
    let mut answers = Vec::new();
    for line in &test.lines {
        serve
            .send_line(line.as_bytes(), DRAIN_GRACE)
            .map_err(|e| format!("send: {e:?}"))?;
    }
    for n in 0..test.lines.len() {
        let line = serve
            .next_line(usize::MAX)
            .ok_or_else(|| format!("serve ended after {n} answers"))?;
        answers.extend_from_slice(&line);
        answers.push(b'\n');
    }
    Ok(answers)
}

/// Runs the shell script `input` with more on its stdin than a pipe holds, as the app runs a child, and gives its
/// status (JSON: the exit code, or the number of the signal that ended it). gusset blocks SIGPIPE on its workers and
/// the window's threads do not, so this runs on a thread that does not either.
fn self_test_pipe(_: &JobContext, input: &[u8]) -> Reply {
    let script = String::from_utf8(input.to_vec()).map_err(|e| e.to_string())?;
    let run = move || {
        // SAFETY: a local signal set, and the mask of this thread only.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGPIPE);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
        }
        vani_kit::vani_process::run(
            std::path::Path::new("/bin/sh"),
            &["-c", &script],
            &Default::default(),
            Some(&vec![0; 1 << 20]),
            Duration::from_secs(20),
            1 << 10,
            None,
            None,
        )
    };
    let out = std::thread::spawn(run)
        .join()
        .map_err(|_| "the run panicked")?;
    Ok(serde_json::json!(out.status).to_string().into_bytes())
}

fn register() -> Result<(), String> {
    register_engine(OP_ACCEPT, accept)?;
    register_engine(OP_NEXT, next)?;
    register_engine(OP_ANSWER, answer)?;
    register_engine(OP_END, end)?;
    register_engine(OP_SELF_TEST_PANIC, |_: &JobContext, _: &[u8]| -> Reply {
        panic!("self-test panic")
    })?;
    register_engine(OP_SELF_TEST_CLIENT, self_test_client)?;
    register_engine(OP_SELF_TEST_PIPE, self_test_pipe)
}

/// Registers the opcodes and ignores SIGPIPE, once in a process, and installs a new bridge. Call before the first submission.
/// Returns 0, or 1 when an opcode was taken.
#[unsafe(no_mangle)]
pub extern "C" fn vani_app_init() -> i32 {
    static REGISTER: Once = Once::new();
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    let done = catch_unwind(|| {
        REGISTER.call_once(|| {
            // A write to a child that is gone must fail with EPIPE. Rust's own `main` sees to that, but Go is the
            // host here, and on Linux its handler ends the process when a thread that is not Go's gets SIGPIPE.
            // Children still start with the default: std and Go's os/exec both restore it.
            // SAFETY: sets a disposition; no handler is installed.
            unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
            match register() {
                Ok(()) => REGISTERED.store(true, Ordering::SeqCst),
                Err(e) => eprintln!("vani: app: {e}"),
            }
        });
        bridge::install(Bridge::new());
        REGISTERED.load(Ordering::SeqCst)
    });
    i32::from(!matches!(done, Ok(true)))
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// AppKit ends the process from inside `run`, so Go's own shutdown never gets its turn: finish it here, while
/// Go's threads still run.
extern "C" fn at_exit() {
    let _ = catch_unwind(|| {
        if RUNNING.load(Ordering::SeqCst)
            && let Some(bridge) = bridge::installed()
        {
            bridge.shut_down();
            if !bridge.wait_idle(DRAIN_GRACE) {
                eprintln!("vani: app: quit with a request still running");
            }
        }
    });
}

/// Runs the window until it quits and returns the exit code. Call on the main thread, after `vani_app_init`.
#[unsafe(no_mangle)]
pub extern "C" fn vani_app_main() -> i32 {
    // SAFETY: `at_exit` is a plain function that does not unwind.
    unsafe { libc::atexit(at_exit) };
    RUNNING.store(true, Ordering::SeqCst);
    let code = catch_unwind(AssertUnwindSafe(vani_apply::run)).unwrap_or(EXIT_CRASH);
    RUNNING.store(false, Ordering::SeqCst);
    let _ = catch_unwind(|| host().map(|b| b.shut_down()));
    code
}

/// Tells the window that the host can answer nothing more: every session ends at once, and the window goes on with
/// child processes. Safe from any thread, and works when the gusset handle does not.
#[unsafe(no_mangle)]
pub extern "C" fn vani_app_host_gone() {
    let _ = catch_unwind(|| host().map(|b| b.host_gone()));
}

/// Asks the window to quit; safe from any thread, and works when the gusset handle does not. With `host_gone`
/// not 0 the host can answer nothing more, and every session ends at once.
#[unsafe(no_mangle)]
pub extern "C" fn vani_app_quit(host_gone: i32) {
    let _ = catch_unwind(|| {
        if let Ok(bridge) = host() {
            if host_gone != 0 {
                bridge.host_gone();
            }
            bridge.request_quit();
        }
    });
}
