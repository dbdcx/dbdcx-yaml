//! read_yaml_frontmatter: the YAML between `---` lines at the start of text files such as Markdown. Translated from
//! src/yaml_frontmatter.cpp of duckdb_yaml (MIT License, Copyright (c) 2024-2026 Teague Sterling).

use dbdcx::Error;
use dbdcx::functions::Metadata;
use serde::{Deserialize, Serialize};

use crate::arguments::Arguments;
use crate::columns::{BatchBuilder, Column, Keys, Type};
use crate::node::{self, Node};

pub const READ_YAML_FRONTMATTER: &[&str] = &["source", "as_yaml_objects", "content", "filename"];

pub struct Options {
    /// The frontmatter as one column of YAML, instead of a column for each key
    pub as_yaml_objects: bool,
    /// A column `content` with the text after the frontmatter
    pub content: bool,
    /// A column `filename` with the path of the file
    pub filename: bool,
}

impl Options {
    pub fn new(metadata: &Metadata) -> Result<Self, Error> {
        let arguments = Arguments::new(metadata, "read_yaml_frontmatter", READ_YAML_FRONTMATTER)?;
        Ok(Self {
            as_yaml_objects: arguments.bool("as_yaml_objects")?.unwrap_or(false),
            content: arguments.bool("content")?.unwrap_or(false),
            filename: arguments.bool("filename")?.unwrap_or(false),
        })
    }
}

/// The frontmatter of a text and the text after it; None without frontmatter. The frontmatter begins with a line `---`
/// at the start of the text, after a byte order mark, and ends with a line `---` or `...`.
pub fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !is_delimiter(text, false) {
        return None;
    }
    let start = line_end(text, 0);
    let mut line = start;
    while line <= text.len() {
        if is_delimiter(&text[line..], true) {
            let frontmatter = text[start..line].strip_suffix('\n').unwrap_or(&text[start..line]);
            let frontmatter = frontmatter.strip_suffix('\r').unwrap_or(frontmatter);
            return Some((frontmatter, &text[line_end(text, line)..]));
        }
        match text[line..].find('\n') {
            Some(at) => line += at + 1,
            None => break,
        }
    }
    None
}

/// Whether a line is exactly `---`, or `...` too, followed by spaces or tabs.
fn is_delimiter(line: &str, document_end: bool) -> bool {
    let rest = match line.strip_prefix("---") {
        Some(rest) => rest,
        None if document_end => match line.strip_prefix("...") {
            Some(rest) => rest,
            None => return false,
        },
        None => return false,
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    rest.is_empty() || rest.starts_with(['\n', '\r'])
}

/// The start of the line after the one at `at`.
fn line_end(text: &str, at: usize) -> usize {
    match text[at..].find('\n') {
        Some(end) => at + end + 1,
        None => text.len(),
    }
}

/// The columns of the files, and the rows of the frontmatter that planning parsed.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct Plan {
    pub columns: Vec<Column>,
    pub rows: u64,
}

/// Infers the columns from the frontmatter of the files that planning read; a file without a map adds none.
#[derive(Default)]
pub struct Inference {
    keys: Keys,
    rows: u64,
}

impl Inference {
    pub fn add(&mut self, text: &str) {
        let Some((frontmatter, _)) = split(text).filter(|(frontmatter, _)| !frontmatter.is_empty()) else {
            return;
        };
        self.rows += 1;
        if let Ok(node @ Node::Map(_)) = node::parse_first(frontmatter) {
            self.keys.add(&node, true);
        }
    }

    pub fn finish(self, options: &Options) -> Plan {
        let column = |name: &str, column_type| Column {
            name: name.into(),
            column_type,
        };
        let mut columns = vec![];
        if options.filename {
            columns.push(column("filename", Type::Varchar));
        }
        if options.as_yaml_objects || self.keys.names.is_empty() {
            columns.push(column("frontmatter", Type::Varchar));
        } else {
            for name in &self.keys.names {
                columns.push(column(name, self.keys.types[name].clone().resolve()));
            }
        }
        if options.content {
            columns.push(column("content", Type::Varchar));
        }
        Plan {
            columns,
            rows: self.rows,
        }
    }
}

/// Appends the row of a file to a batch; nothing for a file without frontmatter. A value that does not fit its column
/// is NULL, and so are all of them if the frontmatter is no map.
pub fn append(batch: &mut BatchBuilder, plan: &Plan, options: &Options, path: &str, text: &str) -> Result<(), Error> {
    let Some((frontmatter, content)) = split(text).filter(|(frontmatter, _)| !frontmatter.is_empty()) else {
        return Ok(());
    };
    node::check_size(frontmatter, "read_yaml_frontmatter")?;
    let document = node::parse_first(frontmatter).ok();
    for (column, builder) in plan.columns.iter().zip(&mut batch.columns) {
        let value = match column.name.as_str() {
            "filename" if options.filename => Some(Node::string(path)),
            "content" if options.content => Some(Node::string(content)),
            "frontmatter" if options.as_yaml_objects => Some(Node::string(frontmatter)),
            // Also the column `frontmatter` of files without keys, which is NULL
            name => document.as_ref().and_then(|document| document.get(name)).cloned(),
        };
        builder.append(value.as_ref(), false)?;
    }
    batch.end_row();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters() {
        assert_eq!(split("---\ntitle: A\n---\nbody\n"), Some(("title: A", "body\n")));
        assert_eq!(
            split("\u{feff}---\r\ntitle: A\r\n...\r\nbody"),
            Some(("title: A", "body"))
        );
        assert_eq!(split("---\n---\nbody"), Some(("", "body")));
        assert_eq!(split("----\ntitle: A\n----\nbody"), None);
        assert_eq!(split("---foo\ntitle: A\n---\n"), None);
        assert_eq!(split("---\ntitle: A\n"), None);
        assert_eq!(split("---  \ntext: |\n  ---\n---\n"), Some(("text: |\n  ---", "")));
        assert_eq!(split("# no frontmatter"), None);
    }
}
