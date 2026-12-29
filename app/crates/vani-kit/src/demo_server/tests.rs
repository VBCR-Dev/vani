use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Instant;

use serde_json::Value;

use super::*;
use crate::demo_mode::tests::make_root;

struct Client(BufReader<UnixStream>);

impl Client {
    fn new(path: &Path) -> io::Result<Self> {
        let s = UnixStream::connect(path)?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self(BufReader::new(s)))
    }

    fn send(&mut self, s: &str) {
        self.0.get_mut().write_all(s.as_bytes()).unwrap();
    }

    /// The next line; None at the end of the stream or after 10 s.
    fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        let n = self.0.read_line(&mut line).ok()?;
        (n > 0).then(|| line.trim_end().to_owned())
    }

    fn code(&mut self) -> String {
        let line: Value = serde_json::from_str(&self.line().unwrap()).unwrap();
        line["code"].as_str().unwrap_or("ok").to_owned()
    }
}

/// Stops its server when the test is done with it.
struct Served(Arc<DemoServer>);
impl Drop for Served {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn unstarted(path: &Path, uid: u32, timeout: Duration) -> Arc<DemoServer> {
    let handler: DemoServerHandler = Arc::new(|r, gave_up| {
        match r.op.as_str() {
            "hang" => {
                while !gave_up.is_set() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            "slow" => std::thread::sleep(Duration::from_millis(150)),
            "panic" => panic!("a handler's bug"),
            "no" => return Err(DemoFailure::new(DemoCode::BadValue, "no")),
            _ => {}
        }
        Ok(DemoValue::String(r.op))
    });
    DemoServer::new(path.to_owned(), uid, timeout, handler)
}

fn server(path: &Path) -> Served {
    let s = unstarted(path, current_uid(), Duration::from_secs(10));
    s.start().unwrap();
    Served(s)
}

#[test]
fn replies_in_order_and_survives_bad_lines() {
    let root = make_root();
    let p = root.path().join("control.sock");
    let _s = server(&p);
    assert_eq!(
        p.symlink_metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut c = Client::new(&p).unwrap();
    c.send(
        "{\"id\":1,\"op\":\"slow\"}\n{\"id\":2,\"op\":\"b\"}\nnot json\n{\"id\":3,\"op\":\"no\"}\n",
    );
    assert_eq!(c.line().unwrap(), r#"{"id":1,"ok":true,"result":"slow"}"#);
    assert_eq!(c.line().unwrap(), r#"{"id":2,"ok":true,"result":"b"}"#);
    assert_eq!(c.code(), "bad_request");
    assert_eq!(
        c.line().unwrap(),
        r#"{"code":"bad_value","error":"no","id":3,"ok":false}"#
    );
    c.send(&format!(
        "{}\n{{\"id\":4,\"op\":\"z\"}}\n",
        "x".repeat(DemoRequest::MAX_LINE_BYTES + 10)
    ));
    assert!(c.line().unwrap().contains("longer than 65536"));
    assert_eq!(c.line().unwrap(), r#"{"id":4,"ok":true,"result":"z"}"#);
}

#[test]
fn a_fifth_client_is_turned_away_until_one_leaves() {
    let root = make_root();
    let p = root.path().join("control.sock");
    let _s = server(&p);
    let mut four: Vec<Client> = (0..4)
        .map(|_| {
            let mut c = Client::new(&p).unwrap();
            c.send("{\"op\":\"a\"}\n");
            assert_eq!(c.code(), "ok");
            c
        })
        .collect();
    let mut fifth = Client::new(&p).unwrap();
    assert_eq!(fifth.code(), "busy");
    assert_eq!(fifth.line(), None, "and closed");
    four.pop();
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end, "the place was never given back");
        let mut c = Client::new(&p).unwrap();
        // One turned away may be hung up on before it writes.
        let _ = c.0.get_mut().write_all(b"{\"op\":\"a\"}\n");
        if c.line().is_some_and(|l| l.contains(r#""ok":true"#)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn another_user_is_refused() {
    let root = make_root();
    let p = root.path().join("control.sock");
    let s = Served(unstarted(&p, current_uid() + 1, Duration::from_secs(10)));
    s.0.start().unwrap();
    let mut c = Client::new(&p).unwrap();
    assert_eq!(c.code(), "not_available");
    assert_eq!(c.line(), None);
}

#[test]
fn a_handler_that_never_answers_times_out() {
    let root = make_root();
    let p = root.path().join("control.sock");
    let s = Served(unstarted(&p, current_uid(), Duration::from_millis(300)));
    s.0.start().unwrap();
    let mut c = Client::new(&p).unwrap();
    c.send("{\"id\":1,\"op\":\"hang\"}\n{\"id\":2,\"op\":\"panic\"}\n{\"id\":3,\"op\":\"b\"}\n");
    assert_eq!(c.code(), "timeout");
    assert_eq!(c.code(), "internal");
    assert_eq!(c.line().unwrap(), r#"{"id":3,"ok":true,"result":"b"}"#);
}

#[test]
fn stale_and_live_sockets() {
    let root = make_root();
    let p = root.path().join("control.sock");
    // A crashed run's file: bound, its owner gone.
    drop(UnixListener::bind(&p).unwrap());
    let live = server(&p);
    let second = unstarted(&p, current_uid(), Duration::from_secs(1));
    assert_eq!(second.start().unwrap_err().code, DemoCode::Busy);
    let mut c = Client::new(&p).unwrap();
    live.0.stop();
    assert!(!p.exists());
    assert_eq!(c.line(), None, "a client is let go");
    assert!(Client::new(&p).is_err());
    live.0.start().unwrap();
    assert!(Client::new(&p).is_ok(), "a stopped server can start again");
}

#[test]
fn a_file_that_is_not_a_socket_is_left_alone() {
    let root = make_root();
    let p = root.path().join("control.sock");
    std::fs::write(&p, "keep").unwrap();
    let start = |p: &Path| {
        unstarted(p, current_uid(), Duration::from_secs(1))
            .start()
            .unwrap_err()
    };
    assert_eq!(start(&p).code, DemoCode::Io);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep");
    let long = start(Path::new(&format!("/tmp/{}", "x".repeat(120))));
    assert!(long.message.contains("125 bytes"), "{long}");
}

#[test]
fn stop_leaves_another_servers_socket() {
    let root = make_root();
    let p = root.path().join("control.sock");
    let old = server(&p);
    std::fs::remove_file(&p).unwrap();
    let _new = server(&p);
    old.0.stop();
    assert!(p.exists());
}
