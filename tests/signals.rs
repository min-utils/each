mod common;

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{binary, run, wait_for_file, TestDir};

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
    true
}

#[test]
fn sig_1_sigint_and_sigterm_sequential() {
    for (sig, expected_code) in [(libc::SIGINT, 130), (libc::SIGTERM, 143)] {
        let dir = TestDir::new("sig1");
        let mut child = Command::new(binary())
            .current_dir(&dir.path)
            .args(["--quiet", "touch ready_{n}; sleep 30; touch after_{n}"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"a\nb\n")
            .unwrap();
        wait_for_file(&dir.path.join("ready_1"), Duration::from_secs(5));
        unsafe { libc::kill(child.id() as i32, sig) };
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(expected_code));
        assert!(!dir.path.join("ready_2").exists());
        assert!(!dir.path.join("after_1").exists());
    }
}

#[test]
fn sig_2_escalates_sigterm_to_sigkill() {
    let dir = TestDir::new("sig2");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args(["--quiet", "trap '' TERM; touch ready; sleep 30; : {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"item\n").unwrap();
    wait_for_file(&dir.path.join("ready"), Duration::from_secs(5));
    let started = Instant::now();
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(130));
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(3),
        "unexpected escalation time: {elapsed:?}"
    );
}

#[test]
fn sig_3_kills_grandchild_process_group() {
    let dir = TestDir::new("sig3");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args(["--quiet", "sleep 30 & echo $! > gc.pid; wait # {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"item\n").unwrap();
    let pidfile = dir.path.join("gc.pid");
    let deadline = Instant::now() + Duration::from_secs(5);
    let gc_pid: i32 = loop {
        if let Ok(text) = std::fs::read_to_string(&pidfile) {
            if let Ok(pid) = text.trim().parse::<i32>() {
                break pid;
            }
        }
        assert!(Instant::now() < deadline, "grandchild pid not written");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(pid_alive(gc_pid));

    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(143));

    let deadline = Instant::now() + Duration::from_secs(3);
    while pid_alive(gc_pid) {
        assert!(Instant::now() < deadline, "grandchild {gc_pid} survived SIGTERM");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sig_4_parallel_signals_kill_all_groups() {
    let dir = TestDir::new("sig4");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args([
            "--parallel=2",
            "--quiet",
            "sleep 30 & echo $! > gc_{n}.pid; wait",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a\nb\n").unwrap();
    wait_for_file(&dir.path.join("gc_1.pid"), Duration::from_secs(5));
    wait_for_file(&dir.path.join("gc_2.pid"), Duration::from_secs(5));
    let gc1: i32 = std::fs::read_to_string(dir.path.join("gc_1.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let gc2: i32 = std::fs::read_to_string(dir.path.join("gc_2.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().code(), Some(143));
    let deadline = Instant::now() + Duration::from_secs(3);
    while pid_alive(gc1) || pid_alive(gc2) {
        assert!(Instant::now() < deadline, "grandchild survived parallel SIGTERM");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sig_5_child_killed_by_signal_returns_128_plus_sig() {
    let out = run(&["--quiet", "kill -9 $$"], "a\n");
    assert_eq!(out.status.code(), Some(137));
}

#[test]
fn sig_6_missing_command_returns_127() {
    let out = run(&["--quiet", "each_nonexistent_command_xyz"], "a\n");
    assert_eq!(out.status.code(), Some(127));
}

#[test]
fn parallel_print_exits_130_on_sigint_while_stdin_open() {
    let mut child = Command::new(binary())
        .args(["--parallel=2", "--print", "echo"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let status = common::wait_with_timeout(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(
        status.expect("parallel --print did not exit on SIGINT").code(),
        Some(130)
    );
}

#[test]
fn sig_7_signal_storm_shutdown_no_deadlock() {
    let dir = TestDir::new("sig7");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args(["--quiet", "touch ready; sleep 30; : {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"item\n").unwrap();
    wait_for_file(&dir.path.join("ready"), Duration::from_secs(5));

    let started = Instant::now();
    let pid = child.id() as i32;
    for _ in 0..200 {
        unsafe { libc::kill(pid, libc::SIGINT) };
    }

    let status = common::wait_with_timeout(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(
        status.expect("each deadlocked during SIGINT storm").code(),
        Some(130)
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "signal storm shutdown took too long: {:?}",
        started.elapsed()
    );
}
