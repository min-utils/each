use std::io::{self, BufRead};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub value: String,
    pub number: usize,
}

impl Item {
    pub fn new(value: String, number: usize) -> Self {
        Self { value, number }
    }

    pub fn index(&self) -> usize {
        self.number - 1
    }
}

fn named_delimiter(mode: &str) -> &str {
    match mode {
        "tab" => "\t",
        "backspace" => "\x08",
        "null" => "\0",
        "newline" => "\n",
        "space" => " ",
        "comma" => ",",
        "colon" => ":",
        other => other,
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn split_by_blank_lines(text: &str, keep_empty: bool) -> Vec<String> {
    if text.is_empty() {
        return if keep_empty { vec![String::new()] } else { Vec::new() };
    }

    let mut blocks = Vec::new();
    let mut current = Vec::new();

    for line in text.split('\n') {
        if line.trim().is_empty() {
            if !current.is_empty() || keep_empty {
                blocks.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }

    if !current.is_empty() || keep_empty {
        blocks.push(current.join("\n"));
    }

    blocks
}

pub fn parse_stdin(
    text: &str,
    use_json: bool,
    split_mode: &str,
    keep_empty: bool,
) -> Result<Vec<String>, String> {
    if use_json {
        let value: Value =
            serde_json::from_str(text).map_err(|e| format!("Invalid JSON stdin: {e}"))?;
        let arr = value
            .as_array()
            .ok_or_else(|| "JSON stdin must be an array.".to_string())?;
        return Ok(arr
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect());
    }

    let items: Vec<String> = match split_mode {
        "none" => vec![text.to_string()],
        "line" => text.replace("\r\n", "\n").split('\n').map(ToString::to_string).collect(),
        "whitespace" => text.split_whitespace().map(ToString::to_string).collect(),
        "blank" => {
            let normalized = normalize_newlines(text);
            split_by_blank_lines(&normalized, keep_empty)
        }
        other => text
            .split(named_delimiter(other))
            .map(ToString::to_string)
            .collect(),
    };

    if keep_empty {
        return Ok(items);
    }

    let trim_items = matches!(split_mode, "line" | "whitespace" | "blank");
    Ok(items
        .into_iter()
        .map(|s| if trim_items { s.trim().to_string() } else { s })
        .filter(|s| !s.is_empty())
        .collect())
}

/// Streams newline-delimited items from a reader without buffering all of stdin.
/// Matches the CRLF normalization, UTF-8 validation and trimming behavior of
/// `--split=line` in `parse_stdin`.
pub struct LineStream<R: BufRead> {
    reader: R,
    keep_empty: bool,
    saw_any: bool,
    ended_with_newline: bool,
    done: bool,
}

impl<R: BufRead> LineStream<R> {
    pub fn new(reader: R, keep_empty: bool) -> Self {
        Self {
            reader,
            keep_empty,
            saw_any: false,
            ended_with_newline: false,
            done: false,
        }
    }
}

impl<R: BufRead> Iterator for LineStream<R> {
    type Item = io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match self.reader.read_until(b'\n', &mut buf) {
                Ok(0) => {
                    self.done = true;
                    if self.keep_empty {
                        if !self.saw_any {
                            self.saw_any = true;
                            return Some(Ok(String::new()));
                        }
                        if self.ended_with_newline {
                            self.ended_with_newline = false;
                            return Some(Ok(String::new()));
                        }
                    }
                    return None;
                }
                Ok(_) => {
                    self.saw_any = true;
                    let had_nl = buf.last() == Some(&b'\n');
                    self.ended_with_newline = had_nl;
                    if had_nl {
                        buf.pop();
                        if buf.last() == Some(&b'\r') {
                            buf.pop();
                        }
                    }
                    let line = match std::str::from_utf8(&buf) {
                        Ok(s) => s.to_string(),
                        Err(_) => {
                            self.done = true;
                            return Some(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "stream did not contain valid UTF-8",
                            )));
                        }
                    };
                    if self.keep_empty {
                        return Some(Ok(line));
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        return Some(Ok(trimmed.to_string()));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.done = true;
                    return Some(Err(e));
                }
            }
        }
    }
}

pub fn make_items(values: Vec<String>) -> Vec<Item> {
    values
        .into_iter()
        .enumerate()
        .map(|(idx, value)| Item::new(value, idx + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_stdin_modes() {
        assert_eq!(parse_stdin("a\n\nb\n", false, "line", false).unwrap(), vec!["a", "b"]);
        assert_eq!(parse_stdin("a\tb\tc", false, "tab", false).unwrap(), vec!["a", "b", "c"]);
        assert_eq!(
            parse_stdin("line1\nline2\n\nline3\n", false, "blank", false).unwrap(),
            vec!["line1\nline2", "line3"]
        );
        assert_eq!(
            parse_stdin(r#"["x", 42, {"a":1}]"#, true, "line", false).unwrap(),
            vec!["x", "42", r#"{"a":1}"#]
        );
    }

    #[test]
    fn test_parse_stdin_null_preserves_whitespace() {
        assert_eq!(
            parse_stdin("  a  \0  b  \0", false, "null", false).unwrap(),
            vec!["  a  ", "  b  "]
        );
        assert_eq!(
            parse_stdin("  a  \0  b  \0", false, "null", true).unwrap(),
            vec!["  a  ", "  b  ", ""]
        );
    }

    #[test]
    fn test_split_by_blank_lines_empty() {
        assert_eq!(split_by_blank_lines("", true), vec![String::new()]);
        assert_eq!(split_by_blank_lines("", false), Vec::<String>::new());
    }

    #[test]
    fn test_parse_stdin_line_normalizes_crlf() {
        assert_eq!(
            parse_stdin("a\r\n\r\nb\r\n", false, "line", true).unwrap(),
            vec!["a", "", "b", ""]
        );
        assert_eq!(
            parse_stdin("a\r\nb\r\n", false, "line", false).unwrap(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn test_line_stream_matches_parse_stdin() {
        let cases = [
            ("a\nb\n", false),
            ("a\n\nb\n", false),
            ("a\n\nb\n", true),
            ("a\r\nb\r\n", true),
            ("a\r\nb\r\n", false),
            ("a\rb\r", false),
            ("a\rb\r", true),
            ("a", true),
            ("", true),
            ("", false),
        ];
        for (input, keep_empty) in cases {
            let expected = parse_stdin(input, false, "line", keep_empty).unwrap();
            let streamed: Vec<String> = LineStream::new(input.as_bytes(), keep_empty)
                .map(Result::unwrap)
                .collect();
            assert_eq!(streamed, expected, "input={input:?} keep_empty={keep_empty}");
        }
    }
}
