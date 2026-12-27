//! The queues between the window and the Go host that runs it (PORTING.md, "Go and Rust in one process").

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Which `vani jobs serve` a client wants: the same three things tell one resident from another in either form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServeKey {
    pub binary: PathBuf,
    /// The child's whole environment; the bridge reads only `VANI_CONFIG` and `VANI_STATE_DIR` from it.
    pub environment: HashMap<String, String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// Serve is gone: nothing was sent.
    Closed,
    /// Serve did not take the line in time; how much of it arrived is unknown.
    TimedOut,
}

/// One running serve, as lines in and lines out. Lines carry no newline.
pub trait ServeTransport: Send + Sync {
    fn send_line(&self, line: &[u8], within: Duration) -> Result<(), SendError>;
    /// The next response line, blocking; `None` once serve has ended or the transport was closed.
    /// Called from one reader thread. A line over `max` bytes ends the transport.
    fn next_line(&self, max: usize) -> Option<Vec<u8>>;
    /// Asks serve to end (end of input), then stops it if it does not within its grace. Idempotent.
    fn close(&self);
}

/// Starts a serve. It must not block on serve's hello.
pub type ServeLauncher = Arc<dyn Fn(&ServeKey) -> io::Result<Arc<dyn ServeTransport>> + Send + Sync>;
