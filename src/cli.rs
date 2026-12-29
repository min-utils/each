use clap::Parser;

use crate::render::quote_arg_for_shell;

const AFTER_HELP: &str = "\
Placeholders in command:
  {}              Shell-quoted item value
  {raw}           Raw item value (not quoted)
  {filename}      Basename (file.txt)
  {stem}          Basename without extension (file)
  {ext}           Extension with dot (.txt)
  {kebab}         kebab-case of value (also: camel, pascal, snake, lower, upper)
  {kebab-fn}      kebab-case of filename (also: camel-fn, pascal-fn, snake-fn, lower-fn, upper-fn)
  {kebab-stem}    kebab-case of stem (also: camel-stem, pascal-stem, snake-stem, lower-stem, upper-stem)
  {n}, {number}   1-based item number
  {i}, {index}    0-based item number
  {npad}, {numberpad}  1-based number zero-padded to total width
  {ipad}, {indexpad}   0-based index zero-padded to total width
  {today}         Current date YYYY-MM-DD";

#[derive(Parser, Debug, Clone)]
#[command(
    name = "each",
    about = "Run a shell command for each item from stdin with rich placeholders",
    after_help = AFTER_HELP,
)]
pub struct Opts {
    /// Parse stdin as JSON array
    #[arg(long)]
    pub json: bool,

    /// Split mode or custom delimiter (line, whitespace, blank, none, tab, backspace, null, newline, space, comma, colon, or literal)
    #[arg(long, default_value = "line", value_name = "MODE|DELIM")]
    pub split: String,

    /// Print commands without executing
    #[arg(long)]
    pub print: bool,

    /// Prompt [Y/n] before running each command
    #[arg(long)]
    pub accept: bool,

    /// Stop on first failure
    #[arg(long)]
    pub fail_fast: bool,

    /// Keep empty items
    #[arg(long)]
    pub keep_empty: bool,

    /// Run all items as a single command, or N items per command (--batch=N)
    #[arg(long, value_name = "N", num_args = 0..=1, require_equals = true, default_missing_value = "0", conflicts_with = "parallel")]
    pub batch: Option<usize>,

    /// Run all items concurrently, or at most N concurrently (--parallel=N)
    #[arg(long, value_name = "N", num_args = 0..=1, require_equals = true, default_missing_value = "0")]
    pub parallel: Option<usize>,

    /// Hide progress output
    #[arg(long)]
    pub quiet: bool,

    /// Command template to execute
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    pub command: Vec<String>,
}

impl Opts {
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
