use std::io::{self, BufRead};
use std::sync::mpsc;
use std::thread;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitMode {
    Line,
    Whitespace,
    Blank,
    None,
    Delimiter(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamConfig {
    pub delimiter: u8,
    pub trim: bool,
    pub strip_cr: bool,
}

impl SplitMode {
    pub fn parse(mode: &str) -> Self {
        match mode {
            "line" => Self::Line,
            "whitespace" => Self::Whitespace,
            "blank" => Self::Blank,
            "none" => Self::None,
            other => Self::Delimiter(named_delimiter(other).to_string()),
        }
    }

    pub fn stream_config(&self) -> Option<StreamConfig> {
        match self {
            Self::Line => Some(StreamConfig {
                delimiter: b'\n',
                trim: true,
                strip_cr: true,
            }),
            Self::Whitespace | Self::Blank | Self::None => None,
            Self::Delimiter(delim) => {
                let bytes = delim.as_bytes();
                (bytes.len() == 1).then_some(StreamConfig {
                    delimiter: bytes[0],
                    trim: false,
                    strip_cr: false,
                })
            }
        }
    }
}

/// Reads delimiter-separated items on a background thread so the command loop
/// can still react to signals or fail-fast aborts while stdin is idle.
pub fn spawn_delim_stream(
    config: StreamConfig,
    keep_empty: bool,
) -> mpsc::Receiver<io::Result<String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let stdin = io::stdin();
        let values = DelimStream::new(
            stdin.lock(),
            config.delimiter,
            keep_empty,
            config.trim,
            config.strip_cr,
        );
        for value in values {
            if tx.send(value).is_err() {
                break;
            }
        }
    });
    rx
}

fn named_delimiter(mode: &str) -> &str {
    match mode {
        "tab" | r"\t" => "\t",
        "backspace" | r"\b" => "\x08",
        "null" | r"\0" => "\0",
        "newline" | r"\n" => "\n",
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
        return if keep_empty {
            vec![String::new()]
        } else {
            Vec::new()
        };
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
        let items: Vec<String> = arr
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect();
        return Ok(if keep_empty {
            items
        } else {
            items.into_iter().filter(|s| !s.is_empty()).collect()
        });
    }

    let mode = SplitMode::parse(split_mode);
    let items: Vec<String> = match &mode {
        SplitMode::None => vec![text.to_string()],
        SplitMode::Line => {
            let mut items: Vec<String> = text
                .split('\n')
                .map(|s| s.strip_suffix('\r').unwrap_or(s).to_string())
                .collect();
            if text.ends_with('\r') {
                if let Some(last) = items.last_mut() {
                    last.push('\r');
                }
            }
            items
        }
        SplitMode::Whitespace => text.split_whitespace().map(ToString::to_string).collect(),
        SplitMode::Blank => {
            let normalized = normalize_newlines(text);
            split_by_blank_lines(&normalized, keep_empty)
        }
        SplitMode::Delimiter(delim) => text.split(delim.as_str()).map(ToString::to_string).collect(),
    };

    if keep_empty {
        return Ok(items);
    }

    let trim_items = matches!(
        mode,
        SplitMode::Line | SplitMode::Whitespace | SplitMode::Blank
    );
    Ok(items
        .into_iter()
        .map(|s| if trim_items { s.trim().to_string() } else { s })
        .filter(|s| !s.is_empty())
        .collect())
}

/// Streams delimiter-separated items from a reader without buffering all of stdin.
/// Reuses its internal buffer between items.
pub struct DelimStream<R: BufRead> {
    reader: R,
    delimiter: u8,
    keep_empty: bool,
    trim: bool,
    strip_cr_before_delimiter: bool,
    buf: Vec<u8>,
    saw_any: bool,
    ended_with_delimiter: bool,
    done: bool,
}

impl<R: BufRead> DelimStream<R> {
    pub fn new(
        reader: R,
        delimiter: u8,
        keep_empty: bool,
        trim: bool,
        strip_cr_before_delimiter: bool,
    ) -> Self {
        Self {
            reader,
            delimiter,
            keep_empty,
            trim,
            strip_cr_before_delimiter,
            buf: Vec::new(),
            saw_any: false,
            ended_with_delimiter: false,
            done: false,
        }
    }

    /// Streaming equivalent of `--split=line`: CRLF is normalized and items
    /// are trimmed when `keep_empty` is false.
    #[cfg(test)]
    pub fn line(reader: R, keep_empty: bool) -> Self {
        Self::new(reader, b'\n', keep_empty, true, true)
    }
}

impl<R: BufRead> Iterator for DelimStream<R> {
    type Item = io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        loop {
            self.buf.clear();
            match self.reader.read_until(self.delimiter, &mut self.buf) {
                Ok(0) => {
                    self.done = true;
                    if self.keep_empty {
                        if !self.saw_any {
                            self.saw_any = true;
                            return Some(Ok(String::new()));
                        }
                        if self.ended_with_delimiter {
                            self.ended_with_delimiter = false;
                            return Some(Ok(String::new()));
                        }
                    }
                    return None;
                }
                Ok(_) => {
                    self.saw_any = true;
                    let had_delim = self.buf.last() == Some(&self.delimiter);
                    self.ended_with_delimiter = had_delim;
                    if had_delim {
                        self.buf.pop();
                        if self.strip_cr_before_delimiter && self.buf.last() == Some(&b'\r') {
                            self.buf.pop();
                        }
                    }
                    let s = match std::str::from_utf8(&self.buf) {
                        Ok(s) => s,
                        Err(_) => {
                            self.done = true;
                            return Some(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "stream did not contain valid UTF-8",
                            )));
                        }
                    };
                    let slice = if self.trim && !self.keep_empty {
                        s.trim()
                    } else {
                        s
                    };
                    if self.keep_empty || !slice.is_empty() {
                        return Some(Ok(slice.to_string()));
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
        assert_eq!(
            parse_stdin("a\n\nb\n", false, "line", false).unwrap(),
            vec!["a", "b"]
        );
        assert_eq!(
            parse_stdin("a\tb\tc", false, "tab", false).unwrap(),
            vec!["a", "b", "c"]
        );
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
    fn test_parse_stdin_json_respects_keep_empty() {
        assert_eq!(
            parse_stdin(r#"["a", "", "b"]"#, true, "line", false).unwrap(),
            vec!["a", "b"]
        );
        assert_eq!(
            parse_stdin(r#"["a", "", "b"]"#, true, "line", true).unwrap(),
            vec!["a", "", "b"]
        );
        assert!(parse_stdin("not json", true, "line", false).is_err());
        assert!(parse_stdin(r#"{"a":1}"#, true, "line", false).is_err());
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
    fn test_delim_stream_line_matches_parse_stdin() {
        let cases = [
            ("a\nb\n", false),
            ("a\n\nb\n", false),
            ("a\n\nb\n", true),
            ("a\r\nb\r\n", true),
            ("a\r\nb\r\n", false),
            (" a \n", true),
            (" a \n", false),
            ("a\rb\r", false),
            ("a\rb\r", true),
            ("a", true),
            ("", true),
            ("", false),
        ];
        for (input, keep_empty) in cases {
            let expected = parse_stdin(input, false, "line", keep_empty).unwrap();
            let streamed: Vec<String> = DelimStream::line(input.as_bytes(), keep_empty)
                .map(Result::unwrap)
                .collect();
            assert_eq!(
                streamed, expected,
                "input={input:?} keep_empty={keep_empty}"
            );
        }
    }

    #[test]
    fn test_delim_stream_custom_delimiter_matches_parse_stdin() {
        for (mode, raw) in [
            ("null", "a b\0line1\nline2\0"),
            ("tab", " a \tb\t"),
            ("comma", "a,b,,c"),
            ("colon", "x:y:"),
        ] {
            let delimiter = match mode {
                "null" => 0u8,
                "tab" => b'\t',
                "comma" => b',',
                "colon" => b':',
                _ => unreachable!(),
            };
            for keep_empty in [false, true] {
                let expected = parse_stdin(raw, false, mode, keep_empty).unwrap();
                let streamed: Vec<String> =
                    DelimStream::new(raw.as_bytes(), delimiter, keep_empty, false, false)
                        .map(Result::unwrap)
                        .collect();
                assert_eq!(
                    streamed, expected,
                    "mode={mode} keep_empty={keep_empty} raw={raw:?}"
                );
            }
        }
    }

    #[test]
    fn split_1_empty_stdin_without_keep_empty() {
        for mode in ["line", "blank", "none"] {
            assert_eq!(
                parse_stdin("", false, mode, false).unwrap(),
                Vec::<String>::new(),
                "mode={mode}"
            );
        }
    }

    #[test]
    fn split_2_empty_stdin_with_keep_empty() {
        for mode in ["line", "blank", "none"] {
            assert_eq!(
                parse_stdin("", false, mode, true).unwrap(),
                vec![""],
                "mode={mode}"
            );
        }
    }

    #[test]
    fn split_3_and_4_line_crlf_and_trim_behavior() {
        assert_eq!(
            parse_stdin("  a  \r\n\r\n  b  \r\n", false, "line", false).unwrap(),
            vec!["a", "b"]
        );
        assert_eq!(
            parse_stdin("  a  \r\n\r\n  b  \r\n", false, "line", true).unwrap(),
            vec!["  a  ", "", "  b  ", ""]
        );
    }

    #[test]
    fn split_5_blank_mode_handles_whitespace_lines_and_crlf() {
        let input = "a\n  \t \nb\r\n\r\nc\r\rd";
        assert_eq!(
            parse_stdin(input, false, "blank", false).unwrap(),
            vec!["a", "b", "c", "d"]
        );
        assert_eq!(
            parse_stdin("a\n\n\nb", false, "blank", true).unwrap(),
            vec!["a", "", "b"]
        );
    }

    #[test]
    fn split_6_newline_does_not_trim_or_strip_cr() {
        assert_eq!(
            parse_stdin(" a \r\nb\r\n", false, "newline", false).unwrap(),
            vec![" a \r", "b\r"]
        );
    }

    #[test]
    fn split_7_table_driven_delimiters() {
        let cases: &[(&str, &str, Vec<&str>)] = &[
            ("whitespace", "a  b\tc\nd", vec!["a", "b", "c", "d"]),
            ("none", "a\nb\tc", vec!["a\nb\tc"]),
            ("tab", "a\tb\tc", vec!["a", "b", "c"]),
            ("backspace", "a\x08b\x08c", vec!["a", "b", "c"]),
            ("null", "a\0b\0c", vec!["a", "b", "c"]),
            ("space", "a b c", vec!["a", "b", "c"]),
            ("comma", "a,b,c", vec!["a", "b", "c"]),
            ("colon", "a:b:c", vec!["a", "b", "c"]),
            (";", "a;b;c", vec!["a", "b", "c"]),
            ("::", "a::b::c", vec!["a", "b", "c"]),
            ("—", "a—b—c", vec!["a", "b", "c"]),
            ("🚀", "a🚀b🚀c", vec!["a", "b", "c"]),
        ];
        for (mode, input, expected) in cases {
            assert_eq!(
                parse_stdin(input, false, mode, false).unwrap(),
                *expected,
                "mode={mode}"
            );
        }
    }

    #[test]
    fn split_8_json_mixed_types() {
        let input = r#"["str", 42, true, null, {"a":1}, [1,2]]"#;
        assert_eq!(
            parse_stdin(input, true, "line", false).unwrap(),
            vec!["str", "42", "true", "null", r#"{"a":1}"#, "[1,2]"]
        );
    }

    #[test]
    fn split_10_json_empty_array() {
        assert_eq!(
            parse_stdin("[]", true, "line", false).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn split_11_json_errors() {
        let err = parse_stdin("{bad", true, "line", false).unwrap_err();
        assert!(err.contains("Invalid JSON stdin"), "got: {err}");

        let err = parse_stdin(r#"{"a":1}"#, true, "line", false).unwrap_err();
        assert_eq!(err, "JSON stdin must be an array.");
    }

    #[test]
    fn stream_1_semicolon_matches_parse_stdin() {
        let raw = "a;b;;c;";
        for keep_empty in [false, true] {
            let expected = parse_stdin(raw, false, ";", keep_empty).unwrap();
            let streamed: Vec<String> =
                DelimStream::new(raw.as_bytes(), b';', keep_empty, false, false)
                    .map(Result::unwrap)
                    .collect();
            assert_eq!(streamed, expected, "keep_empty={keep_empty}");
        }
    }

    #[test]
    fn stream_3_invalid_utf8_returns_io_error() {
        let bytes: &[u8] = &[0xff, 0xfe, b'\n'];
        let mut stream = DelimStream::new(bytes, b'\n', false, true, true);
        let err = stream.next().unwrap().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(stream.next().is_none());
    }
}
