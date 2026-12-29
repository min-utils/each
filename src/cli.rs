use std::num::NonZeroUsize;

use clap::Parser;

use crate::render::quote_arg_for_shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    Sequential,
    Batch(Option<NonZeroUsize>),
    Parallel(Option<NonZeroUsize>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellMode {
    Auto,
    Shell,
    NoShell,
}

const AFTER_HELP: &str = "\
Placeholders in command:
  {}              Shell-quoted item value
  {raw}           Raw item value (not quoted)
  {filename}      Basename (file.txt)
  {stem}          Basename without extension (file)
  {ext}           Extension with dot (.txt)
  {kebab}         kebab-case of basename stem, preserving extension (also: camel, pascal, snake, lower, upper)
  {kebab-fn}      kebab-case of filename (also: camel-fn, pascal-fn, snake-fn, lower-fn, upper-fn)
  {kebab-stem}    kebab-case of stem (also: camel-stem, pascal-stem, snake-stem, lower-stem, upper-stem)
  {n}, {number}   1-based item number
  {i}, {index}    0-based item number
  {npad}, {numberpad}  1-based number zero-padded to total width
  {ipad}, {indexpad}   0-based index zero-padded to total width
  {today}         Current date YYYY-MM-DD

Batch mode replaces each placeholder in place with the space-separated values
for the current chunk; wrap suffixes per item in the command itself.

Shell completions:
  each completions <bash|elvish|fish|powershell|zsh>";

#[derive(Parser, Debug, Clone)]
#[command(
    name = "each",
    about = "Run a shell command for each item from stdin with rich placeholders",
    after_help = AFTER_HELP,
)]
pub struct Opts {
    /// Parse stdin as JSON array
    #[arg(short = 'j', long, conflicts_with = "split")]
    pub json: bool,

    /// Split mode or custom delimiter (line, whitespace, blank, none, tab, backspace, null, newline, space, comma, colon, or literal)
    #[arg(short = 'd', long, default_value = "line", value_name = "MODE|DELIM")]
    pub split: String,

    /// Print commands without executing
    #[arg(short = 'p', long)]
    pub print: bool,

    /// Prompt [Y/n] before running each command
    #[arg(short = 'a', long)]
    pub accept: bool,

    /// Stop on first failure
    #[arg(short = 'f', long)]
    pub fail_fast: bool,

    /// Keep empty items
    #[arg(short = 'k', long)]
    pub keep_empty: bool,

    /// Run all items as a single command, or N items per command (--batch=N)
    #[arg(short = 'b', long, value_name = "N", num_args = 0..=1, require_equals = true, default_missing_value = "0", conflicts_with = "parallel")]
    pub batch: Option<usize>,

    /// Run all items concurrently, or at most N concurrently (--parallel=N)
    #[arg(short = 'P', long, value_name = "N", num_args = 0..=1, require_equals = true, default_missing_value = "0")]
    pub parallel: Option<usize>,

    /// Hide progress output
    #[arg(short = 'q', long, conflicts_with = "progress")]
    pub quiet: bool,

    /// Show a compact single-line progress indicator on stderr
    #[arg(long, conflicts_with = "quiet")]
    pub progress: bool,

    /// Always run commands through sh -c
    #[arg(short = 's', long, conflicts_with = "no_shell")]
    pub shell: bool,

    /// Always execute commands directly without sh -c
    #[arg(short = 'N', long, conflicts_with = "shell")]
    pub no_shell: bool,

    /// Command template to execute
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    pub command: Vec<String>,
}

impl Opts {
    pub fn exec_mode(&self) -> ExecMode {
        if let Some(batch) = self.batch {
            ExecMode::Batch(NonZeroUsize::new(batch))
        } else if let Some(parallel) = self.parallel {
            ExecMode::Parallel(NonZeroUsize::new(parallel))
        } else {
            ExecMode::Sequential
        }
    }

    pub fn shell_mode(&self) -> ShellMode {
        if self.shell {
            ShellMode::Shell
        } else if self.no_shell {
            ShellMode::NoShell
        } else {
            ShellMode::Auto
        }
    }

    pub fn command_string(&self) -> String {
        if self.command.len() == 1 {
            self.command[0].clone()
        } else {
            self.command
                .iter()
                .map(|a| quote_arg_for_shell(a))
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_1_conflicting_flags_exit_code_2() {
        let err = Opts::try_parse_from(["each", "--json", "--split=comma", "echo"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);

        let err = Opts::try_parse_from(["each", "--batch=2", "--parallel=2", "echo"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn cli_2_batch_without_value_sets_zero() {
        let opts = Opts::try_parse_from(["each", "--batch", "echo"]).unwrap();
        assert_eq!(opts.batch, Some(0));
    }

    #[test]
    fn cli_3_batch_without_equals_treats_number_as_command() {
        let opts = Opts::try_parse_from(["each", "--batch", "2", "echo"]).unwrap();
        assert_eq!(opts.batch, Some(0));
        assert_eq!(opts.command, vec!["2", "echo"]);
    }

    #[test]
    fn cli_4_parallel_value_parsing() {
        let opts = Opts::try_parse_from(["each", "--parallel", "echo"]).unwrap();
        assert_eq!(opts.parallel, Some(0));

        let opts = Opts::try_parse_from(["each", "--parallel=4", "echo"]).unwrap();
        assert_eq!(opts.parallel, Some(4));

        let opts = Opts::try_parse_from(["each", "--parallel", "4", "echo"]).unwrap();
        assert_eq!(opts.parallel, Some(0));
        assert_eq!(opts.command, vec!["4", "echo"]);
    }

    #[test]
    fn cli_5_command_with_hyphen_flags() {
        let opts = Opts::try_parse_from(["each", "ls", "-la", "--color=never"]).unwrap();
        assert_eq!(opts.command, vec!["ls", "-la", "--color=never"]);
    }

    #[test]
    fn cli_6_command_string_single_vs_multi_arg() {
        let single = Opts::try_parse_from(["each", "echo {}"]).unwrap();
        assert_eq!(single.command_string(), "echo {}");

        let multi = Opts::try_parse_from(["each", "mv", "{}", "prefix {stem}.md"]).unwrap();
        assert_eq!(multi.command_string(), "mv {} 'prefix '{stem}.md");
    }

    #[test]
    fn cli_7_shell_mode_flags_and_conflict() {
        let default = Opts::try_parse_from(["each", "echo {}"]).unwrap();
        assert_eq!(default.shell_mode(), ShellMode::Auto);

        let shell = Opts::try_parse_from(["each", "--shell", "echo {}"]).unwrap();
        assert_eq!(shell.shell_mode(), ShellMode::Shell);

        let no_shell = Opts::try_parse_from(["each", "--no-shell", "echo {}"]).unwrap();
        assert_eq!(no_shell.shell_mode(), ShellMode::NoShell);

        let err = Opts::try_parse_from(["each", "--shell", "--no-shell", "echo {}"]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }
}
