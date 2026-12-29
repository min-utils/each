use std::io;

use clap::CommandFactory;
use clap_complete::{generate, Shell};

use crate::cli::Opts;

const ZSH_WRAPPER: &str = r#"
_each() {
  local -a _each_ph
  _each_ph=(
    "}:Quoted item value (e.g. \"foo bar\")"
    "raw}:Raw unquoted value (e.g. foo bar)"
    "filename}:Basename (e.g. src/app.ts -> app.ts)"
    "stem}:Basename without extension (e.g. app.ts -> app)"
    "ext}:Extension with dot (e.g. app.ts -> .ts)"
    "kebab}:kebab-case (e.g. helloWorld -> hello-world)"
    "camel}:camelCase (e.g. hello_world -> helloWorld)"
    "pascal}:PascalCase (e.g. hello_world -> HelloWorld)"
    "snake}:snake_case (e.g. helloWorld -> hello_world)"
    "lower}:lowercase (e.g. HELLO -> hello)"
    "upper}:UPPERCASE (e.g. hello -> HELLO)"
    "kebab-fn}:kebab-case of filename (e.g. My File.TXT -> my-file-txt)"
    "camel-fn}:camelCase of filename (e.g. my-file.txt -> myFileTxt)"
    "pascal-fn}:PascalCase of filename (e.g. my-file.txt -> MyFileTxt)"
    "snake-fn}:snake_case of filename (e.g. my-file.txt -> my_file_txt)"
    "lower-fn}:lowercase of filename (e.g. FILE.TXT -> file.txt)"
    "upper-fn}:UPPERCASE of filename (e.g. file.txt -> FILE.TXT)"
    "kebab-stem}:kebab-case of stem (e.g. My File.txt -> my-file)"
    "camel-stem}:camelCase of stem (e.g. my-file.txt -> myFile)"
    "pascal-stem}:PascalCase of stem (e.g. my-file.txt -> MyFile)"
    "snake-stem}:snake_case of stem (e.g. my-file.txt -> my_file)"
    "lower-stem}:lowercase of stem (e.g. FILE.txt -> file)"
    "upper-stem}:UPPERCASE of stem (e.g. file.txt -> FILE)"
    "n}:1-based item number (e.g. 1, 2, 3)"
    "number}:1-based item number (alias for {n})"
    "i}:0-based item index (e.g. 0, 1, 2)"
    "index}:0-based item index (alias for {i})"
    "today}:Current date (e.g. 2026-09-20)"
    "ipad}:0-based zero-padded index (e.g. 00, 01...)"
    "indexpad}:0-based zero-padded index (alias for {ipad})"
    "npad}:1-based zero-padded number (e.g. 001, 002...)"
    "numberpad}:1-based zero-padded number (alias for {npad})"
  )

  # Support `each completions <shell>`
  if (( CURRENT == 3 )) && [[ "$words[2]" == "completions" ]]; then
    local -a shells
    shells=(
      'bash:Bash completion script'
      'elvish:Elvish completion script'
      'fish:Fish completion script'
      'powershell:PowerShell completion script'
      'zsh:Zsh completion script'
    )
    _describe -t shells "shell" shells
    return 0
  fi

  # If current token starts with { (each placeholder system)
  if [[ "$words[CURRENT]" == \{* ]]; then
    _describe -t placeholders "placeholder" _each_ph -Q -S ""
    return 0
  fi

  local cmd_idx=0
  local i=2
  while (( i < CURRENT )); do
    local w="$words[i]"
    if [[ "$w" == "--" ]]; then
      cmd_idx=$(( i + 1 ))
      break
    elif [[ "$w" == "--split" || "$w" == "-d" ]]; then
      (( i += 2 ))
      continue
    elif [[ "$w" == -* ]]; then
      (( i++ ))
      continue
    else
      cmd_idx=$i
      break
    fi
  done

  # If we are at or after the command, complete command names / args
  if (( cmd_idx > 0 && CURRENT >= cmd_idx )); then
    if (( CURRENT == cmd_idx )); then
      _command_names -e
    else
      local -a orig_words
      orig_words=("${(@)words}")
      local orig_current=$CURRENT
      shift $(( cmd_idx - 1 )) words
      (( CURRENT -= (cmd_idx - 1) ))
      _normal
      words=("${(@)orig_words}")
      CURRENT=$orig_current
    fi
    return
  fi

  local ret=1
  if [[ "$PREFIX" == -* ]]; then
    _each_clap "$@" && ret=0
  elif (( CURRENT == 2 )); then
    local -a subcmds
    subcmds=('completions:Generate shell completion script')
    _each_clap "$@" && ret=0
    _describe -t subcommands "subcommand" subcmds && ret=0
    _command_names -e && ret=0
  else
    _each_clap "$@" && ret=0
    _command_names -e && ret=0
  fi
  return ret
}

_each "$@"
"#;

pub fn print_completions(shell: &str) -> i32 {
    let Ok(shell) = shell.parse::<Shell>() else {
        eprintln!(
            "each: unsupported shell '{shell}' (supported: bash, elvish, fish, powershell, zsh)"
        );
        return 2;
    };

    let mut cmd = Opts::command();
    if shell == Shell::Zsh {
        let mut buf = Vec::new();
        generate(Shell::Zsh, &mut cmd, "each", &mut buf);
        let base = String::from_utf8_lossy(&buf)
            .replace("\n_each() {", "\n_each_clap() {")
            .replace("\nif [ \"$funcstack[1]\" = \"_each\" ]; then\n    _each \"$@\"\nelse\n    compdef _each each\nfi\n", "\n");
        let base = base.trim_end_matches("\n_each \"$@\"\n");
        print!("{base}\n{ZSH_WRAPPER}");
        return 0;
    }

    generate(shell, &mut cmd, "each", &mut io::stdout());
    0
}
