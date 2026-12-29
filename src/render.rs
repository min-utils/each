use std::path::Path;

use heck::{ToKebabCase, ToLowerCamelCase, ToPascalCase, ToSnakeCase};
use shlex::try_quote;

use crate::input::Item;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placeholder {
    Item,
    Raw,
    Filename,
    Stem,
    Ext,
    Kebab,
    Camel,
    Pascal,
    Snake,
    Lower,
    Upper,
    KebabFn,
    CamelFn,
    PascalFn,
    SnakeFn,
    LowerFn,
    UpperFn,
    KebabStem,
    CamelStem,
    PascalStem,
    SnakeStem,
    LowerStem,
    UpperStem,
    N,
    Number,
    I,
    Index,
    Today,
    Ipad,
    Indexpad,
    Npad,
    Numberpad,
}

impl Placeholder {
    fn needs_pad(self) -> bool {
        matches!(
            self,
            Placeholder::Ipad | Placeholder::Indexpad | Placeholder::Npad | Placeholder::Numberpad
        )
    }

    fn needs_path_parts(self) -> bool {
        !matches!(
            self,
            Placeholder::Item
                | Placeholder::Raw
                | Placeholder::Kebab
                | Placeholder::Camel
                | Placeholder::Pascal
                | Placeholder::Snake
                | Placeholder::Lower
                | Placeholder::Upper
                | Placeholder::N
                | Placeholder::Number
                | Placeholder::I
                | Placeholder::Index
                | Placeholder::Today
                | Placeholder::Ipad
                | Placeholder::Indexpad
                | Placeholder::Npad
                | Placeholder::Numberpad
        )
    }
}

fn parse_placeholder(s: &str) -> Option<Placeholder> {
    let ph = match s {
        "{}" => Placeholder::Item,
        "{raw}" => Placeholder::Raw,
        "{filename}" => Placeholder::Filename,
        "{stem}" => Placeholder::Stem,
        "{ext}" => Placeholder::Ext,
        "{kebab}" => Placeholder::Kebab,
        "{camel}" => Placeholder::Camel,
        "{pascal}" => Placeholder::Pascal,
        "{snake}" => Placeholder::Snake,
        "{lower}" => Placeholder::Lower,
        "{upper}" => Placeholder::Upper,
        "{kebab-fn}" => Placeholder::KebabFn,
        "{camel-fn}" => Placeholder::CamelFn,
        "{pascal-fn}" => Placeholder::PascalFn,
        "{snake-fn}" => Placeholder::SnakeFn,
        "{lower-fn}" => Placeholder::LowerFn,
        "{upper-fn}" => Placeholder::UpperFn,
        "{kebab-stem}" => Placeholder::KebabStem,
        "{camel-stem}" => Placeholder::CamelStem,
        "{pascal-stem}" => Placeholder::PascalStem,
        "{snake-stem}" => Placeholder::SnakeStem,
        "{lower-stem}" => Placeholder::LowerStem,
        "{upper-stem}" => Placeholder::UpperStem,
        "{n}" => Placeholder::N,
        "{number}" => Placeholder::Number,
        "{i}" => Placeholder::I,
        "{index}" => Placeholder::Index,
        "{today}" => Placeholder::Today,
        "{ipad}" => Placeholder::Ipad,
        "{indexpad}" => Placeholder::Indexpad,
        "{npad}" => Placeholder::Npad,
        "{numberpad}" => Placeholder::Numberpad,
        _ => return None,
    };
    Some(ph)
}

const SHELL_OPERATORS: &[&str] = &[
    "|", "&&", "||", ";", "&", ">", "<", ">>", "<<", "2>", "1>", "&1", "2>&1", "|&",
];

fn quote(s: &str) -> String {
    try_quote(s)
        .map(|q| q.into_owned())
        .unwrap_or_else(|_| format!("'{}'", s.replace('\'', "'\\''")))
}

fn quote_always(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Returns `(start, len, placeholder)` for the earliest placeholder in `s`.
fn next_placeholder(s: &str) -> Option<(usize, usize, Placeholder)> {
    let mut search = s;
    let mut offset = 0;
    loop {
        let pos = search.find('{')?;
        let start = offset + pos;
        let after_brace = &s[start + 1..];
        let close = after_brace.find('}')?;
        let end = start + 1 + close + 1;
        let candidate = &s[start..end];
        if let Some(ph) = parse_placeholder(candidate) {
            return Some((start, end - start, ph));
        }
        search = &s[start + 1..];
        offset = start + 1;
    }
}

pub fn quote_arg_for_shell(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    if SHELL_OPERATORS.contains(&arg) {
        return arg.to_string();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    let mut rest = arg;
    while !rest.is_empty() {
        match next_placeholder(rest) {
            Some((pos, len, _)) => {
                if pos > 0 {
                    out.push_str(&quote(&rest[..pos]));
                }
                out.push_str(&rest[pos..pos + len]);
                rest = &rest[pos + len..];
            }
            None => {
                out.push_str(&quote(rest));
                break;
            }
        }
    }
    out
}

fn path_parts(s: &str) -> (&str, &str, &str) {
    let fname = Path::new(s)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(s);
    if fname == "." || fname == ".." {
        return (fname, fname, "");
    }
    let (stem, ext) = match fname.rfind('.') {
        Some(0) | None => (fname, ""),
        Some(idx) => (&fname[..idx], &fname[idx..]),
    };
    (fname, stem, ext)
}

#[derive(Clone, Copy)]
struct PathParts<'a> {
    fname: &'a str,
    stem: &'a str,
    ext: &'a str,
}

impl<'a> PathParts<'a> {
    fn from_value(s: &'a str) -> Self {
        let (fname, stem, ext) = path_parts(s);
        Self { fname, stem, ext }
    }
}

/// Applies `f` to the basename's stem while keeping the directory prefix and
/// extension intact (e.g. `dir/My File.txt` -> `dir/my-file.txt`).
fn map_filename_stem(s: &str, f: impl Fn(&str) -> String) -> String {
    let trimmed = if s == "/" { s } else { s.trim_end_matches('/') };
    let trimmed = if trimmed.is_empty() { s } else { trimmed };
    let (prefix, base) = match trimmed.rfind('/') {
        None => ("", trimmed),
        Some(idx) => (&trimmed[..idx + 1], &trimmed[idx + 1..]),
    };
    let (_, stem, ext) = path_parts(base);
    format!("{prefix}{}{ext}", f(stem))
}

fn today_string() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        if now == -1 {
            return String::new();
        }
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return String::new();
        }
        format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        )
    }
}

#[derive(Debug, Clone)]
pub struct RenderContext {
    pad_width: usize,
    today: String,
}

impl RenderContext {
    pub fn new(total_items: usize) -> Self {
        Self {
            pad_width: total_items.to_string().len(),
            today: today_string(),
        }
    }

    fn today(&self) -> &str {
        &self.today
    }
}

#[derive(Debug, Clone)]
enum Token {
    Literal(String),
    Placeholder(Placeholder),
}

#[derive(Debug, Clone)]
pub struct CompiledTemplate {
    tokens: Vec<Token>,
    has_placeholder: bool,
    needs_pad: bool,
    needs_path_parts: bool,
}

impl CompiledTemplate {
    pub fn compile(template: &str) -> Self {
        let mut tokens = Vec::new();
        let mut rest = template;
        let mut has_placeholder = false;
        let mut needs_pad = false;
        let mut needs_path_parts = false;

        while !rest.is_empty() {
            match next_placeholder(rest) {
                Some((pos, len, ph)) => {
                    if pos > 0 {
                        tokens.push(Token::Literal(rest[..pos].to_string()));
                    }
                    has_placeholder = true;
                    needs_pad |= ph.needs_pad();
                    needs_path_parts |= ph.needs_path_parts();
                    tokens.push(Token::Placeholder(ph));
                    rest = &rest[pos + len..];
                }
                None => {
                    tokens.push(Token::Literal(rest.to_string()));
                    break;
                }
            }
        }

        Self {
            tokens,
            has_placeholder,
            needs_pad,
            needs_path_parts,
        }
    }

    pub fn needs_pad(&self) -> bool {
        self.needs_pad
    }

    fn literal_text(&self) -> String {
        let mut out = String::new();
        for token in &self.tokens {
            if let Token::Literal(s) = token {
                out.push_str(s);
            }
        }
        out
    }

    pub fn render_command(&self, item: &Item, ctx: &RenderContext) -> String {
        if !self.has_placeholder {
            return format!("{} {}", self.literal_text(), quote_always(&item.value));
        }

        let parts = self
            .needs_path_parts
            .then(|| PathParts::from_value(&item.value));
        let mut out = String::with_capacity(item.value.len() + 32);
        for token in &self.tokens {
            match token {
                Token::Literal(s) => out.push_str(s),
                Token::Placeholder(ph) => {
                    out.push_str(&eval_placeholder(*ph, item, ctx, parts));
                }
            }
        }
        out
    }

    pub fn render_batch_command(&self, items: &[Item], ctx: &RenderContext) -> String {
        if !self.has_placeholder {
            let q = items
                .iter()
                .map(|i| quote_always(&i.value))
                .collect::<Vec<_>>()
                .join(" ");
            return format!("{} {q}", self.literal_text());
        }

        let mut out = String::new();
        for token in &self.tokens {
            match token {
                Token::Literal(s) => out.push_str(s),
                Token::Placeholder(ph) if *ph == Placeholder::Today => out.push_str(ctx.today()),
                Token::Placeholder(ph) => {
                    for (idx, item) in items.iter().enumerate() {
                        if idx > 0 {
                            out.push(' ');
                        }
                        let parts = if ph.needs_path_parts() {
                            Some(PathParts::from_value(&item.value))
                        } else {
                            None
                        };
                        out.push_str(&eval_placeholder(*ph, item, ctx, parts));
                    }
                }
            }
        }
        out
    }
}

fn eval_placeholder(
    ph: Placeholder,
    item: &Item,
    ctx: &RenderContext,
    parts: Option<PathParts<'_>>,
) -> String {
    let get_parts = || parts.unwrap_or_else(|| PathParts::from_value(&item.value));
    match ph {
        Placeholder::Item => quote_always(&item.value),
        Placeholder::Raw => item.value.clone(),
        Placeholder::Filename => quote(get_parts().fname),
        Placeholder::Stem => quote(get_parts().stem),
        Placeholder::Ext => {
            let ext = get_parts().ext;
            if ext.is_empty() {
                String::new()
            } else {
                quote(ext)
            }
        }
        Placeholder::Kebab => quote(&map_filename_stem(&item.value, |s| s.to_kebab_case())),
        Placeholder::Camel => quote(&map_filename_stem(&item.value, |s| s.to_lower_camel_case())),
        Placeholder::Pascal => quote(&map_filename_stem(&item.value, |s| s.to_pascal_case())),
        Placeholder::Snake => quote(&map_filename_stem(&item.value, |s| s.to_snake_case())),
        Placeholder::Lower => quote(&map_filename_stem(&item.value, |s| s.to_lowercase())),
        Placeholder::Upper => quote(&map_filename_stem(&item.value, |s| s.to_uppercase())),
        Placeholder::KebabFn => quote(&get_parts().fname.to_kebab_case()),
        Placeholder::CamelFn => quote(&get_parts().fname.to_lower_camel_case()),
        Placeholder::PascalFn => quote(&get_parts().fname.to_pascal_case()),
        Placeholder::SnakeFn => quote(&get_parts().fname.to_snake_case()),
        Placeholder::LowerFn => quote(&get_parts().fname.to_lowercase()),
        Placeholder::UpperFn => quote(&get_parts().fname.to_uppercase()),
        Placeholder::KebabStem => quote(&get_parts().stem.to_kebab_case()),
        Placeholder::CamelStem => quote(&get_parts().stem.to_lower_camel_case()),
        Placeholder::PascalStem => quote(&get_parts().stem.to_pascal_case()),
        Placeholder::SnakeStem => quote(&get_parts().stem.to_snake_case()),
        Placeholder::LowerStem => quote(&get_parts().stem.to_lowercase()),
        Placeholder::UpperStem => quote(&get_parts().stem.to_uppercase()),
        Placeholder::N | Placeholder::Number => item.number.to_string(),
        Placeholder::I | Placeholder::Index => item.index().to_string(),
        Placeholder::Npad | Placeholder::Numberpad => {
            format!("{:0>width$}", item.number, width = ctx.pad_width)
        }
        Placeholder::Ipad | Placeholder::Indexpad => {
            format!("{:0>width$}", item.index(), width = ctx.pad_width)
        }
        Placeholder::Today => ctx.today().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::make_items;

    fn ctx(total: usize) -> RenderContext {
        RenderContext::new(total)
    }

    fn render(template: &str, item: &Item, total: usize) -> String {
        CompiledTemplate::compile(template).render_command(item, &ctx(total))
    }

    fn render_batch(template: &str, items: &[Item], total: usize) -> String {
        CompiledTemplate::compile(template).render_batch_command(items, &ctx(total))
    }

    #[test]
    fn test_render_command_placeholders() {
        let item = Item::new("dir/My File.txt".to_string(), 2);
        let cmd = render(
            "mv {} {raw} {filename} {stem} {ext} {kebab-stem} {npad} {ipad}",
            &item,
            12,
        );
        assert_eq!(
            cmd,
            "mv 'dir/My File.txt' dir/My File.txt 'My File.txt' 'My File' .txt my-file 02 01"
        );
    }

    #[test]
    fn test_render_command_no_second_order_interpolation() {
        let item = Item::new("{raw}'; id; '".to_string(), 1);
        let cmd = render("echo {}", &item, 1);
        assert_eq!(cmd, "echo '{raw}'\\''; id; '\\'''");
    }

    #[test]
    fn test_render_command_quotes_ext() {
        let item = Item::new("a.txt; rm -rf x".to_string(), 1);
        let cmd = render("echo {ext}", &item, 1);
        assert_eq!(cmd, "echo '.txt; rm -rf x'");
    }

    #[test]
    fn test_render_command_repeats_all_placeholders() {
        let item = Item::new("photo.jpg".to_string(), 1);
        assert_eq!(
            render("mv {stem}.jpg {stem}.png", &item, 1),
            "mv photo.jpg photo.png"
        );
    }

    #[test]
    fn test_render_command_same_value_as_placeholder() {
        let item = Item::new("{raw}".to_string(), 1);
        assert_eq!(render("echo {raw}", &item, 1), "echo {raw}");
    }

    #[test]
    fn test_render_command_appends_when_no_placeholder() {
        let item = Item::new("foo.txt".to_string(), 1);
        assert_eq!(render("rm -f", &item, 1), "rm -f 'foo.txt'");
    }

    #[test]
    fn test_render_batch_command() {
        let items = make_items(vec!["a.txt".to_string(), "b.txt".to_string()]);
        assert_eq!(render_batch("echo {stem}", &items, 2), "echo a b");
        assert_eq!(render_batch("rm", &items, 2), "rm 'a.txt' 'b.txt'");
    }

    #[test]
    fn test_quote_arg_for_shell() {
        assert_eq!(quote_arg_for_shell("hello world"), "'hello world'");
        assert_eq!(quote_arg_for_shell("&&"), "&&");
        assert_eq!(
            quote_arg_for_shell("prefix {stem}.md"),
            "'prefix '{stem}.md"
        );
    }

    #[test]
    fn test_next_placeholder_handles_unmatched_and_nested_braces() {
        assert_eq!(
            next_placeholder("foo {unknown} {stem}"),
            Some((14, 6, Placeholder::Stem))
        );
        assert_eq!(next_placeholder("{{stem}"), Some((1, 6, Placeholder::Stem)));
        assert_eq!(next_placeholder("plain { text"), None);
        assert_eq!(next_placeholder("no braces"), None);
    }

    #[test]
    fn test_map_filename_stem_preserves_extension() {
        assert_eq!(
            map_filename_stem("dir/My File.txt", |s| s.to_kebab_case()),
            "dir/my-file.txt"
        );
        assert_eq!(
            map_filename_stem("dir/My File/", |s| s.to_kebab_case()),
            "dir/my-file"
        );
        assert_eq!(map_filename_stem("/", |s| format!("[{s}]")), "/[]");
        assert_eq!(map_filename_stem("plain", |s| s.to_uppercase()), "PLAIN");
    }

    #[test]
    fn test_render_transforms_preserve_extension() {
        let item = Item::new("dir/My File.TXT".to_string(), 1);
        assert_eq!(render("echo {kebab}", &item, 1), "echo dir/my-file.TXT");
        assert_eq!(render("echo {snake}", &item, 1), "echo dir/my_file.TXT");
    }

    #[test]
    fn test_render_empty_extension_is_empty() {
        let item = Item::new("Makefile".to_string(), 1);
        assert_eq!(render("echo {stem}{ext}", &item, 1), "echo Makefile");
        assert_eq!(render("echo {ext}", &item, 1), "echo ");
    }

    #[test]
    fn test_compiled_template_metadata() {
        let plain = CompiledTemplate::compile("echo hi");
        assert!(!plain.has_placeholder);
        assert!(!plain.needs_pad());

        let numbered = CompiledTemplate::compile("echo {n} {today}");
        assert!(numbered.has_placeholder);
        assert!(!numbered.needs_pad());
        assert!(!numbered.needs_path_parts);

        let padded = CompiledTemplate::compile("echo {npad} {ext}");
        assert!(padded.needs_pad());
        assert!(padded.needs_path_parts);
    }

    #[test]
    fn tpl_3_path_edge_cases_table() {
        let cases = [
            ("dir/My File.txt", "My File.txt", "My File", ".txt"),
            ("Makefile", "Makefile", "Makefile", ""),
            (".bashrc", ".bashrc", ".bashrc", ""),
            ("dir/.env", ".env", ".env", ""),
            ("archive.tar.gz", "archive.tar.gz", "archive.tar", ".gz"),
            (".", ".", ".", ""),
            ("..", "..", "..", ""),
            ("/", "/", "/", ""),
            ("///", "///", "///", ""),
            ("dir/My File/", "My File", "My File", ""),
        ];
        for (input, fname, stem, ext) in cases {
            let (got_fname, got_stem, got_ext) = path_parts(input);
            assert_eq!(
                (got_fname, got_stem, got_ext),
                (fname, stem, ext),
                "input={input:?}"
            );
        }
    }

    #[test]
    fn tpl_4_case_transforms_unicode() {
        let item = Item::new("dir/Xin Chào.TXT".to_string(), 1);
        assert_eq!(render("{kebab}", &item, 1), "'dir/xin-chào.TXT'");
        assert_eq!(render("{camel}", &item, 1), "'dir/xinChào.TXT'");
        assert_eq!(render("{pascal}", &item, 1), "'dir/XinChào.TXT'");
        assert_eq!(render("{snake}", &item, 1), "'dir/xin_chào.TXT'");
        assert_eq!(render("{lower}", &item, 1), "'dir/xin chào.TXT'");
        assert_eq!(render("{upper}", &item, 1), "'dir/XIN CHÀO.TXT'");
        assert_eq!(render("{kebab-fn}", &item, 1), "'xin-chào-txt'");
        assert_eq!(render("{lower-fn}", &item, 1), "'xin chào.txt'");
        assert_eq!(render("{upper-fn}", &item, 1), "'XIN CHÀO.TXT'");
        assert_eq!(render("{kebab-stem}", &item, 1), "'xin-chào'");
        assert_eq!(render("{camel-stem}", &item, 1), "'xinChào'");
        assert_eq!(render("{pascal-stem}", &item, 1), "'XinChào'");
        assert_eq!(render("{snake-stem}", &item, 1), "'xin_chào'");
        assert_eq!(render("{lower-stem}", &item, 1), "'xin chào'");
        assert_eq!(render("{upper-stem}", &item, 1), "'XIN CHÀO'");
    }

    #[test]
    fn tpl_5_and_6_counters_and_pad_bva() {
        let item = Item::new("x".to_string(), 1);
        assert_eq!(render("{n} {number} {i} {index}", &item, 1), "1 1 0 0");
        assert_eq!(render("{npad}:{ipad}", &item, 9), "1:0");
        assert_eq!(render("{npad}:{ipad}", &item, 10), "01:00");
        assert_eq!(render("{npad}:{ipad}", &item, 100), "001:000");
    }

    #[test]
    fn tpl_7_today_format() {
        let item = Item::new("x".to_string(), 1);
        let today = render("{today}", &item, 1);
        let bytes = today.as_bytes();
        assert_eq!(bytes.len(), 10, "today={today:?}");
        assert_eq!(bytes[4], b'-');
        assert_eq!(bytes[7], b'-');
        assert!(bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit()));
    }

    #[test]
    fn tpl_8_adjacent_placeholders() {
        let item = Item::new("photo.jpg".to_string(), 2);
        assert_eq!(render("{n}:{i}:{stem}{ext}", &item, 2), "2:1:photo.jpg");
    }

    #[test]
    fn tpl_9_invalid_placeholders_and_unmatched_braces() {
        let item = Item::new("a.txt".to_string(), 1);
        for tpl in [
            "{unknown}",
            "{N}",
            "{1}",
            "{ raw }",
            "{ unclosed",
            "text }",
        ] {
            assert_eq!(render(tpl, &item, 1), format!("{tpl} 'a.txt'"));
        }
        assert_eq!(render("{{stem}", &item, 1), "{a");
        assert_eq!(render("{stem}}", &item, 1), "a}");
    }

    #[test]
    fn tpl_10_empty_item_with_keep_empty() {
        let item = Item::new(String::new(), 1);
        assert_eq!(render("{}", &item, 1), "''");
        assert_eq!(render("{raw}", &item, 1), "");
        assert_eq!(render("{filename}", &item, 1), "''");
        assert_eq!(render("{stem}", &item, 1), "''");
        assert_eq!(render("{ext}", &item, 1), "");
    }

    #[test]
    fn sec_2_single_quote_escaping() {
        let item = Item::new("it's a file".to_string(), 1);
        assert_eq!(render("echo {}", &item, 1), "echo 'it'\\''s a file'");
    }

    #[test]
    fn sec_7_quote_arg_for_shell_empty() {
        assert_eq!(quote_arg_for_shell(""), "''");
    }

    #[test]
    fn sec_8_quote_arg_for_shell_preserves_all_operators() {
        for op in SHELL_OPERATORS {
            assert_eq!(quote_arg_for_shell(op), *op, "op={op:?}");
        }
    }

    #[test]
    fn sec_10_quote_null_byte_fallback() {
        assert_eq!(quote("a\0b"), "'a\0b'");
        assert_eq!(quote("a'b\0c"), "'a'\\''b\0c'");
    }
}
