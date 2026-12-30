//! What the host asks of the operating system: its two pipes without a buffer in front of them, whether
//! a request is waiting on one, and the system's PDF viewer.

use std::fs::File;
use std::io;

pub use platform::{input_pending, open, pipes};

/// `(stdin, stdout)`. `std::io::stdin()` reads ahead into a buffer, and a request that is already in it
/// would not be seen by `input_pending`.
type Pipes = (File, File);

#[cfg(unix)]
mod platform {
    use std::ffi::{c_int, c_short};
    use std::os::fd::{AsFd, AsRawFd};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    pub fn pipes() -> io::Result<Pipes> {
        let input = io::stdin().as_fd().try_clone_to_owned()?;
        let output = io::stdout().as_fd().try_clone_to_owned()?;
        Ok((input.into(), output.into()))
    }

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: c_short,
        revents: c_short,
    }

    #[cfg(target_os = "linux")]
    type Count = std::ffi::c_ulong;
    #[cfg(not(target_os = "linux"))]
    type Count = std::ffi::c_uint;

    const POLLIN: c_short = 1;

    unsafe extern "C" {
        fn poll(fds: *mut PollFd, count: Count, timeout: c_int) -> c_int;
    }

    /// Whether bytes are waiting on stdin right now (poll with no wait).
    pub fn input_pending() -> bool {
        let mut fd = PollFd {
            fd: io::stdin().as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, borrowed for a call that does not wait.
        unsafe { poll(&mut fd, 1, 0) > 0 }
    }

    /// How long an opener may take to fail. One still running then is showing the file.
    const OPEN_WAIT: Duration = Duration::from_secs(5);

    #[cfg(target_os = "macos")]
    const OPENER: &str = "/usr/bin/open";
    #[cfg(not(target_os = "macos"))]
    const OPENER: &str = "xdg-open";

    /// What a viewer needs to find the desktop session, and nothing else of this process's environment.
    fn session() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
        const NAMES: [&str; 9] = [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "DBUS_SESSION_BUS_ADDRESS",
        ];
        std::env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy();
            NAMES.contains(&&*name) || name.starts_with("XDG_") || name.starts_with("LC_")
        })
    }

    /// Opens a file in the system's viewer. Its output goes nowhere: stdout carries the replies.
    pub fn open(path: &Path) -> bool {
        let mut opener = Command::new(OPENER);
        opener.arg(path).env_clear().envs(session());
        opener
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let Ok(mut child) = opener.spawn() else {
            return false;
        };
        let deadline = Instant::now() + OPEN_WAIT;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => return false,
            }
        }
        std::thread::spawn(move || child.wait());
        true
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use std::path::Path;
    use std::ptr;

    use super::*;

    pub fn pipes() -> io::Result<Pipes> {
        let input = io::stdin().as_handle().try_clone_to_owned()?;
        let output = io::stdout().as_handle().try_clone_to_owned()?;
        Ok((input.into(), output.into()))
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            verb: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }

    /// Whether bytes are waiting on stdin right now.
    pub fn input_pending() -> bool {
        let mut available = 0;
        // SAFETY: no buffer is given, and `available` outlives a call that does not wait.
        let ok = unsafe {
            PeekNamedPipe(
                io::stdin().as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        ok != 0 && available > 0
    }

    /// Opens a file in the system's viewer.
    pub fn open(path: &Path) -> bool {
        const SHOW_NORMAL: i32 = 1;
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
        let (verb, file) = (wide("open".as_ref()), wide(path.as_os_str()));
        // SAFETY: both strings end in NUL and outlive the call. Above 32 is success.
        let code = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                ptr::null(),
                ptr::null(),
                SHOW_NORMAL,
            )
        };
        code > 32
    }
}
