mod common;

use common::{run, run_in, stderr, stdout, TestDir};

#[test]
fn seq_1_order_and_stderr_logging() {
    let dir = TestDir::new("seq1");
    let log = dir.path.join("order.txt");
    let out = run_in(
        Some(&dir.path),
        &["echo {n} >> order.txt"],
        "a\nb\nc\n",
    );
    assert!(out.status.success());
    assert!(stdout(&out).is_empty(), "stdout should stay clean");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "1\n2\n3\n");
    let err = stderr(&out);
    for label in ["[1]", "[2]", "[3]"] {
        assert!(err.contains(label), "missing {label} in stderr: {err}");
    }
}

#[test]
fn seq_2_child_stdin_is_null() {
    let out = run(&["--quiet", "cat # {}"], "a\n");
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());
}

#[test]
fn seq_3_continues_on_error_returns_first_code() {
    let dir = TestDir::new("seq3");
    let out = run_in(
        Some(&dir.path),
        &["--quiet", "touch marker_{n}; exit {}"],
        "2\n3\n",
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(dir.path.join("marker_1").exists());
    assert!(dir.path.join("marker_2").exists());
}

#[test]
fn seq_4_fail_fast_stops_immediately() {
    let dir = TestDir::new("seq4");
    let out = run_in(
        Some(&dir.path),
        &["--quiet", "--fail-fast", "touch marker_{n}; exit {}"],
        "2\n3\n",
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(dir.path.join("marker_1").exists());
    assert!(!dir.path.join("marker_2").exists());
}

#[test]
fn batch_1_default_and_zero_combines_all() {
    let out_default = run(&["--batch", "--print", "echo {stem}"], "a.txt\nb.txt\nc.txt\n");
    assert!(out_default.status.success());
    assert_eq!(stdout(&out_default), "echo a b c\n");

    let out_zero = run(&["--batch=0", "--print", "echo {stem}"], "a.txt\nb.txt\nc.txt\n");
    assert!(out_zero.status.success());
    assert_eq!(stdout(&out_zero), "echo a b c\n");
}

#[test]
fn batch_2_chunk_boundaries() {
    let out = run(&["--batch=2", "--print", "echo {}"], "a\nb\nc\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a' 'b'\necho 'c'\n");

    let out = run(&["--batch=10", "--print", "echo {}"], "a\nb\nc\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 'a' 'b' 'c'\n");
}

#[test]
fn batch_3_in_place_placeholders() {
    let out = run(&["--batch", "--print", "echo {n} -- {stem}"], "a.txt\nb.txt\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "echo 1 2 -- a b\n");
}

#[test]
fn batch_4_today_appears_once() {
    let out = run(
        &["--batch", "--print", "echo {today} {stem}"],
        "a.txt\nb.txt\nc.txt\n",
    );
    assert!(out.status.success());
    let line = stdout(&out);
    let parts: Vec<&str> = line.split_whitespace().collect();
    // ["echo", "YYYY-MM-DD", "a", "b", "c"]
    assert_eq!(parts.len(), 5, "line={line:?}");
    assert_eq!(parts[1].len(), 10);
}

#[test]
fn batch_5_error_and_fail_fast_chunk_label() {
    let dir = TestDir::new("batch5");
    let out = run_in(
        Some(&dir.path),
        &["--batch=2", "--quiet", "--fail-fast", "touch c_{n}; exit 3"],
        "a\nb\nc\n",
    );
    assert_eq!(out.status.code(), Some(3));
    let err = stderr(&out);
    assert!(err.contains("items #1-2"), "stderr={err}");
    assert!(dir.path.join("c_1").exists());
    assert!(!dir.path.join("c_3").exists());
}
