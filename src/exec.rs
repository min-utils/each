use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use colored::Colorize;

use crate::cli::Opts;
use crate::input::Item;
use crate::render::{render_batch_command, render_command};

fn log_cmd(prefix: &str, cmd: &str) {
    eprintln!("{} {}", format!("[{prefix}]").dimmed(), format!("$ {cmd}").yellow());
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const STTY_DEVICE_FLAG: &str = "-f";
#[cfg(not(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
const STTY_DEVICE_FLAG: &str = "-F";

enum Confirm {
    Yes,
    No,
    Abort,
}

fn tty_save() -> Option<String> {
    let out = Command::new("stty")
        .args([STTY_DEVICE_FLAG, "/dev/tty", "-g"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn tty_restore(state: &Option<String>) {
    if let Some(s) = state {
        let _ = Command::new("stty")
            .args([STTY_DEVICE_FLAG, "/dev/tty", s])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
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

    let Ok(mut tty) = OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        eprintln!("{}", "each: cannot open /dev/tty; skipping command".red());
        return Confirm::No;
    };

    let saved = tty_save();
    let _ = Command::new("stty")
        .args([STTY_DEVICE_FLAG, "/dev/tty", "raw", "-echo"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let mut buf = [0u8; 1];
    let ok = tty.read_exact(&mut buf).is_ok();
    tty_restore(&saved);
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

fn run_shell(cmd: &str, label: &str) -> i32 {
    match Command::new("sh").arg("-c").arg(cmd).status() {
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

pub fn run_sequential(items: &[Item], opts: &Opts, template: &str) -> i32 {
    let mut final_code = 0;
    for item in items {
        let cmd = render_command(template, item, items.len());
        if opts.print {
            println!("{}", cmd.cyan());
            continue;
        }
        if opts.accept {
            match confirm(&cmd) {
                Confirm::Yes => {}
                Confirm::No => {
                    if opts.fail_fast {
                        return 1;
                    }
                    continue;
                }
                Confirm::Abort => return 130,
            }
        }
        if !opts.quiet {
            log_cmd(&item.number.to_string(), &cmd);
        }
        let code = run_shell(&cmd, &format!("item #{}", item.number));
        if code != 0 {
            final_code = code;
            if opts.fail_fast {
                return code;
            }
        }
    }
    final_code
}

pub fn run_batch(items: &[Item], opts: &Opts, template: &str) -> i32 {
    let batch_size = opts.batch.filter(|&n| n > 0).unwrap_or(items.len());
    let mut final_code = 0;

    for (chunk_idx, chunk) in items.chunks(batch_size).enumerate() {
        let start = chunk_idx * batch_size + 1;
        let end = start + chunk.len() - 1;
        let cmd = render_batch_command(template, chunk, items.len());
        if opts.print {
            println!("{}", cmd.cyan());
            continue;
        }
        if opts.accept {
            match confirm(&cmd) {
                Confirm::Yes => {}
                Confirm::No => {
                    if opts.fail_fast {
                        return 1;
                    }
                    continue;
                }
                Confirm::Abort => return 130,
            }
        }
        if !opts.quiet {
            log_cmd(&format!("{start}-{end}"), &cmd);
        }
        let code = run_shell(&cmd, &format!("items #{start}-{end}"));
        if code != 0 {
            final_code = code;
            if opts.fail_fast {
                return code;
            }
        }
    }
    final_code
}

fn kill_all(children: &Mutex<Vec<Option<Child>>>) {
    if let Ok(mut list) = children.lock() {
        for ch in list.iter_mut().flatten() {
            let _ = ch.kill();
        }
    }
}

pub fn run_parallel(items: &[Item], opts: &Opts, template: &str) -> i32 {
    if opts.print {
        for item in items {
            let cmd = render_command(template, item, items.len());
            println!("{}", cmd.cyan());
        }
        return 0;
    }

    let mut filtered = Vec::with_capacity(items.len());
    if opts.accept {
        for item in items {
            match confirm(&render_command(template, item, items.len())) {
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

    let max_concurrency = opts.parallel.filter(|&n| n > 0).unwrap_or(filtered.len()).min(filtered.len());
    let total = items.len();
    let next_idx = Arc::new(AtomicUsize::new(0));
    let aborted = Arc::new(AtomicBool::new(false));
    let errors: Arc<Mutex<Vec<i32>>> = Arc::new(Mutex::new(Vec::new()));
    let children: Arc<Mutex<Vec<Option<Child>>>> =
        Arc::new(Mutex::new((0..filtered.len()).map(|_| None).collect()));

    thread::scope(|s| {
        for _ in 0..max_concurrency {
            let (next_idx, aborted, errors, children) = (
                Arc::clone(&next_idx),
                Arc::clone(&aborted),
                Arc::clone(&errors),
                Arc::clone(&children),
            );
            let filtered = &filtered;

            s.spawn(move || {
                while !aborted.load(Ordering::SeqCst) {
                    let i = next_idx.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = filtered.get(i) else { break };
                    let cmd = render_command(template, item, total);

                    if !opts.quiet {
                        log_cmd(&item.number.to_string(), &cmd);
                    }

                    let mut child = match Command::new("sh").arg("-c").arg(&cmd).spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("{}", format!("each: command failed for item #{}: {e}", item.number).red());
                            errors.lock().unwrap().push(1);
                            if opts.fail_fast {
                                aborted.store(true, Ordering::SeqCst);
                                kill_all(&children);
                            }
                            continue;
                        }
                    };
                    {
                        let mut list = children.lock().unwrap();
                        if aborted.load(Ordering::SeqCst) {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        list[i] = Some(child);
                    }

                    let code = loop {
                        let status = children.lock().unwrap()[i].as_mut().map(Child::try_wait);
                        match status {
                            Some(Ok(Some(s))) => break s.code().unwrap_or(1),
                            Some(Ok(None)) => thread::sleep(Duration::from_millis(10)),
                            _ => break 1,
                        }
                    };
                    children.lock().unwrap()[i] = None;

                    if code != 0 {
                        eprintln!(
                            "{}",
                            format!("each: command failed for item #{} with exit code {code}", item.number).red()
                        );
                        errors.lock().unwrap().push(code);
                        if opts.fail_fast {
                            aborted.store(true, Ordering::SeqCst);
                            kill_all(&children);
                        }
                    }
                }
            });
        }
    });

    let code = errors.lock().unwrap().first().copied().unwrap_or(0);
    code
}
