//! Port of `macos/Sources/VaniApplyKit/BlockingWork.swift`.
//!
//! Runs blocking work (a `vani` child and its pipes, a round trip to the agent) off the UI thread
//! without parking a thread of the executor's pool.
//!
//! A background task that calls `vani_process` blocks its pool thread for as long as the child
//! runs (up to 150 s). The pool is about one thread per core, so a few slow calls at once starve
//! every other task, including the ones that draw the UI. Here the work runs on a thread of its
//! own and the caller awaits a future that needs no particular runtime and holds no thread.
//!
//! The work is not interruptible: dropping the future does not stop it. Every caller is
//! bounded by a `vani_process` timeout, so the await ends when the call does.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;

/// `work`'s value, or the error it returned. The future resolves exactly once, on every path.
pub async fn run<T, E>(work: impl FnOnce() -> Result<T, E> + Send + 'static) -> Result<T, E>
where
    T: Send + 'static,
    E: Send + 'static,
{
    value(work).await
}

/// The same for work that cannot fail.
pub async fn value<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let slot = Arc::new(Mutex::new(Slot {
        result: None,
        waker: None,
    }));
    let done = Arc::clone(&slot);
    submit(Box::new(move || {
        let result = catch_unwind(AssertUnwindSafe(work));
        let mut slot = lock(&done);
        slot.result = Some(result);
        let waker = slot.waker.take();
        drop(slot);
        if let Some(waker) = waker {
            waker.wake();
        }
    }));
    let result = poll_fn(|cx| {
        let mut slot = lock(&slot);
        match slot.result.take() {
            Some(result) => Poll::Ready(result),
            None => {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
    .await;
    // A panic in the work is its caller's, as if it had been called here.
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

struct Slot<T> {
    result: Option<std::thread::Result<T>>,
    waker: Option<Waker>,
}

type Job = Box<dyn FnOnce() + Send>;

/// Threads this module keeps at most, whatever is asked at once: a call past them waits for one. Swift's
/// concurrent queue holds itself to the same number.
const MAX_THREADS: usize = 64;
/// How long a thread with nothing to do stays for the next call.
const IDLE: Duration = Duration::from_secs(5);

struct Pool {
    jobs: VecDeque<Job>,
    threads: usize,
    idle: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    jobs: VecDeque::new(),
    threads: 0,
    idle: 0,
});
static WORK: Condvar = Condvar::new();

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn submit(job: Job) {
    let mut pool = lock(&POOL);
    pool.jobs.push_back(job);
    if pool.idle >= pool.jobs.len() {
        WORK.notify_one();
        return;
    }
    if pool.threads >= MAX_THREADS {
        return;
    }
    pool.threads += 1;
    let spawned = std::thread::Builder::new()
        .name("vani-blocking-work".into())
        .spawn(worker);
    if spawned.is_err() {
        pool.threads -= 1;
        // With no thread to come for it, the job would never run and its future never resolve.
        let stranded = if pool.threads == 0 {
            pool.jobs.pop_back()
        } else {
            None
        };
        drop(pool);
        if let Some(job) = stranded {
            job();
        }
    }
}

fn worker() {
    let mut pool = lock(&POOL);
    loop {
        if let Some(job) = pool.jobs.pop_front() {
            drop(pool);
            job();
            pool = lock(&POOL);
            continue;
        }
        pool.idle += 1;
        let (next, wait) = WORK
            .wait_timeout(pool, IDLE)
            .unwrap_or_else(PoisonError::into_inner);
        pool = next;
        pool.idle -= 1;
        if wait.timed_out() && pool.jobs.is_empty() {
            pool.threads -= 1;
            return;
        }
    }
}

#[cfg(test)]
mod tests;
