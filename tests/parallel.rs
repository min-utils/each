mod common;

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{binary, pid_alive, run, run_in, stderr, stdout, wait_for_file, wait_with_timeout, TestDir};

#[test]
fn par_1_respects_concurrency_limit() {
    let dir = TestDir::new("par1");
    let script = r#"
mkdir active_{n}
count=$(ls -d active_* 2>/dev/null | wc -l)
echo "$count" >> counts.txt
sleep 0.15
rmdir active_{n}
"#;
    let out = run_in(
        Some(&dir.path),
        &["--parallel=2", "--quiet", script],
        "a\nb\nc\nd\ne\nf\n",
    );
    assert!(out.status.success());
    let counts = std::fs::read_to_string(dir.path.join("counts.txt")).unwrap();
    for line in counts.lines() {
        let n: usize = line.trim().parse().unwrap();
        assert!(n <= 2, "observed concurrency {n} > 2");
    }
}

#[test]
fn par_2_limit_exceeds_item_count() {
    let dir = TestDir::new("par2");
    let out = run_in(
        Some(&dir.path),
        &["--parallel=10", "--quiet", "touch {}"],
        "a\nb\nc\n",
    );
    assert!(out.status.success());
    for name in ["a", "b", "c"] {
        assert!(dir.path.join(name).exists());
    }
}

#[test]
fn par_3_lowest_failing_item_number_wins() {
    let out = run(
        &[
            "--parallel=2",
            "--quiet",
            "if [ {} = 3 ]; then sleep 0.3; exit 3; else exit 4; fi",
        ],
        "3\n4\n",
    );
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn par_4_fail_fast_buffered() {
    let dir = TestDir::new("par4");
    let started = Instant::now();
    let out = run_in(
        Some(&dir.path),
        &[
            "--parallel=2",
            "--quiet",
            "--fail-fast",
            "if [ {npad} = 1 ]; then while [ ! -f ready ]; do sleep 0.01; done; exit 1; else touch ready; sleep 5; touch done; fi",
        ],
        "a\nb\n",
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!dir.path.join("done").exists());
}

#[test]
fn par_5_fail_fast_streaming_bounded() {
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
    assert_eq!(
        status.expect("bounded parallel fail-fast hung").code(),
        Some(1)
    );
}

#[test]
fn par_6_fail_fast_streaming_unbounded() {
    let dir = TestDir::new("par6");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args([
            "--parallel",
            "--quiet",
            "--fail-fast",
            "if [ {} = fail ]; then exit 1; else touch ready; sleep 5; touch done; fi",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"slow\n").unwrap();
    stdin.flush().unwrap();
    wait_for_file(&dir.path.join("ready"), Duration::from_secs(3));
    stdin.write_all(b"fail\n").unwrap();
    stdin.flush().unwrap();

    let status = wait_with_timeout(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(
        status.expect("unbounded parallel fail-fast hung").code(),
        Some(1)
    );
    assert!(!dir.path.join("done").exists());
}

#[test]
fn par_7_parallel_null_and_npad() {
    let dir = TestDir::new("par7");
    let out = run_in(
        Some(&dir.path),
        &["--split=null", "--parallel=2", "--quiet", "touch"],
        "a b\0c\n d\0",
    );
    assert!(out.status.success());
    assert!(dir.path.join("a b").exists());
    assert!(dir.path.join("c\n d").exists());

    let out = run(
        &["--parallel=2", "--print", "echo {npad}:{}"],
        "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n",
    );
    assert!(out.status.success());
    assert!(stdout(&out).contains("echo 01:'1'"));
    assert!(stdout(&out).contains("echo 10:'10'"));
}

#[test]
fn parallel_stream_invalid_utf8_fails_cleanly() {
    let mut child = Command::new(binary())
        .args(["--parallel=2", "--quiet", "echo {}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"ok\n\xff\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        common::stderr(&out).contains("failed to read stdin"),
        "stderr={}",
        common::stderr(&out)
    );
}

#[test]
fn par_8_unbounded_stream_fail_fast_kills_all_49_process_groups() {
    let dir = TestDir::new("par8");
    let mut child = Command::new(binary())
        .current_dir(&dir.path)
        .args([
            "--parallel",
            "--quiet",
            "--fail-fast",
            "if [ {} = fail ]; then exit 1; else sleep 30 & echo $! > gc_{}.pid; wait; fi",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    for i in 1..=49 {
        writeln!(stdin, "{i}").unwrap();
    }
    stdin.flush().unwrap();

    for i in 1..=49 {
        wait_for_file(&dir.path.join(format!("gc_{i}.pid")), Duration::from_secs(5));
    }

    let gc_pids: Vec<i32> = (1..=49)
        .map(|i| {
            std::fs::read_to_string(dir.path.join(format!("gc_{i}.pid")))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        })
        .collect();

    writeln!(stdin, "fail").unwrap();
    stdin.flush().unwrap();

    let status = wait_with_timeout(&mut child, Duration::from_secs(5));
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert_eq!(
        status.expect("unbounded parallel fail-fast hung with 50 items").code(),
        Some(1)
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let survivors: Vec<i32> = gc_pids.iter().copied().filter(|&p| pid_alive(p)).collect();
        if survivors.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "surviving sleep 30 grandchildren after fail-fast: {survivors:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn parallel_progress_prints_counts_without_cmd_logs() {
    let out = run(
        &["--parallel=2", "--progress", "echo {npad}:{}"],
        "a\nb\nc\n",
    );
    assert!(out.status.success());
    let err = stderr(&out);
    assert!(err.contains("[3/3]"), "stderr={err}");
    assert!(!err.contains("[1] $"), "stderr={err}");
}
