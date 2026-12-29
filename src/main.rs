mod cli;
mod exec;
mod input;
mod render;

use std::io::{self, Read};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use clap::Parser;
use colored::Colorize;

use crate::cli::Opts;
use crate::input::{make_items, parse_stdin, DelimStream};
use crate::render::CompiledTemplate;

struct StreamMode {
    delimiter: u8,
    trim: bool,
    strip_cr: bool,
}

/// Reads delimiter-separated items on a background thread so the command loop
/// can still react to signals or fail-fast aborts while stdin is idle.
fn spawn_delim_stream(mode: StreamMode, keep_empty: bool) -> mpsc::Receiver<io::Result<String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let stdin = io::stdin();
        let values = DelimStream::new(
            stdin.lock(),
            mode.delimiter,
            keep_empty,
            mode.trim,
            mode.strip_cr,
        );
        for value in values {
            if tx.send(value).is_err() {
                break;
            }
        }
    });
    rx
}

fn stream_mode(split: &str) -> Option<StreamMode> {
    let mode = match split {
        "line" => StreamMode {
            delimiter: b'\n',
            trim: true,
            strip_cr: true,
        },
        "tab" => StreamMode {
            delimiter: b'\t',
            trim: false,
            strip_cr: false,
        },
        "backspace" => StreamMode {
            delimiter: 0x08,
            trim: false,
            strip_cr: false,
        },
        "null" => StreamMode {
            delimiter: 0,
            trim: false,
            strip_cr: false,
        },
        "newline" => StreamMode {
            delimiter: b'\n',
            trim: false,
            strip_cr: false,
        },
        "space" => StreamMode {
            delimiter: b' ',
            trim: false,
            strip_cr: false,
        },
        "comma" => StreamMode {
            delimiter: b',',
            trim: false,
            strip_cr: false,
        },
        "colon" => StreamMode {
            delimiter: b':',
            trim: false,
            strip_cr: false,
        },
        "none" | "whitespace" | "blank" => return None,
        other => {
            let bytes = other.as_bytes();
            if bytes.len() == 1 {
                StreamMode {
                    delimiter: bytes[0],
                    trim: false,
                    strip_cr: false,
                }
            } else {
                return None;
            }
        }
    };
    Some(mode)
}

fn exit_code_from_i32(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn main() -> ExitCode {
    let opts = Opts::parse();
    let template = CompiledTemplate::compile(&opts.command_string());

    if !opts.json && !template.needs_pad() {
        if let Some(mode) = stream_mode(&opts.split) {
            let sequential_stream = opts.batch.is_none() && opts.parallel.is_none();
            let parallel_stream = opts.parallel.is_some() && !opts.accept;
            if sequential_stream || parallel_stream {
                let values = spawn_delim_stream(mode, opts.keep_empty);
                let code = if sequential_stream {
                    exec::run_sequential_stream(&opts, &template, values)
                } else {
                    exec::run_parallel_stream(&opts, &template, values)
                };
                return exit_code_from_i32(code);
            }
        }
    }

    let mut stdin_text = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut stdin_text) {
        eprintln!("{}", format!("each: failed to read stdin: {e}").red());
        return ExitCode::from(1);
    }

    let values = match parse_stdin(&stdin_text, opts.json, &opts.split, opts.keep_empty) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{}", e.red());
            return ExitCode::from(1);
        }
    };

    let items = make_items(values);
    if items.is_empty() {
        return ExitCode::SUCCESS;
    }

    let code = if opts.batch.is_some() {
        exec::run_batch(&items, &opts, &template)
    } else if opts.parallel.is_some() {
        exec::run_parallel(&items, &opts, &template)
    } else {
        exec::run_sequential(&items, &opts, &template)
    };

    exit_code_from_i32(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_4_pad_placeholders_require_buffered() {
        for tpl in [
            "echo {npad}",
            "echo {numberpad}",
            "echo {ipad}",
            "echo {indexpad}",
        ] {
            assert!(CompiledTemplate::compile(tpl).needs_pad(), "tpl={tpl}");
        }
    }

    #[test]
    fn stream_5_stream_mode_fallback_for_multibyte_and_special_modes() {
        for mode in ["whitespace", "blank", "none", "::", "—", "🚀"] {
            assert!(stream_mode(mode).is_none(), "mode={mode}");
        }
        for mode in ["line", "tab", "null", "comma", ";"] {
            assert!(stream_mode(mode).is_some(), "mode={mode}");
        }
    }

    #[test]
    fn sig_6_exit_code_from_i32_boundaries() {
        assert_eq!(exit_code_from_i32(0), ExitCode::from(0));
        assert_eq!(exit_code_from_i32(1), ExitCode::from(1));
        assert_eq!(exit_code_from_i32(255), ExitCode::from(255));
        assert_eq!(exit_code_from_i32(-1), ExitCode::from(1));
        assert_eq!(exit_code_from_i32(256), ExitCode::from(1));
    }
}
