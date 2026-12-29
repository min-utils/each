use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

use colored::Colorize;

use crate::cli::Opts;
use crate::input::Item;
use crate::render::{render_batch_command, render_command, RenderContext};

fn log_cmd(prefix: &str, cmd: &str) {
    eprintln!("{} {}", format!("[{prefix}]").dimmed(), format!("$ {cmd}").yellow());
}

enum Confirm {
    Yes,
    No,
    Abort,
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
    use std::os::unix::io::AsRawFd;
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

    if !ok {
        return Confirm::No;
    }
    match buf[0] {
        0x03 => Confirm::Abort,
        b'\n' | b'\r' | b'y' | b'Y' => Confirm::Yes,
        _ => Confirm::No,
    }
}

fn shell_command(cmd: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(cmd).stdin(Stdio::null());
    command
}

fn run_shell(cmd: &str, label: &str) -> i32 {
    match shell_command(cmd).status() {
        Ok(s) if s.success() => 0,
        Ok(s) => {
            let code = s.code().unwrap_or(1);
            eprintln!("{}", format!("each: command failed for {label} with exit code {code}").red());
            code
        }
        Err(e) => {
            eprintln!("{}", format!("each: command failed for {label}: {e}").red());
            1
        }
    }
}

enum StepOutcome {
    Ok,
    Failed(i32),
    Skipped,
    Exit(i32),
}

fn execute_command(cmd: &str, log_label: &str, fail_label: &str, opts: &Opts) -> StepOutcome {
    if opts.print {
        println!("{}", cmd.cyan());
        let _ = io::stdout().flush();
        return StepOutcome::Ok;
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
            Confirm::Abort => return StepOutcome::Exit(130),
        }
    }
    if !opts.quiet {
        log_cmd(log_label, cmd);
    }
    let code = run_shell(cmd, fail_label);
    if code == 0 {
        StepOutcome::Ok
    } else if opts.fail_fast {
        StepOutcome::Exit(code)
    } else {
        StepOutcome::Failed(code)
    }
}

pub fn run_sequential(items: &[Item], opts: &Opts, template: &str) -> i32 {
    let ctx = RenderContext::new(items.len());
    let mut final_code = 0;
    for item in items {
        let cmd = render_command(template, item, &ctx);
        let log_label = item.number.to_string();
        let fail_label = format!("item #{}", item.number);
        match execute_command(&cmd, &log_label, &fail_label, opts) {
            StepOutcome::Ok | StepOutcome::Skipped => {}
            StepOutcome::Failed(code) => final_code = code,
            StepOutcome::Exit(code) => return code,
        }
    }
    final_code
}

pub fn run_sequential_stream<I>(opts: &Opts, template: &str, values: I) -> i32
where
    I: Iterator<Item = io::Result<String>>,
{
    // Pad placeholders are guaranteed absent by the caller, so the total count
    // is irrelevant while streaming.
    let ctx = RenderContext::new(1);
    let mut final_code = 0;
    for (idx, value) in values.enumerate() {
        let value = match value {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                return 1;
            }
        };
        let item = Item::new(value, idx + 1);
        let cmd = render_command(template, &item, &ctx);
        let log_label = item.number.to_string();
        let fail_label = format!("item #{}", item.number);
        match execute_command(&cmd, &log_label, &fail_label, opts) {
            StepOutcome::Ok | StepOutcome::Skipped => {}
            StepOutcome::Failed(code) => final_code = code,
            StepOutcome::Exit(code) => return code,
        }
    }
    final_code
}

pub fn run_batch(items: &[Item], opts: &Opts, template: &str) -> i32 {
    let batch_size = opts.batch.filter(|&n| n > 0).unwrap_or(items.len());
    let ctx = RenderContext::new(items.len());
    let mut final_code = 0;

    for (chunk_idx, chunk) in items.chunks(batch_size).enumerate() {
        let start = chunk_idx * batch_size + 1;
        let end = start + chunk.len() - 1;
        let cmd = render_batch_command(template, chunk, &ctx);
        let log_label = format!("{start}-{end}");
        let fail_label = format!("items #{start}-{end}");
        match execute_command(&cmd, &log_label, &fail_label, opts) {
            StepOutcome::Ok | StepOutcome::Skipped => {}
            StepOutcome::Failed(code) => final_code = code,
            StepOutcome::Exit(code) => return code,
        }
    }
    final_code
}

fn kill_pid_group(pid: i32) {
    // Each child is spawned as its own process group (pgid == pid), so signaling
    // the negative pid reaches both `sh` and any descendants it started.
    if pid > 1 {
        let _ = unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
}

fn kill_all(pids: &Mutex<Vec<Option<i32>>>) {
    if let Ok(list) = pids.lock() {
        for &pid in list.iter().flatten() {
            kill_pid_group(pid);
        }
    }
}

fn kill_child_tree(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        kill_pid_group(pid);
    }
    let _ = child.kill();
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_PIPE_WRITE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_termination_signal(_sig: libc::c_int) {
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
        loop {
            let n = unsafe {
                libc::write(
                    self.write_fd,
                    &wake as *const u8 as *const libc::c_void,
                    1,
                )
            };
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

pub fn run_parallel(items: &[Item], opts: &Opts, template: &str) -> i32 {
    let ctx = RenderContext::new(items.len());
    if opts.print {
        for item in items {
            let cmd = render_command(template, item, &ctx);
            println!("{}", cmd.cyan());
        }
        return 0;
    }

    let mut filtered = Vec::with_capacity(items.len());
    if opts.accept {
        for item in items {
            match confirm(&render_command(template, item, &ctx)) {
                Confirm::Yes => filtered.push(item.clone()),
                Confirm::No => {
                    if opts.fail_fast {
                        return 1;
                    }
                }
                Confirm::Abort => return 130,
            }
        }
    } else {
        filtered.extend_from_slice(items);
    }
    if filtered.is_empty() {
        return 0;
    }

    let max_concurrency = opts
        .parallel
        .filter(|&n| n > 0)
        .unwrap_or(filtered.len())
        .min(filtered.len());

    let signal_guard = match SignalGuard::new() {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("{}", format!("each: failed to create signal pipe: {e}").red());
            return 1;
        }
    };

    let next_idx = AtomicUsize::new(0);
    let aborted = AtomicBool::new(false);
    let errors: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    let pids: Mutex<Vec<Option<i32>>> = Mutex::new((0..filtered.len()).map(|_| None).collect());

    thread::scope(|s| {
        let read_fd = signal_guard.read_fd;
        let pids_ref = &pids;
        let monitor = s.spawn(move || signal_monitor_loop(read_fd, pids_ref));
        let mut workers = Vec::new();

        for _ in 0..max_concurrency {
            let next_idx = &next_idx;
            let aborted = &aborted;
            let errors = &errors;
            let pids = &pids;
            let filtered = &filtered;
            let ctx = &ctx;

            workers.push(s.spawn(move || {
                while !aborted.load(Ordering::SeqCst) {
                    if INTERRUPTED.load(Ordering::SeqCst) {
                        aborted.store(true, Ordering::SeqCst);
                        break;
                    }

                    let i = next_idx.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = filtered.get(i) else { break };
                    let cmd = render_command(template, item, ctx);

                    if !opts.quiet {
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
                            errors.lock().unwrap().push(1);
                            if opts.fail_fast {
                                aborted.store(true, Ordering::SeqCst);
                                kill_all(pids);
                            }
                            continue;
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
                            errors.lock().unwrap().push(1);
                            if opts.fail_fast {
                                aborted.store(true, Ordering::SeqCst);
                                kill_all(pids);
                            }
                            continue;
                        }
                    };

                    let registered = {
                        let mut list = pids.lock().unwrap();
                        if aborted.load(Ordering::SeqCst) || INTERRUPTED.load(Ordering::SeqCst) {
                            false
                        } else {
                            list[i] = Some(pid);
                            true
                        }
                    };
                    if !registered {
                        kill_child_tree(&mut child);
                        let _ = child.wait();
                        break;
                    }

                    let status = child.wait();
                    {
                        let mut list = pids.lock().unwrap();
                        if list[i] == Some(pid) {
                            list[i] = None;
                        }
                    }

                    if INTERRUPTED.load(Ordering::SeqCst) {
                        aborted.store(true, Ordering::SeqCst);
                        break;
                    }
                    if aborted.load(Ordering::SeqCst) {
                        break;
                    }

                    let code = match status {
                        Ok(s) => s.code().unwrap_or(1),
                        Err(e) => {
                            eprintln!(
                                "{}",
                                format!(
                                    "each: command failed for item #{}: {e}",
                                    item.number
                                )
                                .red()
                            );
                            errors.lock().unwrap().push(1);
                            if opts.fail_fast {
                                aborted.store(true, Ordering::SeqCst);
                                kill_all(pids);
                            }
                            continue;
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
                        errors.lock().unwrap().push(code);
                        if opts.fail_fast {
                            aborted.store(true, Ordering::SeqCst);
                            kill_all(pids);
                        }
                    }
                }
            }));
        }

        for worker in workers {
            let _ = worker.join();
        }
        signal_guard.wake_monitor();
        let _ = monitor.join();
    });
    drop(signal_guard);

    if INTERRUPTED.load(Ordering::SeqCst) {
        130
    } else {
        errors.lock().unwrap().first().copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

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
}
