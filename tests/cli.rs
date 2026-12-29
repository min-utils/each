use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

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
fn sequential_keeps_last_failure_code_and_fail_fast_stops() {
    let out = run(&["--quiet", "exit {}"], "2\n3\n");
    assert_eq!(out.status.code(), Some(3));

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
