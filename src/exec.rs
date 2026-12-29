use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use colored::Colorize;

use crate::cli::Opts;
use crate::input::Item;
use crate::render::{CompiledTemplate, RenderContext};

const TERMINATE_GRACE: Duration = Duration::from_millis(300);
const STREAM_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Receives the next streamed item, waking periodically so callers can react
/// to interrupts or fail-fast aborts even while stdin is blocked.
fn recv_stream_item(
    rx: &mpsc::Receiver<io::Result<String>>,
    aborted: Option<&AtomicBool>,
) -> Option<io::Result<String>> {
    loop {
        if INTERRUPTED.load(Ordering::SeqCst) || aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return None;
        }
        match rx.recv_timeout(STREAM_POLL_INTERVAL) {
            Ok(item) => return Some(item),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

fn log_cmd(prefix: &str, cmd: &str) {
    eprintln!(
        "{} {}",
        format!("[{prefix}]").dimmed(),
        format!("$ {cmd}").yellow()
    );
}

fn exit_code_from_status(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        code
    } else if let Some(sig) = status.signal() {
        128 + sig
    } else {
        1
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Confirm {
    Yes,
    No,
    Abort,
}

fn parse_confirm_byte(b: u8) -> Confirm {
    match b {
        0x03 => Confirm::Abort,
        b'\n' | b'\r' | b'y' | b'Y' => Confirm::Yes,
        _ => Confirm::No,
    }
}

/// Puts a terminal file descriptor into raw mode and restores the original
/// attributes on drop, including during panics or early returns.
struct TtyRawGuard {
    fd: RawFd,
    original: libc::termios,
}

impl TtyRawGuard {
    fn new(fd: RawFd) -> io::Result<Self> {
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, original })
    }
}

impl Drop for TtyRawGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
        }
    }
}

fn confirm(cmd: &str) -> Confirm {
    eprint!(
        "\n{}\n{} [{}/{}] ",
        format!("$ {cmd}").yellow(),
        "Accept?".bold(),
        "Y".green(),
        "n".red()
    );
    let _ = io::stderr().flush();

    let Ok(tty) = OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        eprintln!("{}", "each: cannot open /dev/tty; skipping command".red());
        return Confirm::No;
    };
    let fd = tty.as_raw_fd();

    let guard = match TtyRawGuard::new(fd) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{}", format!("each: cannot configure terminal: {e}").red());
            return Confirm::No;
        }
    };

    let mut buf = [0u8; 1];
    let ok = loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            break false;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
        if ready == 0 {
            continue;
        }
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break false;
        }
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            break true;
        }
        if n == 0 {
            break false;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            break false;
        }
    };

    drop(guard);
    drop(tty);
    eprintln!();

    if INTERRUPTED.load(Ordering::SeqCst) {
        return Confirm::Abort;
    }
    if !ok {
        return Confirm::No;
    }
    parse_confirm_byte(buf[0])
}

fn shell_command(cmd: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(cmd).stdin(Stdio::null());
    command
}

/// Prints a `--print` command to stdout, treating a closed downstream pipe as
/// a clean end of output instead of panicking.
fn print_command(cmd: &str) -> StepOutcome {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    match writeln!(lock, "{}", cmd.cyan()) {
        Ok(()) => StepOutcome::Ok,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => StepOutcome::Exit(0),
        Err(e) => {
            eprintln!("{}", format!("each: failed to write stdout: {e}").red());
            StepOutcome::Exit(1)
        }
    }
}

enum StepOutcome {
    Ok,
    Failed(i32),
    Skipped,
    Exit(i32),
}

fn execute_command(
    cmd: &str,
    log_label: &str,
    fail_label: &str,
    opts: &Opts,
    pids: &Mutex<Vec<Option<i32>>>,
) -> StepOutcome {
    if INTERRUPTED.load(Ordering::SeqCst) {
        return StepOutcome::Exit(interrupted_exit_code());
    }
    if opts.print {
        return print_command(cmd);
    }
    if opts.accept {
        match confirm(cmd) {
            Confirm::Yes => {}
            Confirm::No => {
                return if opts.fail_fast {
                    StepOutcome::Exit(1)
                } else {
                    StepOutcome::Skipped
                };
            }
            Confirm::Abort => return StepOutcome::Exit(interrupted_exit_code()),
        }
    }
    if !opts.quiet {
        log_cmd(log_label, cmd);
    }
    let code = run_shell(cmd, fail_label, pids);
    if INTERRUPTED.load(Ordering::SeqCst) {
        return StepOutcome::Exit(interrupted_exit_code());
    }
    if code == 0 {
        StepOutcome::Ok
    } else if opts.fail_fast {
        StepOutcome::Exit(code)
    } else {
        StepOutcome::Failed(code)
    }
}

fn register_pid(
    pids: &Mutex<Vec<Option<i32>>>,
    slot: usize,
    pid: i32,
    aborted: Option<&AtomicBool>,
) -> bool {
    let mut list = pids.lock().unwrap();
    let stop =
        INTERRUPTED.load(Ordering::SeqCst) || aborted.is_some_and(|a| a.load(Ordering::SeqCst));
    if stop {
        false
    } else {
        list[slot] = Some(pid);
        if INTERRUPTED.load(Ordering::SeqCst) || aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
            list[slot] = None;
            false
        } else {
            true
        }
    }
}

fn clear_pid(pids: &Mutex<Vec<Option<i32>>>, slot: usize, pid: i32) {
    let mut list = pids.lock().unwrap();
    if list.get(slot).copied().flatten() == Some(pid) {
        list[slot] = None;
    }
}

fn run_shell(cmd: &str, label: &str, pids: &Mutex<Vec<Option<i32>>>) -> i32 {
    let mut command = shell_command(cmd);
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", format!("each: command failed for {label}: {e}").red());
            return 1;
        }
    };
    let pid = match i32::try_from(child.id()) {
        Ok(pid) => pid,
        Err(_) => {
            kill_child_tree(&mut child);
            let _ = child.wait();
            eprintln!("{}", format!("each: invalid pid for {label}").red());
            return 1;
        }
    };
    if !register_pid(pids, 0, pid, None) {
        terminate_pid_group(pid);
        let _ = child.wait();
        return interrupted_exit_code();
    }
    let status = child.wait();
    clear_pid(pids, 0, pid);
    if INTERRUPTED.load(Ordering::SeqCst) {
        return interrupted_exit_code();
    }
    match status {
        Ok(s) => {
            let code = exit_code_from_status(&s);
            if code != 0 {
                eprintln!(
                    "{}",
                    format!("each: command failed for {label} with exit code {code}").red()
                );
            }
            code
        }
        Err(e) => {
            eprintln!("{}", format!("each: command failed for {label}: {e}").red());
            1
        }
    }
}

pub fn run_sequential(items: &[Item], opts: &Opts, template: &CompiledTemplate) -> i32 {
    let ctx = RenderContext::new(items.len());
    with_signal_monitor(1, |pids| {
        let mut first_error: Option<i32> = None;
        for item in items {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return interrupted_exit_code();
            }
            let cmd = template.render_command(item, &ctx);
            let log_label = item.number.to_string();
            let fail_label = format!("item #{}", item.number);
            match execute_command(&cmd, &log_label, &fail_label, opts, pids) {
                StepOutcome::Ok | StepOutcome::Skipped => {}
                StepOutcome::Failed(code) => {
                    if first_error.is_none() {
                        first_error = Some(code);
                    }
                }
                StepOutcome::Exit(code) => return code,
            }
        }
        first_error.unwrap_or(0)
    })
}

pub fn run_sequential_stream(
    opts: &Opts,
    template: &CompiledTemplate,
    values: mpsc::Receiver<io::Result<String>>,
) -> i32 {
    // Pad placeholders are guaranteed absent by the caller, so the total count
    // is irrelevant while streaming.
    let ctx = RenderContext::new(1);
    with_signal_monitor(1, |pids| {
        let mut first_error: Option<i32> = None;
        let mut next_number = 1usize;
        loop {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return interrupted_exit_code();
            }
            let Some(value) = recv_stream_item(&values, None) else {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    return interrupted_exit_code();
                }
                break;
            };
            let value = match value {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                    return 1;
                }
            };
            let item = Item::new(value, next_number);
            next_number += 1;
            let cmd = template.render_command(&item, &ctx);
            let log_label = item.number.to_string();
            let fail_label = format!("item #{}", item.number);
            match execute_command(&cmd, &log_label, &fail_label, opts, pids) {
                StepOutcome::Ok | StepOutcome::Skipped => {}
                StepOutcome::Failed(code) => {
                    if first_error.is_none() {
                        first_error = Some(code);
                    }
                }
                StepOutcome::Exit(code) => return code,
            }
        }
        first_error.unwrap_or(0)
    })
}

pub fn run_batch(items: &[Item], opts: &Opts, template: &CompiledTemplate) -> i32 {
    if items.is_empty() {
        return 0;
    }
    let batch_size = opts.batch.filter(|&n| n > 0).unwrap_or(items.len());
    let ctx = RenderContext::new(items.len());
    with_signal_monitor(1, |pids| {
        let mut first_error: Option<i32> = None;
        for (chunk_idx, chunk) in items.chunks(batch_size).enumerate() {
            if INTERRUPTED.load(Ordering::SeqCst) {
                return interrupted_exit_code();
            }
            let start = chunk_idx * batch_size + 1;
            let end = start + chunk.len() - 1;
            let cmd = template.render_batch_command(chunk, &ctx);
            let log_label = format!("{start}-{end}");
            let fail_label = format!("items #{start}-{end}");
            match execute_command(&cmd, &log_label, &fail_label, opts, pids) {
                StepOutcome::Ok | StepOutcome::Skipped => {}
                StepOutcome::Failed(code) => {
                    if first_error.is_none() {
                        first_error = Some(code);
                    }
                }
                StepOutcome::Exit(code) => return code,
            }
        }
        first_error.unwrap_or(0)
    })
}

fn signal_pid_group(pid: i32, sig: libc::c_int) {
    // Each child is spawned as its own process group (pgid == pid), so signaling
    // the negative pid reaches both `sh` and any descendants it started.
    if pid > 1 {
        let _ = unsafe { libc::kill(-pid, sig) };
    }
}

fn pid_group_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let rc = unsafe { libc::kill(-pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Sends SIGTERM to a process group and escalates to SIGKILL after a short grace
/// period so children can clean up temporary files or locks first.
fn terminate_pid_group(pid: i32) {
    signal_pid_group(pid, libc::SIGTERM);
    let deadline = Instant::now() + TERMINATE_GRACE;
    while Instant::now() < deadline && pid_group_alive(pid) {
        thread::sleep(Duration::from_millis(10));
    }
    signal_pid_group(pid, libc::SIGKILL);
}

fn kill_all(pids: &Mutex<Vec<Option<i32>>>) {
    let snapshot: Vec<i32> = match pids.lock() {
        Ok(list) => list.iter().flatten().copied().collect(),
        Err(_) => return,
    };
    if snapshot.is_empty() {
        return;
    }
    for &pid in &snapshot {
        signal_pid_group(pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + TERMINATE_GRACE;
    while Instant::now() < deadline {
        let still_tracked = match pids.lock() {
            Ok(list) => snapshot
                .iter()
                .any(|&pid| list.contains(&Some(pid)) && pid_group_alive(pid)),
            Err(_) => false,
        };
        if !still_tracked {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let remaining: Vec<i32> = match pids.lock() {
        Ok(list) => snapshot
            .into_iter()
            .filter(|&pid| list.contains(&Some(pid)))
            .collect(),
        Err(_) => return,
    };
    for pid in remaining {
        signal_pid_group(pid, libc::SIGKILL);
    }
}

fn kill_child_tree(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        terminate_pid_group(pid);
    }
    let _ = child.kill();
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPTED_SIGNAL: AtomicI32 = AtomicI32::new(0);
static SIGNAL_PIPE_WRITE: AtomicI32 = AtomicI32::new(-1);

fn interrupted_exit_code() -> i32 {
    let sig = INTERRUPTED_SIGNAL.load(Ordering::SeqCst);
    if sig > 0 {
        128 + sig
    } else {
        130
    }
}

extern "C" fn handle_termination_signal(sig: libc::c_int) {
    INTERRUPTED_SIGNAL.store(sig, Ordering::SeqCst);
    INTERRUPTED.store(true, Ordering::SeqCst);
    let fd = SIGNAL_PIPE_WRITE.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = 1u8;
        let _ = unsafe { libc::write(fd, &byte as *const u8 as *const libc::c_void, 1) };
    }
}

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

fn install_signal_handlers(write_fd: RawFd) -> (libc::sighandler_t, libc::sighandler_t) {
    INTERRUPTED.store(false, Ordering::SeqCst);
    INTERRUPTED_SIGNAL.store(0, Ordering::SeqCst);
    SIGNAL_PIPE_WRITE.store(write_fd, Ordering::SeqCst);
    let handler = handle_termination_signal as *const () as libc::sighandler_t;
    let previous_int = unsafe { libc::signal(libc::SIGINT, handler) };
    let previous_term = unsafe { libc::signal(libc::SIGTERM, handler) };
    (previous_int, previous_term)
}

fn restore_signal_handlers(previous: (libc::sighandler_t, libc::sighandler_t)) {
    SIGNAL_PIPE_WRITE.store(-1, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGINT, previous.0);
        libc::signal(libc::SIGTERM, previous.1);
    }
}

/// Owns the signal pipe and installed handlers, restoring both on drop even if
/// a panic unwinds out of `thread::scope`.
struct SignalGuard {
    read_fd: RawFd,
    write_fd: RawFd,
    previous_handlers: (libc::sighandler_t, libc::sighandler_t),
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

    fn wake_monitor(&self) {
        let wake = 2u8;
        for _ in 0..10_000 {
            let n =
                unsafe { libc::write(self.write_fd, &wake as *const u8 as *const libc::c_void, 1) };
            if n == 1 {
                break;
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::WouldBlock {
                break;
            }
            thread::yield_now();
        }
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

struct WakeOnDrop<'a>(&'a SignalGuard);

impl Drop for WakeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.wake_monitor();
    }
}

fn signal_monitor_loop(read_fd: RawFd, pids: &Mutex<Vec<Option<i32>>>) {
    let mut buf = [0u8; 1];
    loop {
        let n = unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut libc::c_void, 1) };
        if n > 0 {
            if buf[0] == 2 {
                break;
            }
            kill_all(pids);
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

fn with_signal_monitor<F>(pid_slots: usize, f: F) -> i32
where
    F: FnOnce(&Mutex<Vec<Option<i32>>>) -> i32,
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
    let pids: Mutex<Vec<Option<i32>>> = Mutex::new((0..pid_slots.max(1)).map(|_| None).collect());

    let code = thread::scope(|s| {
        let wake_guard = WakeOnDrop(&guard);
        let read_fd = guard.read_fd;
        let pids_ref = &pids;
        let monitor = s.spawn(move || signal_monitor_loop(read_fd, pids_ref));
        let code = f(&pids);
        drop(wake_guard);
        let _ = monitor.join();
        code
    });
    drop(guard);
    code
}

struct ParallelState<'a> {
    opts: &'a Opts,
    template: &'a CompiledTemplate,
    ctx: &'a RenderContext,
    pids: &'a Mutex<Vec<Option<i32>>>,
    aborted: &'a AtomicBool,
    errors: &'a Mutex<Vec<(usize, i32)>>,
}

impl ParallelState<'_> {
    fn run_item(&self, item: &Item, slot: usize) {
        if self.aborted.load(Ordering::SeqCst) || INTERRUPTED.load(Ordering::SeqCst) {
            self.aborted.store(true, Ordering::SeqCst);
            return;
        }

        let cmd = self.template.render_command(item, self.ctx);
        if !self.opts.quiet {
            log_cmd(&item.number.to_string(), &cmd);
        }

        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(&cmd)
            .stdin(Stdio::null())
            .process_group(0);
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!(
                    "{}",
                    format!("each: command failed for item #{}: {e}", item.number).red()
                );
                self.record_error(item.number, 1);
                return;
            }
        };
        let pid = match i32::try_from(child.id()) {
            Ok(pid) => pid,
            Err(_) => {
                kill_child_tree(&mut child);
                let _ = child.wait();
                eprintln!(
                    "{}",
                    format!("each: invalid pid for item #{}", item.number).red()
                );
                self.record_error(item.number, 1);
                return;
            }
        };

        if !register_pid(self.pids, slot, pid, Some(self.aborted)) {
            terminate_pid_group(pid);
            let _ = child.wait();
            return;
        }

        let status = child.wait();
        clear_pid(self.pids, slot, pid);

        if INTERRUPTED.load(Ordering::SeqCst) {
            self.aborted.store(true, Ordering::SeqCst);
            return;
        }
        if self.aborted.load(Ordering::SeqCst) {
            return;
        }

        let code = match status {
            Ok(s) => exit_code_from_status(&s),
            Err(e) => {
                eprintln!(
                    "{}",
                    format!("each: command failed for item #{}: {e}", item.number).red()
                );
                self.record_error(item.number, 1);
                return;
            }
        };

        if code != 0 {
            eprintln!(
                "{}",
                format!(
                    "each: command failed for item #{} with exit code {code}",
                    item.number
                )
                .red()
            );
            self.record_error(item.number, code);
        }
    }

    fn record_error(&self, item_number: usize, code: i32) {
        self.errors.lock().unwrap().push((item_number, code));
        if self.opts.fail_fast {
            self.aborted.store(true, Ordering::SeqCst);
            kill_all(self.pids);
        }
    }
}

fn final_parallel_code(errors: &Mutex<Vec<(usize, i32)>>) -> i32 {
    let errors = errors.lock().unwrap();
    errors
        .iter()
        .min_by_key(|(number, _)| *number)
        .map(|(_, code)| *code)
        .unwrap_or(0)
}

pub fn run_parallel(items: &[Item], opts: &Opts, template: &CompiledTemplate) -> i32 {
    let ctx = RenderContext::new(items.len());
    if opts.print {
        for item in items {
            let cmd = template.render_command(item, &ctx);
            if let StepOutcome::Exit(code) = print_command(&cmd) {
                return code;
            }
        }
        return 0;
    }

    // Keep the confirmation prompt inside the signal monitor: `confirm` puts the
    // tty in raw mode, so SIGINT/SIGTERM during `--accept` must be handled so
    // termios is restored on drop and the correct interrupted exit code returned.
    with_signal_monitor(items.len(), |pids| {
        let mut filtered = Vec::with_capacity(items.len());
        if opts.accept {
            for item in items {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    return interrupted_exit_code();
                }
                match confirm(&template.render_command(item, &ctx)) {
                    Confirm::Yes => filtered.push(item.clone()),
                    Confirm::No => {
                        if opts.fail_fast {
                            return 1;
                        }
                    }
                    Confirm::Abort => return interrupted_exit_code(),
                }
            }
        } else {
            filtered.extend_from_slice(items);
        }
        if INTERRUPTED.load(Ordering::SeqCst) {
            return interrupted_exit_code();
        }
        if filtered.is_empty() {
            return 0;
        }

        let max_concurrency = opts
            .parallel
            .filter(|&n| n > 0)
            .unwrap_or(filtered.len())
            .min(filtered.len());

        let next_idx = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        let errors: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());
        let state = ParallelState {
            opts,
            template,
            ctx: &ctx,
            pids,
            aborted: &aborted,
            errors: &errors,
        };
        thread::scope(|s| {
            for _ in 0..max_concurrency {
                let state = &state;
                let next_idx = &next_idx;
                let filtered = &filtered;
                s.spawn(move || {
                    while !state.aborted.load(Ordering::SeqCst)
                        && !INTERRUPTED.load(Ordering::SeqCst)
                    {
                        let i = next_idx.fetch_add(1, Ordering::SeqCst);
                        let Some(item) = filtered.get(i) else { break };
                        state.run_item(item, i);
                    }
                    if INTERRUPTED.load(Ordering::SeqCst) {
                        state.aborted.store(true, Ordering::SeqCst);
                    }
                });
            }
        });
        if INTERRUPTED.load(Ordering::SeqCst) {
            interrupted_exit_code()
        } else {
            final_parallel_code(&errors)
        }
    })
}

pub fn run_parallel_stream(
    opts: &Opts,
    template: &CompiledTemplate,
    values: mpsc::Receiver<io::Result<String>>,
) -> i32 {
    let ctx = RenderContext::new(1);
    if opts.print {
        return with_signal_monitor(1, |_| {
            let mut next_number = 1usize;
            loop {
                if INTERRUPTED.load(Ordering::SeqCst) {
                    return interrupted_exit_code();
                }
                let Some(value) = recv_stream_item(&values, None) else {
                    if INTERRUPTED.load(Ordering::SeqCst) {
                        return interrupted_exit_code();
                    }
                    break;
                };
                let value = match value {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                        return 1;
                    }
                };
                let item = Item::new(value, next_number);
                next_number += 1;
                let cmd = template.render_command(&item, &ctx);
                if let StepOutcome::Exit(code) = print_command(&cmd) {
                    return code;
                }
            }
            0
        });
    }

    let limit = opts.parallel.filter(|&n| n > 0);
    with_signal_monitor(limit.unwrap_or(1), |pids| {
        let aborted = AtomicBool::new(false);
        let errors: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());
        let state = ParallelState {
            opts,
            template,
            ctx: &ctx,
            pids,
            aborted: &aborted,
            errors: &errors,
        };

        if let Some(workers) = limit {
            // Reuse a fixed pool of workers fed by a bounded channel so stdin
            // is read with backpressure instead of being buffered in memory.
            thread::scope(|s| {
                let capacity = workers.saturating_mul(2).max(1);
                let (job_tx, job_rx) = mpsc::sync_channel::<Item>(capacity);
                let job_rx = Arc::new(Mutex::new(job_rx));
                for slot in 0..workers {
                    let job_rx = Arc::clone(&job_rx);
                    let state = &state;
                    s.spawn(move || loop {
                        if state.aborted.load(Ordering::SeqCst)
                            || INTERRUPTED.load(Ordering::SeqCst)
                        {
                            break;
                        }
                        let item = {
                            let rx = job_rx.lock().unwrap();
                            rx.recv()
                        };
                        let Ok(item) = item else { break };
                        if state.aborted.load(Ordering::SeqCst)
                            || INTERRUPTED.load(Ordering::SeqCst)
                        {
                            break;
                        }
                        state.run_item(&item, slot);
                    });
                }
                // Only workers keep the receiver alive. Once they stop after an
                // abort, a blocked `job_tx.send` wakes with a disconnect error
                // instead of deadlocking against the main thread.
                drop(job_rx);

                let mut next_number = 1usize;
                loop {
                    if state.aborted.load(Ordering::SeqCst) || INTERRUPTED.load(Ordering::SeqCst) {
                        state.aborted.store(true, Ordering::SeqCst);
                        break;
                    }
                    let Some(value) = recv_stream_item(&values, Some(&state.aborted)) else {
                        if state.aborted.load(Ordering::SeqCst)
                            || INTERRUPTED.load(Ordering::SeqCst)
                        {
                            state.aborted.store(true, Ordering::SeqCst);
                        }
                        break;
                    };
                    let value = match value {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                            state.errors.lock().unwrap().push((next_number, 1));
                            state.aborted.store(true, Ordering::SeqCst);
                            kill_all(pids);
                            break;
                        }
                    };
                    let item = Item::new(value, next_number);
                    next_number += 1;
                    if job_tx.send(item).is_err() {
                        break;
                    }
                }
                drop(job_tx);
            });
        } else {
            // Unbounded --parallel preserves the "all items concurrently"
            // contract, so each streamed item gets its own scoped worker.
            thread::scope(|s| {
                let mut next_number = 1usize;
                loop {
                    if state.aborted.load(Ordering::SeqCst) || INTERRUPTED.load(Ordering::SeqCst) {
                        state.aborted.store(true, Ordering::SeqCst);
                        break;
                    }
                    let Some(value) = recv_stream_item(&values, Some(&state.aborted)) else {
                        if state.aborted.load(Ordering::SeqCst)
                            || INTERRUPTED.load(Ordering::SeqCst)
                        {
                            state.aborted.store(true, Ordering::SeqCst);
                        }
                        break;
                    };
                    let value = match value {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                            state.errors.lock().unwrap().push((next_number, 1));
                            state.aborted.store(true, Ordering::SeqCst);
                            kill_all(pids);
                            break;
                        }
                    };
                    let item = Item::new(value, next_number);
                    next_number += 1;
                    let slot = {
                        let mut list = pids.lock().unwrap();
                        if let Some(idx) = list.iter().position(|p| p.is_none()) {
                            idx
                        } else {
                            list.push(None);
                            list.len() - 1
                        }
                    };
                    let item_number = item.number;
                    let state = &state;
                    if let Err(e) =
                        thread::Builder::new().spawn_scoped(s, move || state.run_item(&item, slot))
                    {
                        eprintln!(
                            "{}",
                            format!("each: failed to spawn worker for item #{item_number}: {e}")
                                .red()
                        );
                        state.record_error(item_number, 1);
                        if opts.fail_fast {
                            break;
                        }
                    }
                }
            });
        }

        if INTERRUPTED.load(Ordering::SeqCst) {
            interrupted_exit_code()
        } else {
            final_parallel_code(&errors)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn pid_alive(pid: i32) -> bool {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                return stat.split_whitespace().nth(2) != Some("Z");
            }
        }
        let _ = pid;
        true
    }

    #[test]
    fn kill_all_kills_process_group_descendants() {
        let pidfile = std::env::temp_dir().join(format!(
            "each-kill-all-{}-{}.pid",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg("sleep 30 & echo $! > \"$1\"; wait")
            .arg("sh")
            .arg(&pidfile)
            .process_group(0);
        let mut child = command.spawn().unwrap();
        let child_pid = i32::try_from(child.id()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let grandchild_pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pidfile) {
                if let Ok(pid) = text.trim().parse::<i32>() {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "grandchild did not start");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(pid_alive(grandchild_pid));

        let pids = Mutex::new(vec![Some(child_pid)]);
        kill_all(&pids);

        let deadline = Instant::now() + Duration::from_secs(5);
        while pid_alive(grandchild_pid) {
            assert!(
                Instant::now() < deadline,
                "grandchild process {grandchild_pid} survived kill_all"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = child.wait();
        let _ = std::fs::remove_file(&pidfile);
    }

    #[test]
    fn ux_5_parse_confirm_byte() {
        assert_eq!(parse_confirm_byte(b'y'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'Y'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'\n'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'\r'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'n'), Confirm::No);
        assert_eq!(parse_confirm_byte(b'N'), Confirm::No);
        assert_eq!(parse_confirm_byte(b'x'), Confirm::No);
        assert_eq!(parse_confirm_byte(b' '), Confirm::No);
        assert_eq!(parse_confirm_byte(0x03), Confirm::Abort);
    }

    #[test]
    fn run_batch_empty_items_with_batch_zero_returns_0() {
        use clap::Parser;
        let opts = Opts::try_parse_from(["each", "--batch=0", "echo {}"]).unwrap();
        let tpl = CompiledTemplate::compile("echo {}");
        assert_eq!(run_batch(&[], &opts, &tpl), 0);
    }
}
