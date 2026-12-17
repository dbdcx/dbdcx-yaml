//! Writes YAML in the flow or the block style, as yaml-cpp does for upstream: a string is plain where yaml-cpp writes
//! it plain, else double-quoted. A string that would read back as something else, such as "true" or "2024-01-15", is
//! double-quoted. The rules are translated from src/yaml_utils.cpp of duckdb_yaml (MIT License, Copyright (c) 2024-2026
//! Teague Sterling) and from the emitter of yaml-cpp (MIT License, Copyright (c) 2008-2015 Jesse Beder).

use crate::core::{self, Core};
use crate::node::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// `{a: 1, b: [x, y]}`, on one line
    Flow,
    /// Indented lines
    Block,
}

/// How strings with line breaks are written in the block style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Multiline {
    /// Literal in the block style
    Auto,
    /// As a literal block, `|` or `|-`, where it reads back as the same string
    Literal,
    /// Double-quoted, with `\n`
    Quoted,
}

/// The flow style, which yaml_extract and the other functions write.
pub fn flow(node: &Node) -> String {
    emit(node, Style::Flow, Multiline::Quoted, 2)
}

/// A node as YAML. A null is `~`.
pub fn emit(node: &Node, style: Style, multiline: Multiline, indent: usize) -> String {
    let literal = style == Style::Block && multiline != Multiline::Quoted;
    let mut emitter = Emitter {
        out: String::new(),
        literal,
        indent: indent.max(1),
    };
    match style {
        Style::Flow => emitter.flow(node),
        Style::Block => emitter.block(node, 0),
    }
    emitter.out
}

struct Emitter {
    out: String,
    /// Whether strings with line breaks are literal blocks
    literal: bool,
    indent: usize,
}

impl Emitter {
    fn flow(&mut self, node: &Node) {
        match node {
            Node::Scalar(_) => self.scalar(node, true),
            Node::Seq(items) => {
                self.out.push('[');
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        self.out.push_str(", ");
                    }
                    self.flow(item);
                }
                self.out.push(']');
            }
            Node::Map(entries) => {
                self.out.push('{');
                for (at, (key, value)) in entries.iter().enumerate() {
                    if at > 0 {
                        self.out.push_str(", ");
                    }
                    self.key(key, true);
                    self.out.push_str(": ");
                    self.flow(value);
                }
                self.out.push('}');
            }
        }
    }

    /// Writes a node that begins at this column, where the line already has what comes before it.
    fn block(&mut self, node: &Node, column: usize) {
        match node {
            Node::Seq(items) if !items.is_empty() => {
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        self.new_line(column);
                    }
                    // The item begins at the column of the indentation, after `-` and spaces
                    let inner = column + self.indent.max(2);
                    self.out.push('-');
                    self.out.push_str(&" ".repeat(inner - column - 1));
                    match item {
                        Node::Scalar(_) if self.is_literal(item) => self.literal(item, column + self.indent),
                        _ => self.block(item, inner),
                    }
                }
            }
            Node::Map(entries) if !entries.is_empty() => {
                for (at, (key, value)) in entries.iter().enumerate() {
                    if at > 0 {
                        self.new_line(column);
                    }
                    self.key(key, false);
                    self.out.push(':');
                    let nested = matches!(value, Node::Seq(v) if !v.is_empty())
                        || matches!(value, Node::Map(v) if !v.is_empty());
                    if nested {
                        self.new_line(column + self.indent);
                        self.block(value, column + self.indent);
                    } else if self.is_literal(value) {
                        self.out.push(' ');
                        self.literal(value, column + self.indent);
                    } else {
                        self.out.push(' ');
                        self.block(value, column + self.indent);
                    }
                }
            }
            Node::Seq(_) => self.out.push_str("[]"),
            Node::Map(_) => self.out.push_str("{}"),
            Node::Scalar(_) if self.is_literal(node) => self.literal(node, column + self.indent),
            Node::Scalar(_) => self.scalar(node, false),
        }
    }

    fn new_line(&mut self, column: usize) {
        self.out.push('\n');
        self.out.push_str(&" ".repeat(column));
    }

    /// Whether a scalar is written as a literal block.
    fn is_literal(&self, node: &Node) -> bool {
        match node {
            Node::Scalar(scalar) => self.literal && scalar.text.contains('\n') && fits_literal(&scalar.text),
            _ => false,
        }
    }

    /// A literal block whose lines are at this column.
    fn literal(&mut self, node: &Node, column: usize) {
        let Node::Scalar(scalar) = node else {
            return;
        };
        let text = &scalar.text;
        let (header, body) = match text.strip_suffix('\n') {
            Some(body) => ("|", body),
            None => ("|-", text.as_str()),
        };
        self.out.push_str(header);
        for line in body.split('\n') {
            self.out.push('\n');
            if !line.is_empty() {
                self.out.push_str(&" ".repeat(column));
                self.out.push_str(line);
            }
        }
    }

    fn scalar(&mut self, node: &Node, flow: bool) {
        let Node::Scalar(scalar) = node else {
            return;
        };
        if node.is_null() {
            self.out.push('~');
        } else if (scalar.string && changes_when_plain(&scalar.text)) || !is_plain(&scalar.text, flow) {
            double_quoted(&mut self.out, &scalar.text);
        } else {
            self.out.push_str(&scalar.text);
        }
    }

    /// Keys are written as yaml-cpp writes any string: plain where it can be.
    fn key(&mut self, key: &Node, flow: bool) {
        match key {
            Node::Scalar(_) if key.is_null() => self.out.push('~'),
            Node::Scalar(scalar) if is_plain(&scalar.text, flow) => self.out.push_str(&scalar.text),
            Node::Scalar(scalar) => double_quoted(&mut self.out, &scalar.text),
            _ => self.flow(key),
        }
    }
}

/// Whether yaml-cpp writes a string plain: not a null, no indicator at its start, nothing that ends a plain scalar in
/// it, no trailing space, and every character printable.
pub fn is_plain(text: &str, flow: bool) -> bool {
    if core::is_null(text) || text.ends_with(' ') {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    let next_is_blank = |at: usize| chars.get(at + 1).is_none_or(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
    let first = chars[0];
    let indicators: &[char] = if flow {
        &[
            '?', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`',
        ]
    } else {
        &[
            ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`',
        ]
    };
    if matches!(first, ' ' | '\t' | '\n' | '\r') || indicators.contains(&first) {
        return false;
    }
    let maybe_indicators: &[char] = if flow { &['-', ':'] } else { &['-', '?', ':'] };
    if maybe_indicators.contains(&first) && next_is_blank(0) {
        return false;
    }
    for (at, &c) in chars.iter().enumerate() {
        let ends = match c {
            ':' => next_is_blank(at) || (flow && matches!(chars.get(at + 1), Some(',' | ']' | '}'))),
            ',' | '?' | '[' | ']' | '{' | '}' => flow,
            ' ' => chars.get(at + 1) == Some(&'#'),
            '\n' | '\r' | '\t' | '\u{feff}' => true,
            _ => c.is_control(),
        };
        if ends {
            return false;
        }
    }
    true
}

/// A string in double quotes, with escapes.
pub fn double_quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            '\u{feff}' => out.push_str("\\ufeff"),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Whether a literal block, `|` or `|-`, reads back as exactly this string. A block cannot start with whitespace
/// without an indentation indicator, keep several trailing line breaks or spaces after the last one, or hold control
/// characters.
fn fits_literal(text: &str) -> bool {
    if text.starts_with([' ', '\t', '\n']) || text.ends_with("\n\n") {
        return false;
    }
    let Some(last) = text.rfind(|c| c != ' ' && c != '\t') else {
        return false;
    };
    if text.as_bytes()[last] == b'\n' && last + 1 != text.len() {
        return false;
    }
    !text.chars().any(|c| (c as u32) < 0x20 && c != '\n' && c != '\t')
}

/// Whether a string written plain could read back as something else: here, where it would not be a string under the
/// core schema or would be detected as a date, a time or a UUID, or in a YAML 1.1 parser.
pub fn changes_when_plain(text: &str) -> bool {
    core::classify(text) != Core::String
        || core::is_uuid(text)
        || core::temporal(text).is_some()
        || ambiguous_across_versions(text)
}

/// A string under the 1.2 core schema that a YAML 1.1 parser or a looser number parser reads as something else.
fn ambiguous_across_versions(text: &str) -> bool {
    let lower = text.to_lowercase();
    if matches!(
        lower.as_str(),
        "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null"
    ) {
        return true;
    }
    let Some(first) = text.chars().next() else {
        return false;
    };
    if !(first.is_ascii_digit() || matches!(first, '-' | '+' | '.')) {
        return false;
    }
    if first.is_ascii_digit() && looks_temporal(text) {
        // PyYAML reads 14:30 as the base-60 integer 870
        return true;
    }
    if text.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '_'))
        || (text.len() > 2 && lower.starts_with("0b"))
    {
        // 1_000 and 0b101 are integers in YAML 1.1
        return true;
    }
    text.parse::<f64>().is_ok() || is_hex_float(text)
}

/// Dates, times and timestamps in the looser forms of DuckDB's casts: `2024-1-5`, `2024/01/05`, `14:30`.
fn looks_temporal(text: &str) -> bool {
    let digits = |s: &str, max: usize| {
        let n = s.bytes().take_while(u8::is_ascii_digit).count();
        (n > 0 && n <= max).then_some(n)
    };
    let time = |s: &str| {
        let Some(hours) = digits(s, 2) else { return false };
        let Some(rest) = s[hours..].strip_prefix(':') else {
            return false;
        };
        let Some(minutes) = digits(rest, 2) else { return false };
        let rest = &rest[minutes..];
        match rest.strip_prefix(':') {
            None => rest.is_empty() || rest.starts_with(['+', '-', 'Z', ' ']),
            Some(rest) => digits(rest, 2).is_some(),
        }
    };
    if time(text) {
        return true;
    }
    let Some(year) = digits(text, 9) else { return false };
    let rest = &text[year..];
    let Some(separator) = rest.chars().next().filter(|c| matches!(c, '-' | '/' | '.')) else {
        return false;
    };
    let rest = &rest[1..];
    let Some(month) = digits(rest, 2) else { return false };
    let Some(rest) = rest[month..].strip_prefix(separator) else {
        return false;
    };
    let Some(day) = digits(rest, 2) else { return false };
    let rest = &rest[day..];
    rest.is_empty() || rest.strip_prefix(['T', ' ']).is_some_and(time)
}

/// `0x1F`, `0X1.8p3`: what C's strtod reads as a hexadecimal float.
fn is_hex_float(text: &str) -> bool {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let Some(rest) = unsigned.strip_prefix("0x").or_else(|| unsigned.strip_prefix("0X")) else {
        return false;
    };
    let (mantissa, exponent) = match rest.find(['p', 'P']) {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    let hex_digits = mantissa.chars().filter(char::is_ascii_hexdigit).count();
    hex_digits > 0
        && mantissa.chars().all(|c| c.is_ascii_hexdigit() || c == '.')
        && mantissa.matches('.').count() <= 1
        && exponent.is_none_or(|e| {
            let e = e.strip_prefix(['-', '+']).unwrap_or(e);
            !e.is_empty() && e.chars().all(|c| c.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{parse_all, parse_first};

    fn reformat(text: &str, style: Style) -> String {
        emit(&parse_first(text).unwrap(), style, Multiline::Auto, 2)
    }

    #[test]
    fn the_flow_style() {
        assert_eq!(reformat("name: John\nage: 30", Style::Flow), "{name: John, age: 30}");
        assert_eq!(
            reformat("{a: {b: [1, 2]}, c: ~, d: [], e: {}}", Style::Flow),
            "{a: {b: [1, 2]}, c: ~, d: [], e: {}}"
        );
        assert_eq!(reformat("a: 'x, y'", Style::Flow), "{a: \"x, y\"}");
        assert_eq!(reformat("a: x, y", Style::Flow), "{a: \"x, y\"}");
        assert_eq!(
            reformat("a: 'true'\nb: true\nc: '42'\nd: ''", Style::Flow),
            "{a: \"true\", b: true, c: \"42\", d: \"\"}"
        );
        assert_eq!(reformat("a: \"line\\nbreak\"", Style::Flow), "{a: \"line\\nbreak\"}");
        assert_eq!(reformat("~", Style::Flow), "~");
    }

    #[test]
    fn strings_that_change_when_plain_are_quoted() {
        for text in [
            "2024-01-15",
            "14:30",
            "14:30:00",
            "yes",
            "NO",
            "on",
            "y",
            ".inf",
            "0o17",
            "1e3",
            "null",
            "-inf",
        ] {
            assert!(changes_when_plain(text), "{text}");
        }
        for text in ["plain", "inf", "hello world", "John"] {
            assert!(!changes_when_plain(text), "{text}");
        }
    }

    #[test]
    fn plain_scalars_of_yaml_cpp() {
        assert!(is_plain("test@example.com", true));
        assert!(!is_plain("a: b", false));
        assert!(is_plain("a:b", true));
        assert!(!is_plain("a #b", false));
        assert!(!is_plain("- x", false));
        assert!(is_plain("-x", false));
        assert!(!is_plain("x ", false));
        assert!(!is_plain("*x", false));
        assert!(is_plain("Zoë", true));
    }

    #[test]
    fn the_block_style() {
        let text =
            "name: John\nitems:\n  - 1\n  - 2\nnested:\n  a: 1\n  list:\n    - x: 1\n      y: 2\n    - []\nempty: {}";
        assert_eq!(reformat(text, Style::Block), text);
        assert_eq!(reformat("[[1, 2], [3]]", Style::Block), "- - 1\n  - 2\n- - 3");
        let indented = emit(&parse_first("a:\n  b: [1]").unwrap(), Style::Block, Multiline::Auto, 4);
        assert_eq!(indented, "a:\n    b:\n        -   1");
    }

    #[test]
    fn literal_blocks_read_back_as_the_same_string() {
        let strings = [
            "a\nb",
            "a\nb\n",
            "a\n\nb",
            "a\nb\n\n",
            "  x\ny",
            "\nx",
            "\n",
            "x\n",
            "\ty\nz",
            "a\tb\nc",
            "a\r\nb",
            "a\n  indented\nb",
            "a\n   \nb",
            "a\n  ",
            "12\n34",
            "# c\n- x",
        ];
        for multiline in [Multiline::Auto, Multiline::Quoted] {
            for style in [Style::Block, Style::Flow] {
                let node = Node::Seq(strings.iter().map(|s| Node::string(*s)).collect());
                let map = Node::Map(vec![(Node::plain("k"), node.clone())]);
                for tree in [node, map] {
                    let text = emit(&tree, style, multiline, 2);
                    assert_eq!(parse_all(&text).unwrap(), [tree], "{text}");
                }
            }
        }
        let text = emit(&Node::string("a\nb"), Style::Block, Multiline::Auto, 2);
        assert_eq!(text, "|-\n  a\n  b");
    }
}
