//! The columns of the table functions: their types from the values of a sample, and batches of the values. The rules
//! follow src/yaml_reader_types.cpp and src/yaml_reader_functions.cpp of duckdb_yaml (MIT License, Copyright (c)
//! 2024-2026 Teague Sterling); a map is JSON here, because the contract has no structs.

use std::collections::HashMap;
use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{
    BooleanBuilder, Date32Builder, Float64Builder, Int16Builder, Int32Builder, Int64Builder, StringBuilder,
    Time64MicrosecondBuilder, TimestampMicrosecondBuilder,
};
use dbdcx::arrow_array::{ArrayRef, ListArray, RecordBatch};
use dbdcx::arrow_buffer::{NullBuffer, OffsetBuffer};
use dbdcx::arrow_schema::{DataType, Field, Schema, SchemaRef, TimeUnit};
use serde::{Deserialize, Serialize};

use crate::core::{self, Core, Temporal};
use crate::emit;
use crate::json;
use crate::node::Node;

/// The type of a column, or of a value while the types are inferred.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Type {
    /// Only while inferring: a null says nothing about its column
    Null,
    Bool,
    SmallInt,
    Integer,
    BigInt,
    Double,
    Varchar,
    /// Text too, but every value as YAML in the flow style, so a quoted string keeps its quotes: the type of a column
    /// whose rows have values of other types
    Yaml,
    /// Maps, and sequences with maps
    Json,
    Date,
    Time,
    Timestamp,
    TimestampTz,
    List(Box<Type>),
}

impl Type {
    /// The type of a value. A map is JSON, and so is a sequence with a map in it.
    pub fn of(node: &Node) -> Self {
        match node {
            _ if node.is_null() => Self::Null,
            Node::Scalar(scalar) if scalar.string => match scalar.text.as_str() {
                "" => Self::Varchar,
                text => Self::of_text(text),
            },
            Node::Scalar(scalar) => match core::classify(&scalar.text) {
                Core::Null => Self::Null,
                Core::Bool(_) => Self::Bool,
                Core::Integer(value) => Self::of_integer(value),
                Core::Float(_) => Self::Double,
                Core::String => Self::of_text(&scalar.text),
            },
            Node::Map(_) => Self::Json,
            Node::Seq(items) => {
                let element = items
                    .iter()
                    .fold(Self::Null, |merged, item| merged.merge(Self::of(item)));
                if element.has_json() {
                    Self::Json
                } else {
                    Self::List(Box::new(element))
                }
            }
        }
    }

    /// Dates and times are detected in strings too, as in read_json. A UUID stays text: the contract has no UUID.
    fn of_text(text: &str) -> Self {
        match core::temporal(text) {
            Some(Temporal::Date(_)) => Self::Date,
            Some(Temporal::Time(_)) => Self::Time,
            Some(Temporal::Timestamp(_)) => Self::Timestamp,
            Some(Temporal::TimestampTz(_)) => Self::TimestampTz,
            None => Self::Varchar,
        }
    }

    /// The smallest integer type of the contract for a value; upstream's TINYINT is a SmallInt.
    fn of_integer(value: i64) -> Self {
        if i16::try_from(value).is_ok() {
            Self::SmallInt
        } else if i32::try_from(value).is_ok() {
            Self::Integer
        } else {
            Self::BigInt
        }
    }

    fn has_json(&self) -> bool {
        match self {
            Self::Json => true,
            Self::List(element) => element.has_json(),
            _ => false,
        }
    }

    fn is_numeric(&self) -> bool {
        matches!(self, Self::SmallInt | Self::Integer | Self::BigInt | Self::Double)
    }

    /// The type of values of both types: numbers widen, lists merge their elements, anything else different is
    /// Varchar.
    pub fn merge(self, other: Self) -> Self {
        self.merge_or(other, Self::Varchar)
    }

    /// The same, for the values of a key in different rows: different types are YAML, as in upstream.
    pub fn merge_rows(self, other: Self) -> Self {
        self.merge_or(other, Self::Yaml)
    }

    fn merge_or(self, other: Self, conflict: Self) -> Self {
        match (self, other) {
            (Self::Null, other) | (other, Self::Null) => other,
            (a, b) if a == b => a,
            (a, b) if a.is_numeric() && b.is_numeric() => {
                let rank = |t: &Self| {
                    [Self::SmallInt, Self::Integer, Self::BigInt, Self::Double]
                        .iter()
                        .position(|r| r == t)
                };
                if rank(&a) > rank(&b) { a } else { b }
            }
            (Self::List(a), Self::List(b)) => Self::List(Box::new(a.merge(*b))),
            _ => conflict,
        }
    }

    /// The type of a column after the inference: what is still null is Varchar.
    pub fn resolve(self) -> Self {
        match self {
            Self::Null => Self::Varchar,
            Self::List(element) => Self::List(Box::new(element.resolve())),
            other => other,
        }
    }

    /// When the sample did not see every row, a later integer can be larger. So integers are BigInts, as in read_json.
    pub fn widen_integers(self) -> Self {
        match self {
            Self::SmallInt | Self::Integer => Self::BigInt,
            Self::List(element) => Self::List(Box::new(element.widen_integers())),
            other => other,
        }
    }

    /// The type of a name in `columns`, e.g. `BIGINT` or `VARCHAR[]`. YAML is Varchar.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        if let Some(element) = name.strip_suffix("[]") {
            return Some(Self::List(Box::new(Self::parse(element)?)));
        }
        Some(match name.to_lowercase().as_str() {
            "varchar" | "text" | "string" => Self::Varchar,
            "yaml" => Self::Yaml,
            "json" => Self::Json,
            "boolean" | "bool" => Self::Bool,
            "smallint" | "int2" => Self::SmallInt,
            "integer" | "int" | "int4" => Self::Integer,
            "bigint" | "int8" => Self::BigInt,
            "double" | "float8" => Self::Double,
            "date" => Self::Date,
            "time" => Self::Time,
            "timestamp" => Self::Timestamp,
            "timestamptz" | "timestamp with time zone" => Self::TimestampTz,
            _ => return None,
        })
    }

    /// The name of DuckDB, for errors.
    fn name(&self) -> String {
        match self {
            Self::Null => "NULL".into(),
            Self::Bool => "BOOLEAN".into(),
            Self::SmallInt => "SMALLINT".into(),
            Self::Integer => "INTEGER".into(),
            Self::BigInt => "BIGINT".into(),
            Self::Double => "DOUBLE".into(),
            Self::Varchar => "VARCHAR".into(),
            Self::Yaml => "YAML".into(),
            Self::Json => "JSON".into(),
            Self::Date => "DATE".into(),
            Self::Time => "TIME".into(),
            Self::Timestamp => "TIMESTAMP".into(),
            Self::TimestampTz => "TIMESTAMP WITH TIME ZONE".into(),
            Self::List(element) => format!("{}[]", element.name()),
        }
    }

    fn data_type(&self) -> DataType {
        match self {
            Self::Bool => DataType::Boolean,
            Self::SmallInt => DataType::Int16,
            Self::Integer => DataType::Int32,
            Self::BigInt => DataType::Int64,
            Self::Double => DataType::Float64,
            Self::Null | Self::Varchar | Self::Yaml | Self::Json => DataType::Utf8,
            Self::Date => DataType::Date32,
            Self::Time => DataType::Time64(TimeUnit::Microsecond),
            Self::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
            Self::TimestampTz => DataType::Timestamp(TimeUnit::Microsecond, Some("Utc".into())),
            Self::List(element) => DataType::List(Arc::new(element.field("element"))),
        }
    }

    fn field(&self, name: &str) -> Field {
        let field = Field::new(name, self.data_type(), true);
        match self {
            Self::Json => field.with_metadata(HashMap::from([("dbdcx:type".into(), "JSON".into())])),
            _ => field,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Column {
    pub name: String,
    pub column_type: Type,
}

pub fn schema(columns: &[Column]) -> Schema {
    Schema::new(columns.iter().map(|c| c.column_type.field(&c.name)).collect::<Vec<_>>())
}

/// The columns of the keys of maps, in the order that the keys first appear, with their types merged.
#[derive(Debug, Default)]
pub struct Keys {
    pub names: Vec<String>,
    pub types: HashMap<String, Type>,
    /// Whether values of different types make YAML, else Varchar
    pub yaml: bool,
}

impl Keys {
    /// Adds the keys of a map; a repeated key counts once, as its first value.
    pub fn add(&mut self, node: &Node, auto_detect: bool) {
        let Node::Map(entries) = node else {
            return;
        };
        let mut seen = vec![];
        for (key, value) in entries {
            let key = key.key();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            let value_type = if auto_detect { Type::of(value) } else { Type::Varchar };
            match self.types.get_mut(key) {
                Some(merged) => {
                    let previous = std::mem::replace(merged, Type::Null);
                    *merged = if self.yaml {
                        previous.merge_rows(value_type)
                    } else {
                        previous.merge(value_type)
                    };
                }
                None => {
                    self.names.push(key.to_owned());
                    self.types.insert(key.to_owned(), value_type);
                }
            }
        }
    }
}

/// The values of a column that do not fit its type: an error, or NULL with `ignore_errors`.
fn mismatch(node: &Node, column_type: &Type, strict: bool) -> Result<(), Error> {
    if !strict {
        return Ok(());
    }
    let value = match node {
        Node::Scalar(scalar) => format!("\"{}\"", excerpt(&scalar.text)),
        Node::Map(_) => "a map".into(),
        Node::Seq(_) => "a sequence".into(),
    };
    Err(Error::new(format!(
        "Cannot read {value} as {}. A column type comes from a sample of the rows. Set 'columns', increase \
         'sample_size' (-1 reads every row), or set 'ignore_errors' to read this value as NULL.",
        column_type.name()
    )))
}

/// The first 100 bytes of a text, for errors.
pub fn excerpt(text: &str) -> &str {
    let mut end = text.len().min(100);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The values of a column.
enum Values {
    Bool(BooleanBuilder),
    SmallInt(Int16Builder),
    Integer(Int32Builder),
    BigInt(Int64Builder),
    Double(Float64Builder),
    Text(StringBuilder),
    Date(Date32Builder),
    Time(Time64MicrosecondBuilder),
    Timestamp(TimestampMicrosecondBuilder),
    List {
        values: Box<ColumnBuilder>,
        offsets: Vec<i32>,
        valid: Vec<bool>,
    },
}

/// Builds a column of values of nodes.
pub struct ColumnBuilder {
    column_type: Type,
    values: Values,
    /// The bytes of the texts, roughly
    pub bytes: usize,
}

impl ColumnBuilder {
    pub fn new(column_type: &Type) -> Self {
        let values = match column_type {
            Type::Bool => Values::Bool(BooleanBuilder::new()),
            Type::SmallInt => Values::SmallInt(Int16Builder::new()),
            Type::Integer => Values::Integer(Int32Builder::new()),
            Type::BigInt => Values::BigInt(Int64Builder::new()),
            Type::Double => Values::Double(Float64Builder::new()),
            Type::Null | Type::Varchar | Type::Yaml | Type::Json => Values::Text(StringBuilder::new()),
            Type::Date => Values::Date(Date32Builder::new()),
            Type::Time => Values::Time(Time64MicrosecondBuilder::new()),
            Type::Timestamp => Values::Timestamp(TimestampMicrosecondBuilder::new()),
            Type::TimestampTz => Values::Timestamp(TimestampMicrosecondBuilder::new().with_timezone("Utc")),
            Type::List(element) => Values::List {
                values: Box::new(Self::new(element)),
                offsets: vec![0],
                valid: vec![],
            },
        };
        Self {
            column_type: column_type.clone(),
            values,
            bytes: 0,
        }
    }

    pub fn append_null(&mut self) {
        match &mut self.values {
            Values::Bool(b) => b.append_null(),
            Values::SmallInt(b) => b.append_null(),
            Values::Integer(b) => b.append_null(),
            Values::BigInt(b) => b.append_null(),
            Values::Double(b) => b.append_null(),
            Values::Text(b) => b.append_null(),
            Values::Date(b) => b.append_null(),
            Values::Time(b) => b.append_null(),
            Values::Timestamp(b) => b.append_null(),
            Values::List { offsets, valid, .. } => {
                offsets.push(*offsets.last().unwrap_or(&0));
                valid.push(false);
            }
        }
    }

    /// Appends the value of a node, a null for a missing one. With `strict`, a value that does not fit is an error.
    pub fn append(&mut self, node: Option<&Node>, strict: bool) -> Result<(), Error> {
        let Some(node) = node.filter(|node| !node.is_null()) else {
            self.append_null();
            return Ok(());
        };
        if matches!(self.column_type, Type::Json | Type::Yaml | Type::Varchar | Type::Null) {
            let text = match (&self.column_type, node) {
                (Type::Json, _) => json::to_json(node),
                (Type::Yaml, _) => emit::flow(node),
                (_, Node::Scalar(scalar)) => scalar.text.clone(),
                _ => emit::flow(node),
            };
            self.bytes += text.len();
            if let Values::Text(b) = &mut self.values {
                b.append_value(text);
            }
            return Ok(());
        }
        let appended = match (&mut self.values, node) {
            (Values::List { values, offsets, valid }, Node::Seq(items)) => {
                for item in items {
                    values.append(Some(item), strict)?;
                }
                self.bytes += values.bytes;
                values.bytes = 0;
                offsets.push(offsets.last().unwrap_or(&0) + items.len() as i32);
                valid.push(true);
                true
            }
            (values, Node::Scalar(scalar)) => append_scalar(values, &scalar.text, node),
            _ => false,
        };
        if !appended {
            mismatch(node, &self.column_type, strict)?;
            self.append_null();
        }
        Ok(())
    }

    pub fn finish(&mut self) -> ArrayRef {
        self.bytes = 0;
        match &mut self.values {
            Values::Bool(b) => Arc::new(b.finish()),
            Values::SmallInt(b) => Arc::new(b.finish()),
            Values::Integer(b) => Arc::new(b.finish()),
            Values::BigInt(b) => Arc::new(b.finish()),
            Values::Double(b) => Arc::new(b.finish()),
            Values::Text(b) => Arc::new(b.finish()),
            Values::Date(b) => Arc::new(b.finish()),
            Values::Time(b) => Arc::new(b.finish()),
            Values::Timestamp(b) => Arc::new(b.finish()),
            Values::List { values, offsets, valid } => {
                let Type::List(element) = &self.column_type else {
                    unreachable!("a list has a list type")
                };
                let offsets = OffsetBuffer::new(std::mem::replace(offsets, vec![0]).into());
                let nulls = NullBuffer::from(std::mem::take(valid));
                let field = Arc::new(element.field("element"));
                Arc::new(ListArray::new(field, offsets, values.finish(), Some(nulls)))
            }
        }
    }
}

/// Appends a scalar to a column of another type than text; false if it does not fit.
fn append_scalar(values: &mut Values, text: &str, node: &Node) -> bool {
    match values {
        Values::Bool(b) => match text.to_lowercase().as_str() {
            "true" | "yes" | "on" | "y" | "t" => b.append_value(true),
            "false" | "no" | "off" | "n" | "f" => b.append_value(false),
            _ => return false,
        },
        Values::SmallInt(b) => match integer(text).and_then(|v| i16::try_from(v).ok()) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Integer(b) => match integer(text).and_then(|v| i32::try_from(v).ok()) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::BigInt(b) => match integer(text) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Double(b) => match double(text, node) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Date(b) => match core::date(text) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Time(b) => match core::time(text) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Timestamp(b) => match core::timestamp(text) {
            Some(value) => b.append_value(value),
            None => return false,
        },
        Values::Text(_) | Values::List { .. } => return false,
    }
    true
}

/// A core integer, or a whole float such as 1e3, within a BigInt.
fn integer(text: &str) -> Option<i64> {
    if let Some(value) = core::parse_integer(text) {
        return Some(value);
    }
    let value: f64 = text.parse().ok()?;
    // 2^63 is the first double that does not fit
    (value.fract() == 0.0 && (-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&value))
        .then_some(value as i64)
}

/// A double; an integer without an exact double, such as 2^53 + 1, does not fit.
fn double(text: &str, node: &Node) -> Option<f64> {
    if let Node::Scalar(scalar) = node
        && !scalar.string
        && core::classify(text) == Core::String
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b'+')
    {
        // Past BigInt
        return None;
    }
    if let Some(value) = core::parse_integer(text) {
        let double = value as f64;
        return (double < 9.223_372_036_854_776e18 && double as i64 == value).then_some(double);
    }
    if let Some(value) = core::parse_float(text) {
        return Some(value);
    }
    match text.to_lowercase().as_str() {
        "inf" | "infinity" | "+inf" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "nan" => Some(f64::NAN),
        _ => text.parse().ok(),
    }
}

/// The rows of a batch: an output must not exceed 16 MiB.
pub const BATCH_ROWS: usize = 2048;
const BATCH_BYTES: usize = 4 * 1024 * 1024;

/// Builds batches of the columns.
pub struct BatchBuilder {
    schema: SchemaRef,
    pub columns: Vec<ColumnBuilder>,
    rows: usize,
}

impl BatchBuilder {
    pub fn new(columns: &[Column]) -> Self {
        Self {
            schema: Arc::new(schema(columns)),
            columns: columns.iter().map(|c| ColumnBuilder::new(&c.column_type)).collect(),
            rows: 0,
        }
    }

    /// Counts a row whose values are appended.
    pub fn end_row(&mut self) {
        self.rows += 1;
    }

    pub fn is_full(&self) -> bool {
        self.rows >= BATCH_ROWS || self.columns.iter().map(|c| c.bytes).sum::<usize>() >= BATCH_BYTES
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn finish(&mut self) -> Result<RecordBatch, Error> {
        let columns = self.columns.iter_mut().map(ColumnBuilder::finish).collect();
        let rows = std::mem::take(&mut self.rows);
        let options = dbdcx::arrow_array::RecordBatchOptions::new().with_row_count(Some(rows));
        RecordBatch::try_new_with_options(self.schema.clone(), columns, &options)
            .map_err(|e| Error::new(format!("invalid batch: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use dbdcx::arrow_array::Array;
    use dbdcx::arrow_array::cast::AsArray;
    use dbdcx::arrow_array::types::{Float64Type, Int16Type};

    use super::*;
    use crate::node::parse_first;

    fn type_of(text: &str) -> Type {
        Type::of(&parse_first(text).unwrap())
    }

    #[test]
    fn types_of_values() {
        assert_eq!(type_of("42"), Type::SmallInt);
        assert_eq!(type_of("70000"), Type::Integer);
        assert_eq!(type_of("5000000000"), Type::BigInt);
        assert_eq!(type_of("'42'"), Type::Varchar);
        assert_eq!(type_of("'2024-01-15'"), Type::Date);
        assert_eq!(type_of("14:30:00"), Type::Time);
        assert_eq!(type_of("2024-01-15T14:30:00Z"), Type::TimestampTz);
        assert_eq!(type_of("[1, 2.5]"), Type::List(Box::new(Type::Double)));
        assert_eq!(type_of("[1, x]"), Type::List(Box::new(Type::Varchar)));
        assert_eq!(type_of("[]").resolve(), Type::List(Box::new(Type::Varchar)));
        assert_eq!(
            type_of("[[1], [2, ~]]"),
            Type::List(Box::new(Type::List(Box::new(Type::SmallInt))))
        );
        assert_eq!(type_of("[{a: 1}]"), Type::Json);
        assert_eq!(type_of("{a: 1}"), Type::Json);
        assert_eq!(type_of("~"), Type::Null);
        assert_eq!(type_of("123e4567-e89b-12d3-a456-426614174000"), Type::Varchar);
    }

    #[test]
    fn merged_types() {
        assert_eq!(Type::SmallInt.merge(Type::Double), Type::Double);
        assert_eq!(Type::BigInt.merge(Type::Integer), Type::BigInt);
        assert_eq!(Type::Bool.merge(Type::SmallInt), Type::Varchar);
        assert_eq!(Type::Json.merge(Type::Varchar), Type::Varchar);
        assert_eq!(Type::SmallInt.merge_rows(Type::Varchar), Type::Yaml);
        assert_eq!(Type::Yaml.merge_rows(Type::SmallInt), Type::Yaml);
        assert_eq!(Type::Null.merge(Type::Date), Type::Date);
        assert_eq!(Type::parse("VARCHAR[]"), Some(Type::List(Box::new(Type::Varchar))));
        assert_eq!(Type::parse("Timestamp With Time Zone"), Some(Type::TimestampTz));
        assert_eq!(Type::parse("INVALID_TYPE"), None);
    }

    #[test]
    fn values_that_do_not_fit() {
        let mut column = ColumnBuilder::new(&Type::SmallInt);
        column.append(Some(&Node::plain("7")), true).unwrap();
        column.append(Some(&Node::plain("1e3")), true).unwrap();
        let error = column.append(Some(&Node::plain("abc")), true).unwrap_err();
        assert!(error.0.starts_with("Cannot read \"abc\" as SMALLINT."), "{error}");
        column.append(Some(&Node::plain("abc")), false).unwrap();
        column.append(None, true).unwrap();
        let values = column.finish();
        let values: Vec<_> = values.as_primitive::<Int16Type>().iter().collect();
        assert_eq!(values, [Some(7), Some(1000), None, None]);
        let mut doubles = ColumnBuilder::new(&Type::Double);
        assert!(doubles.append(Some(&Node::plain("9007199254740993")), true).is_err());
        doubles.append(Some(&Node::plain("Infinity")), true).unwrap();
        assert_eq!(doubles.finish().as_primitive::<Float64Type>().value(0), f64::INFINITY);
    }

    #[test]
    fn lists_and_text() {
        let mut lists = ColumnBuilder::new(&Type::List(Box::new(Type::SmallInt)));
        lists.append(Some(&parse_first("[1, 2]").unwrap()), true).unwrap();
        lists.append(None, true).unwrap();
        lists.append(Some(&parse_first("[]").unwrap()), true).unwrap();
        let lists = lists.finish();
        assert_eq!(lists.len(), 3);
        assert!(lists.is_null(1));
        assert_eq!(lists.as_list::<i32>().value(0).len(), 2);
        let mut texts = ColumnBuilder::new(&Type::Varchar);
        texts.append(Some(&parse_first("{a: [1, x]}").unwrap()), true).unwrap();
        texts.append(Some(&Node::plain("True")), true).unwrap();
        let texts = texts.finish();
        let texts: Vec<_> = texts.as_string::<i32>().iter().collect();
        assert_eq!(texts, [Some("{a: [1, x]}"), Some("True")]);
    }
}
