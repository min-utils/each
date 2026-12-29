#[cfg(not(unix))]
compile_error!("each currently supports Unix-like platforms only");

mod cli;
mod completions;
mod exec;
mod input;
mod render;

use std::io::{self, Read};
use std::process::ExitCode;

use clap::Parser;
use colored::Colorize;

use crate::cli::{ExecMode, Opts};
use crate::input::{make_items, parse_stdin, spawn_delim_stream, SplitMode};
use crate::render::CompiledTemplate;

fn exit_code_from_i32(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
    if raw_args.get(1).map(String::as_str) == Some("completions") {
        if raw_args.len() == 3 {
            return exit_code_from_i32(completions::print_completions(&raw_args[2]));
        }
        eprintln!("each: usage: each completions <bash|elvish|fish|powershell|zsh>");
        return ExitCode::from(2);
    }
    let opts = Opts::parse();
    let template = CompiledTemplate::compile(&opts.command_string());
    let exec_mode = opts.exec_mode();
    let split_mode = SplitMode::parse(&opts.split);

    if !opts.json && !template.needs_pad() {
        if let Some(config) = split_mode.stream_config() {
            match exec_mode {
                ExecMode::Sequential => {
                    let values = spawn_delim_stream(config, opts.keep_empty);
                    return exit_code_from_i32(exec::run_sequential_stream(&opts, &template, values));
                }
                ExecMode::Parallel(limit) if !opts.accept => {
                    let values = spawn_delim_stream(config, opts.keep_empty);
                    return exit_code_from_i32(exec::run_parallel_stream(
                        &opts, &template, values, limit,
                    ));
                }
                _ => {}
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
            eprintln!("{}", format!("each: {e}").red());
            return ExitCode::from(1);
        }
    };

    let items = make_items(values);
    if items.is_empty() {
        return ExitCode::SUCCESS;
    }

    let code = match exec_mode {
        ExecMode::Batch(limit) => exec::run_batch(&items, &opts, &template, limit),
        ExecMode::Parallel(limit) => exec::run_parallel(&items, &opts, &template, limit),
        ExecMode::Sequential => exec::run_sequential(&items, &opts, &template),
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
            assert!(
                SplitMode::parse(mode).stream_config().is_none(),
                "mode={mode}"
            );
        }
        for mode in ["line", "tab", "null", "comma", ";"] {
            assert!(
                SplitMode::parse(mode).stream_config().is_some(),
                "mode={mode}"
            );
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
