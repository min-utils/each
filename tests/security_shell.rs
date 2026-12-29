mod common;

use common::{run, run_in, stdout, TestDir};

#[test]
fn sec_3_no_injection_via_item_placeholder() {
    let dir = TestDir::new("sec3");
    let payloads = "; touch pwned\n$(touch pwned)\n`touch pwned`\n$HOME\n| touch pwned\n";
    let out = run_in(Some(&dir.path), &["--quiet", "printf '%s\\n' {}"], payloads);
    assert!(out.status.success());
    assert!(!dir.path.join("pwned").exists(), "shell injection executed!");
    assert_eq!(stdout(&out), payloads);
}

#[test]
fn sec_4_no_injection_via_ext_and_filename() {
    let dir = TestDir::new("sec4");
    let out = run_in(
        Some(&dir.path),
        &["--quiet", "printf '%s|%s\\n' {ext} {filename}"],
        "a.txt; touch pwned\n",
    );
    assert!(out.status.success());
    assert!(!dir.path.join("pwned").exists(), "shell injection executed!");
    assert_eq!(stdout(&out), ".txt; touch pwned|a.txt; touch pwned\n");
}

#[test]
fn sec_5_no_injection_via_newline_in_item() {
    let dir = TestDir::new("sec5");
    let out = run_in(
        Some(&dir.path),
        &["--split=null", "--quiet", "printf '%s' {}"],
        "safe\ntouch pwned\0",
    );
    assert!(out.status.success());
    assert!(!dir.path.join("pwned").exists(), "newline injection via null!");

    let out = run_in(
        Some(&dir.path),
        &["--json", "--quiet", "printf '%s' {}"],
        r#"["safe\ntouch pwned"]"#,
    );
    assert!(out.status.success());
    assert!(!dir.path.join("pwned").exists(), "newline injection via json!");
}

#[test]
fn sec_6_raw_placeholder_intentionally_unquoted() {
    let out = run(&["--quiet", "echo {raw}"], "a   b\n");
    assert!(out.status.success());
    assert_eq!(stdout(&out), "a b\n");
}
