use std::path::Path;

use chrono::Local;
use heck::{ToKebabCase, ToLowerCamelCase, ToPascalCase, ToSnakeCase};
use shlex::try_quote;

use crate::input::Item;

fn parse_placeholder(s: &str) -> Option<&'static str> {
    let ph = match s {
        "{}" => "{}",
        "{raw}" => "{raw}",
        "{filename}" => "{filename}",
        "{stem}" => "{stem}",
        "{ext}" => "{ext}",
        "{kebab}" => "{kebab}",
        "{camel}" => "{camel}",
        "{pascal}" => "{pascal}",
        "{snake}" => "{snake}",
        "{lower}" => "{lower}",
        "{upper}" => "{upper}",
        "{kebab-fn}" => "{kebab-fn}",
        "{camel-fn}" => "{camel-fn}",
        "{pascal-fn}" => "{pascal-fn}",
        "{snake-fn}" => "{snake-fn}",
        "{lower-fn}" => "{lower-fn}",
        "{upper-fn}" => "{upper-fn}",
        "{kebab-stem}" => "{kebab-stem}",
        "{camel-stem}" => "{camel-stem}",
        "{pascal-stem}" => "{pascal-stem}",
        "{snake-stem}" => "{snake-stem}",
        "{lower-stem}" => "{lower-stem}",
        "{upper-stem}" => "{upper-stem}",
        "{n}" => "{n}",
        "{number}" => "{number}",
        "{i}" => "{i}",
        "{index}" => "{index}",
        "{today}" => "{today}",
        "{ipad}" => "{ipad}",
        "{indexpad}" => "{indexpad}",
        "{npad}" => "{npad}",
        "{numberpad}" => "{numberpad}",
        _ => return None,
    };
    Some(ph)
}

const SHELL_OPERATORS: &[&str] = &[
    "|", "&&", "||", ";", "&", ">", "<", ">>", "<<", "2>", "1>", "&1", "2>&1", "|&",
];

fn quote(s: &str) -> String {
    try_quote(s).map(|q| q.into_owned()).unwrap_or_else(|_| format!("'{}'", s.replace('\'', "'\\''")))
}

fn quote_always(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn next_placeholder(s: &str) -> Option<(usize, &'static str)> {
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
            return Some((start, ph));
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
            Some((pos, ph)) => {
                if pos > 0 {
                    out.push_str(&quote(&rest[..pos]));
                }
                out.push_str(ph);
                rest = &rest[pos + ph.len()..];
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

fn map_basename(s: &str, f: impl Fn(&str) -> String) -> String {
    let trimmed = if s == "/" { s } else { s.trim_end_matches('/') };
    let trimmed = if trimmed.is_empty() { s } else { trimmed };
    match trimmed.rfind('/') {
        None => f(trimmed),
        Some(idx) => format!("{}{}", &trimmed[..idx + 1], f(&trimmed[idx + 1..])),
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
            today: Local::now().format("%Y-%m-%d").to_string(),
        }
    }
}

fn eval_placeholder(ph: &str, item: &Item, ctx: &RenderContext) -> String {
    let (fname, stem, ext) = path_parts(&item.value);
    match ph {
        "{}" => quote_always(&item.value),
        "{raw}" => item.value.clone(),
        "{filename}" => quote(fname),
        "{stem}" => quote(stem),
        "{ext}" => quote(ext),
        "{kebab}" => quote(&map_basename(&item.value, |s| s.to_kebab_case())),
        "{camel}" => quote(&map_basename(&item.value, |s| s.to_lower_camel_case())),
        "{pascal}" => quote(&map_basename(&item.value, |s| s.to_pascal_case())),
        "{snake}" => quote(&map_basename(&item.value, |s| s.to_snake_case())),
        "{lower}" => quote(&map_basename(&item.value, |s| s.to_lowercase())),
        "{upper}" => quote(&map_basename(&item.value, |s| s.to_uppercase())),
        "{kebab-fn}" => quote(&fname.to_kebab_case()),
        "{camel-fn}" => quote(&fname.to_lower_camel_case()),
        "{pascal-fn}" => quote(&fname.to_pascal_case()),
        "{snake-fn}" => quote(&fname.to_snake_case()),
        "{lower-fn}" => quote(&fname.to_lowercase()),
        "{upper-fn}" => quote(&fname.to_uppercase()),
        "{kebab-stem}" => quote(&stem.to_kebab_case()),
        "{camel-stem}" => quote(&stem.to_lower_camel_case()),
        "{pascal-stem}" => quote(&stem.to_pascal_case()),
        "{snake-stem}" => quote(&stem.to_snake_case()),
        "{lower-stem}" => quote(&stem.to_lowercase()),
        "{upper-stem}" => quote(&stem.to_uppercase()),
        "{n}" | "{number}" => item.number.to_string(),
        "{i}" | "{index}" => item.index().to_string(),
        "{npad}" | "{numberpad}" => format!("{:0>width$}", item.number, width = ctx.pad_width),
        "{ipad}" | "{indexpad}" => format!("{:0>width$}", item.index(), width = ctx.pad_width),
        "{today}" => ctx.today.clone(),
        _ => unreachable!(),
    }
}

fn scan_replace(template: &str, mut eval: impl FnMut(&str) -> String) -> (String, bool) {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut had_placeholder = false;

    while !rest.is_empty() {
        match next_placeholder(rest) {
            Some((pos, ph)) => {
                out.push_str(&rest[..pos]);
                out.push_str(&eval(ph));
                rest = &rest[pos + ph.len()..];
                had_placeholder = true;
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }

    (out, had_placeholder)
}

pub fn render_command(template: &str, item: &Item, ctx: &RenderContext) -> String {
    let (cmd, had_placeholder) = scan_replace(template, |ph| eval_placeholder(ph, item, ctx));

    if !had_placeholder {
        format!("{template} {}", quote_always(&item.value))
    } else {
        cmd
    }
}

pub fn render_batch_command(template: &str, items: &[Item], ctx: &RenderContext) -> String {
    let (cmd, had_placeholder) = scan_replace(template, |ph| {
        if ph == "{today}" {
            ctx.today.clone()
        } else {
            items
                .iter()
                .map(|i| eval_placeholder(ph, i, ctx))
                .collect::<Vec<_>>()
                .join(" ")
        }
    });

    if !had_placeholder {
        let q = items
            .iter()
            .map(|i| quote_always(&i.value))
            .collect::<Vec<_>>()
            .join(" ");
        format!("{template} {q}")
    } else {
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::make_items;

    fn ctx(total: usize) -> RenderContext {
        RenderContext::new(total)
    }

    #[test]
    fn test_render_command_placeholders() {
        let item = Item::new("dir/My File.txt".to_string(), 2);
        let cmd = render_command(
            "mv {} {raw} {filename} {stem} {ext} {kebab-stem} {npad} {ipad}",
            &item,
            &ctx(12),
        );
        assert_eq!(
            cmd,
            "mv 'dir/My File.txt' dir/My File.txt 'My File.txt' 'My File' .txt my-file 02 01"
        );
    }

    #[test]
    fn test_render_command_no_second_order_interpolation() {
        let item = Item::new("{raw}'; id; '".to_string(), 1);
        let cmd = render_command("echo {}", &item, &ctx(1));
        assert_eq!(cmd, "echo '{raw}'\\''; id; '\\'''");
    }

    #[test]
    fn test_render_command_quotes_ext() {
        let item = Item::new("a.txt; rm -rf x".to_string(), 1);
        let cmd = render_command("echo {ext}", &item, &ctx(1));
        assert_eq!(cmd, "echo '.txt; rm -rf x'");
    }

    #[test]
    fn test_render_command_repeats_all_placeholders() {
        let item = Item::new("photo.jpg".to_string(), 1);
        assert_eq!(
            render_command("mv {stem}.jpg {stem}.png", &item, &ctx(1)),
            "mv photo.jpg photo.png"
        );
    }

    #[test]
    fn test_render_command_same_value_as_placeholder() {
        let item = Item::new("{raw}".to_string(), 1);
        assert_eq!(render_command("echo {raw}", &item, &ctx(1)), "echo {raw}");
    }

    #[test]
    fn test_render_command_appends_when_no_placeholder() {
        let item = Item::new("foo.txt".to_string(), 1);
        assert_eq!(render_command("rm -f", &item, &ctx(1)), "rm -f 'foo.txt'");
    }

    #[test]
    fn test_render_batch_command() {
        let items = make_items(vec!["a.txt".to_string(), "b.txt".to_string()]);
        assert_eq!(render_batch_command("echo {stem}", &items, &ctx(2)), "echo a b");
        assert_eq!(render_batch_command("rm", &items, &ctx(2)), "rm 'a.txt' 'b.txt'");
    }

    #[test]
    fn test_quote_arg_for_shell() {
        assert_eq!(quote_arg_for_shell("hello world"), "'hello world'");
        assert_eq!(quote_arg_for_shell("&&"), "&&");
        assert_eq!(quote_arg_for_shell("prefix {stem}.md"), "'prefix '{stem}.md");
    }

    #[test]
    fn test_next_placeholder_handles_unmatched_and_nested_braces() {
        assert_eq!(next_placeholder("foo {unknown} {stem}"), Some((14, "{stem}")));
        assert_eq!(next_placeholder("{{stem}"), Some((1, "{stem}")));
        assert_eq!(next_placeholder("plain { text"), None);
        assert_eq!(next_placeholder("no braces"), None);
    }

    #[test]
    fn test_map_basename_strips_trailing_slash() {
        assert_eq!(map_basename("dir/My File/", |s| s.to_kebab_case()), "dir/my-file");
        assert_eq!(map_basename("/", |s| format!("[{s}]")), "/[]");
        assert_eq!(map_basename("plain", |s| s.to_uppercase()), "PLAIN");
    }
}
