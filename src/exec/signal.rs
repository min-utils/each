use std::io;
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread;

use colored::Colorize;

use super::process::ProcessTracker;

pub(crate) static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPTED_SIGNAL: AtomicI32 = AtomicI32::new(0);
static SIGNAL_PIPE_WRITE: AtomicI32 = AtomicI32::new(-1);

pub(crate) fn is_interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

pub(crate) fn interrupted_exit_code() -> i32 {
    let sig = INTERRUPTED_SIGNAL.load(Ordering::SeqCst);
    if sig > 0 {
        128 + sig
    } else {
        130
    }
}

extern "C" fn handle_termination_signal(sig: libc::c_int) {
    let saved_errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    INTERRUPTED_SIGNAL.store(sig, Ordering::SeqCst);
    INTERRUPTED.store(true, Ordering::SeqCst);
    let fd = SIGNAL_PIPE_WRITE.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = 1u8;
        let _ = unsafe { libc::write(fd, &byte as *const u8 as *const libc::c_void, 1) };
    }
    set_errno(saved_errno);
}

#[cfg(target_os = "linux")]
fn set_errno(val: libc::c_int) {
    unsafe {
        *libc::__errno_location() = val;
    }
}

#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
fn set_errno(val: libc::c_int) {
    unsafe {
        *libc::__error() = val;
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
fn set_errno(_val: libc::c_int) {}

fn create_signal_pipe() -> io::Result<(RawFd, RawFd)> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
    // The signal handler writes to this end; a non-blocking write guarantees
    // it can never stall inside the handler if many signals arrive at once.
    unsafe {
        let flags = libc::fcntl(fds[1], libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    Ok((fds[0], fds[1]))
}

fn install_signal_handlers(write_fd: RawFd) -> (libc::sigaction, libc::sigaction) {
    INTERRUPTED.store(false, Ordering::SeqCst);
    INTERRUPTED_SIGNAL.store(0, Ordering::SeqCst);
    SIGNAL_PIPE_WRITE.store(write_fd, Ordering::SeqCst);
    let mut act: libc::sigaction = unsafe { std::mem::zeroed() };
    act.sa_sigaction = handle_termination_signal as *const () as libc::sighandler_t;
    act.sa_flags = 0;
    unsafe { libc::sigemptyset(&mut act.sa_mask) };
    let mut previous_int: libc::sigaction = unsafe { std::mem::zeroed() };
    let mut previous_term: libc::sigaction = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigaction(libc::SIGINT, &act, &mut previous_int);
        libc::sigaction(libc::SIGTERM, &act, &mut previous_term);
    }
    (previous_int, previous_term)
}

fn restore_signal_handlers(previous: (libc::sigaction, libc::sigaction)) {
    unsafe {
        libc::sigaction(libc::SIGINT, &previous.0, std::ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &previous.1, std::ptr::null_mut());
    }
    SIGNAL_PIPE_WRITE.store(-1, Ordering::SeqCst);
}

/// Owns the signal pipe and installed handlers, restoring both on drop even if
/// a panic unwinds out of `thread::scope`.
struct SignalGuard {
    read_fd: RawFd,
    write_fd: RawFd,
    previous_handlers: (libc::sigaction, libc::sigaction),
}

impl SignalGuard {
    fn new() -> io::Result<Self> {
        let (read_fd, write_fd) = create_signal_pipe()?;
        let previous_handlers = install_signal_handlers(write_fd);
        Ok(Self {
            read_fd,
            write_fd,
            previous_handlers,
        })
    }

    fn wake_monitor(&self, stop: &AtomicBool) {
        stop.store(true, Ordering::SeqCst);
        let wake = 2u8;
        // If WouldBlock, the pipe already has unread bytes so the monitor will
        // wake up immediately and observe `stop == true`.
        let _ = unsafe { libc::write(self.write_fd, &wake as *const u8 as *const libc::c_void, 1) };
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        restore_signal_handlers(self.previous_handlers);
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

struct WakeOnDrop<'a> {
    guard: &'a SignalGuard,
    stop: &'a AtomicBool,
}

impl Drop for WakeOnDrop<'_> {
    fn drop(&mut self) {
        self.guard.wake_monitor(self.stop);
    }
}

fn signal_monitor_loop(read_fd: RawFd, tracker: &ProcessTracker, stop: &AtomicBool) {
    let mut buf = [0u8; 1];
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let n = unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut libc::c_void, 1) };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if n > 0 {
            if buf[0] == 2 {
                break;
            }
            tracker.kill_all();
        } else if n == 0 {
            break;
        } else {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

pub(crate) fn with_signal_monitor<F>(pid_slots: usize, f: F) -> i32
where
    F: FnOnce(&ProcessTracker) -> i32,
{
    let guard = match SignalGuard::new() {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!(
                "{}",
                format!("each: failed to create signal pipe: {e}").red()
            );
            return 1;
        }
    };
    let tracker = ProcessTracker::new(pid_slots);
    let stop = AtomicBool::new(false);

    let code = thread::scope(|s| {
        let wake_guard = WakeOnDrop {
            guard: &guard,
            stop: &stop,
        };
        let read_fd = guard.read_fd;
        let tracker_ref = &tracker;
        let stop_ref = &stop;
        let monitor = s.spawn(move || signal_monitor_loop(read_fd, tracker_ref, stop_ref));
        let code = f(&tracker);
        drop(wake_guard);
        let _ = monitor.join();
        code
    });
    drop(guard);
    code
}
