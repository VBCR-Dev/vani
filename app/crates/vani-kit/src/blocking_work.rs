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
    let _ = work;
    todo!()
}
