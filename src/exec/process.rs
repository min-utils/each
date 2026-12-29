use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use colored::Colorize;

use super::signal::{interrupted_exit_code, is_interrupted};

const TERMINATE_GRACE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Empty,
    Reserved,
    Running(i32),
}

pub(crate) struct ProcessTracker {
    pids: Mutex<Vec<Slot>>,
}

impl ProcessTracker {
    pub(crate) fn new(slots: usize) -> Self {
        Self {
            pids: Mutex::new(vec![Slot::Empty; slots.max(1)]),
        }
    }

    pub(crate) fn allocate_slot(&self) -> usize {
        let mut list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = list.iter().position(|&s| s == Slot::Empty) {
            list[idx] = Slot::Reserved;
            idx
        } else {
            list.push(Slot::Reserved);
            list.len() - 1
        }
    }

    pub(crate) fn release_slot(&self, slot: usize) {
        let mut list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = list.get_mut(slot) {
            if *entry == Slot::Reserved {
                *entry = Slot::Empty;
            }
        }
    }

    pub(crate) fn register(&self, slot: usize, pid: i32, aborted: Option<&AtomicBool>) -> bool {
        let mut list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        let stop = is_interrupted() || aborted.is_some_and(|a| a.load(Ordering::SeqCst));
        if stop {
            list[slot] = Slot::Empty;
            false
        } else {
            list[slot] = Slot::Running(pid);
            if is_interrupted() || aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
                list[slot] = Slot::Empty;
                false
            } else {
                true
            }
        }
    }

    pub(crate) fn clear(&self, slot: usize, pid: i32) {
        let mut list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if list.get(slot).copied() == Some(Slot::Running(pid)) {
            list[slot] = Slot::Empty;
        }
    }

    pub(crate) fn kill_all(&self) {
        let snapshot: Vec<i32> = {
            let list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
            list.iter()
                .filter_map(|&s| match s {
                    Slot::Running(pid) => Some(pid),
                    _ => None,
                })
                .collect()
        };
        if snapshot.is_empty() {
            return;
        }
        for &pid in &snapshot {
            signal_pid_group(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + TERMINATE_GRACE;
        while Instant::now() < deadline {
            let still_tracked = {
                let list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
                snapshot
                    .iter()
                    .any(|&pid| list.contains(&Slot::Running(pid)) && pid_group_alive(pid))
            };
            if !still_tracked {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let remaining: Vec<i32> = {
            let list = self.pids.lock().unwrap_or_else(|e| e.into_inner());
            snapshot
                .into_iter()
                .filter(|&pid| list.contains(&Slot::Running(pid)))
                .collect()
        };
        for pid in remaining {
            signal_pid_group(pid, libc::SIGKILL);
        }
    }
}

pub(crate) fn template_needs_shell(template: &str) -> bool {
    const SHELL_META: &[char] = &[
        '|', '&', ';', '<', '>', '$', '`', '*', '?', '[', ']', '(', ')', '~', '\\', '\n',
    ];
    if template.contains(SHELL_META) {
        return true;
    }
    let first = template.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "cd" | "export"
            | "unset"
            | "alias"
            | "eval"
            | "source"
            | "."
            | "printf"
            | "read"
            | "set"
            | "test"
            | "command"
            | "type"
            | "hash"
            | "ulimit"
            | "umask"
            | "exec"
            | "exit"
            | "trap"
            | "wait"
            | "kill"
    )
}

pub(crate) fn shell_command(cmd: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(cmd).stdin(Stdio::null());
    command
}

fn direct_command(cmd: &str) -> Result<Command, String> {
    let args = shlex::split(cmd).ok_or_else(|| "invalid shell quoting in command".to_string())?;
    let (prog, rest) = args
        .split_first()
        .ok_or_else(|| "empty command".to_string())?;
    let mut command = Command::new(prog);
    command.args(rest).stdin(Stdio::null());
    Ok(command)
}

pub(crate) fn exit_code_from_status(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        code
    } else if let Some(sig) = status.signal() {
        128 + sig
    } else {
        1
    }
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
pub(crate) fn terminate_pid_group(pid: i32) {
    signal_pid_group(pid, libc::SIGTERM);
    let deadline = Instant::now() + TERMINATE_GRACE;
    while Instant::now() < deadline && pid_group_alive(pid) {
        thread::sleep(Duration::from_millis(10));
    }
    signal_pid_group(pid, libc::SIGKILL);
}

pub(crate) fn kill_child_tree(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id()) {
        terminate_pid_group(pid);
    }
    let _ = child.kill();
}

pub(crate) enum ChildError {
    Aborted,
    Failed(i32),
}

struct SlotGuard<'a> {
    tracker: &'a ProcessTracker,
    slot: usize,
    pid: Option<i32>,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        match self.pid {
            Some(pid) => self.tracker.clear(self.slot, pid),
            None => self.tracker.release_slot(self.slot),
        }
    }
}

pub(crate) fn run_child(
    cmd: &str,
    label: &str,
    slot: usize,
    tracker: &ProcessTracker,
    aborted: Option<&AtomicBool>,
    use_shell: bool,
) -> Result<i32, ChildError> {
    let mut guard = SlotGuard {
        tracker,
        slot,
        pid: None,
    };
    let mut command = if use_shell {
        shell_command(cmd)
    } else {
        match direct_command(cmd) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{}", format!("each: command failed for {label}: {e}").red());
                return Err(ChildError::Failed(1));
            }
        }
    };
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", format!("each: command failed for {label}: {e}").red());
            let code = if e.kind() == io::ErrorKind::NotFound {
                127
            } else {
                1
            };
            return Err(ChildError::Failed(code));
        }
    };
    let pid = match i32::try_from(child.id()) {
        Ok(pid) => pid,
        Err(_) => {
            kill_child_tree(&mut child);
            let _ = child.wait();
            eprintln!("{}", format!("each: invalid pid for {label}").red());
            return Err(ChildError::Failed(1));
        }
    };
    if !tracker.register(slot, pid, aborted) {
        terminate_pid_group(pid);
        let _ = child.wait();
        return Err(if is_interrupted() {
            ChildError::Failed(interrupted_exit_code())
        } else {
            ChildError::Aborted
        });
    }
    guard.pid = Some(pid);
    let status = child.wait();
    drop(guard);
    if is_interrupted() {
        return Err(ChildError::Failed(interrupted_exit_code()));
    }
    if aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
        return Err(ChildError::Aborted);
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
            Ok(code)
        }
        Err(e) => {
            eprintln!("{}", format!("each: command failed for {label}: {e}").red());
            Err(ChildError::Failed(1))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let tracker = ProcessTracker::new(1);
        tracker.pids.lock().unwrap()[0] = Slot::Running(child_pid);
        tracker.kill_all();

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
    fn allocate_slot_reserves_distinct_slots_before_register() {
        let tracker = ProcessTracker::new(1);
        let s1 = tracker.allocate_slot();
        let s2 = tracker.allocate_slot();
        assert_eq!(s1, 0);
        assert_eq!(s2, 1);
        assert!(tracker.register(s1, 1001, None));
        assert!(tracker.register(s2, 1002, None));
        let list = tracker.pids.lock().unwrap();
        assert_eq!(list[s1], Slot::Running(1001));
        assert_eq!(list[s2], Slot::Running(1002));
    }

    #[test]
    fn release_slot_and_aborted_register_reuse_slot() {
        let tracker = ProcessTracker::new(1);
        let s1 = tracker.allocate_slot();
        tracker.release_slot(s1);
        assert_eq!(tracker.allocate_slot(), 0);
        assert_eq!(tracker.pids.lock().unwrap().len(), 1);

        let aborted = AtomicBool::new(true);
        assert!(!tracker.register(0, 2001, Some(&aborted)));
        assert_eq!(tracker.allocate_slot(), 0);
        assert_eq!(tracker.pids.lock().unwrap().len(), 1);
    }
}
