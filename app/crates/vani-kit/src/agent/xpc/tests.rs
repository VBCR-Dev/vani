//! Ports `testIdentityCrossesAnXPCConnection` of `AgentIdentityTests.swift` and covers the hand-laid protocol: over an
//! anonymous listener, so nothing is registered with launchd.

use serde_json::json;

use super::super::tests::Echo;
use super::*;

const SHORT: Duration = Duration::from_secs(5);

#[test]
fn the_runtime_registers_the_protocol_with_its_methods() {
    let protocol = AnyProtocol::get(PROTOCOL_NAME).expect("registered");
    let mut count = 0;
    // SAFETY: a registered protocol and a place for the count; the list is freed as the call asks.
    unsafe {
        let list = objc2::ffi::protocol_copyMethodDescriptionList(
            protocol,
            Bool::YES,
            Bool::YES,
            &mut count,
        );
        objc2::ffi::free(list.cast());
    }
    assert_eq!(count as usize, METHOD_COUNT);
    assert!(interface().is_some());
}

fn with_connection<T: Send + 'static>(body: impl FnOnce(&dyn AgentXPC, ReplyBox<T>)) -> Option<T> {
    let listener = NSXPCListener::anonymousListener();
    serve(&listener, Echo::new(), None).expect("listening");
    let connection =
        NSXPCConnection::initWithListenerEndpoint(NSXPCConnection::alloc(), &listener.endpoint());
    let answer = call_over(&connection, SHORT, ReplyBox::new(), body);
    listener.invalidate();
    answer
}

#[test]
fn calls_cross_an_xpc_connection() {
    let path =
        with_connection(|agent, reply| agent.identity(Box::new(move |path| reply.set(path))));
    assert_eq!(path.as_deref(), Some("/Applications/Vani Apply.app"));

    let started = with_connection(|agent, reply| {
        agent.start(
            "draft",
            b"{}",
            Box::new(move |id, error| reply.set((id, error))),
        );
    });
    assert!(matches!(started, Some((Some(_), None))), "{started:?}");
    let refused = with_connection(|agent, reply| {
        agent.start(
            "rm",
            b"{}",
            Box::new(move |id, error| reply.set((id, error))),
        );
    });
    assert_eq!(
        refused,
        Some((None, Some("unknown job kind rm".to_owned())))
    );

    let result = with_connection(|agent, reply| {
        agent.result(
            "none",
            Box::new(move |data, pending, error| reply.set((data, pending, error.is_some()))),
        );
    });
    assert_eq!(result, Some((None, false, true)));

    let found = with_connection(|agent, reply| {
        agent.find(
            "https://a.test/1",
            Box::new(move |data, error| reply.set((data, error))),
        );
    });
    assert_eq!(
        found,
        Some((
            Some(json!({"url": "https://a.test/1"}).to_string().into_bytes()),
            None
        ))
    );

    let marked = with_connection(|agent, reply| {
        agent.mark_applied("bad", Box::new(move |error| reply.set(error)))
    });
    assert_eq!(marked, Some(Some("no job bad".to_owned())));

    let bundle = with_connection(|agent, reply| {
        agent.export_diagnostic_bundle(
            b"{}",
            Box::new(move |data, error| reply.set((data, error.is_some()))),
        );
    });
    assert_eq!(bundle, Some((None, true)));
}
