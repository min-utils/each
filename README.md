# each

Run a shell command for each item from `stdin` with rich placeholders, case transforms, batching, and parallel execution.

## Features

- Flexible input splitting: line, whitespace, blank, null, custom delimiters, or JSON arrays
- Rich placeholders for paths, stems, extensions, counters, zero-padded indices, and dates
- Built-in case transforms (`kebab`, `camel`, `pascal`, `snake`, `lower`, `upper`)
- Sequential, batched (`--batch`), and parallel (`--parallel`) execution modes
- Safe shell quoting by default, with `--raw` placeholder and `--shell` / `--no-shell` controls
- Dry-run printing (`--print`), interactive confirmation (`--accept`), and fail-fast (`--fail-fast`)
- Shell completions for `bash`, `elvish`, `fish`, `powershell`, and `zsh`

## Requirements

- Unix-like OS (Linux / macOS)
- Rust toolchain (Edition 2021)

## Installation

From source:

```bash
cargo install --path .
```

Or directly from GitHub:

```bash
cargo install --git https://github.com/min-utils/each
```

## Usage

```text
each [OPTIONS] <COMMAND>...
```

### Examples

```bash
# Run a command for each line
printf "a.txt\nb.txt\n" | each echo {}

# Rename files using kebab-case stem while keeping extension
fd -e png | each mv {} {kebab}

# Batch all items into a single command (or chunks of N with --batch=N)
printf "a.rs\nb.rs\nc.rs\n" | each --batch=2 wc -l {}

# Run up to 4 commands in parallel
cat urls.txt | each --parallel=4 curl -O {}

# Parse stdin as a JSON array
echo '["foo bar", "baz"]' | each --json echo {}

# Dry-run without executing
ls | each --print rm {}

# Generate numbered backups with today's date
ls *.md | each cp {} {today}-{npad}-{filename}
```

## Placeholders

| Placeholder | Description |
| :--- | :--- |
| `{}` | Shell-quoted item value |
| `{raw}` | Raw item value (not quoted) |
| `{filename}` | Basename (`file.txt`) |
| `{stem}` | Basename without extension (`file`) |
| `{ext}` | Extension with dot (`.txt`) |
| `{kebab}` | `kebab-case` of stem, preserving extension (also: `camel`, `pascal`, `snake`, `lower`, `upper`) |
| `{kebab-fn}` | `kebab-case` of full filename (also: `camel-fn`, `pascal-fn`, `snake-fn`, `lower-fn`, `upper-fn`) |
| `{kebab-stem}` | `kebab-case` of stem only (also: `camel-stem`, `pascal-stem`, `snake-stem`, `lower-stem`, `upper-stem`) |
| `{n}`, `{number}` | 1-based item number |
| `{i}`, `{index}` | 0-based item number |
| `{npad}`, `{numberpad}` | 1-based number zero-padded to total width |
| `{ipad}`, `{indexpad}` | 0-based index zero-padded to total width |
| `{today}` | Current date (`YYYY-MM-DD`) |

In `--batch` mode, each placeholder is replaced in place with space-separated values for the current chunk.

## Options

| Flag | Description |
| :--- | :--- |
| `-j`, `--json` | Parse `stdin` as a JSON array (conflicts with `--split`) |
| `-d`, `--split <MODE\|DELIM>` | Split mode or custom delimiter (`line`, `whitespace`, `blank`, `none`, `tab`, `backspace`, `null`, `newline`, `space`, `comma`, `colon`, or literal; default: `line`) |
| `-p`, `--print` | Print commands without executing |
| `-a`, `--accept` | Prompt `[Y/n]` before running each command |
| `-f`, `--fail-fast` | Stop on first failure |
| `-k`, `--keep-empty` | Keep empty items |
| `-b`, `--batch[=N]` | Run all items as one command, or `N` items per command (conflicts with `--parallel`) |
| `-P`, `--parallel[=N]` | Run all items concurrently, or at most `N` concurrently |
| `-q`, `--quiet` | Hide progress output (conflicts with `--progress`) |
| `--progress` | Show a compact single-line progress indicator on `stderr` |
| `-s`, `--shell` | Always run commands through `sh -c` (conflicts with `--no-shell`) |
| `-N`, `--no-shell` | Always execute commands directly without `sh -c` (conflicts with `--shell`) |

Note: `--batch` and `--parallel` require `=` when passing a value (e.g. `--batch=5`, `--parallel=4`).

## Shell Completions

Generate completions for your shell:

```bash
each completions <bash|elvish|fish|powershell|zsh>
```

## Development

```bash
cargo build
cargo nextest run
```
