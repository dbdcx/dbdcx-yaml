//! The scalar functions. Each takes YAML as text, parses the first document (yaml_to_json all of them) and answers for
//! each row. Their results follow upstream's tests, see src/yaml_extraction_functions.cpp,
//! src/yaml_scalar_functions.cpp and src/yaml_unnest_functions.cpp of duckdb_yaml (MIT License, Copyright (c) 2024-2026
//! Teague Sterling).

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{BooleanBuilder, Int64Builder, ListBuilder, StringBuilder};
use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::Int64Type;
use dbdcx::arrow_array::{Array, ArrayRef, RecordBatch};
use dbdcx::arrow_buffer::Buffer;
use dbdcx::arrow_schema::{DataType, Field, Schema};
use dbdcx::functions::{
    Description, HostContext, Metadata, Reporter, ScalarFunction, ScalarRunContext, ScalarWork, ScalarWorker,
    read_batch,
};
use dbdcx::schemas::functions::ArgumentSource;

use crate::emit::{self, Multiline, Style};
use crate::json;
use crate::node::{self, Node};
use crate::path;

/// The type of the result of a function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Varchar,
    Json,
    Bool,
    BigInt,
    VarcharList,
}

/// A result.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Text(String),
    Bool(bool),
    Int(i64),
    List(Vec<String>),
}

/// An argument in a row, in the type of its parameter: varchar or json, or bigint.
#[derive(Clone, Copy, Debug)]
pub enum Argument<'a> {
    Null,
    Text(&'a str),
    Integer(i64),
}

impl<'a> Argument<'a> {
    /// The text; None for NULL.
    pub fn text(self) -> Option<&'a str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// A scalar function of YAML texts, with an argument for each parameter.
pub trait Yaml: 'static {
    const NAME: &'static str;
    const RESULT: Kind;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error>;
}

/// The evaluator of a [`Yaml`] function.
pub struct Evaluator<F> {
    arguments: Arguments,
    function: PhantomData<F>,
}

impl<F: Yaml> ScalarFunction for Evaluator<F> {
    async fn describe_call(_: &Metadata, _: &HostContext) -> Result<Description, Error> {
        let field = |data_type| Field::new("result", data_type, true);
        let result = match F::RESULT {
            Kind::Varchar => field(DataType::Utf8),
            Kind::Json => field(DataType::Utf8).with_metadata(HashMap::from([("dbdcx:type".into(), "JSON".into())])),
            Kind::Bool => field(DataType::Boolean),
            Kind::BigInt => field(DataType::Int64),
            Kind::VarcharList => field(DataType::List(Arc::new(element()))),
        };
        Description::from_schema(&Schema::new(vec![result]))
    }

    async fn run(metadata: &Metadata, cx: &mut ScalarRunContext<'_>) -> Result<(), Error> {
        cx.yield_work(ScalarWork::new(Self::worker).constant_state(metadata.bytes()))
            .await?;
        Ok(())
    }
}

impl<F: Yaml> Evaluator<F> {
    async fn worker(state: &Buffer, worker: &mut ScalarWorker<'_>) -> Result<Vec<u8>, Error> {
        let metadata = Metadata::parse(state.to_vec())?;
        let mut evaluator = Self {
            arguments: Arguments::new(&metadata)?,
            function: PhantomData,
        };
        worker
            .map_batches(async |batch, cx| evaluator.evaluate(batch, cx).await)
            .await?;
        Ok(Vec::new())
    }

    async fn evaluate(&mut self, batch: &RecordBatch, cx: &mut Reporter) -> Result<ArrayRef, Error> {
        let columns = self.arguments.columns(batch)?;
        let mut results = Results::new(F::RESULT, batch.num_rows());
        let mut arguments = Vec::with_capacity(columns.len());
        for row in 0..batch.num_rows() {
            arguments.clear();
            for column in &columns {
                arguments.push(argument(column, row)?);
            }
            results.push(F::evaluate(&arguments)?)?;
            if row % 1024 == 1023 && cx.should_yield() {
                cx.yield_now().await;
            }
        }
        Ok(results.finish())
    }
}

fn element() -> Field {
    Field::new("element", DataType::Utf8, true)
}

/// Where the arguments of a call are: columns of the input batches, or constants in the metadata.
struct Arguments {
    sources: Vec<Source>,
}

enum Source {
    Input(usize),
    Constant(ArrayRef),
}

impl Arguments {
    fn new(metadata: &Metadata) -> Result<Self, Error> {
        let root = metadata.root();
        let constants = root
            .scalar_arguments()
            .map(|values| read_batch(values.bytes()))
            .transpose()?;
        let mut sources = vec![];
        for (position, argument) in root.arguments().unwrap_or_default().iter().enumerate() {
            let invalid = |problem: &str| Error::new(format!("argument {} {problem}", position + 1));
            let argument = argument
                .data_as_scalar_argument()
                .ok_or_else(|| invalid("is not a scalar"))?;
            sources.push(match argument.source() {
                ArgumentSource::Input => Source::Input(argument.field_index() as usize),
                _ if !argument.value_available() => return Err(invalid("is not known")),
                _ => {
                    let column = constants
                        .as_ref()
                        .and_then(|values| values.columns().get(argument.field() as usize));
                    Source::Constant(column.ok_or_else(|| invalid("has no value"))?.clone())
                }
            });
        }
        Ok(Self { sources })
    }

    /// The column of each argument for a batch; a constant has one row.
    fn columns(&self, batch: &RecordBatch) -> Result<Vec<(ArrayRef, bool)>, Error> {
        let column = |source: &Source| match source {
            Source::Input(index) => batch
                .columns()
                .get(*index)
                .map(|column| (column.clone(), false))
                .ok_or_else(|| Error::new("an argument is missing in the input")),
            Source::Constant(column) => Ok((column.clone(), true)),
        };
        self.sources.iter().map(column).collect()
    }
}

/// The value of an argument in a row.
fn argument((column, constant): &(ArrayRef, bool), row: usize) -> Result<Argument<'_>, Error> {
    let row = if *constant { 0 } else { row };
    if column.is_null(row) {
        return Ok(Argument::Null);
    }
    Ok(match column.data_type() {
        DataType::Utf8 => Argument::Text(column.as_string::<i32>().value(row)),
        DataType::Int64 => Argument::Integer(column.as_primitive::<Int64Type>().value(row)),
        other => return Err(Error::new(format!("an argument has the type {other}"))),
    })
}

/// The results of a batch.
enum Results {
    Text(StringBuilder),
    Bool(BooleanBuilder),
    Int(Int64Builder),
    List(ListBuilder<StringBuilder>),
}

impl Results {
    fn new(kind: Kind, rows: usize) -> Self {
        match kind {
            Kind::Varchar | Kind::Json => Self::Text(StringBuilder::with_capacity(rows, rows * 16)),
            Kind::Bool => Self::Bool(BooleanBuilder::with_capacity(rows)),
            Kind::BigInt => Self::Int(Int64Builder::with_capacity(rows)),
            Kind::VarcharList => Self::List(ListBuilder::new(StringBuilder::new()).with_field(element())),
        }
    }

    fn push(&mut self, value: Value) -> Result<(), Error> {
        match (self, value) {
            (Self::Text(b), Value::Null) => b.append_null(),
            (Self::Bool(b), Value::Null) => b.append_null(),
            (Self::Int(b), Value::Null) => b.append_null(),
            (Self::List(b), Value::Null) => b.append_null(),
            (Self::Text(b), Value::Text(text)) => b.append_value(text),
            (Self::Bool(b), Value::Bool(value)) => b.append_value(value),
            (Self::Int(b), Value::Int(value)) => b.append_value(value),
            (Self::List(b), Value::List(values)) => {
                for value in values {
                    b.values().append_value(value);
                }
                b.append(true);
            }
            _ => return Err(Error::new("a function returned a value of another type")),
        }
        Ok(())
    }

    fn finish(self) -> ArrayRef {
        match self {
            Self::Text(mut b) => Arc::new(b.finish()),
            Self::Bool(mut b) => Arc::new(b.finish()),
            Self::Int(mut b) => Arc::new(b.finish()),
            Self::List(mut b) => Arc::new(b.finish()),
        }
    }
}

/// The first document of a text, with the name of the function in errors.
fn parse<F: Yaml>(text: &str) -> Result<Node, Error> {
    node::check_size(text, F::NAME)?;
    node::parse_first(text).map_err(in_function::<F>)
}

fn in_function<F: Yaml>(error: Error) -> Error {
    Error::new(format!("Error in {}: {error}", F::NAME))
}

/// The node at the path of the second argument, or the document without one; None if the path does not exist.
fn at_path<'a, F: Yaml>(document: &'a Node, path: Option<&str>) -> Result<Option<&'a Node>, Error> {
    match path {
        None => Ok(Some(document)),
        Some(path) => {
            let steps = path::parse(path).map_err(in_function::<F>)?;
            path::extract(document, &steps).map_err(in_function::<F>)
        }
    }
}

/// Whether the text is YAML with at least one document.
pub struct YamlValid;

impl Yaml for YamlValid {
    const NAME: &'static str = "yaml_valid";
    const RESULT: Kind = Kind::Bool;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        Ok(match arguments[0].text() {
            None => Value::Null,
            Some(text) => Value::Bool(node::is_valid(text)),
        })
    }
}

/// The YAML of a text, which must be valid: the constructor of the YAML type.
pub struct YamlFunction;

impl Yaml for YamlFunction {
    const NAME: &'static str = "yaml";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        node::check_size(text, Self::NAME)?;
        node::parse_all(text).map_err(|e| Error::new(format!("Invalid YAML: {e}")))?;
        Ok(Value::Text(text.to_owned()))
    }
}

/// object, array, scalar or null: of the document, or of the value at a path.
pub struct YamlType;

impl Yaml for YamlType {
    const NAME: &'static str = "yaml_type";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Text("null".into()));
        }
        let document = parse::<Self>(text)?;
        let node = at_path::<Self>(&document, arguments[1].text())?;
        Ok(node.map_or(Value::Null, |node| Value::Text(node.type_name().into())))
    }
}

/// The value at a path as YAML in the flow style; `~` for a null.
pub struct YamlExtract;

impl Yaml for YamlExtract {
    const NAME: &'static str = "yaml_extract";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(text), Some(path)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Text("null".into()));
        }
        let document = parse::<Self>(text)?;
        let node = at_path::<Self>(&document, Some(path))?;
        Ok(node.map_or(Value::Null, |node| Value::Text(emit::flow(node))))
    }
}

/// The value at a path as text: a scalar as it is written, a collection as YAML, NULL for a null.
pub struct YamlExtractString;

impl Yaml for YamlExtractString {
    const NAME: &'static str = "yaml_extract_string";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(text), Some(path)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Null);
        }
        let document = parse::<Self>(text)?;
        Ok(match at_path::<Self>(&document, Some(path))? {
            None => Value::Null,
            Some(node) if node.is_null() => Value::Null,
            Some(Node::Scalar(scalar)) => Value::Text(scalar.text.clone()),
            Some(node) => Value::Text(emit::flow(node)),
        })
    }
}

/// The scalar at a path as text; NULL for a collection or a null.
pub struct YamlValue;

impl Yaml for YamlValue {
    const NAME: &'static str = "yaml_value";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(text), Some(path)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Null);
        }
        let document = parse::<Self>(text)?;
        let node = at_path::<Self>(&document, Some(path))?;
        Ok(node
            .and_then(Node::scalar)
            .map_or(Value::Null, |text| Value::Text(text.into())))
    }
}

/// Whether a path exists. Invalid YAML or an invalid path is false.
pub struct YamlExists;

impl Yaml for YamlExists {
    const NAME: &'static str = "yaml_exists";
    const RESULT: Kind = Kind::Bool;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(text), Some(path)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Bool(false));
        }
        let exists = parse::<Self>(text).and_then(|document| Ok(at_path::<Self>(&document, Some(path))?.is_some()));
        Ok(Value::Bool(exists.unwrap_or(false)))
    }
}

/// The keys of a map, of the document or at a path; NULL for anything else.
pub struct YamlKeys;

impl Yaml for YamlKeys {
    const NAME: &'static str = "yaml_keys";
    const RESULT: Kind = Kind::VarcharList;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text().filter(|text| !text.is_empty()) else {
            return Ok(Value::Null);
        };
        let document = parse::<Self>(text)?;
        Ok(match at_path::<Self>(&document, arguments[1].text())? {
            Some(Node::Map(entries)) => Value::List(entries.iter().map(|(key, _)| key.key().to_owned()).collect()),
            _ => Value::Null,
        })
    }
}

/// The number of items of a sequence, of the document or at a path; NULL for anything else.
pub struct YamlArrayLength;

impl Yaml for YamlArrayLength {
    const NAME: &'static str = "yaml_array_length";
    const RESULT: Kind = Kind::BigInt;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text().filter(|text| !text.is_empty()) else {
            return Ok(Value::Null);
        };
        let document = parse::<Self>(text)?;
        Ok(match at_path::<Self>(&document, arguments[1].text())? {
            Some(Node::Seq(items)) => Value::Int(items.len() as i64),
            _ => Value::Null,
        })
    }
}

/// The documents as JSON: one as it is, several as an array, none as `null`.
pub struct YamlToJson;

impl Yaml for YamlToJson {
    const NAME: &'static str = "yaml_to_json";
    const RESULT: Kind = Kind::Json;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        node::check_size(text, Self::NAME)?;
        let documents = node::parse_all(text).map_err(|e| Error::new(format!("Error converting YAML to JSON: {e}")))?;
        Ok(Value::Text(json::documents_to_json(&documents)))
    }
}

/// JSON as YAML in the flow style, what value_to_yaml of upstream does for a JSON value.
pub struct JsonToYaml;

impl Yaml for JsonToYaml {
    const NAME: &'static str = "json_to_yaml";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        node::check_size(text, Self::NAME)?;
        let node = json::from_json(text).map_err(in_function::<Self>)?;
        Ok(Value::Text(emit::flow(&node)))
    }
}

/// YAML in the flow or the block style: format_yaml(yaml, style, multiline, indent).
pub struct FormatYaml;

impl Yaml for FormatYaml {
    const NAME: &'static str = "format_yaml";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let style = match arguments[1].text().map(str::to_lowercase).as_deref() {
            None | Some("flow") => Style::Flow,
            Some("block") => Style::Block,
            Some(other) => {
                return Err(Error::new(format!(
                    "Invalid YAML style '{other}'. Valid options are 'flow' or 'block'."
                )));
            }
        };
        let multiline = match arguments[2].text().map(str::to_lowercase).as_deref() {
            None | Some("auto") => Multiline::Auto,
            Some("literal") => Multiline::Literal,
            Some("quoted") => Multiline::Quoted,
            Some(other) => {
                return Err(Error::new(format!(
                    "Invalid YAML multiline '{other}'. Valid options are 'auto', 'literal', or 'quoted'."
                )));
            }
        };
        let indent = match arguments[3] {
            Argument::Integer(indent @ 1..=10) => indent as usize,
            Argument::Integer(indent) => {
                return Err(Error::new(format!(
                    "Invalid YAML indent '{indent}'. Must be between 1 and 10."
                )));
            }
            _ => 2,
        };
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        let document = parse::<Self>(text)?;
        Ok(Value::Text(emit::emit(&document, style, multiline, indent)))
    }
}

/// The types of the values as JSON, with the names of DuckDB's types: `{"a":"BIGINT","b":["VARCHAR"]}`.
pub struct YamlStructure;

impl Yaml for YamlStructure {
    const NAME: &'static str = "yaml_structure";
    const RESULT: Kind = Kind::Json;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let Some(text) = arguments[0].text() else {
            return Ok(Value::Null);
        };
        if text.is_empty() {
            return Ok(Value::Text("\"NULL\"".into()));
        }
        Ok(Value::Text(structure(&parse::<Self>(text)?)))
    }
}

fn structure(node: &Node) -> String {
    use crate::core::{self, Core};
    match node {
        _ if node.is_null() => "\"NULL\"".into(),
        Node::Scalar(scalar) => {
            let name = match core::classify(&scalar.text) {
                _ if scalar.string => "VARCHAR",
                Core::Null => "NULL",
                Core::Bool(_) => "BOOLEAN",
                Core::Integer(value) if value >= 0 => "UBIGINT",
                Core::Integer(_) => "BIGINT",
                Core::Float(_) => "DOUBLE",
                Core::String => "VARCHAR",
            };
            format!("\"{name}\"")
        }
        Node::Seq(items) if items.is_empty() => "[\"NULL\"]".into(),
        Node::Seq(items) if items.iter().all(|item| matches!(item, Node::Map(_))) => {
            // The keys of all of them, in the order that they first appear; the first value of a key decides
            let mut keys: Vec<&str> = vec![];
            let mut types: HashMap<&str, String> = HashMap::new();
            for item in items {
                if let Node::Map(entries) = item {
                    for (key, value) in entries {
                        if !types.contains_key(key.key()) {
                            keys.push(key.key());
                            types.insert(key.key(), structure(value));
                        }
                    }
                }
            }
            let fields: Vec<_> = keys
                .iter()
                .map(|key| format!("\"{}\":{}", escape_key(key), types[key]))
                .collect();
            format!("[{{{}}}]", fields.join(","))
        }
        Node::Seq(items) => format!("[{}]", structure(&items[0])),
        Node::Map(entries) => {
            let fields: Vec<_> = entries
                .iter()
                .map(|(key, value)| format!("\"{}\":{}", escape_key(key.key()), structure(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
    }
}

fn escape_key(key: &str) -> String {
    key.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Whether the first YAML contains the second: a map all its entries, a sequence all its items, a scalar an equal one
/// or a sequence with it. Invalid YAML is false.
pub struct YamlContains;

impl Yaml for YamlContains {
    const NAME: &'static str = "yaml_contains";
    const RESULT: Kind = Kind::Bool;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(haystack), Some(needle)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        node::check_size(haystack, Self::NAME)?;
        node::check_size(needle, Self::NAME)?;
        let (Ok(haystack), Ok(needle)) = (node::parse_first(haystack), node::parse_first(needle)) else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(contains(&haystack, &needle)))
    }
}

fn contains(haystack: &Node, needle: &Node) -> bool {
    if needle.is_null() {
        return haystack.is_null();
    }
    if haystack.is_null() {
        return false;
    }
    match (haystack, needle) {
        (Node::Scalar(a), Node::Scalar(b)) => a.text == b.text,
        (Node::Seq(items), Node::Scalar(_)) => items.iter().any(|item| contains(item, needle)),
        (Node::Seq(items), Node::Seq(wanted)) => wanted
            .iter()
            .all(|wanted| items.iter().any(|item| contains(item, wanted))),
        (Node::Map(_), Node::Map(wanted)) => wanted
            .iter()
            .all(|(key, value)| haystack.get(key.key()).is_some_and(|found| contains(found, value))),
        _ => false,
    }
}

/// The first YAML with the second merged into it, as JSON Merge Patch (RFC 7386) merges: a null removes a key.
pub struct YamlMergePatch;

impl Yaml for YamlMergePatch {
    const NAME: &'static str = "yaml_merge_patch";
    const RESULT: Kind = Kind::Varchar;

    fn evaluate(arguments: &[Argument]) -> Result<Value, Error> {
        let (Some(target), Some(patch)) = (arguments[0].text(), arguments[1].text()) else {
            return Ok(Value::Null);
        };
        let target = parse::<Self>(target)?;
        let patch = parse::<Self>(patch)?;
        Ok(Value::Text(emit::flow(&merge_patch(&target, &patch))))
    }
}

fn merge_patch(target: &Node, patch: &Node) -> Node {
    let Node::Map(changes) = patch else {
        return patch.clone();
    };
    let mut entries = match target {
        Node::Map(entries) => entries.clone(),
        _ => vec![],
    };
    for (key, value) in changes {
        let position = entries.iter().position(|(k, _)| k.key() == key.key());
        match position {
            _ if value.is_null() => entries.retain(|(k, _)| k.key() != key.key()),
            Some(at) if matches!(value, Node::Map(_)) && matches!(entries[at].1, Node::Map(_)) => {
                entries[at].1 = merge_patch(&entries[at].1, value);
            }
            Some(at) => entries[at].1 = value.clone(),
            None => entries.push((key.clone(), value.clone())),
        }
    }
    Node::Map(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts<'a>(values: &[Option<&'a str>]) -> Vec<Argument<'a>> {
        values
            .iter()
            .map(|value| value.map_or(Argument::Null, Argument::Text))
            .collect()
    }

    fn run<F: Yaml>(arguments: &[Option<&str>]) -> Value {
        F::evaluate(&texts(arguments)).unwrap()
    }

    fn text(value: &str) -> Value {
        Value::Text(value.into())
    }

    #[test]
    fn structure_and_containment() {
        let structure = run::<YamlStructure>(&[Some("{a: yes, b: true, c: 0x1F, d: 1e3, e: .inf, f: inf, g: null}")]);
        let expected =
            r#"{"a":"VARCHAR","b":"BOOLEAN","c":"UBIGINT","d":"DOUBLE","e":"DOUBLE","f":"VARCHAR","g":"NULL"}"#;
        assert_eq!(structure, text(expected));
        let merged = run::<YamlStructure>(&[Some("[{a: 1}, {b: x, a: -1}]")]);
        assert_eq!(merged, text(r#"[{"a":"UBIGINT","b":"VARCHAR"}]"#));
        let contains = |a, b| run::<YamlContains>(&[Some(a), Some(b)]);
        assert_eq!(contains("a: 1\nb: 2", "a: 1"), Value::Bool(true));
        assert_eq!(contains("{tags: [a, b, c]}", "{tags: [c, a]}"), Value::Bool(true));
        assert_eq!(contains("{tags: [a, b]}", "{tags: [d]}"), Value::Bool(false));
        assert_eq!(contains("[unclosed", "a"), Value::Bool(false));
    }

    #[test]
    fn merge_patch_of_rfc_7386() {
        let patch = |a, b| run::<YamlMergePatch>(&[Some(a), Some(b)]);
        assert_eq!(patch("a: 1\nb: 2", "a: 3\nc: 4"), text("{a: 3, b: 2, c: 4}"));
        assert_eq!(
            patch("{a: {x: 1, y: 2}, b: 1}", "{a: {y: ~, z: 3}, b: ~}"),
            text("{a: {x: 1, z: 3}}")
        );
        assert_eq!(patch("[1]", "x"), text("x"));
    }

    #[test]
    fn format_yaml_checks_its_options() {
        let format = |yaml, style, multiline, indent| {
            let mut arguments = texts(&[Some(yaml), style, multiline]);
            arguments.push(indent);
            FormatYaml::evaluate(&arguments)
        };
        let block = format("{a: 1}", Some("block"), None, Argument::Null);
        assert_eq!(block.unwrap(), text("a: 1"));
        let error = format("{a: 1}", Some("invalid"), None, Argument::Null).unwrap_err();
        assert_eq!(
            error.0,
            "Invalid YAML style 'invalid'. Valid options are 'flow' or 'block'."
        );
        let error = format("a", None, None, Argument::Integer(11)).unwrap_err();
        assert_eq!(error.0, "Invalid YAML indent '11'. Must be between 1 and 10.");
        assert!(format("a", None, Some("folded"), Argument::Null).is_err());
    }
}
