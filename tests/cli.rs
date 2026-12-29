use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_each")
}

fn run_in(cwd: Option<&PathBuf>, args: &[&str], input: &str) -> Output {
    let mut cmd = Command::new(binary());
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().expect("spawn each");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn run(args: &[&str], input: &str) -> Output {
    run_in(None, args, input)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "each-test-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn print_appends_quoted_item_when_no_placeholder() {
    let out = run(&["--print", "echo"], "a\nb c\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a'\necho 'b c'\n");
}

#[test]
fn print_renders_placeholders() {
    let out = run(&["--print", "mv {} {stem}{ext}"], "dir/My File.txt\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "mv 'dir/My File.txt' 'My File'.txt\n");
}

#[test]
fn json_input_stringifies_objects() {
    let out = run(&["--json", "--print", "echo"], "[\"x\", 42, {\"a\":1}]");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'x'\necho '42'\necho '{\"a\":1}'\n");
}

#[test]
fn batch_splits_items_into_chunks() {
    let out = run(&["--batch=2", "--print", "echo {}"], "a\nb\nc\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a' 'b'\necho 'c'\n");
}

#[test]
fn batch_without_value_runs_all_items_once() {
    let out = run(&["--batch", "--print", "echo {stem}"], "a.txt\nb.txt\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo a b\n");
}

#[test]
fn sequential_returns_first_failure_code_and_fail_fast_stops() {
    let out = run(&["--quiet", "exit {}"], "2\n3\n");
    assert_eq!(out.status.code(), Some(2));

    let out = run(&["--quiet", "--fail-fast", "exit {}"], "2\n3\n");
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn streaming_line_mode_works_without_padding_placeholders() {
    let out = run(&["--print", "echo {} {n} {i}"], "a\nb\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a' 1 0\necho 'b' 2 1\n");
}

#[test]
fn streaming_line_mode_processes_large_input() {
    let input: String = (1..=5000).map(|i| format!("item{i}\n")).collect();
    let out = run(&["--print", "echo {}"], &input);
    assert!(out.status.success());
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5000);
    assert_eq!(lines[0], "echo 'item1'");
    assert_eq!(lines[4999], "echo 'item5000'");
}

#[test]
fn sequential_prints_items_before_stdin_eof() {
    let mut child = Command::new(binary())
        .args(["--print", "echo"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"first\n").unwrap();
    stdin.flush().unwrap();

    let stdout_pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout_pipe);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        tx.send(first).unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        rest
    });

    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first line should be printed before stdin reaches EOF");
    assert_eq!(first, "echo 'first'\n");

    stdin.write_all(b"second\n").unwrap();
    drop(stdin);
    let rest = reader.join().unwrap();
    assert_eq!(rest, "echo 'second'\n");
    assert!(child.wait().unwrap().success());
}

#[test]
fn keep_empty_line_mode_normalizes_crlf() {
    let out = run(&["--keep-empty", "--print", "echo {}"], "a\r\n\r\nb\r\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a'\necho ''\necho 'b'\necho ''\n");
}

#[test]
fn basename_placeholder_handles_trailing_slash() {
    let out = run(&["--print", "echo {kebab}"], "dir/My File/\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo dir/my-file\n");
}

#[test]
fn parallel_runs_all_items() {
    let dir = temp_dir("parallel");
    let out = run_in(
        Some(&dir),
        &["--parallel=2", "--quiet", "touch"],
        "a\nb\nc\n",
    );
    assert!(out.status.success());
    for name in ["a", "b", "c"] {
        assert!(dir.join(name).exists(), "missing {name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parallel_reports_first_failure() {
    let out = run(&["--parallel=2", "--quiet", "exit {}"], "3\n0\n");
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn parallel_and_sequential_use_lowest_failing_item_number() {
    let sequential = run(&["--quiet", "exit {}"], "4\n3\n");
    assert_eq!(sequential.status.code(), Some(4));

    // Item 2 fails first, but item 1 has the smallest item number and must win.
    let parallel = run(
        &[
            "--parallel=2",
            "--quiet",
            "if [ {} = 3 ]; then sleep 0.5; exit 3; else exit 4; fi",
        ],
        "3\n4\n",
    );
    assert_eq!(parallel.status.code(), Some(3));
}

#[test]
fn print_exits_cleanly_on_broken_pipe() {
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

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "echo 'x'\n");
    drop(reader);

    let status = child.wait().unwrap();
    let _ = writer.join();
    assert!(status.success(), "expected clean exit, got {status:?}");
}

#[test]
fn parallel_fail_fast_kills_running_jobs() {
    let dir = temp_dir("parallel-fail-fast");
    let started = Instant::now();
    let out = run_in(
        Some(&dir),
        &[
            "--parallel=2",
            "--quiet",
            "--fail-fast",
            "if [ {} = fail ]; then exit 1; else sleep 5; touch marker; fi",
        ],
        "fail\nx\n",
    );
    assert!(!out.status.success());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "fail-fast waited for sibling job: {:?}",
        started.elapsed()
    );
    assert!(
        !dir.join("marker").exists(),
        "sibling job ran to completion"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn split_null_streams_names_with_spaces_and_newlines() {
    let out = run(
        &["--split=null", "--print", "echo {}"],
        "a b\0line1\nline2\0",
    );
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a b'\necho 'line1\nline2'\n");
}

#[test]
fn parallel_split_null_streams_items() {
    let dir = temp_dir("parallel-null");
    let out = run_in(
        Some(&dir),
        &["--split=null", "--parallel=2", "--quiet", "touch"],
        "a b\0c\0",
    );
    assert!(out.status.success());
    assert!(dir.join("a b").exists());
    assert!(dir.join("c").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parallel_stream_worker_pool_handles_many_items() {
    let input = "0\n".repeat(50);
    let out = run(&["--parallel=3", "--quiet", "exit {}"], &input);
    assert!(out.status.success());
}

#[test]
fn multi_arg_quoting_keeps_literal_affixes() {
    let out = run(&["--print", "mv", "{}", "prefix {stem}.md"], "a.txt\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "mv 'a.txt' 'prefix 'a.md\n");
}

#[test]
fn json_edge_cases() {
    let out = run(&["--json", "--print", "echo {}"], r#"["a","","b"]"#);
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a'\necho 'b'\n");

    let out = run(
        &["--json", "--keep-empty", "--print", "echo {}"],
        r#"["a","","b"]"#,
    );
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a'\necho ''\necho 'b'\n");

    let out = run(&["--json", "--print", "echo {}"], "not json");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Invalid JSON"));

    let out = run(&["--json", "--print", "echo {}"], r#"{"a":1}"#);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("must be an array"));

    let out = run(&["--json", "--split=line", "--print", "echo {}"], "[]");
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn sigint_escalates_to_sigkill_after_grace_period() {
    let dir = temp_dir("sigint-escalate");
    let mut child = Command::new(binary())
        .current_dir(&dir)
        .args(["--quiet", "trap '' TERM; touch started; sleep 30; : {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"item\n").unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("started").exists() {
        assert!(Instant::now() < deadline, "child command did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130));
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(3),
        "unexpected termination time: {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().unwrap() {
            Some(status) => return Some(status),
            None if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            None => return None,
        }
    }
}

#[test]
fn sigint_exits_while_stdin_stays_open() {
    let mut child = Command::new(binary())
        .args(["--print", "echo"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    let status = wait_with_timeout(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = status.expect("each did not exit on SIGINT while stdin was open");
    assert_eq!(status.code(), Some(130));
}

#[test]
fn parallel_fail_fast_exits_while_stdin_stays_open() {
    let mut child = Command::new(binary())
        .args(["--parallel=2", "--quiet", "--fail-fast", "exit {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"1\n").unwrap();
    stdin.flush().unwrap();
    let status = wait_with_timeout(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = status.expect("each did not exit on fail-fast while stdin was open");
    assert_eq!(status.code(), Some(1));
    drop(stdin);
}

#[test]
fn parallel_stream_fail_fast_with_many_items_does_not_deadlock() {
    let input = "1\n".repeat(100);
    let started = Instant::now();
    let out = run(
        &["--parallel=2", "--quiet", "--fail-fast", "exit {}"],
        &input,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "fail-fast deadlocked: {:?}",
        started.elapsed()
    );
}

#[test]
fn sigterm_returns_143_and_cleans_up_child() {
    let dir = temp_dir("sigterm");
    let mut child = Command::new(binary())
        .current_dir(&dir)
        .args(["--quiet", "touch started; sleep 30; : {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"item\n").unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("started").exists() {
        assert!(Instant::now() < deadline, "child command did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(143));
    assert!(started.elapsed() < Duration::from_secs(3));
    let _ = std::fs::remove_dir_all(&dir);
}
