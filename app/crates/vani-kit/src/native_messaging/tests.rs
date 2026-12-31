// NativeMessagingTests, NativeMessagingAttackTests and the framing half of AdversarialChunkTests.
//
// Left out, with no meaning here: testAReplyThatCannotBeEncodedIsNotCalledTooLarge,
// testEveryValueJSONCannotHoldBecomesAnErrorReplyNotACrash and the NaN half of
// testReplyFrameSurvivesAHandlerReplyOfBadValuesAndHostileRequests. `Value` has no NaN, date or
// custom type, so there is no reply that JSON cannot hold.

use std::io::Cursor;

use serde_json::json;

use super::*;

fn map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        v => panic!("not an object: {v}"),
    }
}

fn body(reply: &[u8]) -> Value {
    serde_json::from_slice(&reply[4..]).unwrap()
}

fn error_text(reply: &[u8]) -> String {
    body(reply)["error"].as_str().expect("an error").to_string()
}

fn assert_frame_consistent(reply: &[u8]) {
    let n = u32::from_le_bytes(reply[..4].try_into().unwrap()) as usize;
    assert_eq!(
        n,
        reply.len() - 4,
        "the header is the little-endian body length"
    );
    assert!(n <= MAX_REPLY_BYTES);
}

fn read_error(e: anyhow::Error) -> NativeMessagingReadError {
    *e.downcast_ref().expect("a read error")
}

/// Gives one byte a read, and a signal between each.
struct Drip<'a>(&'a [u8], bool);
impl Read for Drip<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.1 = !self.1;
        if self.1 {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let n = self.0.len().min(buf.len()).min(1);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

#[test]
fn frames_round_trip() {
    let (a, b) = (br#"{"op":"ping"}"#, br#"{"op":"get"}"#);
    let stream = [frame(a), frame(b)].concat();
    let mut h = Cursor::new(&stream);
    let mut slow = Drip(&stream, false);
    for want in [Some(a.to_vec()), Some(b.to_vec()), None] {
        assert_eq!(read_message(&mut h).unwrap(), want);
        assert_eq!(read_message(&mut slow).unwrap(), want);
    }
}

#[test]
fn length_is_little_endian() {
    assert_eq!(frame(&[0; 258])[..4], [2, 1, 0, 0]);
}

#[test]
fn an_empty_message_is_not_the_end_of_input() {
    let mut h = Cursor::new(frame(b""));
    assert_eq!(read_message(&mut h).unwrap(), Some(vec![]));
    assert_eq!(read_message(&mut h).unwrap(), None);
}

#[test]
fn truncated_input_is_an_error() {
    for bad in [
        &[5u8, 0][..],
        &[5, 0, 0, 0, 0x7B],
        &[5, 0, 0, 0],
        &[0xFF, 0xFF, 0xFF, 0xFF, 0],
    ] {
        let e = read_message(&mut Cursor::new(bad)).unwrap_err();
        assert_eq!(
            read_error(e),
            NativeMessagingReadError::Truncated,
            "{bad:?}"
        );
    }
}

#[test]
fn a_failed_read_is_the_io_error() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        }
    }
    let e = read_message(&mut Broken).unwrap_err();
    assert_eq!(
        e.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn oversized_request_is_drained_and_refused() {
    let big = vec![0x20; MAX_REQUEST_BYTES + 1];
    let next = br#"{"op":"ping"}"#;
    let mut h = Cursor::new([frame(&big), frame(next)].concat());
    let e = read_message(&mut h).unwrap_err();
    assert_eq!(read_error(e), NativeMessagingReadError::TooLarge(big.len()));
    assert_eq!(
        read_message(&mut h).unwrap().unwrap(),
        next,
        "the stream stays in step"
    );
}

#[test]
fn oversized_replies_name_what_was_too_large_and_give_advice_that_fits_the_request() {
    let sentinel = "SENTINEL-reply-content";
    let blob = sentinel.to_string() + &"x".repeat(MAX_REPLY_BYTES);
    let answers = encode_reply(&map(json!({ "answers": blob })), Some("get"));
    let resume = encode_reply(&map(json!({ "data": blob })), Some("resumeGet"));
    assert_frame_consistent(&answers);
    assert_frame_consistent(&resume);
    let (a, r) = (error_text(&answers), error_text(&resume));
    assert!(
        a.contains("saved answers") && a.contains("delete some answers"),
        "{a}"
    );
    assert!(
        r.contains("stored resume") && !r.contains("answers"),
        "not blamed on answers: {r}"
    );
    assert!(r.contains("use a smaller resume file"), "{r}");
    let size = blob.len() + r#"{"answers":""}"#.len();
    assert!(
        a.contains(&format!("{size} bytes")),
        "it says how large: {a}"
    );
    for text in [a, r] {
        assert!(!text.contains(sentinel), "no reply content is echoed");
    }
}

#[test]
fn oversized_reply_without_a_known_request_gets_neutral_advice() {
    let reply = map(json!({ "blob": "x".repeat(MAX_REPLY_BYTES) }));
    let text = |op| error_text(&encode_reply(&reply, op));
    let none = text(None);
    assert!(
        none.starts_with("the reply is ") && !none.contains("answers"),
        "{none}"
    );
    assert!(none.contains("narrow the request"), "{none}");
    // An op comes from the request: only a short plain identifier is echoed.
    let long = "a".repeat(33);
    for hostile in [
        "",
        &long,
        "get\nnow",
        "a b",
        "résumé",
        "<script>",
        "sk-or-v1-secret-key-value",
    ] {
        assert_eq!(text(Some(hostile)), none, "{hostile:?} is not echoed");
    }
    assert!(text(Some("somethingNew")).starts_with("the somethingNew reply is "));
    let jobs = text(Some("jobFind"));
    assert!(
        jobs.contains("job data") && !jobs.contains("answers"),
        "{jobs}"
    );
    assert!(text(Some("coverGet")).contains("use a smaller cover letter file"));
    assert!(text(Some("draft")).contains("ask for a shorter draft"));
}

#[test]
fn a_reply_just_under_the_limit_passes_unchanged() {
    let overhead = r#"{"b":""}"#.len();
    let reply = |n| encode_reply(&map(json!({ "b": "x".repeat(n) })), Some("get"));
    assert_eq!(reply(MAX_REPLY_BYTES - overhead).len() - 4, MAX_REPLY_BYTES);
    let over = reply(MAX_REPLY_BYTES - overhead + 1);
    assert!(over.len() < 1024);
    assert!(error_text(&over).contains(&format!("{} bytes", MAX_REPLY_BYTES + 1)));
}

#[test]
fn reply_frame_words_an_oversized_reply_for_the_requests_op() {
    let reply = map(json!({ "blob": "x".repeat(MAX_REPLY_BYTES) }));
    let text = |r: &str| error_text(&reply_frame(r.as_bytes(), |_| reply.clone()));
    assert!(text(r#"{"op":"get"}"#).contains("delete some answers"));
    let r = text(r#"{"op":"resumeGet"}"#);
    assert!(
        r.contains("use a smaller resume file") && !r.contains("answers"),
        "{r}"
    );
    // No op, an op that is not a string, a request that is not an object: neutral wording.
    for odd in ["{}", r#"{"op":7}"#, "[1,2]", r#"{"op":null}"#] {
        assert!(text(odd).starts_with("the reply is "), "{odd}");
    }
}

#[test]
fn reply_frame_refuses_a_request_that_is_not_json_without_calling_the_handler() {
    let deep = "[".repeat(100_000) + &"]".repeat(100_000);
    for bad in [
        "", "not json", "{\"op\":", "7", "null", "\"get\"", "true", &deep,
    ] {
        let reply = reply_frame(bad.as_bytes(), |_| panic!("handled"));
        assert_eq!(error_text(&reply), "request is not JSON");
    }
    let reply = reply_frame(&[0xFF, 0xFE, 0x00], |_| panic!("handled"));
    assert_eq!(error_text(&reply), "request is not JSON");
}

#[test]
fn reply_frame_passes_a_small_reply_through() {
    let reply = reply_frame(br#"{"op":"get"}"#, |r| {
        assert_eq!(r["op"], "get");
        map(json!({ "ok": true }))
    });
    assert_eq!(body(&reply)["ok"], true);
}

#[test]
fn values_json_holds_still_pass() {
    let ok = json!({ "n": null, "b": true, "i": i64::MAX, "d": f64::MAX, "neg0": -0.0,
        "s": "\u{0}\u{1F600}\u{2028}", "arr": [[], {}, [1, "a"]] });
    let out = encode_reply(&map(ok), Some("get"));
    assert_frame_consistent(&out);
    assert!(body(&out).get("error").is_none());
    assert_eq!(body(&out)["s"], "\u{0}\u{1F600}\u{2028}");
}

#[test]
fn an_oversized_reply_with_multi_byte_content_is_counted_in_bytes_not_characters() {
    // 3-byte characters: character count is under the limit, byte count is over.
    let b = "\u{20AC}".repeat(MAX_REPLY_BYTES / 3 + 10);
    let over = encode_reply(&map(json!({ "b": b })), Some("get"));
    assert_frame_consistent(&over);
    assert!(error_text(&over).contains("saved answers"));
    // Slashes are not escaped: a slash string at the limit passes.
    let b = "/".repeat(MAX_REPLY_BYTES - r#"{"b":""}"#.len());
    assert_eq!(
        encode_reply(&map(json!({ "b": b })), Some("get")).len() - 4,
        MAX_REPLY_BYTES
    );
}

#[test]
fn the_error_reply_is_always_small_even_for_a_huge_or_hostile_op() {
    let reply = map(json!({ "blob": "x".repeat(MAX_REPLY_BYTES) }));
    let hostile = [
        "a".repeat(10_000_000),
        "\u{202E}".repeat(1000),
        "get\0".into(),
        "job".to_string() + &"z".repeat(40),
        "jobé".into(),
        "\u{FF47}\u{FF45}\u{FF54}".into(),
    ];
    for op in hostile {
        let out = encode_reply(&reply, Some(&op));
        assert_frame_consistent(&out);
        assert!(out.len() < 512);
        assert!(error_text(&out).starts_with("the reply is "));
    }
    // 32 bytes exactly is echoed, 33 is not.
    let o32 = "q".repeat(32);
    assert!(error_text(&encode_reply(&reply, Some(&o32))).contains(&o32));
    assert!(!error_text(&encode_reply(&reply, Some(&(o32.clone() + "q")))).contains(&o32));
}

#[test]
fn reply_frame_survives_hostile_requests() {
    let bom = [b"\xEF\xBB\xBF".as_slice(), br#"{"op":"get"}"#].concat();
    let requests: [&[u8]; 4] = [
        br#"{"op":"get","op":"resumeGet"}"#,
        &bom,
        br#"{"op":"get\u0000"}"#,
        br#"{"op":["get"]}"#,
    ];
    for r in requests {
        let out = reply_frame(r, |_| map(json!({ "blob": "x".repeat(MAX_REPLY_BYTES) })));
        assert_frame_consistent(&out);
        assert!(error_text(&out).contains("bytes, over Chrome's"), "{r:?}");
    }
}

#[test]
fn encode_reply_is_safe_from_many_threads() {
    std::thread::scope(|s| {
        for i in 0..64 {
            s.spawn(move || {
                assert_eq!(
                    body(&encode_reply(&map(json!({ "a": i })), Some("get")))["a"],
                    i
                );
            });
        }
    });
}

// MARK: chunk ranges

fn assert_tiles(data: &[u8], ranges: &[Range<usize>]) {
    assert_eq!(ranges.first().unwrap().start, 0);
    assert_eq!(ranges.last().unwrap().end, data.len());
    for w in ranges.windows(2) {
        assert_eq!(w[0].end, w[1].start);
    }
}

fn wire_size(reply: Value) -> usize {
    serde_json::to_vec(&reply).unwrap().len()
}

/// Seeded so the property test is reproducible.
struct SplitMix(u64);
impl SplitMix {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

#[test]
fn chunk_ranges_property_random_valid_utf8() {
    let mut rng = SplitMix(0xC0FFEE);
    let pools: [&[char]; 4] = [
        &['a', '"', '\\', '/', '\u{01}', '\u{7F}'],
        &['\u{E9}', '\u{7FF}'],
        &['\u{800}', '\u{20AC}', '\u{2028}', '\u{2029}'],
        &['\u{10000}', '\u{1F600}', '\u{10FFFF}'],
    ];
    for iter in 0..40 {
        let target = rng.below(3_000_001) / if iter % 7 == 0 { 1 } else { 10 };
        let mut text = String::new();
        while text.len() < target {
            let pool = pools[rng.below(4)];
            text.push(pool[rng.below(pool.len())]);
        }
        let ranges = chunk_ranges(text.as_bytes());
        assert_tiles(text.as_bytes(), &ranges);
        for r in ranges {
            assert!(r.len() <= CHUNK_SIZE, "iter {iter}");
            // Slicing panics off a scalar boundary.
            let reply = json!({ "rev": 1_000_000, "chunkIndex": 99_999, "chunkCount": 99_999, "chunk": &text[r] });
            assert!(wire_size(reply) <= MAX_REPLY_BYTES, "iter {iter}");
        }
    }
}

#[test]
fn chunk_ranges_only_four_byte_scalars_and_every_byte_escapes() {
    let four = "\u{1F600}".repeat(600_000);
    let ranges = chunk_ranges(four.as_bytes());
    assert_tiles(four.as_bytes(), &ranges);
    assert!(ranges.iter().all(|r| r.start % 4 == 0 && r.len() % 4 == 0));
    for unit in ["\u{01}", "\"", "/"] {
        let ctl = unit.repeat(2_000_000);
        let ranges = chunk_ranges(ctl.as_bytes());
        assert_tiles(ctl.as_bytes(), &ranges);
        for r in ranges {
            let reply = json!({ "rev": i64::MAX, "chunkIndex": i64::MAX, "chunkCount": i64::MAX,
                "totalBytes": i64::MAX, "chunked": true, "chunk": &ctl[r] });
            assert!(wire_size(reply) <= MAX_REPLY_BYTES);
        }
    }
}

#[test]
fn chunk_ranges_malformed_bytes_terminate_and_tile() {
    let mut long = vec![0x80; 1_100_001];
    long[0] = 0xF0;
    let crafted: [&[u8]; 13] = [
        &[],
        &[0x80],
        &[0x80, 0x80, 0x80],
        &[0xE2, 0x82],
        &[0xF0, 0x9F, 0x98],
        &[0xFF, 0xFE],
        &[0x41, 0x80, 0x42],
        &[0xC0, 0x80],
        &[0x01, 0x80, 0x22],
        &[0xE2, 0x82, 0xAC, 0x80, 0x80],
        &[0x80; 1_200_000],
        &[0xE2; 1_200_000],
        &long,
    ];
    for bytes in crafted {
        assert_tiles(bytes, &chunk_ranges(bytes));
    }
}
