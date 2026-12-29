mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{binary, run};

#[test]
fn stream_2_outputs_before_stdin_eof() {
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
        .expect("first line should arrive before stdin EOF");
    assert_eq!(first, "echo 'first'\n");

    stdin.write_all(b"second\n").unwrap();
    drop(stdin);
    let rest = reader.join().unwrap();
    assert_eq!(rest, "echo 'second'\n");
    assert!(child.wait().unwrap().success());
}

#[test]
fn stream_6_parallel_stream_backpressure_no_deadlock() {
    let input = "0\n".repeat(200);
    let started = Instant::now();
    let out = run(&["--parallel=3", "--quiet", "exit {}"], &input);
    assert!(out.status.success());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "parallel stream took too long: {:?}",
        started.elapsed()
    );
}
