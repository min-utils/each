mod common;

use std::ffi::CString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use common::{binary, run, run_in, stderr, stdout, TestDir};

struct Pty {
    master: RawFd,
    slave_name: String,
}

impl Pty {
    fn open() -> Self {
        let mut master: RawFd = -1;
        let mut slave: RawFd = -1;
        let mut name_buf = [0u8; 256];
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                name_buf.as_mut_ptr() as *mut libc::c_char,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0, "openpty failed");
        unsafe { libc::close(slave) };
        let nul = name_buf.iter().position(|&b| b == 0).unwrap();
        let slave_name = String::from_utf8(name_buf[..nul].to_vec()).unwrap();
        Self { master, slave_name }
    }

    fn write_bytes(&self, bytes: &[u8]) {
        let n = unsafe {
            libc::write(
                self.master,
                bytes.as_ptr() as *const libc::c_void,
                bytes.len(),
            )
        };
        assert_eq!(n as usize, bytes.len());
    }

    fn termios(&self) -> libc::termios {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(self.master, &mut t) }, 0);
        t
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe { libc::close(self.master) };
    }
}

fn spawn_with_ctty(slave_name: &str, cwd: &std::path::Path, args: &[&str], input: &str) -> std::process::Child {
    let slave_c = CString::new(slave_name).unwrap();
    let mut cmd = Command::new(binary());
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let fd = libc::open(slave_c.as_ptr(), libc::O_RDWR);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(fd);
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child
}

#[test]
fn ux_1_print_does_not_execute() {
    let dir = TestDir::new("ux1");
    let out = run_in(Some(&dir.path), &["--print", "touch should_not_exist"], "a\n");
    assert!(out.status.success());
    assert!(!dir.path.join("should_not_exist").exists());
}

#[test]
fn ux_2_print_broken_pipe_clean_exit() {
    let mut child = Command::new(binary())
        .args(["--print", "echo"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        let input = "x\n".repeat(20_000);
        let _ = stdin.write_all(input.as_bytes());
    });

    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "echo 'x'\n");
    drop(reader);

    let status = child.wait().unwrap();
    let _ = writer.join();
    assert!(status.success());
}

#[test]
fn ux_3_print_precedence_and_quiet_errors() {
    for extra in [&[][..], &["--parallel=2"][..], &["--batch"][..]] {
        let mut args = vec!["--print", "--accept"];
        args.extend_from_slice(extra);
        args.push("echo {}");
        let out = run(&args, "a\nb\n");
        assert!(out.status.success());
        assert!(stdout(&out).contains("echo"));
    }

    let out = run(&["--quiet", "exit 7 # {}"], "a\n");
    assert_eq!(out.status.code(), Some(7));
    let err = stderr(&out);
    assert!(!err.contains("[1] $"), "stderr={err}");
    assert!(err.contains("command failed"), "stderr={err}");
}

#[test]
fn ux_4_accept_without_tty() {
    let mut child = Command::new(binary());
    child
        .args(["--accept", "--quiet", "echo {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        child.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut proc = child.spawn().unwrap();
    proc.stdin.take().unwrap().write_all(b"a\n").unwrap();
    let out = proc.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(stderr(&out).contains("cannot open /dev/tty"));

    let mut child_ff = Command::new(binary());
    child_ff
        .args(["--accept", "--fail-fast", "--quiet", "echo {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    unsafe {
        child_ff.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut proc_ff = child_ff.spawn().unwrap();
    proc_ff.stdin.take().unwrap().write_all(b"a\n").unwrap();
    let out_ff = proc_ff.wait_with_output().unwrap();
    assert_eq!(out_ff.status.code(), Some(1));
}

#[test]
fn ux_5_accept_pty_yes_and_enter() {
    let dir = TestDir::new("ux5");
    let pty = Pty::open();
    let before = pty.termios().c_lflag;

    let child = spawn_with_ctty(
        &pty.slave_name,
        &dir.path,
        &["--accept", "--quiet", "touch {}"],
        "first\nsecond\n",
    );
    pty.write_bytes(b"y\n");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(dir.path.join("first").exists());
    assert!(dir.path.join("second").exists());
    assert_eq!(pty.termios().c_lflag, before, "termios was not restored");
}

#[test]
fn ux_6_accept_pty_no_and_ctrl_c() {
    let dir = TestDir::new("ux6");
    let pty = Pty::open();

    let child = spawn_with_ctty(
        &pty.slave_name,
        &dir.path,
        &["--accept", "--quiet", "touch {}"],
        "skip\n",
    );
    pty.write_bytes(b"n");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(!dir.path.join("skip").exists());

    let child_abort = spawn_with_ctty(
        &pty.slave_name,
        &dir.path,
        &["--accept", "--quiet", "touch {}"],
        "abort\n",
    );
    // Wait until each has opened /dev/tty and switched it into raw mode before sending 0x03.
    std::thread::sleep(std::time::Duration::from_millis(100));
    pty.write_bytes(&[0x03]);
    let out_abort = child_abort.wait_with_output().unwrap();
    assert_eq!(out_abort.status.code(), Some(130));
    assert!(!dir.path.join("abort").exists());
}

#[test]
fn ux_7_parallel_accept_pty() {
    let dir = TestDir::new("ux7");
    let pty = Pty::open();

    let child = spawn_with_ctty(
        &pty.slave_name,
        &dir.path,
        &["--parallel=2", "--accept", "--quiet", "touch {}"],
        "yes1\nno2\n",
    );
    pty.write_bytes(b"yn");
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(dir.path.join("yes1").exists());
    assert!(!dir.path.join("no2").exists());
}
