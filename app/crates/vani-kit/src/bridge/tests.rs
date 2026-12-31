use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::task::Wake;
use std::thread;

const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(80);

fn go() -> Result<(), String> {
    Ok(())
}

fn key(config: &str, state: &str) -> ServeKey {
    ServeKey {
        binary: "/bin/vani".into(),
        environment: [
            ("VANI_CONFIG", config),
            ("VANI_STATE_DIR", state),
            ("PATH", "/bin"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into(),
    }
}

fn open(b: &Arc<Bridge>) -> (Arc<dyn ServeTransport>, u64) {
    let t = b.launcher()(&key("/c", "/s")).unwrap();
    let id = b.next_session(&go).unwrap().unwrap().id;
    (t, id)
}

/// Runs `f` on a thread and gives its result, failing instead of hanging.
fn parked<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> impl FnOnce() -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(f()));
    thread::sleep(SHORT); // long enough to be parked, in all but a starved run
    move || rx.recv_timeout(LONG).expect("a parked call never woke")
}

#[test]
fn lines_pass_whole_and_in_order_both_ways() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    for line in [&b"{\"id\":\"1\"}"[..], b"", b"\xff\x00"] {
        t.send_line(line, LONG).unwrap();
        assert_eq!(b.next_request(id, &go).unwrap().unwrap(), line);
        assert!(b.answer(id, line, &go).unwrap());
        assert_eq!(t.next_line(100).unwrap(), line);
    }
}

#[test]
fn a_session_carries_the_two_paths_and_nothing_else_of_the_environment() {
    let b = Bridge::new();
    let launch = b.launcher();
    let _one = launch(&key("/a/config.json", "/a/state")).unwrap();
    let _two = launch(&key("/b/config.json", "")).unwrap();
    let (one, two) = (
        b.next_session(&go).unwrap().unwrap(),
        b.next_session(&go).unwrap().unwrap(),
    );
    assert_eq!(one.config.as_deref(), Some("/a/config.json"));
    assert_eq!(one.state_dir.as_deref(), Some("/a/state"));
    assert_eq!(
        (two.config.as_deref(), two.state_dir),
        (Some("/b/config.json"), None)
    );
    assert_ne!(one.id, two.id);
}

#[test]
fn two_sessions_do_not_mix_and_one_closing_leaves_the_other() {
    let b = Bridge::new();
    let ((t1, s1), (t2, s2)) = (open(&b), open(&b));
    t1.send_line(b"one", LONG).unwrap();
    t2.send_line(b"two", LONG).unwrap();
    assert_eq!(b.next_request(s2, &go).unwrap().unwrap(), b"two");
    assert_eq!(b.next_request(s1, &go).unwrap().unwrap(), b"one");
    t1.close();
    assert_eq!(b.next_request(s1, &go), Ok(None));
    assert!(b.answer(s2, b"for two", &go).unwrap());
    assert_eq!(t2.next_line(100).unwrap(), b"for two");
}

#[test]
fn closing_wakes_a_parked_reader_and_a_parked_host() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    let reader = parked({
        let t = Arc::clone(&t);
        move || t.next_line(100)
    });
    let host = parked({
        let b = Arc::clone(&b);
        move || b.next_request(id, &go)
    });
    t.close();
    t.close();
    assert_eq!(reader(), None);
    assert_eq!(host(), Ok(None));
    assert_eq!(t.send_line(b"x", LONG), Err(SendError::Closed));
    assert_eq!(b.answer(id, b"late", &go), Ok(false));
}

#[test]
fn a_request_queued_before_the_close_still_reaches_the_host() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    t.send_line(b"a mark", LONG).unwrap();
    drop(t);
    assert_eq!(b.next_request(id, &go).unwrap().unwrap(), b"a mark");
    assert_eq!(b.next_request(id, &go), Ok(None));
}

#[test]
fn the_window_reads_what_was_answered_before_the_session_ended() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    b.answer(id, b"last", &go).unwrap();
    b.end_session(id);
    b.end_session(id);
    assert_eq!(t.next_line(100).unwrap(), b"last");
    assert_eq!(t.next_line(100), None);
    assert_eq!(t.send_line(b"x", LONG), Err(SendError::Closed));
    assert!(
        b.next_request(id, &go).is_err(),
        "an ended session is unknown"
    );
}

#[test]
fn a_full_request_queue_times_out_with_nothing_queued_and_takes_lines_again() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    for i in 0..REQUEST_LINES {
        t.send_line(i.to_string().as_bytes(), LONG).unwrap();
    }
    assert_eq!(t.send_line(b"over", SHORT), Err(SendError::TimedOut));
    assert_eq!(
        t.send_line(b"over", Duration::ZERO),
        Err(SendError::TimedOut)
    );
    let sender = parked({
        let t = Arc::clone(&t);
        move || t.send_line(b"waited", Duration::MAX)
    });
    for i in 0..REQUEST_LINES {
        assert_eq!(
            b.next_request(id, &go).unwrap().unwrap(),
            i.to_string().as_bytes()
        );
    }
    assert_eq!(sender(), Ok(()));
    assert_eq!(b.next_request(id, &go).unwrap().unwrap(), b"waited");
}

#[test]
fn closing_wakes_a_sender_and_an_answerer_parked_on_full_queues() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    while t.send_line(b"r", Duration::ZERO).is_ok() {}
    for _ in 0..ANSWER_LINES {
        assert!(b.answer(id, b"a", &go).unwrap());
    }
    let sender = parked({
        let t = Arc::clone(&t);
        move || t.send_line(b"r", LONG)
    });
    let answerer = parked({
        let b = Arc::clone(&b);
        move || b.answer(id, b"a", &go)
    });
    t.close();
    assert_eq!(sender(), Err(SendError::Closed));
    assert_eq!(answerer(), Ok(false));
}

#[test]
fn a_full_answer_queue_holds_the_host_back_until_the_window_reads() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    let big = vec![b'x'; ANSWER_BYTES + 1];
    assert!(
        b.answer(id, &big, &go).unwrap(),
        "one line over the byte bound passes an empty queue"
    );
    let answerer = parked({
        let b = Arc::clone(&b);
        move || b.answer(id, b"next", &go)
    });
    assert_eq!(t.next_line(usize::MAX).unwrap().len(), big.len());
    assert_eq!(answerer(), Ok(true));
    assert_eq!(t.next_line(100).unwrap(), b"next");
}

#[test]
fn an_oversize_answer_ends_the_transport() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    b.answer(id, b"12345", &go).unwrap();
    b.answer(id, b"123456", &go).unwrap();
    b.answer(id, b"1", &go).unwrap();
    assert_eq!(t.next_line(5).unwrap(), b"12345");
    assert_eq!(t.next_line(5), None);
    assert_eq!(t.next_line(5), None);
    assert_eq!(b.next_request(id, &go), Ok(None));
}

#[test]
fn an_oversize_request_reaches_the_host_just_long_enough_to_be_refused() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    t.send_line(&vec![b'x'; REQUEST_LINE_MAX], LONG).unwrap();
    assert_eq!(
        b.next_request(id, &go).unwrap().unwrap().len(),
        REQUEST_LINE_MAX
    );
    t.send_line(&vec![b'x'; REQUEST_LINE_MAX * 3], LONG)
        .unwrap();
    assert_eq!(
        b.next_request(id, &go).unwrap().unwrap().len(),
        REQUEST_LINE_MAX + 1
    );
}

#[test]
fn a_cancelled_poll_ends_without_taking_a_line() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    let cancelled = Arc::new(AtomicBool::new(false));
    let poll = parked({
        let (b, c) = (Arc::clone(&b), Arc::clone(&cancelled));
        move || {
            b.next_request(id, &|| {
                if c.load(Ordering::SeqCst) {
                    Err("cancelled".into())
                } else {
                    Ok(())
                }
            })
        }
    });
    cancelled.store(true, Ordering::SeqCst);
    t.send_line(b"kept", LONG).unwrap();
    assert_eq!(poll(), Err("cancelled".into()));
    assert_eq!(b.next_request(id, &go).unwrap().unwrap(), b"kept");
}

#[test]
fn sessions_are_bounded_until_the_host_ends_one() {
    let b = Bridge::new();
    let launch = b.launcher();
    let mut held: Vec<_> = (0..MAX_SESSIONS).map(|_| open(&b)).collect();
    assert_eq!(
        launch(&key("/c", "/s")).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    let (t, id) = held.remove(0);
    t.close();
    assert!(
        launch(&key("/c", "/s")).is_err(),
        "a closed session holds its place while the host works on it"
    );
    b.end_session(id);
    assert!(launch(&key("/c", "/s")).is_ok());
}

#[test]
fn shutting_down_closes_every_session_and_waits_for_the_host() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    let late = b.launcher()(&key("/c", "/s")).unwrap();
    late.send_line(b"unserved", LONG).unwrap();
    t.send_line(b"queued", LONG).unwrap();
    b.shut_down();
    assert_eq!(
        b.launcher()(&key("/c", "/s")).err().unwrap().kind(),
        io::ErrorKind::NotConnected
    );
    assert_eq!(t.next_line(100), None);
    assert!(!b.wait_idle(SHORT));

    assert_eq!(b.next_request(id, &go).unwrap().unwrap(), b"queued");
    assert_eq!(b.next_request(id, &go), Ok(None));
    let late_id = b.next_session(&go).unwrap().unwrap().id;
    assert_eq!(b.next_request(late_id, &go).unwrap().unwrap(), b"unserved");
    assert_eq!(b.next_session(&go), Ok(None));

    let idle = parked({
        let b = Arc::clone(&b);
        move || b.wait_idle(LONG)
    });
    b.end_session(id);
    b.end_session(late_id);
    assert!(idle());
}

#[test]
fn a_host_that_is_gone_ends_every_wait() {
    let b = Bridge::new();
    let (t, id) = open(&b);
    let reader = parked({
        let t = Arc::clone(&t);
        move || t.next_line(100)
    });
    let host = parked({
        let b = Arc::clone(&b);
        move || b.next_request(id, &go)
    });
    assert!(!b.host_is_gone());
    b.host_gone();
    assert!(b.host_is_gone());
    assert_eq!(reader(), None);
    assert_eq!(host(), Ok(None));
    assert_eq!(t.send_line(b"x", LONG), Err(SendError::Closed));
    assert_eq!(b.next_session(&go), Ok(None));
    assert!(b.wait_idle(Duration::ZERO));
    assert!(b.launcher()(&key("/c", "/s")).is_err());
    b.shut_down();
    assert!(
        !b.host_is_gone(),
        "the window is gone too, and needs no other serve"
    );
}

#[test]
fn an_unknown_session_is_an_error_not_an_end() {
    let b = Bridge::new();
    assert!(b.next_request(7, &go).is_err());
    assert!(b.answer(7, b"x", &go).is_err());
    b.end_session(7);
}

/// Several senders and a slow host over small queues: every line arrives once, each sender's in order.
#[test]
fn no_line_is_lost_or_doubled_under_contention() {
    const SENDERS: usize = 4;
    const EACH: usize = 500;
    let b = Bridge::new();
    let (t, id) = open(&b);
    let echo = thread::spawn({
        let b = Arc::clone(&b);
        move || {
            while let Some(line) = b.next_request(id, &go).unwrap() {
                assert!(b.answer(id, &line, &go).unwrap());
            }
        }
    });
    for s in 0..SENDERS {
        let t = Arc::clone(&t);
        thread::spawn(move || {
            (0..EACH).for_each(|i| t.send_line(format!("{s} {i}").as_bytes(), LONG).unwrap())
        });
    }
    let mut next = [0; SENDERS];
    for _ in 0..SENDERS * EACH {
        let line = String::from_utf8(t.next_line(100).unwrap()).unwrap();
        let (s, i) = line.split_once(' ').unwrap();
        let s: usize = s.parse().unwrap();
        assert_eq!(i.parse::<usize>().unwrap(), next[s]);
        next[s] += 1;
    }
    t.close();
    echo.join().unwrap();
}

struct Count(AtomicUsize);
impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_quit_request_wakes_its_waiter_and_is_seen_by_a_later_one() {
    let b = Bridge::new();
    let count = Arc::new(Count(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&count));
    let mut cx = Context::from_waker(&waker);
    let mut quit = b.quit_requested();
    assert!(Pin::new(&mut quit).poll(&mut cx).is_pending());
    assert!(Pin::new(&mut quit).poll(&mut cx).is_pending());
    b.request_quit();
    assert_eq!(count.0.load(Ordering::SeqCst), 1);
    assert!(Pin::new(&mut quit).poll(&mut cx).is_ready());
    assert!(Pin::new(&mut b.quit_requested()).poll(&mut cx).is_ready());
}
