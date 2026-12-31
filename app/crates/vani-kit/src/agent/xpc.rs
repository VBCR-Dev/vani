//! The agent's transport on macOS: its Mach service over XPC, wire-compatible with the Swift app's `AgentXPC`, which the
//! Safari extension still speaks. Both ends match by selector and by the type encodings below, which are the ones the
//! Swift compiler writes for that `@objc` protocol.

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::{Block, ManualBlockEncoding, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{
    AnyObject, AnyProtocol, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel,
};
use objc2::{AllocAnyThread, DefinedClass, Message, define_class, ffi, msg_send, sel};
use objc2_foundation::{
    NSData, NSError, NSString, NSXPCConnection, NSXPCConnectionOptions, NSXPCInterface,
    NSXPCListener, NSXPCListenerDelegate,
};

use super::{AgentDataReply, AgentXPC, ReplyBox, client_requirement};

type TextsBlock = Block<dyn Fn(*mut NSString, *mut NSString)>;
type ResultBlock = Block<dyn Fn(*mut NSData, Bool, *mut NSString)>;
type DataBlock = Block<dyn Fn(*mut NSData, *mut NSString)>;
type TextBlock = Block<dyn Fn(*mut NSString)>;

// MARK: The protocol
//
// `NSXPCInterface` reads the classes of a method's arguments, and of its reply block's, from the protocol's extended
// type encodings. The runtime has no call that adds those to a protocol made while running, so the protocol is laid out
// here as the compiler would emit it (`protocol_t` and `method_list_t` in objc4's objc-runtime-new.h), and the runtime
// registers it when it loads the image.

#[repr(C)]
struct Method {
    name: *const c_char,
    types: *const c_char,
    imp: *const c_void,
}

#[repr(C)]
struct MethodList {
    entry_size: u32,
    count: u32,
    methods: [Method; METHOD_COUNT],
}

#[repr(C)]
struct Protocol {
    isa: *const c_void,
    name: *const c_char,
    protocols: *const c_void,
    instance_methods: *const Loaded<MethodList>,
    class_methods: *const c_void,
    optional_instance_methods: *const c_void,
    optional_class_methods: *const c_void,
    instance_properties: *const c_void,
    size: u32,
    flags: u32,
    extended_method_types: *const [*const c_char; METHOD_COUNT],
    demangled_name: *const c_char,
    class_properties: *const c_void,
}

/// Data the runtime writes to while it loads the image, and nothing touches after.
#[repr(transparent)]
struct Loaded<T>(UnsafeCell<T>);

// SAFETY: only the runtime writes it, under its own lock, before this image's code runs.
unsafe impl<T> Sync for Loaded<T> {}

/// A pointer kept in a static.
#[repr(transparent)]
struct Constant<T>(T);

// SAFETY: it points only at other statics, none of which changes.
unsafe impl<T> Sync for Constant<T> {}

macro_rules! methods {
    ($($name:literal $types:literal $extended:expr;)*) => {
        const METHOD_COUNT: usize = [$($name),*].len();

        #[unsafe(link_section = "__DATA,__data")]
        static METHODS: Loaded<MethodList> = Loaded(UnsafeCell::new(MethodList {
            entry_size: size_of::<Method>() as u32,
            count: METHOD_COUNT as u32,
            methods: [$(Method { name: $name.as_ptr(), types: $types.as_ptr(), imp: ptr::null() }),*],
        }));

        /// In the order of `METHODS`.
        static EXTENDED_TYPES: Constant<[*const c_char; METHOD_COUNT]> = Constant([$($extended.as_ptr()),*]);
    };
}

methods! {
    c"startWithKind:request:reply:" c"v40@0:8@16@24@?32"
        cr#"v40@0:8@"NSString"16@"NSData"24@?<v@?@"NSString"@"NSString">32"#;
    c"resultWithJob:reply:" c"v32@0:8@16@?24" RESULT_TYPES;
    c"findWithUrl:reply:" c"v32@0:8@16@?24" cr#"v32@0:8@"NSString"16@?<v@?@"NSData"@"NSString">24"#;
    c"markAppliedWithKey:reply:" c"v32@0:8@16@?24" cr#"v32@0:8@"NSString"16@?<v@?@"NSString">24"#;
    c"ingestWithPayload:reply:" c"v32@0:8@16@?24" DATA_TYPES;
    c"similarWithRequest:reply:" c"v32@0:8@16@?24" DATA_TYPES;
    c"contactsWithRequest:reply:" c"v32@0:8@16@?24" DATA_TYPES;
    c"exportDiagnosticBundleWithPayload:reply:" c"v32@0:8@16@?24" DATA_TYPES;
    c"identityWithReply:" c"v24@0:8@?16" cr#"v24@0:8@?<v@?@"NSString">16"#;
}

const DATA_TYPES: &CStr = cr#"v32@0:8@"NSData"16@?<v@?@"NSData"@"NSString">24"#;
/// Objective-C's BOOL is `_Bool` on Apple silicon and `signed char` on Intel.
const RESULT_TYPES: &CStr = if cfg!(target_arch = "aarch64") {
    cr#"v32@0:8@"NSString"16@?<v@?@"NSData"B@"NSString">24"#
} else {
    cr#"v32@0:8@"NSString"16@?<v@?@"NSData"c@"NSString">24"#
};

const PROTOCOL_NAME: &CStr = c"VaniAgentXPC";

#[unsafe(link_section = "__DATA,__data")]
static PROTOCOL: Loaded<Protocol> = Loaded(UnsafeCell::new(Protocol {
    isa: ptr::null(),
    name: PROTOCOL_NAME.as_ptr(),
    protocols: ptr::null(),
    instance_methods: &raw const METHODS,
    class_methods: ptr::null(),
    optional_instance_methods: ptr::null(),
    optional_class_methods: ptr::null(),
    instance_properties: ptr::null(),
    size: size_of::<Protocol>() as u32,
    flags: 0,
    extended_method_types: &raw const EXTENDED_TYPES.0,
    demangled_name: ptr::null(),
    class_properties: ptr::null(),
}));

/// What names the protocol to the runtime.
#[used]
#[unsafe(link_section = "__DATA,__objc_protolist,coalesced,no_dead_strip")]
static PROTOCOL_LIST: Constant<*const Loaded<Protocol>> = Constant(&raw const PROTOCOL);

/// The runtime skips an image without this record. Its flag says the image has class properties, as every compiler
/// since 2016 writes.
#[used]
#[unsafe(link_section = "__DATA,__objc_imageinfo,regular,no_dead_strip")]
static IMAGE_INFO: [u32; 2] = [0, 64];

/// `None` when the runtime did not take the protocol; the agent is then not listened for or reached at all.
fn interface() -> Option<Retained<NSXPCInterface>> {
    let _ = ptr::from_ref(&PROTOCOL_LIST).cast::<u8>().is_null(); // keeps the object file that holds it linked
    let protocol = AnyProtocol::get(PROTOCOL_NAME)?;
    // SAFETY: `interfaceWithProtocol:` takes a protocol and returns an autoreleased interface.
    Some(unsafe { msg_send![objc2::class!(NSXPCInterface), interfaceWithProtocol: protocol] })
}

// MARK: Blocks
//
// XPC reads a block's own signature to know what a reply carries, so each block is made with one.

macro_rules! block_encoding {
    ($name:ident, ($($argument:ty),+), $signature:expr) => {
        struct $name;
        // SAFETY: `$signature` describes a block that takes these arguments and returns nothing.
        unsafe impl ManualBlockEncoding for $name {
            type Arguments = ($($argument,)+);
            type Return = ();
            const ENCODING_CSTR: &'static CStr = $signature;
        }
    };
}

block_encoding!(
    TextsEncoding,
    (*mut NSString, *mut NSString),
    cr#"v24@?0@"NSString"8@"NSString"16"#
);
block_encoding!(
    DataEncoding,
    (*mut NSData, *mut NSString),
    cr#"v24@?0@"NSData"8@"NSString"16"#
);
block_encoding!(TextEncoding, (*mut NSString), cr#"v16@?0@"NSString"8"#);
block_encoding!(ErrorEncoding, (NonNull<NSError>), cr#"v16@?0@"NSError"8"#);
block_encoding!(
    ResultEncoding,
    (*mut NSData, Bool, *mut NSString),
    if cfg!(target_arch = "aarch64") {
        cr#"v28@?0@"NSData"8B16@"NSString"20"#
    } else {
        cr#"v28@?0@"NSData"8c16@"NSString"20"#
    }
);

fn text(text: *mut NSString) -> Option<String> {
    // SAFETY: XPC hands a block null or a string that lives as long as the call.
    unsafe { text.as_ref() }.map(ToString::to_string)
}

fn data(data: *mut NSData) -> Option<Vec<u8>> {
    // SAFETY: as in `text`.
    unsafe { data.as_ref() }.map(NSData::to_vec)
}

fn text_object(text: Option<String>) -> Option<Retained<NSString>> {
    text.map(|text| NSString::from_str(&text))
}

fn pointer<T: Message>(object: &Option<Retained<T>>) -> *mut T {
    object.as_ref().map_or(ptr::null_mut(), |object| {
        Retained::as_ptr(object).cast_mut()
    })
}

/// Takes a reply that may be called once out of a block that could be called again.
fn once<F>(reply: F) -> impl Fn() -> Option<F> {
    let reply = Mutex::new(Some(reply));
    move || reply.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// MARK: The agent's side

struct ServiceIvars {
    service: Arc<dyn AgentXPC>,
    /// What a caller's code signature must meet; `None` only for a test's anonymous listener.
    requirement: Option<String>,
}

/// A reply block, called from whichever thread the answer comes on.
struct Answer<F: ?Sized>(RcBlock<F>);

// SAFETY: XPC's reply blocks may be called from any thread.
unsafe impl<F: ?Sized> Send for Answer<F> {}

impl<F: ?Sized> Answer<F> {
    fn new(block: &Block<F>) -> Option<Self> {
        // SAFETY: `block` is a valid block; copying it retains it past this call.
        unsafe { RcBlock::copy(ptr::from_ref(block).cast_mut()) }.map(Self)
    }
}

fn data_reply(block: &DataBlock) -> AgentDataReply {
    let answer = Answer::new(block);
    Box::new(move |data, error| {
        let answer = answer;
        let (data, error) = (data.map(NSData::from_vec), text_object(error));
        if let Some(answer) = answer {
            answer.0.call((pointer(&data), pointer(&error)));
        }
    })
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "VaniAgentService"]
    #[ivars = ServiceIvars]
    struct Service;

    unsafe impl NSObjectProtocol for Service {}

    unsafe impl NSXPCListenerDelegate for Service {
        #[unsafe(method(listener:shouldAcceptNewConnection:))]
        fn should_accept(&self, _listener: &NSXPCListener, connection: &NSXPCConnection) -> Bool {
            let Some(interface) = interface() else { return Bool::NO };
            // Only code signed by this team may start jobs: anything else could
            // spend the owner's model budget.
            if let Some(requirement) = &self.ivars().requirement {
                connection.setCodeSigningRequirement(&NSString::from_str(requirement));
            }
            connection.setExportedInterface(Some(&interface));
            // SAFETY: this object answers every selector of the interface, with its types.
            unsafe { connection.setExportedObject(Some(self)) };
            connection.resume();
            Bool::YES
        }
    }

    impl Service {
        #[unsafe(method(startWithKind:request:reply:))]
        fn start(&self, kind: &NSString, request: &NSData, reply: &TextsBlock) {
            let answer = Answer::new(reply);
            let reply = Box::new(move |id, error| {
                let answer = answer;
                let (id, error) = (text_object(id), text_object(error));
                if let Some(answer) = answer {
                    answer.0.call((pointer(&id), pointer(&error)));
                }
            });
            self.ivars().service.start(&kind.to_string(), &request.to_vec(), reply);
        }

        #[unsafe(method(resultWithJob:reply:))]
        fn result(&self, job: &NSString, reply: &ResultBlock) {
            let answer = Answer::new(reply);
            let reply = Box::new(move |data: Option<Vec<u8>>, pending, error| {
                let answer = answer;
                let (data, error) = (data.map(NSData::from_vec), text_object(error));
                if let Some(answer) = answer {
                    answer.0.call((pointer(&data), Bool::new(pending), pointer(&error)));
                }
            });
            self.ivars().service.result(&job.to_string(), reply);
        }

        #[unsafe(method(findWithUrl:reply:))]
        fn find(&self, url: &NSString, reply: &DataBlock) {
            self.ivars().service.find(&url.to_string(), data_reply(reply));
        }

        #[unsafe(method(markAppliedWithKey:reply:))]
        fn mark_applied(&self, key: &NSString, reply: &TextBlock) {
            let answer = Answer::new(reply);
            let reply = Box::new(move |error| {
                let answer = answer;
                let error = text_object(error);
                if let Some(answer) = answer {
                    answer.0.call((pointer(&error),));
                }
            });
            self.ivars().service.mark_applied(&key.to_string(), reply);
        }

        #[unsafe(method(ingestWithPayload:reply:))]
        fn ingest(&self, payload: &NSData, reply: &DataBlock) {
            self.ivars().service.ingest(&payload.to_vec(), data_reply(reply));
        }

        #[unsafe(method(similarWithRequest:reply:))]
        fn similar(&self, request: &NSData, reply: &DataBlock) {
            self.ivars().service.similar(&request.to_vec(), data_reply(reply));
        }

        #[unsafe(method(contactsWithRequest:reply:))]
        fn contacts(&self, request: &NSData, reply: &DataBlock) {
            self.ivars().service.contacts(&request.to_vec(), data_reply(reply));
        }

        #[unsafe(method(exportDiagnosticBundleWithPayload:reply:))]
        fn export_diagnostic_bundle(&self, payload: &NSData, reply: &DataBlock) {
            self.ivars().service.export_diagnostic_bundle(&payload.to_vec(), data_reply(reply));
        }

        #[unsafe(method(identityWithReply:))]
        fn identity(&self, reply: &TextBlock) {
            let answer = Answer::new(reply);
            self.ivars().service.identity(Box::new(move |path| {
                let answer = answer;
                let path = text_object(Some(path));
                if let Some(answer) = answer {
                    answer.0.call((pointer(&path),));
                }
            }));
        }
    }
);

pub(super) fn listen(service_name: &str, service: Arc<dyn AgentXPC>) -> anyhow::Result<()> {
    let listener = NSXPCListener::initWithMachServiceName(
        NSXPCListener::alloc(),
        &NSString::from_str(service_name),
    );
    serve(&listener, service, Some(client_requirement()))?;
    // The agent listens until the process ends.
    std::mem::forget(listener);
    Ok(())
}

fn serve(
    listener: &NSXPCListener,
    service: Arc<dyn AgentXPC>,
    requirement: Option<String>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        interface().is_some(),
        "the agent's XPC interface is not registered in this build"
    );
    let object = Service::alloc().set_ivars(ServiceIvars {
        service,
        requirement,
    });
    // SAFETY: `init` is NSObject's.
    let object: Retained<Service> = unsafe { msg_send![super(object), init] };
    listener.setDelegate(Some(ProtocolObject::from_ref(&*object)));
    // The listener's reference to its delegate is weak.
    std::mem::forget(object);
    listener.resume();
    Ok(())
}

// MARK: The caller's side

pub(super) fn call<T: Send + 'static>(
    service_name: &str,
    timeout: Duration,
    reply: ReplyBox<T>,
    body: impl FnOnce(&dyn AgentXPC, ReplyBox<T>),
) -> Option<T> {
    let connection = NSXPCConnection::initWithMachServiceName_options(
        NSXPCConnection::alloc(),
        &NSString::from_str(service_name),
        NSXPCConnectionOptions::empty(),
    );
    call_over(&connection, timeout, reply, body)
}

fn call_over<T: Send + 'static>(
    connection: &NSXPCConnection,
    timeout: Duration,
    reply: ReplyBox<T>,
    body: impl FnOnce(&dyn AgentXPC, ReplyBox<T>),
) -> Option<T> {
    connection.setRemoteObjectInterface(Some(&*interface()?));
    connection.resume();
    let failed = reply.clone();
    let handler =
        RcBlock::with_encoding::<_, _, _, ErrorEncoding>(move |_: NonNull<NSError>| failed.close());
    let agent = Agent(connection.remoteObjectProxyWithErrorHandler(&handler));
    body(&agent, reply.clone());
    let answer = reply.wait(timeout);
    connection.invalidate();
    answer
}

/// The connection's proxy for the remote object.
struct Agent(Retained<AnyObject>);

// SAFETY: a connection's proxies may be messaged from any thread.
unsafe impl Send for Agent {}
unsafe impl Sync for Agent {}

impl Agent {
    /// Sends one message. `msg_send!` looks the method up first, and a proxy may answer without having it.
    ///
    /// # Safety
    /// The selector must take one object and then a reply block of `F`'s type.
    unsafe fn send<A, F: ?Sized>(&self, selector: Sel, argument: &A, reply: &Block<F>) {
        type Send =
            unsafe extern "C-unwind" fn(*const AnyObject, Sel, *const c_void, *const c_void);
        // SAFETY: the caller vouches for the arguments; objc_msgSend is called through its method's own type.
        unsafe {
            let send =
                std::mem::transmute::<unsafe extern "C-unwind" fn(), Send>(ffi::objc_msgSend);
            send(
                Retained::as_ptr(&self.0),
                selector,
                ptr::from_ref(argument).cast(),
                ptr::from_ref(reply).cast(),
            );
        }
    }

    unsafe fn send_for_data<A>(&self, selector: Sel, argument: &A, reply: AgentDataReply) {
        let reply = once(reply);
        let block = RcBlock::with_encoding::<_, _, _, DataEncoding>(
            move |bytes: *mut NSData, error: *mut NSString| {
                if let Some(reply) = reply() {
                    reply(data(bytes), text(error));
                }
            },
        );
        // SAFETY: the caller vouches for the selector.
        unsafe { self.send(selector, argument, &*block) }
    }
}

// SAFETY of each send below: the selector and its types are `methods!`' own.
impl AgentXPC for Agent {
    fn start(
        &self,
        kind: &str,
        request: &[u8],
        reply: Box<dyn FnOnce(Option<String>, Option<String>) + Send>,
    ) {
        type Send = unsafe extern "C-unwind" fn(
            *const AnyObject,
            Sel,
            *const NSString,
            *const NSData,
            *const TextsBlock,
        );
        let reply = once(reply);
        let block = RcBlock::with_encoding::<_, _, _, TextsEncoding>(
            move |id: *mut NSString, error: *mut NSString| {
                if let Some(reply) = reply() {
                    reply(text(id), text(error));
                }
            },
        );
        let (kind, request) = (NSString::from_str(kind), NSData::with_bytes(request));
        // SAFETY: as above; the arguments outlive the call, and XPC copies the block.
        unsafe {
            let send =
                std::mem::transmute::<unsafe extern "C-unwind" fn(), Send>(ffi::objc_msgSend);
            send(
                Retained::as_ptr(&self.0),
                sel!(startWithKind:request:reply:),
                &*kind,
                &*request,
                &*block,
            );
        }
    }

    fn result(
        &self,
        job: &str,
        reply: Box<dyn FnOnce(Option<Vec<u8>>, bool, Option<String>) + Send>,
    ) {
        let reply = once(reply);
        let block = RcBlock::with_encoding::<_, _, _, ResultEncoding>(
            move |bytes: *mut NSData, pending: Bool, error: *mut NSString| {
                if let Some(reply) = reply() {
                    reply(data(bytes), pending.as_bool(), text(error));
                }
            },
        );
        unsafe {
            self.send(
                sel!(resultWithJob:reply:),
                &*NSString::from_str(job),
                &*block,
            )
        }
    }

    fn find(&self, url: &str, reply: AgentDataReply) {
        unsafe { self.send_for_data(sel!(findWithUrl:reply:), &*NSString::from_str(url), reply) }
    }

    fn mark_applied(&self, key: &str, reply: Box<dyn FnOnce(Option<String>) + Send>) {
        let reply = once(reply);
        let block = RcBlock::with_encoding::<_, _, _, TextEncoding>(move |error: *mut NSString| {
            if let Some(reply) = reply() {
                reply(text(error));
            }
        });
        unsafe {
            self.send(
                sel!(markAppliedWithKey:reply:),
                &*NSString::from_str(key),
                &*block,
            )
        }
    }

    fn ingest(&self, payload: &[u8], reply: AgentDataReply) {
        unsafe {
            self.send_for_data(
                sel!(ingestWithPayload:reply:),
                &*NSData::with_bytes(payload),
                reply,
            )
        }
    }

    fn similar(&self, request: &[u8], reply: AgentDataReply) {
        unsafe {
            self.send_for_data(
                sel!(similarWithRequest:reply:),
                &*NSData::with_bytes(request),
                reply,
            )
        }
    }

    fn contacts(&self, request: &[u8], reply: AgentDataReply) {
        unsafe {
            self.send_for_data(
                sel!(contactsWithRequest:reply:),
                &*NSData::with_bytes(request),
                reply,
            )
        }
    }

    fn export_diagnostic_bundle(&self, payload: &[u8], reply: AgentDataReply) {
        let selector = sel!(exportDiagnosticBundleWithPayload:reply:);
        unsafe { self.send_for_data(selector, &*NSData::with_bytes(payload), reply) }
    }

    fn identity(&self, reply: Box<dyn FnOnce(String) + Send>) {
        type Send = unsafe extern "C-unwind" fn(*const AnyObject, Sel, *const TextBlock);
        let reply = once(reply);
        let block = RcBlock::with_encoding::<_, _, _, TextEncoding>(move |path: *mut NSString| {
            if let Some(reply) = reply() {
                reply(text(path).unwrap_or_default());
            }
        });
        // SAFETY: as above; XPC copies the block.
        unsafe {
            let send =
                std::mem::transmute::<unsafe extern "C-unwind" fn(), Send>(ffi::objc_msgSend);
            send(Retained::as_ptr(&self.0), sel!(identityWithReply:), &*block);
        }
    }
}

#[cfg(test)]
mod tests;
