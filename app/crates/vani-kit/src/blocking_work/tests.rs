//! Swift's test that an unrelated `Task` is not starved measures its cooperative pool, which has no counterpart
//! here: whoever awaits `value` brings the executor. What is left is that the await itself never blocks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Wake};
use std::thread::Thread;
use std::time::Instant;

use super::*;

struct Unpark(Thread);
impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let waker = Arc::new(Unpark(std::thread::current())).into();
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return value;
        }
        std::thread::park_timeout(Duration::from_secs(10));
    }
}

/// Polls every future once, which starts its work, then awaits them all.
fn all<T>(futures: Vec<impl Future<Output = T>>) -> Vec<T> {
    let mut futures: Vec<_> = futures.into_iter().map(Box::pin).collect();
    let mut cx = Context::from_waker(Waker::noop());
    let started: Vec<_> = futures
        .iter_mut()
        .map(|f| f.as_mut().poll(&mut cx))
        .collect();
    futures
        .into_iter()
        .zip(started)
        .map(|(f, first)| match first {
            Poll::Ready(v) => v,
            Poll::Pending => block_on(f),
        })
        .collect()
}

#[test]
fn a_result_carries_the_value_or_the_error() {
    assert_eq!(block_on(value(|| 7)), 7);
    assert_eq!(block_on(value(|| Err::<i32, _>("boom"))), Err("boom"));
}

#[test]
fn the_await_does_not_block_its_thread() {
    let started = Instant::now();
    let mut slow = Box::pin(value(|| std::thread::sleep(Duration::from_millis(300))));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(slow.as_mut().poll(&mut cx).is_pending());
    assert!(started.elapsed() < Duration::from_millis(200));
    block_on(slow);
}

/// More calls than `MAX_THREADS` all finish, each once, on a bounded number of threads.
#[test]
fn a_thousand_calls_at_once_finish_on_bounded_threads() {
    let (running, peak, done) = Default::default();
    let tally: Arc<(AtomicUsize, AtomicUsize, AtomicUsize)> = Arc::new((running, peak, done));
    let calls = (0..1000)
        .map(|i| {
            let tally = Arc::clone(&tally);
            value(move || {
                let now = tally.0.fetch_add(1, Ordering::SeqCst) + 1;
                tally.1.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(10));
                tally.0.fetch_sub(1, Ordering::SeqCst);
                tally.2.fetch_add(1, Ordering::SeqCst);
                i
            })
        })
        .collect();
    assert_eq!(all(calls).into_iter().sum::<usize>(), 499_500);
    assert_eq!(tally.2.load(Ordering::SeqCst), 1000);
    let peak = tally.1.load(Ordering::SeqCst);
    assert!((2..=MAX_THREADS).contains(&peak), "{peak} at once");
}

/// An await given up on neither stops its work nor hangs it.
#[test]
fn work_nobody_awaits_any_more_still_finishes() {
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..100 {
        let done = Arc::clone(&done);
        let mut call = Box::pin(value(move || done.fetch_add(1, Ordering::SeqCst)));
        let _ = call.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while done.load(Ordering::SeqCst) < 100 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A panic in the work reaches its caller instead of leaving the await pending, and costs no thread.
#[test]
fn a_panic_is_its_callers() {
    for _ in 0..3 {
        let panicked = catch_unwind(AssertUnwindSafe(|| block_on(value(|| panic!("boom")))));
        assert_eq!(panicked.unwrap_err().downcast_ref::<&str>(), Some(&"boom"));
    }
    assert_eq!(block_on(value(|| 1)), 1);
}
