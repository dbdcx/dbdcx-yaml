//! read_yaml, read_yaml_objects and parse_yaml: the rows of YAML documents and their columns. Planning reads a sample
//! for the columns, execution reads every file again and converts its rows. The rules follow src/yaml_reader*.cpp of
//! duckdb_yaml (MIT License, Copyright (c) 2024-2026 Teague Sterling), which also has the recovery of documents after a
//! syntax error and the stripping of document suffixes that are translated here.

use std::collections::HashMap;

use dbdcx::Error;
use dbdcx::arrow_array::RecordBatch;
use dbdcx::functions::Metadata;
use serde::{Deserialize, Serialize};

use crate::arguments::Arguments;
use crate::columns::{BatchBuilder, Column, Keys, Type, excerpt};
use crate::node::{self, Documents, Node, Stop};
use crate::path;
use crate::source::Compression;

/// The parameters of the functions, in the order of the manifest.
pub const READ_YAML: &[&str] = &[
    "source",
    "auto_detect",
    "columns",
    "records",
    "multi_document",
    "expand_root_sequence",
    "ignore_errors",
    "compression",
    "maximum_object_size",
    "strip_document_suffixes",
    "frontmatter_as_columns",
    "list_column_name",
    "sample_size",
    "maximum_sample_files",
];
pub const READ_YAML_OBJECTS: &[&str] = &[
    "source",
    "auto_detect",
    "ignore_errors",
    "compression",
    "maximum_object_size",
    "multi_document",
    "sample_size",
    "maximum_sample_files",
    "strip_document_suffixes",
];
pub const PARSE_YAML: &[&str] = &["yaml_string", "multi_document", "expand_root_sequence"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Function {
    ReadYaml,
    ReadYamlObjects,
    ParseYaml,
}

impl Function {
    fn name(self) -> &'static str {
        match self {
            Self::ReadYaml => "read_yaml",
            Self::ReadYamlObjects => "read_yaml_objects",
            Self::ParseYaml => "parse_yaml",
        }
    }
}

/// What `multi_document` says about files with several documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every document is a row
    Rows,
    /// Only the first document
    First,
    /// The first document is metadata of the rows of the others
    Frontmatter,
    /// All documents of a file are one row
    List,
}

impl Mode {
    fn parse(text: &str) -> Result<Self, Error> {
        Ok(match text.to_lowercase().as_str() {
            "true" | "rows" => Self::Rows,
            "false" | "first" => Self::First,
            "frontmatter" => Self::Frontmatter,
            "list" => Self::List,
            other => {
                return Err(Error::new(format!(
                    "Invalid multi_document mode '{other}'. Valid values are: true, false, 'rows', 'first', \
                     'frontmatter', 'list'"
                )));
            }
        })
    }
}

/// The options of a call.
pub struct Options {
    pub function: Function,
    pub auto_detect: bool,
    /// The types that `columns` declares
    pub columns: Vec<(String, Type)>,
    pub records: Option<String>,
    pub mode: Mode,
    pub expand_root_sequence: bool,
    pub ignore_errors: bool,
    pub compression: Compression,
    pub maximum_object_size: u64,
    pub strip_document_suffixes: bool,
    pub frontmatter_as_columns: bool,
    pub list_column_name: String,
    pub sample_size: u64,
    pub maximum_sample_files: u64,
}

impl Options {
    pub fn new(metadata: &Metadata, function: Function) -> Result<Self, Error> {
        let parameters = match function {
            Function::ReadYaml => READ_YAML,
            Function::ReadYamlObjects => READ_YAML_OBJECTS,
            Function::ParseYaml => PARSE_YAML,
        };
        let name = function.name();
        let arguments = Arguments::new(metadata, name, parameters)?;
        let has = |parameter: &str| parameters.contains(&parameter);
        let bool = |parameter: &str, default: bool| match has(parameter) {
            true => Ok::<_, Error>(arguments.bool(parameter)?.unwrap_or(default)),
            false => Ok(default),
        };
        let text = |parameter: &str| match has(parameter) {
            true => arguments.string(parameter),
            false => Ok(None),
        };
        // An empty text is the default, as a host may pass no NULL for an argument before others
        let string = |parameter: &str| Ok::<_, Error>(text(parameter)?.filter(|text| !text.is_empty()));
        let limit = |parameter: &str, default: u64| match has(parameter) {
            true => match arguments.integer(parameter)? {
                None => Ok(default),
                Some(-1) => Ok(u64::MAX),
                Some(value) if value > 0 => Ok(value as u64),
                Some(_) => Err(Error::new(format!(
                    "{name} \"{parameter}\" parameter must be positive, or -1 for no limit"
                ))),
            },
            false => Ok(default),
        };
        let mut options = Self {
            function,
            auto_detect: bool("auto_detect", true)?,
            columns: vec![],
            records: None,
            mode: Mode::Rows,
            expand_root_sequence: bool("expand_root_sequence", true)?,
            ignore_errors: bool("ignore_errors", false)?,
            compression: Compression::Auto,
            maximum_object_size: 16 * 1024 * 1024,
            strip_document_suffixes: bool("strip_document_suffixes", true)?,
            frontmatter_as_columns: bool("frontmatter_as_columns", true)?,
            list_column_name: "documents".into(),
            sample_size: limit("sample_size", 20480)?,
            maximum_sample_files: limit("maximum_sample_files", 32)?,
        };
        if let Some(mode) = string("multi_document")? {
            options.mode = Mode::parse(&mode)?;
        }
        if let Some(compression) = string("compression")? {
            options.compression = Compression::parse(&compression)?;
        }
        if has("maximum_object_size")
            && let Some(size) = arguments.integer("maximum_object_size")?
        {
            options.maximum_object_size = u64::try_from(size)
                .ok()
                .filter(|size| *size > 0)
                .ok_or("maximum_object_size must be a positive integer")?;
        }
        if let Some(records) = text("records")? {
            if records.is_empty() {
                return Err(Error::new("read_yaml \"records\" parameter cannot be an empty string"));
            }
            // The records are the sequence that the path points to
            options.records = Some(records);
            options.expand_root_sequence = false;
        }
        if let Some(name) = text("list_column_name")? {
            if name.is_empty() {
                return Err(Error::new("list_column_name cannot be empty"));
            }
            options.list_column_name = name;
        }
        if let Some(columns) = string("columns")? {
            options.columns = declared_columns(&columns)?;
        }
        if function != Function::ReadYaml && matches!(options.mode, Mode::Frontmatter | Mode::List) {
            options.mode = Mode::Rows;
        }
        if function == Function::ParseYaml {
            // Every document of the text decides the columns
            options.sample_size = u64::MAX;
        }
        Ok(options)
    }
}

/// The columns of `columns`: a YAML or JSON map of names and types, e.g. `{id: BIGINT, tags: "VARCHAR[]"}`.
fn declared_columns(text: &str) -> Result<Vec<(String, Type)>, Error> {
    let invalid = || Error::new("columns must be a map of names and types, e.g. '{name: VARCHAR, id: INTEGER}'");
    let node = node::parse_first(text).map_err(|_| invalid())?;
    let Node::Map(entries) = node else {
        return Err(invalid());
    };
    let column = |(key, value): &(Node, Node)| {
        let name = key.key().to_owned();
        let type_name = value
            .scalar()
            .ok_or_else(|| Error::new(format!("Column type for '{name}' must be a string type name")))?;
        let column_type = Type::parse(type_name)
            .ok_or_else(|| Error::new(format!("Invalid type '{type_name}' for column '{name}'")))?;
        Ok((name, column_type))
    };
    entries.iter().map(column).collect()
}

/// The documents of a text. With `ignore_errors`, a text with a syntax error gives the documents that parse alone.
pub fn documents(text: &str, options: &Options, stop: Stop) -> Result<Documents, Error> {
    let stripped;
    let text = if options.strip_document_suffixes && options.function != Function::ParseYaml {
        stripped = strip_document_suffixes(text);
        &stripped
    } else {
        text
    };
    let stop = if options.mode == Mode::First { Stop::First } else { stop };
    match node::parse(text, stop) {
        Ok(documents) => Ok(documents),
        Err(_) if options.ignore_errors => Ok(Documents {
            documents: recover(text),
            complete: true,
        }),
        Err(error) if options.function == Function::ParseYaml => {
            Err(Error::new(format!("Failed to parse YAML: {error}")))
        }
        Err(error) => Err(Error::new(format!("Error parsing YAML file: {error}"))),
    }
}

/// The rows of the documents of a file, and its frontmatter in the frontmatter mode.
#[derive(Debug, Default)]
pub struct Rows {
    pub frontmatter: Option<Node>,
    pub rows: Vec<Node>,
}

pub fn rows(mut documents: Vec<Node>, options: &Options) -> Result<Rows, Error> {
    if options.function == Function::ReadYamlObjects {
        return Ok(Rows {
            frontmatter: None,
            rows: documents,
        });
    }
    if options.mode == Mode::Frontmatter {
        if documents.len() < 2 {
            if options.ignore_errors {
                return Ok(Rows::default());
            }
            return Err(Error::new(
                "FRONTMATTER mode requires at least 2 documents (frontmatter + data)",
            ));
        }
        let frontmatter = documents.remove(0);
        return Ok(Rows {
            frontmatter: Some(frontmatter),
            rows: expand(documents, options.expand_root_sequence),
        });
    }
    let Some(records) = &options.records else {
        return Ok(Rows {
            frontmatter: None,
            rows: expand(documents, options.expand_root_sequence),
        });
    };
    let mut rows = vec![];
    for document in &documents {
        match path::navigate(document, records) {
            Some(Node::Seq(items)) => rows.extend(items.iter().filter(|item| matches!(item, Node::Map(_))).cloned()),
            _ if options.ignore_errors => {}
            Some(node) if !node.is_null() => {
                return Err(Error::new(format!(
                    "Records path '{records}' does not point to a sequence/array"
                )));
            }
            _ => {
                return Err(Error::new(format!(
                    "Records path '{records}' not found in YAML document"
                )));
            }
        }
    }
    Ok(Rows {
        frontmatter: None,
        rows,
    })
}

/// A root sequence is its items, if they are expanded; a null document is a row of NULLs, as in read_json.
fn expand(documents: Vec<Node>, expand_root_sequence: bool) -> Vec<Node> {
    let mut rows = vec![];
    for document in documents {
        match document {
            Node::Seq(items) if expand_root_sequence => rows.extend(items),
            document => rows.push(document),
        }
    }
    rows
}

/// What planning saw of the files.
#[derive(Debug, Default)]
pub struct Sample {
    pub rows: Vec<Node>,
    /// The frontmatter of each file, in the frontmatter mode
    pub frontmatters: Vec<Node>,
    /// The documents of the files, in the list mode
    pub documents: Vec<Node>,
    /// Whether there are rows that the sample did not see
    pub truncated: bool,
    pub files: u64,
}

impl Sample {
    pub fn is_full(&self, options: &Options) -> bool {
        self.files >= options.maximum_sample_files || self.rows.len() as u64 >= options.sample_size
    }

    /// The stop of the parser for the next file: only the rows mode parses no more than the sample needs. Recovery
    /// after a syntax error gives other documents than the part before it.
    pub fn stop(&self, options: &Options) -> Stop {
        if options.mode == Mode::Rows && options.records.is_none() && !options.ignore_errors {
            let rows = options.sample_size.saturating_sub(self.rows.len() as u64);
            Stop::Rows {
                expand_root: options.expand_root_sequence && options.function != Function::ReadYamlObjects,
                rows,
            }
        } else {
            Stop::Never
        }
    }

    /// Adds the documents of a file.
    pub fn add(&mut self, documents: Documents, options: &Options) -> Result<(), Error> {
        self.files += 1;
        self.truncated |= !documents.complete;
        if options.mode == Mode::List {
            self.documents.extend(documents.documents);
            return Ok(());
        }
        let rows = rows(documents.documents, options)?;
        self.frontmatters.extend(rows.frontmatter);
        for row in rows.rows {
            if self.rows.len() as u64 >= options.sample_size {
                self.truncated = true;
                break;
            }
            self.rows.push(row);
        }
        Ok(())
    }
}

/// How the rows become columns.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Layout {
    /// Columns of the keys of maps, after `meta` columns of the frontmatter. With `whole`, the frontmatter is one
    /// column
    Keys { meta: usize, whole: bool },
    /// One column holds each row
    Value,
    /// One row for each file, with its documents in one column
    List,
}

/// What planning found out, for the execution. The plan data is this as JSON.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct Plan {
    pub columns: Vec<Column>,
    pub layout: Layout,
    /// The rows of the sample, an estimate for the execution
    pub rows: u64,
}

impl Plan {
    pub fn new(sample: &Sample, options: &Options) -> Result<Self, Error> {
        let finish = |column_type: Type| {
            let column_type = column_type.resolve();
            if sample.truncated {
                column_type.widen_integers()
            } else {
                column_type
            }
        };
        let rows = sample.rows.len() as u64;
        let value = |name: &str, column_type: Type| Plan {
            columns: vec![Column {
                name: name.into(),
                column_type,
            }],
            layout: Layout::Value,
            rows,
        };
        if options.mode == Mode::List {
            let element = sample
                .documents
                .iter()
                .fold(Type::Null, |t, document| t.merge(Type::of(document)));
            let element = finish(element);
            let column_type = if element == Type::Json {
                Type::Json
            } else {
                Type::List(Box::new(element))
            };
            return Ok(Plan {
                columns: vec![Column {
                    name: options.list_column_name.clone(),
                    column_type,
                }],
                layout: Layout::List,
                rows: sample.files,
            });
        }
        let detect = |node: &Node| {
            if options.auto_detect {
                Type::of(node)
            } else {
                Type::Varchar
            }
        };
        if options.function == Function::ReadYamlObjects {
            let column_type = sample.rows.iter().fold(Type::Null, |t, row| t.merge(detect(row)));
            return Ok(value("yaml", finish(column_type)));
        }
        let mut columns = vec![];
        let mut meta = 0;
        let mut whole = false;
        if options.mode == Mode::Frontmatter {
            if sample.frontmatters.is_empty() && !options.ignore_errors {
                return Err(Error::new(
                    "FRONTMATTER mode requires at least 2 documents (frontmatter + data)",
                ));
            }
            if options.frontmatter_as_columns {
                let mut keys = Keys::default();
                for frontmatter in &sample.frontmatters {
                    keys.add(frontmatter, options.auto_detect);
                }
                for name in keys.names {
                    let column_type = finish(keys.types[&name].clone());
                    columns.push(Column {
                        name: format!("meta_{name}"),
                        column_type,
                    });
                }
            } else {
                whole = true;
                columns.push(Column {
                    name: "frontmatter".into(),
                    column_type: Type::Yaml,
                });
            }
            meta = columns.len();
        }
        let value_name = if options.function == Function::ParseYaml {
            "yaml"
        } else {
            "value"
        };
        if sample.rows.is_empty() {
            if !options.ignore_errors && options.function != Function::ParseYaml {
                return Err(Error::new("No valid YAML documents found"));
            }
            if columns.is_empty() {
                return Ok(value("yaml", Type::Varchar));
            }
        }
        // A row that is not a map has no keys for columns. So that it is not lost, such rows are one column
        let has_keys = sample
            .rows
            .iter()
            .any(|row| matches!(row, Node::Map(e) if !e.is_empty()));
        let other_rows = sample
            .rows
            .iter()
            .any(|row| !matches!(row, Node::Map(_)) && !row.is_null());
        if options.columns.is_empty() && options.mode != Mode::Frontmatter && (!has_keys || other_rows) {
            let kind = |node: &Node| std::mem::discriminant(node);
            let mut kinds = sample.rows.iter().filter(|row| !row.is_null()).map(kind);
            let first = kinds.next();
            // Maps, sequences and scalars have no common type, so YAML holds them
            let column_type = if !options.auto_detect {
                Type::Varchar
            } else if kinds.any(|k| Some(k) != first) {
                Type::Yaml
            } else {
                finish(sample.rows.iter().fold(Type::Null, |t, row| t.merge(Type::of(row))))
            };
            return Ok(value(value_name, column_type));
        }
        let mut keys = Keys {
            yaml: true,
            ..Keys::default()
        };
        for row in &sample.rows {
            keys.add(row, options.auto_detect);
        }
        let declared: HashMap<_, _> = options.columns.iter().cloned().collect();
        if keys.names.is_empty() {
            keys.names = options.columns.iter().map(|(name, _)| name.clone()).collect();
        }
        for name in keys.names {
            let column_type = match declared.get(&name) {
                Some(declared) => declared.clone(),
                None => finish(keys.types.get(&name).cloned().unwrap_or(Type::Null)),
            };
            columns.push(Column { name, column_type });
        }
        Ok(Plan {
            columns,
            layout: Layout::Keys { meta, whole },
            rows,
        })
    }
}

/// Converts the rows of a file into batches.
pub struct Converter<'a> {
    plan: &'a Plan,
    ignore_errors: bool,
    frontmatter: Option<Node>,
    rows: std::vec::IntoIter<Node>,
    /// The column of each key
    keys: HashMap<&'a str, usize>,
    builder: BatchBuilder,
}

impl<'a> Converter<'a> {
    pub fn new(plan: &'a Plan, options: &Options, documents: Vec<Node>) -> Result<Self, Error> {
        let (frontmatter, rows) = match plan.layout {
            Layout::List => (None, vec![Node::Seq(documents)]),
            _ => {
                let rows = rows(documents, options)?;
                (rows.frontmatter, rows.rows)
            }
        };
        let meta = match plan.layout {
            Layout::Keys { meta, .. } => meta,
            _ => 0,
        };
        let keys = plan
            .columns
            .iter()
            .enumerate()
            .skip(meta)
            .map(|(at, c)| (c.name.as_str(), at))
            .collect();
        Ok(Self {
            plan,
            ignore_errors: options.ignore_errors,
            frontmatter,
            rows: rows.into_iter(),
            keys,
            builder: BatchBuilder::new(&plan.columns),
        })
    }

    /// The next batch; None after the last row.
    pub fn next_batch(&mut self) -> Result<Option<RecordBatch>, Error> {
        let strict = !self.ignore_errors;
        while !self.builder.is_full() {
            let Some(row) = self.rows.next() else {
                break;
            };
            match self.plan.layout {
                // In the list layout, the row is the sequence of the documents: a list, or a JSON array
                Layout::Value | Layout::List => self.builder.columns[0].append(Some(&row), strict)?,
                Layout::Keys { meta, whole } => {
                    if !matches!(row, Node::Map(_)) && !row.is_null() {
                        if strict {
                            let row = match &row {
                                Node::Scalar(scalar) => format!("\"{}\"", excerpt(&scalar.text)),
                                _ => "a sequence".into(),
                            };
                            return Err(Error::new(format!(
                                "Cannot read row {row} as columns, because it is not a map. A schema comes from a \
                                 sample of the rows. Increase 'sample_size' (-1 reads every row), or set \
                                 'ignore_errors' to skip this row."
                            )));
                        }
                        continue;
                    }
                    self.append_keys(&row, meta, whole)?;
                }
            }
            self.builder.end_row();
        }
        if self.builder.rows() == 0 {
            return Ok(None);
        }
        self.builder.finish().map(Some)
    }

    fn append_keys(&mut self, row: &Node, meta: usize, whole: bool) -> Result<(), Error> {
        let strict = !self.ignore_errors;
        let columns = &mut self.builder.columns;
        for (at, column) in columns.iter_mut().enumerate().take(meta) {
            let value = match &self.frontmatter {
                Some(frontmatter) if whole => Some(frontmatter),
                Some(frontmatter) => frontmatter.get(&self.plan.columns[at].name["meta_".len()..]),
                None => None,
            };
            column.append(value, strict)?;
        }
        let mut filled = vec![false; columns.len()];
        if let Node::Map(entries) = row {
            for (key, value) in entries {
                // Of a repeated key, the first one
                let Some(&at) = self.keys.get(key.key()) else {
                    continue;
                };
                if !filled[at] {
                    filled[at] = true;
                    columns[at].append(Some(value), strict)?;
                }
            }
        }
        for (column, filled) in columns.iter_mut().zip(filled).skip(meta) {
            if !filled {
                column.append_null();
            }
        }
        Ok(())
    }
}

/// The documents that parse alone, of a text with a syntax error: the parts between `---` lines.
fn recover(text: &str) -> Vec<Node> {
    let text = text.replace("\r\n", "\n");
    let mut parts = vec![];
    let mut previous = 0;
    if !text.starts_with("---") {
        match text.find("\n---") {
            Some(at) => {
                parts.push(text[..at].to_owned());
                previous = at + 1;
            }
            None => previous = text.len(),
        }
        if previous == text.len() {
            parts.push(text.clone());
        }
    }
    while let Some(at) = text[previous..].find("\n---").map(|at| at + previous) {
        if at > previous {
            parts.push(text[previous..at].to_owned());
        }
        previous = at + "\n---".len();
    }
    if previous < text.len() {
        parts.push(text[previous..].to_owned());
    }
    let mut documents = vec![];
    for (at, part) in parts.into_iter().enumerate() {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // The rest of a `---` line, e.g. a tag, needs the `---` back
        let part = if at > 0 && !part.starts_with("---") {
            format!("---{part}")
        } else {
            part
        };
        if let Ok(document) = node::parse_first(&part)
            && !document.is_null()
        {
            documents.push(document);
        }
    }
    documents
}

/// Removes words after the tag and the anchor of `---` lines, e.g. Unity's `stripped` in `--- !u!1 &12345 stripped`.
pub fn strip_document_suffixes(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(strip_line).collect();
    lines.join("\n")
}

fn strip_line(line: &str) -> String {
    let Some(header) = line.strip_prefix("---") else {
        return line.to_owned();
    };
    let blank = |c: char| c == ' ' || c == '\t';
    let token_end = |s: &str, at: usize| at + s[at..].find(blank).unwrap_or(s.len() - at);
    let skip_blanks = |s: &str, at: usize| at + s[at..].find(|c: char| !blank(c)).unwrap_or(s.len() - at);
    let mut at = skip_blanks(header, 0);
    let mut end = 0;
    if header[at..].starts_with('!') {
        end = token_end(header, at);
        at = skip_blanks(header, end);
    }
    if header[at..].starts_with('&') {
        end = token_end(header, at);
    }
    if end > 0 {
        return format!("---{}", &header[..end]);
    }
    let word = &header[at..];
    if word.is_empty() || word.contains([':', '{', '[', ' ', '\t']) {
        return line.to_owned();
    }
    // A bare word at the end of the line
    "---".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_are_stripped() {
        assert_eq!(strip_line("--- !u!1 &12345 stripped"), "--- !u!1 &12345");
        assert_eq!(strip_line("--- !tag suffix"), "--- !tag");
        assert_eq!(strip_line("--- stripped"), "---");
        assert_eq!(strip_line("--- {a: 1}"), "--- {a: 1}");
        assert_eq!(strip_line("---"), "---");
        assert_eq!(strip_line("a: 1"), "a: 1");
    }

    #[test]
    fn documents_are_recovered_after_a_syntax_error() {
        let documents = recover("a: 1\n---\nb: [unclosed\n---\nc: 3\n---\n# comment\n");
        assert_eq!(documents.len(), 2);
        assert_eq!(documents[0].get("a"), Some(&Node::plain("1")));
        assert_eq!(documents[1].get("c"), Some(&Node::plain("3")));
        let documents = recover("---\nx: 1\n---\ny: [");
        assert_eq!(documents.len(), 1);
    }

    #[test]
    fn declared_columns_are_a_map() {
        let columns = declared_columns("{id: BIGINT, tags: \"VARCHAR[]\"}").unwrap();
        assert_eq!(columns[1], ("tags".into(), Type::List(Box::new(Type::Varchar))));
        assert!(declared_columns("not_a_map").is_err());
        let error = declared_columns("{name: INVALID_TYPE}").unwrap_err();
        assert_eq!(error.0, "Invalid type 'INVALID_TYPE' for column 'name'");
    }
}
