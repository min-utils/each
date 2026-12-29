mod process;
mod signal;
mod tty;

use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use colored::Colorize;

use crate::cli::{Opts, ShellMode};
use crate::input::Item;
use crate::render::{CompiledTemplate, RenderContext};

use self::process::{run_child, template_needs_shell, ChildError, ProcessTracker};
use self::signal::{interrupted_exit_code, is_interrupted, with_signal_monitor};
use self::tty::{confirm, Confirm};

const STREAM_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Receives the next streamed item, waking periodically so callers can react
/// to interrupts or fail-fast aborts even while stdin is blocked.
fn recv_stream_item(
    rx: &mpsc::Receiver<io::Result<String>>,
    aborted: Option<&AtomicBool>,
) -> Option<io::Result<String>> {
    loop {
        if is_interrupted() || aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return None;
        }
        match rx.recv_timeout(STREAM_POLL_INTERVAL) {
            Ok(item) => return Some(item),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

enum StreamStep {
    Item(Item),
    Done,
    Error(io::Error),
}

fn next_stream_item(
    rx: &mpsc::Receiver<io::Result<String>>,
    next_number: &mut usize,
    aborted: Option<&AtomicBool>,
) -> StreamStep {
    if is_interrupted() || aborted.is_some_and(|a| a.load(Ordering::SeqCst)) {
        return StreamStep::Done;
    }
    let Some(value) = recv_stream_item(rx, aborted) else {
        return StreamStep::Done;
    };
    match value {
        Ok(v) => {
            let item = Item::new(v, *next_number);
            *next_number += 1;
            StreamStep::Item(item)
        }
        Err(e) => StreamStep::Error(e),
    }
}

struct Progress {
    done: AtomicUsize,
    failed: AtomicUsize,
    total: Option<usize>,
    enabled: bool,
}

impl Progress {
    fn new(enabled: bool, total: Option<usize>) -> Self {
        Self {
            done: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
            total,
            enabled,
        }
    }

    fn record(&self, ok: bool) {
        if !self.enabled {
            return;
        }
        let done = self.done.fetch_add(1, Ordering::SeqCst) + 1;
        let failed = if ok {
            self.failed.load(Ordering::SeqCst)
        } else {
            self.failed.fetch_add(1, Ordering::SeqCst) + 1
        };
        let stderr = io::stderr();
        let mut lock = stderr.lock();
        let suffix = if failed > 0 {
            format!(" ({failed} failed)")
        } else {
            String::new()
        };
        let _ = match self.total {
            Some(total) => write!(lock, "\r[{done}/{total}]{suffix}"),
            None => write!(lock, "\r[{done}]{suffix}"),
        };
        let _ = lock.flush();
    }

    fn finish(&self) {
        if !self.enabled {
            return;
        }
        if self.done.load(Ordering::SeqCst) > 0 {
            let stderr = io::stderr();
            let mut lock = stderr.lock();
            let _ = writeln!(lock);
            let _ = lock.flush();
        }
    }
}

fn log_cmd(prefix: &str, cmd: &str) {
    eprintln!(
        "{} {}",
        format!("[{prefix}]").dimmed(),
        format!("$ {cmd}").yellow()
    );
}

/// Prints a `--print` command to stdout, treating a closed downstream pipe as
/// a clean end of output instead of panicking.
fn print_command(cmd: &str) -> StepOutcome {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    match writeln!(lock, "{}", cmd.cyan()) {
        Ok(()) => StepOutcome::Ok,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => StepOutcome::Exit(0),
        Err(e) => {
            eprintln!("{}", format!("each: failed to write stdout: {e}").red());
            StepOutcome::Exit(1)
        }
    }
}

enum StepOutcome {
    Ok,
    Failed(i32),
    FailFast(i32),
    Skipped,
    Exit(i32),
}

fn record_step(outcome: StepOutcome, first_error: &mut Option<i32>) -> Option<i32> {
    match outcome {
        StepOutcome::Ok | StepOutcome::Skipped => None,
        StepOutcome::Failed(code) => {
            if first_error.is_none() {
                *first_error = Some(code);
            }
            None
        }
        StepOutcome::FailFast(code) | StepOutcome::Exit(code) => Some(code),
    }
}

fn resolve_use_shell(opts: &Opts) -> bool {
    match opts.shell_mode() {
        ShellMode::Shell => true,
        ShellMode::NoShell => false,
        ShellMode::Auto => template_needs_shell(&opts.command_string()),
    }
}

fn execute_command(
    cmd: &str,
    log_label: &str,
    fail_label: &str,
    opts: &Opts,
    tracker: &ProcessTracker,
    use_shell: bool,
) -> StepOutcome {
    if is_interrupted() {
        return StepOutcome::Exit(interrupted_exit_code());
    }
    if opts.print {
        return print_command(cmd);
    }
    if opts.accept {
        match confirm(cmd) {
            Confirm::Yes => {}
            Confirm::No => {
                return if opts.fail_fast {
                    StepOutcome::Exit(1)
                } else {
                    StepOutcome::Skipped
                };
            }
            Confirm::Abort => return StepOutcome::Exit(interrupted_exit_code()),
        }
    }
    if !opts.quiet && !opts.progress {
        log_cmd(log_label, cmd);
    }
    let code = match run_child(cmd, fail_label, 0, tracker, None, use_shell) {
        Ok(c) => c,
        Err(ChildError::Failed(c)) => c,
        Err(ChildError::Aborted) => interrupted_exit_code(),
    };
    if is_interrupted() {
        return StepOutcome::Exit(interrupted_exit_code());
    }
    if code == 0 {
        StepOutcome::Ok
    } else if opts.fail_fast {
        StepOutcome::FailFast(code)
    } else {
        StepOutcome::Failed(code)
    }
}

pub fn run_sequential(items: &[Item], opts: &Opts, template: &CompiledTemplate) -> i32 {
    let ctx = RenderContext::new(items.len());
    let use_shell = resolve_use_shell(opts);
    let progress = Progress::new(opts.progress, Some(items.len()));
    let code = with_signal_monitor(1, |tracker| {
        let mut first_error: Option<i32> = None;
        for item in items {
            if is_interrupted() {
                return interrupted_exit_code();
            }
            let cmd = template.render_command(item, &ctx);
            let log_label = item.number.to_string();
            let fail_label = format!("item #{}", item.number);
            let outcome = execute_command(&cmd, &log_label, &fail_label, opts, tracker, use_shell);
            if matches!(
                outcome,
                StepOutcome::Ok | StepOutcome::Failed(_) | StepOutcome::FailFast(_)
            ) {
                progress.record(matches!(outcome, StepOutcome::Ok));
            }
            if let Some(code) = record_step(outcome, &mut first_error) {
                return code;
            }
        }
        first_error.unwrap_or(0)
    });
    progress.finish();
    code
}

pub fn run_sequential_stream(
    opts: &Opts,
    template: &CompiledTemplate,
    values: mpsc::Receiver<io::Result<String>>,
) -> i32 {
    // Pad placeholders are guaranteed absent by the caller, so the total count
    // is irrelevant while streaming.
    let ctx = RenderContext::new(1);
    let use_shell = resolve_use_shell(opts);
    let progress = Progress::new(opts.progress, None);
    let code = with_signal_monitor(1, |tracker| {
        let mut first_error: Option<i32> = None;
        let mut next_number = 1usize;
        loop {
            let item = match next_stream_item(&values, &mut next_number, None) {
                StreamStep::Item(item) => item,
                StreamStep::Done => {
                    if is_interrupted() {
                        return interrupted_exit_code();
                    }
                    break;
                }
                StreamStep::Error(e) => {
                    eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                    return 1;
                }
            };
            let cmd = template.render_command(&item, &ctx);
            let log_label = item.number.to_string();
            let fail_label = format!("item #{}", item.number);
            let outcome = execute_command(&cmd, &log_label, &fail_label, opts, tracker, use_shell);
            if matches!(
                outcome,
                StepOutcome::Ok | StepOutcome::Failed(_) | StepOutcome::FailFast(_)
            ) {
                progress.record(matches!(outcome, StepOutcome::Ok));
            }
            if let Some(code) = record_step(outcome, &mut first_error) {
                return code;
            }
        }
        first_error.unwrap_or(0)
    });
    progress.finish();
    code
}

pub fn run_batch(
    items: &[Item],
    opts: &Opts,
    template: &CompiledTemplate,
    batch_limit: Option<NonZeroUsize>,
) -> i32 {
    if items.is_empty() {
        return 0;
    }
    let batch_size = batch_limit.map_or(items.len(), NonZeroUsize::get);
    let total_batches = items.len().div_ceil(batch_size);
    let ctx = RenderContext::new(items.len());
    let use_shell = resolve_use_shell(opts);
    let progress = Progress::new(opts.progress, Some(total_batches));
    let code = with_signal_monitor(1, |tracker| {
        let mut first_error: Option<i32> = None;
        for (chunk_idx, chunk) in items.chunks(batch_size).enumerate() {
            if is_interrupted() {
                return interrupted_exit_code();
            }
            let start = chunk_idx * batch_size + 1;
            let end = start + chunk.len() - 1;
            let cmd = template.render_batch_command(chunk, &ctx);
            let log_label = format!("{start}-{end}");
            let fail_label = format!("items #{start}-{end}");
            let outcome = execute_command(&cmd, &log_label, &fail_label, opts, tracker, use_shell);
            if matches!(
                outcome,
                StepOutcome::Ok | StepOutcome::Failed(_) | StepOutcome::FailFast(_)
            ) {
                progress.record(matches!(outcome, StepOutcome::Ok));
            }
            if let Some(code) = record_step(outcome, &mut first_error) {
                return code;
            }
        }
        first_error.unwrap_or(0)
    });
    progress.finish();
    code
}

struct ParallelState<'a> {
    opts: &'a Opts,
    template: &'a CompiledTemplate,
    ctx: &'a RenderContext,
    tracker: &'a ProcessTracker,
    aborted: &'a AtomicBool,
    errors: &'a Mutex<Vec<(usize, i32)>>,
    progress: &'a Progress,
    use_shell: bool,
}

impl ParallelState<'_> {
    fn run_item(&self, item: &Item, slot: usize) {
        if self.aborted.load(Ordering::SeqCst) || is_interrupted() {
            self.aborted.store(true, Ordering::SeqCst);
            self.tracker.release_slot(slot);
            return;
        }

        let cmd = self.template.render_command(item, self.ctx);
        if !self.opts.quiet && !self.opts.progress {
            log_cmd(&item.number.to_string(), &cmd);
        }

        let fail_label = format!("item #{}", item.number);
        match run_child(
            &cmd,
            &fail_label,
            slot,
            self.tracker,
            Some(self.aborted),
            self.use_shell,
        ) {
            Ok(0) => self.progress.record(true),
            Ok(code) => {
                self.progress.record(false);
                self.record_error(item.number, code);
            }
            Err(ChildError::Aborted) => {}
            Err(ChildError::Failed(code)) => {
                if is_interrupted() {
                    self.aborted.store(true, Ordering::SeqCst);
                } else {
                    self.progress.record(false);
                    self.record_error(item.number, code);
                }
            }
        }
    }

    fn record_error(&self, item_number: usize, code: i32) {
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((item_number, code));
        if self.opts.fail_fast {
            self.aborted.store(true, Ordering::SeqCst);
            self.tracker.kill_all();
        }
    }

    fn abort_on_stream_error(&self, item_number: usize, err: &io::Error) {
        eprintln!("{}", format!("each: failed to read stdin: {err}").red());
        self.errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((item_number, 1));
        self.aborted.store(true, Ordering::SeqCst);
        self.tracker.kill_all();
    }
}

fn final_parallel_code(errors: &Mutex<Vec<(usize, i32)>>) -> i32 {
    let errors = errors.lock().unwrap_or_else(|e| e.into_inner());
    errors
        .iter()
        .min_by_key(|(number, _)| *number)
        .map(|(_, code)| *code)
        .unwrap_or(0)
}

pub fn run_parallel(
    items: &[Item],
    opts: &Opts,
    template: &CompiledTemplate,
    limit: Option<NonZeroUsize>,
) -> i32 {
    let ctx = RenderContext::new(items.len());
    if opts.print {
        return with_signal_monitor(1, |_| {
            for item in items {
                if is_interrupted() {
                    return interrupted_exit_code();
                }
                let cmd = template.render_command(item, &ctx);
                if let StepOutcome::Exit(code) = print_command(&cmd) {
                    return code;
                }
            }
            0
        });
    }

    // Keep the confirmation prompt inside the signal monitor: `confirm` puts the
    // tty in raw mode, so SIGINT/SIGTERM during `--accept` must be handled so
    // termios is restored on drop and the correct interrupted exit code returned.
    with_signal_monitor(items.len(), |tracker| {
        let mut filtered = Vec::with_capacity(items.len());
        if opts.accept {
            for item in items {
                if is_interrupted() {
                    return interrupted_exit_code();
                }
                match confirm(&template.render_command(item, &ctx)) {
                    Confirm::Yes => filtered.push(item.clone()),
                    Confirm::No => {
                        if opts.fail_fast {
                            return 1;
                        }
                    }
                    Confirm::Abort => return interrupted_exit_code(),
                }
            }
        } else {
            filtered.extend_from_slice(items);
        }
        if is_interrupted() {
            return interrupted_exit_code();
        }
        if filtered.is_empty() {
            return 0;
        }

        let max_concurrency = limit
            .map_or(filtered.len(), NonZeroUsize::get)
            .min(filtered.len());

        let next_idx = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        let errors: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());
        let progress = Progress::new(opts.progress, Some(filtered.len()));
        let state = ParallelState {
            opts,
            template,
            ctx: &ctx,
            tracker,
            aborted: &aborted,
            errors: &errors,
            progress: &progress,
            use_shell: resolve_use_shell(opts),
        };
        thread::scope(|s| {
            for _ in 0..max_concurrency {
                let state = &state;
                let next_idx = &next_idx;
                let filtered = &filtered;
                s.spawn(move || {
                    while !state.aborted.load(Ordering::SeqCst) && !is_interrupted() {
                        let i = next_idx.fetch_add(1, Ordering::SeqCst);
                        let Some(item) = filtered.get(i) else { break };
                        state.run_item(item, i);
                    }
                    if is_interrupted() {
                        state.aborted.store(true, Ordering::SeqCst);
                    }
                });
            }
        });
        progress.finish();
        if is_interrupted() {
            interrupted_exit_code()
        } else {
            final_parallel_code(&errors)
        }
    })
}

pub fn run_parallel_stream(
    opts: &Opts,
    template: &CompiledTemplate,
    values: mpsc::Receiver<io::Result<String>>,
    limit: Option<NonZeroUsize>,
) -> i32 {
    let ctx = RenderContext::new(1);
    if opts.print {
        return with_signal_monitor(1, |_| {
            let mut next_number = 1usize;
            loop {
                let item = match next_stream_item(&values, &mut next_number, None) {
                    StreamStep::Item(item) => item,
                    StreamStep::Done => {
                        if is_interrupted() {
                            return interrupted_exit_code();
                        }
                        break;
                    }
                    StreamStep::Error(e) => {
                        eprintln!("{}", format!("each: failed to read stdin: {e}").red());
                        return 1;
                    }
                };
                let cmd = template.render_command(&item, &ctx);
                if let StepOutcome::Exit(code) = print_command(&cmd) {
                    return code;
                }
            }
            0
        });
    }

    with_signal_monitor(limit.map_or(1, NonZeroUsize::get), |tracker| {
        let aborted = AtomicBool::new(false);
        let errors: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());
        let progress = Progress::new(opts.progress, None);
        let state = ParallelState {
            opts,
            template,
            ctx: &ctx,
            tracker,
            aborted: &aborted,
            errors: &errors,
            progress: &progress,
            use_shell: resolve_use_shell(opts),
        };

        if let Some(workers) = limit.map(NonZeroUsize::get) {
            // Reuse a fixed pool of workers fed by a bounded channel so stdin
            // is read with backpressure instead of being buffered in memory.
            thread::scope(|s| {
                let capacity = workers.saturating_mul(2).max(1);
                let (job_tx, job_rx) = mpsc::sync_channel::<Item>(capacity);
                let job_rx = Arc::new(Mutex::new(job_rx));
                for slot in 0..workers {
                    let job_rx = Arc::clone(&job_rx);
                    let state = &state;
                    s.spawn(move || loop {
                        if state.aborted.load(Ordering::SeqCst) || is_interrupted() {
                            break;
                        }
                        let item = {
                            let rx = job_rx.lock().unwrap_or_else(|e| e.into_inner());
                            rx.recv()
                        };
                        let Ok(item) = item else { break };
                        if state.aborted.load(Ordering::SeqCst) || is_interrupted() {
                            break;
                        }
                        state.run_item(&item, slot);
                    });
                }
                // Only workers keep the receiver alive. Once they stop after an
                // abort, a blocked `job_tx.send` wakes with a disconnect error
                // instead of deadlocking against the main thread.
                drop(job_rx);

                let mut next_number = 1usize;
                loop {
                    let item =
                        match next_stream_item(&values, &mut next_number, Some(state.aborted)) {
                            StreamStep::Item(item) => item,
                            StreamStep::Done => {
                                if is_interrupted() {
                                    state.aborted.store(true, Ordering::SeqCst);
                                }
                                break;
                            }
                            StreamStep::Error(e) => {
                                state.abort_on_stream_error(next_number, &e);
                                break;
                            }
                        };
                    if job_tx.send(item).is_err() {
                        break;
                    }
                }
                drop(job_tx);
            });
        } else {
            // Unbounded --parallel preserves the "all items concurrently"
            // contract, so each streamed item gets its own scoped worker.
            thread::scope(|s| {
                let mut next_number = 1usize;
                loop {
                    let item =
                        match next_stream_item(&values, &mut next_number, Some(state.aborted)) {
                            StreamStep::Item(item) => item,
                            StreamStep::Done => {
                                if is_interrupted() {
                                    state.aborted.store(true, Ordering::SeqCst);
                                }
                                break;
                            }
                            StreamStep::Error(e) => {
                                state.abort_on_stream_error(next_number, &e);
                                break;
                            }
                        };
                    let slot = tracker.allocate_slot();
                    let item_number = item.number;
                    let state = &state;
                    if let Err(e) =
                        thread::Builder::new().spawn_scoped(s, move || state.run_item(&item, slot))
                    {
                        tracker.release_slot(slot);
                        eprintln!(
                            "{}",
                            format!("each: failed to spawn worker for item #{item_number}: {e}")
                                .red()
                        );
                        state.record_error(item_number, 1);
                        if opts.fail_fast {
                            break;
                        }
                    }
                }
            });
        }

        progress.finish();

        if is_interrupted() {
            interrupted_exit_code()
        } else {
            final_parallel_code(&errors)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_batch_empty_items_with_batch_zero_returns_0() {
        use clap::Parser;
        let opts = Opts::try_parse_from(["each", "--batch=0", "echo {}"]).unwrap();
        let tpl = CompiledTemplate::compile("echo {}");
        assert_eq!(run_batch(&[], &opts, &tpl, None), 0);
    }
}
