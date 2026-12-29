mod cli;
mod exec;
mod input;
mod render;

use std::io::{self, Read};
use std::process::ExitCode;

use clap::Parser;
use colored::Colorize;

use crate::cli::Opts;
use crate::input::{make_items, parse_stdin, LineStream};

fn has_pad_placeholder(template: &str) -> bool {
    ["{npad}", "{numberpad}", "{ipad}", "{indexpad}"]
        .iter()
        .any(|ph| template.contains(ph))
}

fn can_stream_sequential(opts: &Opts, template: &str) -> bool {
    opts.split == "line"
        && !opts.json
        && opts.batch.is_none()
        && opts.parallel.is_none()
        && !has_pad_placeholder(template)
}

fn main() -> ExitCode {
    let opts = Opts::parse();
    let template = opts.command_string();

    if can_stream_sequential(&opts, &template) {
        let stdin = io::stdin();
        let values = LineStream::new(stdin.lock(), opts.keep_empty);
        let code = exec::run_sequential_stream(&opts, &template, values);
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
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

    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
