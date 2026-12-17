//! read_yaml, read_yaml_objects and read_yaml_frontmatter through `dbdcx-driver`, with external sources in memory. The
//! expected results are those of the tests of duckdb_yaml (test/sql, MIT License, Copyright (c) 2024-2026 Teague
//! Sterling); maps are JSON here, and TINYINT is SmallInt.

mod files;

use std::io::Write;
use std::sync::{Arc, LazyLock};

use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::{
    Date32Type, Float64Type, Int16Type, Int32Type, Int64Type, Time64MicrosecondType, TimestampMicrosecondType,
};
use dbdcx::arrow_array::{Array, ArrayRef, RecordBatch, new_null_array};
use dbdcx::arrow_schema::{DataType, Field, TimeUnit};
use dbdcx_driver::{Argument, Call, Extension, ExternalSourceFile, Kind, Output, Result};
use files::file;

static YAML: LazyLock<Extension> = LazyLock::new(|| {
    let path = std::env::var_os("YAML_WASM").expect("YAML_WASM is set by bazel test");
    Extension::load_file(path).unwrap()
});

// The positions of the arguments of read_yaml, from 1
const AUTO_DETECT: usize = 2;
const COLUMNS: usize = 3;
const RECORDS: usize = 4;
const MULTI_DOCUMENT: usize = 5;
const EXPAND_ROOT_SEQUENCE: usize = 6;
const IGNORE_ERRORS: usize = 7;
const COMPRESSION: usize = 8;
const MAXIMUM_OBJECT_SIZE: usize = 9;
const STRIP_DOCUMENT_SUFFIXES: usize = 10;
const FRONTMATTER_AS_COLUMNS: usize = 11;
const LIST_COLUMN_NAME: usize = 12;
const SAMPLE_SIZE: usize = 13;
const MAXIMUM_SAMPLE_FILES: usize = 14;

/// An option of a call.
#[derive(Clone)]
enum Setting {
    Text(&'static str),
    Integer(i64),
    Bool(bool),
}

use Setting::{Bool, Integer, Text};

/// A call of a function of files.
struct Read {
    function: &'static str,
    files: Vec<ExternalSourceFile>,
    options: Vec<(usize, Setting)>,
}

impl Read {
    fn new(function: &'static str, files: Vec<ExternalSourceFile>) -> Self {
        Self {
            function,
            files,
            options: vec![],
        }
    }

    fn yaml(names: &[&str]) -> Self {
        Self::new("read_yaml", sources(names))
    }

    fn with(mut self, options: &[(usize, Setting)]) -> Self {
        self.options.extend(options.iter().cloned());
        self
    }

    /// The call, with the options at their positions and NULL before the last one.
    fn call(&self) -> Call {
        let mut call = Call::new(Kind::Table, self.function);
        call.arguments.push(Argument::Files(self.files.clone()));
        let last = self.options.iter().map(|(at, _)| *at).max().unwrap_or(1);
        for position in 2..=last {
            let option = self.options.iter().find(|(at, _)| *at == position);
            call.arguments.push(match option.map(|(_, option)| option.clone()) {
                Some(Text(text)) => Argument::Text(text.into()),
                Some(Integer(value)) => Argument::Integer(value),
                Some(Bool(value)) => Argument::Boolean(value),
                None => Argument::Constant(new_null_array(&DataType::Utf8, 1)),
            });
        }
        call
    }

    fn run(&self) -> Result<Output> {
        let output = YAML.run(&self.call(), &())?;
        assert_eq!(output.live_external_sources, 0, "every reader is dropped");
        Ok(output)
    }

    fn error(&self) -> String {
        self.run().unwrap_err().0
    }

    fn table(&self) -> Table {
        Table::new(&self.run().unwrap())
    }
}

fn sources(names: &[&str]) -> Vec<ExternalSourceFile> {
    names
        .iter()
        .map(|name| ExternalSourceFile::new(*name, file(name)))
        .collect()
}

fn source(path: &str, text: &str) -> Vec<ExternalSourceFile> {
    vec![ExternalSourceFile::new(path, text)]
}

/// The output as text, as DuckDB shows it, with the types of the columns.
struct Table {
    columns: Vec<String>,
    types: Vec<DataType>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn new(output: &Output) -> Self {
        let batches = output.batches().unwrap();
        let mut rows = vec![];
        for batch in &batches {
            for row in 0..batch.num_rows() {
                rows.push(batch.columns().iter().map(|column| value(column, row)).collect());
            }
        }
        Self {
            columns: output.columns().to_vec(),
            types: batches.first().map(types).unwrap_or_default(),
            rows,
        }
    }

    fn position(&self, name: &str) -> usize {
        let position = self.columns.iter().position(|c| c == name);
        position.unwrap_or_else(|| panic!("no column {name} in {:?}", self.columns))
    }

    fn column(&self, name: &str) -> Vec<&str> {
        let at = self.position(name);
        self.rows.iter().map(|row| row[at].as_str()).collect()
    }

    fn type_of(&self, name: &str) -> &DataType {
        &self.types[self.position(name)]
    }

    fn rows(&self) -> Vec<Vec<&str>> {
        self.rows
            .iter()
            .map(|row| row.iter().map(String::as_str).collect())
            .collect()
    }
}

fn types(batch: &RecordBatch) -> Vec<DataType> {
    batch
        .schema()
        .fields()
        .iter()
        .map(|field| field.data_type().clone())
        .collect()
}

fn list_of(element: DataType) -> DataType {
    DataType::List(Arc::new(Field::new("element", element, true)))
}

fn value(column: &ArrayRef, row: usize) -> String {
    if column.is_null(row) {
        return "NULL".into();
    }
    match column.data_type() {
        DataType::Utf8 => column.as_string::<i32>().value(row).into(),
        DataType::Boolean => column.as_boolean().value(row).to_string(),
        DataType::Int16 => column.as_primitive::<Int16Type>().value(row).to_string(),
        DataType::Int32 => column.as_primitive::<Int32Type>().value(row).to_string(),
        DataType::Int64 => column.as_primitive::<Int64Type>().value(row).to_string(),
        DataType::Float64 => format!("{:?}", column.as_primitive::<Float64Type>().value(row)),
        DataType::Date32 => date(column.as_primitive::<Date32Type>().value(row).into()),
        DataType::Time64(TimeUnit::Microsecond) => time(column.as_primitive::<Time64MicrosecondType>().value(row)),
        DataType::Timestamp(TimeUnit::Microsecond, zone) => {
            let micros = column.as_primitive::<TimestampMicrosecondType>().value(row);
            let day = 86_400_000_000;
            let text = format!("{} {}", date(micros.div_euclid(day)), time(micros.rem_euclid(day)));
            if zone.is_some() { text + "+00" } else { text }
        }
        DataType::List(_) => {
            let values = column.as_list::<i32>().value(row);
            let values: Vec<_> = (0..values.len()).map(|at| value(&values, at)).collect();
            format!("[{}]", values.join(", "))
        }
        other => panic!("{other}"),
    }
}

/// The date of days since 1970-01-01.
fn date(days: i64) -> String {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn time(micros: i64) -> String {
    let seconds = micros / 1_000_000;
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

#[test]
fn maps_are_rows_and_keys_are_columns() {
    let table = Read::yaml(&["simple.yaml"]).table();
    assert_eq!(table.columns, ["name", "age", "is_active"]);
    assert_eq!(table.rows(), [["John", "30", "true"]]);
    assert_eq!(table.types, [DataType::Utf8, DataType::Int16, DataType::Boolean]);

    // A nested map is JSON
    let output = Read::yaml(&["nested.yaml"]).run().unwrap();
    assert_eq!(output.run.description.types, [Some("JSON".to_owned())]);
    let table = Table::new(&output);
    assert_eq!(
        table.column("person"),
        [r#"{"name":"John Doe","age":30,"is_active":true}"#]
    );
    let table = Read::yaml(&["complex.yaml"]).table();
    assert!(table.column("person")[0].contains(r#""addresses":[{"street":"123 Main St","#));

    let table = Read::yaml(&["lists.yaml"]).table();
    assert_eq!(table.column("tags"), ["[developer, mentor, designer]"]);
    assert_eq!(table.column("numbers"), ["[1, 2, 3]"]);
    assert_eq!(table.type_of("numbers"), &list_of(DataType::Int16));
    let table = Read::yaml(&["empty_list.yaml"]).table();
    assert_eq!(table.rows(), [["[]"]]);
    assert_eq!(table.types, [list_of(DataType::Utf8)]);
}

#[test]
fn documents_and_root_sequences_are_rows() {
    let table = Read::yaml(&["multi_basic.yaml"]).table();
    assert_eq!(table.rows(), [["1", "John"], ["2", "Jane"], ["3", "Bob"]]);
    let first = Read::yaml(&["multi_basic.yaml"])
        .with(&[(MULTI_DOCUMENT, Text("false"))])
        .table();
    assert_eq!(first.rows(), [["1", "John"]]);
    let first = Read::yaml(&["multi_basic.yaml"])
        .with(&[(MULTI_DOCUMENT, Text("first"))])
        .table();
    assert_eq!(first.rows().len(), 1);

    // Jagged documents: the columns of all of them, NULL where a document has no key
    let table = Read::yaml(&["multi_mixed.yaml"]).table();
    assert_eq!(table.columns, ["id", "name", "age", "role", "department", "manager"]);
    assert_eq!(table.rows()[2], ["3", "Bob", "NULL", "NULL", "IT", "true"]);

    let table = Read::yaml(&["sequence_mixed.yaml"]).table();
    assert_eq!(table.column("skills"), ["NULL", "NULL", "[Programming, Design]"]);
    let table = Read::yaml(&["sequence_basic.yaml"]).table();
    assert_eq!(table.column("age"), ["30", "28", "35"]);

    // A map document and a root sequence of maps
    let table = Read::yaml(&["mixed_sequence_doc.yaml"]).table();
    assert_eq!(table.column("id"), ["100", "1", "2"]);
    let kept = Read::yaml(&["sequence_basic.yaml"])
        .with(&[(EXPAND_ROOT_SEQUENCE, Bool(false))])
        .table();
    assert_eq!(kept.columns, ["value"]);
    assert_eq!(kept.rows.len(), 1);
}

#[test]
fn a_null_document_is_a_row_of_nulls() {
    let kinds = |name: &str| Read::yaml(&[name]).table().column("kind").join(",");
    assert_eq!(kinds("null_documents/comment_only.yaml"), "A,NULL,B,C");
    assert_eq!(kinds("null_documents/explicit_null.yaml"), "A,NULL,B");
    assert_eq!(kinds("null_documents/leading.yaml"), "NULL,A");
    assert_eq!(kinds("null_documents/trailing.yaml"), "A,B,NULL");

    let table = Read::yaml(&["null_documents/two_columns.yaml"]).table();
    assert_eq!(table.rows(), [["1", "x"], ["NULL", "NULL"], ["2", "y"]]);
    assert_eq!(table.type_of("a"), &DataType::Int16);
    let table = Read::yaml(&["null_documents/sequence_items.yaml"]).table();
    assert_eq!(table.column("a"), ["1", "NULL", "2"]);

    // Rows without keys are one column
    let table = Read::yaml(&["null_documents/scalars.yaml"]).table();
    assert_eq!(table.column("value"), ["1", "NULL", "2"]);
    assert_eq!(table.type_of("value"), &DataType::Int16);
    let table = Read::yaml(&["null_documents/mixed.yaml"]).table();
    assert_eq!(table.column("value"), ["{a: 1}", "5", "NULL"]);
    let table = Read::yaml(&["only_empty_maps.yaml"]).table();
    assert_eq!(table.column("value"), ["{}", "{}"]);

    let objects = Read::new("read_yaml_objects", sources(&["null_documents/comment_only.yaml"])).table();
    assert_eq!(
        objects.column("yaml"),
        [r#"{"kind":"A"}"#, "NULL", r#"{"kind":"B"}"#, r#"{"kind":"C"}"#]
    );
    let objects = Read::new("read_yaml_objects", sources(&["null_documents/mixed.yaml"])).table();
    assert_eq!(objects.column("yaml"), ["{a: 1}", "5", "NULL"]);

    // A null past the sample fits any schema
    let table = Read::yaml(&["null_documents/null_after_sample.yaml"]).with(&[(SAMPLE_SIZE, Integer(1))]);
    assert_eq!(table.table().column("a"), ["1", "NULL"]);
}

#[test]
fn types_follow_the_core_schema() {
    let table = Read::yaml(&["quoted_scalars.yaml"]).table();
    let expected = [
        ("plain_int", DataType::Int16),
        ("dq_int", DataType::Utf8),
        ("sq_int", DataType::Utf8),
        ("plain_float", DataType::Float64),
        ("dq_float", DataType::Utf8),
        ("plain_bool", DataType::Boolean),
        ("dq_bool", DataType::Utf8),
        ("sq_bool", DataType::Utf8),
        ("plain_date", DataType::Date32),
        ("dq_date", DataType::Date32),
        ("tagged", DataType::Utf8),
    ];
    for (name, data_type) in expected {
        assert_eq!(table.type_of(name), &data_type, "{name}");
    }
    assert_eq!(table.rows()[0][..4], ["123", "123", "123", "0.5"]);

    let table = Read::yaml(&["type_detection_proper.yaml"]).table();
    let timestamp = DataType::Timestamp(TimeUnit::Microsecond, None);
    let lists = [
        ("integers", DataType::Int16, "[1, 42, -123, 0]"),
        ("floats", DataType::Float64, "[3.14, -2.5, 1.0, 0.0, inf, -inf]"),
        ("booleans", DataType::Boolean, "[true, false, true, false, true, false]"),
        ("dates", DataType::Date32, "[2023-12-25, 1990-01-01, 2000-02-29]"),
        (
            "timestamps",
            timestamp,
            "[2023-12-25 10:30:00, 1990-01-01 12:00:00, 2000-02-29 23:59:59]",
        ),
        (
            "times",
            DataType::Time64(TimeUnit::Microsecond),
            "[10:30:00, 23:59:59, 00:00:00]",
        ),
        ("nulls", DataType::Utf8, "[NULL, NULL]"),
        ("strings", DataType::Utf8, "[hello, world, 2023-not-a-date, 123abc]"),
        ("mixed_types", DataType::Utf8, "[1, hello, true, 3.14, NULL]"),
    ];
    for (name, element, values) in lists {
        assert_eq!(table.type_of(name), &list_of(element), "{name}");
        assert_eq!(table.column(name), [values], "{name}");
    }
    let zoned = Read::new("read_yaml", source("t.yaml", "a: 2024-01-15T14:30:00+05:00")).table();
    assert_eq!(zoned.column("a"), ["2024-01-15 09:30:00+00"]);
}

#[test]
fn types_of_rows_merge() {
    // Numbers widen; a number and a string are YAML, where a string keeps its quotes
    let table = Read::yaml(&["cross_row_widening.yaml"]).table();
    assert_eq!(table.type_of("count"), &DataType::Int16);
    assert_eq!(table.column("count"), ["5", "5000"]);
    assert_eq!(table.type_of("ratio"), &DataType::Float64);
    assert_eq!(table.column("mixed"), ["1", "hello"]);
    let quoted = Read::new("read_yaml", source("q.yaml", "- a: 1\n- a: \"2\"")).table();
    assert_eq!(quoted.column("a"), ["1", "\"2\""]);

    // The first of a repeated key
    let table = Read::yaml(&["duplicate_keys.yaml"]).table();
    assert_eq!(table.columns, ["a", "b"]);
    assert_eq!(table.rows(), [["1", "3"]]);

    let table = Read::yaml(&["simple.yaml"]).with(&[(AUTO_DETECT, Bool(false))]).table();
    assert_eq!(table.types, [DataType::Utf8, DataType::Utf8, DataType::Utf8]);
}

#[test]
fn columns_can_be_declared() {
    let table = Read::yaml(&["simple.yaml"])
        .with(&[(COLUMNS, Text("{age: BIGINT}"))])
        .table();
    assert_eq!(table.types, [DataType::Utf8, DataType::Int64, DataType::Boolean]);
    let table = Read::yaml(&["simple.yaml"])
        .with(&[(COLUMNS, Text(r#"{"age": "VARCHAR"}"#))])
        .table();
    assert_eq!(table.column("age"), ["30"]);
    assert_eq!(table.type_of("age"), &DataType::Utf8);
    let words = Read::new("read_yaml", source("words.yaml", "- a: yes\n- a: off"));
    assert_eq!(
        words.with(&[(COLUMNS, Text("a: BOOLEAN"))]).table().column("a"),
        ["true", "false"]
    );
    let tags = Read::new("read_yaml", source("tags.yaml", "tags: [1, 2]"));
    let tags = tags.with(&[(COLUMNS, Text("tags: VARCHAR[]"))]).table();
    assert_eq!(tags.type_of("tags"), &list_of(DataType::Utf8));

    let declared = "{z: INTEGER, a: VARCHAR, m: DOUBLE, b: DATE}";
    let table = Read::yaml(&["null_documents/only_null.yaml"])
        .with(&[(COLUMNS, Text(declared))])
        .table();
    assert_eq!(table.columns, ["z", "a", "m", "b"]);
    assert_eq!(table.rows(), [["NULL"; 4], ["NULL"; 4]]);
    let read = Read::yaml(&["null_documents/scalars.yaml"]).with(&[(COLUMNS, Text("{a: INTEGER}"))]);
    assert!(read.error().contains("it is not a map"), "{}", read.error());
    let read = Read::yaml(&["simple.yaml"]).with(&[(COLUMNS, Text("{name: INVALID_TYPE}"))]);
    assert!(read.error().contains("INVALID_TYPE"));
    let read = Read::yaml(&["simple.yaml"]).with(&[(COLUMNS, Text("not_a_map"))]);
    assert!(read.error().contains("columns must be a map"));
    let read = Read::yaml(&["simple.yaml"]).with(&[(COLUMNS, Text("{name: VARCHAR, age: DATE}"))]);
    assert!(read.error().contains("Cannot read \"30\" as DATE"), "{}", read.error());
    let lenient = Read::yaml(&["simple.yaml"]).with(&[(COLUMNS, Text("{age: DATE}")), (IGNORE_ERRORS, Bool(true))]);
    assert_eq!(lenient.table().column("age"), ["NULL"]);
}

#[test]
fn records_are_a_sequence_at_a_path() {
    let table = Read::yaml(&["records_test.yaml"])
        .with(&[(RECORDS, Text("projects"))])
        .table();
    assert_eq!(table.columns, ["name", "description", "status"]);
    assert_eq!(table.column("status"), ["active", "inactive", "NULL"]);
    let table = Read::yaml(&["records_nested.yaml"])
        .with(&[(RECORDS, Text("data.items"))])
        .table();
    assert_eq!(table.rows(), [["1", "first"], ["2", "second"], ["3", "third"]]);
    assert_eq!(table.types, [DataType::Int16, DataType::Utf8]);
    let missing = Read::yaml(&["records_test.yaml"]).with(&[(RECORDS, Text("nope"))]);
    assert!(
        missing
            .error()
            .contains("Records path 'nope' not found in YAML document")
    );
    let scalar = Read::yaml(&["records_test.yaml"]).with(&[(RECORDS, Text("version"))]);
    assert!(scalar.error().contains("does not point to a sequence/array"));
    let empty = Read::yaml(&["records_test.yaml"]).with(&[(RECORDS, Text(""))]);
    assert!(empty.error().contains("cannot be an empty string"));
}

#[test]
fn multi_document_modes() {
    let table = Read::yaml(&["multi_frontmatter.yaml"])
        .with(&[(MULTI_DOCUMENT, Text("frontmatter"))])
        .table();
    assert_eq!(
        table.columns,
        ["meta_title", "meta_version", "meta_author", "id", "name", "role"]
    );
    assert_eq!(
        table.rows()[1],
        ["User Database", "1.0", "John Doe", "2", "Bob", "user"]
    );
    let whole = Read::yaml(&["multi_frontmatter.yaml"])
        .with(&[
            (MULTI_DOCUMENT, Text("frontmatter")),
            (FRONTMATTER_AS_COLUMNS, Bool(false)),
        ])
        .table();
    assert_eq!(whole.columns, ["frontmatter", "id", "name", "role"]);
    assert_eq!(
        whole.column("frontmatter")[0],
        "{title: User Database, version: 1.0, author: John Doe}"
    );
    let single = Read::yaml(&["simple.yaml"]).with(&[(MULTI_DOCUMENT, Text("frontmatter"))]);
    assert!(
        single
            .error()
            .contains("FRONTMATTER mode requires at least 2 documents")
    );

    let list = Read::yaml(&["multi_basic.yaml"])
        .with(&[(MULTI_DOCUMENT, Text("list"))])
        .run()
        .unwrap();
    assert_eq!(list.run.description.types, [Some("JSON".to_owned())]);
    let table = Table::new(&list);
    assert_eq!(table.columns, ["documents"]);
    let documents = r#"[{"id":1,"name":"John"},{"id":2,"name":"Jane"},{"id":3,"name":"Bob"}]"#;
    assert_eq!(table.column("documents"), [documents]);
    let named = Read::yaml(&["null_documents/scalars.yaml"])
        .with(&[(MULTI_DOCUMENT, Text("list")), (LIST_COLUMN_NAME, Text("all_docs"))])
        .table();
    assert_eq!(named.columns, ["all_docs"]);
    assert_eq!(named.rows(), [["[1, NULL, 2]"]]);
    let invalid = Read::yaml(&["simple.yaml"]).with(&[(MULTI_DOCUMENT, Text("invalid"))]);
    assert!(invalid.error().contains("Invalid multi_document mode 'invalid'"));
}

#[test]
fn errors_name_the_file_or_skip_it() {
    let error = Read::yaml(&["invalid.yaml"]).error();
    assert!(
        error.contains("invalid.yaml") && error.contains("Error parsing YAML file"),
        "{error}"
    );
    // ignore_errors keeps the documents that parse alone
    let table = Read::yaml(&["partial_invalid.yaml"])
        .with(&[(IGNORE_ERRORS, Bool(true))])
        .table();
    assert_eq!(table.rows(), [["1", "Recovered"]]);
    // and skips files that cannot be read
    let mut files = sources(&["simple.yaml"]);
    files.push(ExternalSourceFile::missing("missing.yaml"));
    let table = Read::new("read_yaml", files)
        .with(&[(IGNORE_ERRORS, Bool(true))])
        .table();
    assert_eq!(table.column("name"), ["John"]);
    let empty = Read::new("read_yaml", source("empty.yaml", ""));
    assert!(empty.error().contains("No valid YAML documents found"));
    let error = Read::yaml(&["simple.yaml"]).with(&[(SAMPLE_SIZE, Integer(0))]).error();
    assert!(error.contains("must be positive, or -1"), "{error}");
}

#[test]
fn a_value_after_the_sample_must_fit() {
    let rows = || Read::new("read_yaml", source("rows.yaml", "- a: 1\n- a: 2\n- a: x\n"));
    let error = rows().with(&[(SAMPLE_SIZE, Integer(2))]).error();
    assert!(error.contains("Cannot read \"x\" as BIGINT"), "{error}");
    let all = rows().with(&[(SAMPLE_SIZE, Integer(-1))]).table();
    assert_eq!(all.column("a"), ["1", "2", "x"]);
    let lenient = rows()
        .with(&[(IGNORE_ERRORS, Bool(true)), (SAMPLE_SIZE, Integer(2))])
        .table();
    assert_eq!(lenient.column("a"), ["1", "2", "NULL"]);
    assert_eq!(lenient.type_of("a"), &DataType::Int64);
}

#[test]
fn several_files_are_one_table() {
    let table = Read::yaml(&["multi_basic.yaml", "sequence_basic.yaml"]).table();
    assert_eq!(table.columns, ["id", "name", "age"]);
    assert_eq!(table.rows.len(), 6);
    // Only the sampled files decide the columns
    let sampled = Read::yaml(&["multi_basic.yaml", "sequence_basic.yaml"]);
    let sampled = sampled.with(&[(MAXIMUM_SAMPLE_FILES, Integer(1))]).table();
    assert_eq!(sampled.columns, ["id", "name"]);
    assert_eq!(
        sampled.type_of("id"),
        &DataType::Int64,
        "integers widen when files were not sampled"
    );
    // Files without random access
    let sequential = vec![ExternalSourceFile::sequential("s.yaml", file("simple.yaml"))];
    assert_eq!(Read::new("read_yaml", sequential).table().column("name"), ["John"]);
    // Files that change between planning and execution keep the planned columns
    let mut call = Call::new(Kind::Table, "read_yaml");
    call.arguments.push(Argument::ChangingFiles {
        planned: source("c.yaml", "- {a: 1}"),
        executed: source("c.yaml", "- {a: 2, b: 3}\n- {a: 4}"),
    });
    let table = Table::new(&YAML.run(&call, &()).unwrap());
    assert_eq!(table.rows(), [["2"], ["4"]]);
}

#[test]
fn compressed_files() {
    let text = file("multi_basic.yaml").as_bytes();
    let mut gzip = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gzip.write_all(text).unwrap();
    let gzip = gzip.finish().unwrap();
    let zstd = ruzstd::encoding::compress_to_vec(text, ruzstd::encoding::CompressionLevel::Fastest);
    for (path, bytes) in [("rows.yaml.gz", &gzip), ("rows.yaml.zst", &zstd)] {
        let table = Read::new("read_yaml", vec![ExternalSourceFile::new(path, bytes.clone())]).table();
        assert_eq!(table.column("name"), ["John", "Jane", "Bob"], "{path}");
    }
    let named = Read::new("read_yaml", vec![ExternalSourceFile::new("rows.backup", gzip.clone())]);
    assert_eq!(named.with(&[(COMPRESSION, Text("gzip"))]).table().rows.len(), 3);
    let wrong = Read::new("read_yaml", vec![ExternalSourceFile::new("rows.yaml", gzip)]);
    assert!(wrong.with(&[(COMPRESSION, Text("zstd"))]).error().contains("zstd"));
    let unknown = Read::yaml(&["simple.yaml"]).with(&[(COMPRESSION, Text("brotli"))]);
    assert!(
        unknown
            .error()
            .contains("Unrecognized file compression type \"brotli\"")
    );
}

#[test]
fn the_size_of_a_file_has_a_limit() {
    let error = Read::yaml(&["multi_basic.yaml"])
        .with(&[(MAXIMUM_OBJECT_SIZE, Integer(10))])
        .error();
    assert!(error.contains("exceeds maximum allowed size (10 bytes)"), "{error}");
    let read = Read::yaml(&["simple.yaml"]).with(&[(MAXIMUM_OBJECT_SIZE, Integer(1000))]);
    assert_eq!(read.table().rows.len(), 1);
}

#[test]
fn document_suffixes_are_stripped() {
    let unity = "%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!1 &12345 stripped\nGameObject:\n  name: TestObject\n\
                 --- !u!4 &67890 stripped\nTransform:\n  position: {x: 0, y: 0, z: 0}\n";
    let table = Read::new("read_yaml", source("unity.yaml", unity)).table();
    assert_eq!(table.columns, ["GameObject", "Transform"]);
    assert_eq!(table.column("GameObject"), [r#"{"name":"TestObject"}"#, "NULL"]);
    let kept = Read::new("read_yaml", source("unity.yaml", unity));
    assert!(kept.with(&[(STRIP_DOCUMENT_SUFFIXES, Bool(false))]).run().is_err());
}

#[test]
fn objects_are_one_column() {
    let objects = Read::new("read_yaml_objects", sources(&["multi_basic.yaml"]))
        .run()
        .unwrap();
    assert_eq!(objects.run.description.types, [Some("JSON".to_owned())]);
    let table = Table::new(&objects);
    let documents = [
        r#"{"id":1,"name":"John"}"#,
        r#"{"id":2,"name":"Jane"}"#,
        r#"{"id":3,"name":"Bob"}"#,
    ];
    assert_eq!(table.column("yaml"), documents);
    let table = Read::new("read_yaml_objects", sources(&["null_documents/scalars.yaml"])).table();
    assert_eq!(table.column("yaml"), ["1", "NULL", "2"]);
    assert_eq!(table.type_of("yaml"), &DataType::Int16);
    let sequence = Read::new("read_yaml_objects", sources(&["lists.yaml", "sequence_basic.yaml"])).table();
    assert_eq!(sequence.rows.len(), 2, "a root sequence is one value");
}

#[test]
fn frontmatter_of_text_files() {
    let frontmatter = |names: &[&str], options: &[bool]| {
        let mut call = Call::new(Kind::Table, "read_yaml_frontmatter");
        call.arguments.push(Argument::Files(sources(names)));
        call.arguments
            .extend(options.iter().map(|value| Argument::Boolean(*value)));
        Table::new(&YAML.run(&call, &()).unwrap())
    };
    let table = frontmatter(&["frontmatter/post1.md"], &[]);
    assert_eq!(table.columns, ["title", "author", "date", "tags", "draft"]);
    let post = [
        "My First Blog Post",
        "John Doe",
        "2024-01-15",
        "[programming, duckdb]",
        "false",
    ];
    assert_eq!(table.rows(), [post]);
    assert_eq!(table.type_of("date"), &DataType::Date32);

    let posts = ["frontmatter/post1.md", "frontmatter/post2.md", "frontmatter/post3.md"];
    let table = frontmatter(&posts, &[]);
    assert_eq!(table.column("category"), ["NULL", "tutorials", "NULL"]);
    assert_eq!(table.column("featured"), ["NULL", "true", "NULL"]);
    assert_eq!(table.column("custom_field"), ["NULL", "NULL", "some value"]);

    let table = frontmatter(&["frontmatter/post1.md"], &[false, true, true]);
    assert_eq!(
        table.columns,
        ["filename", "title", "author", "date", "tags", "draft", "content"]
    );
    assert_eq!(table.column("filename"), ["frontmatter/post1.md"]);
    assert!(table.column("content")[0].starts_with("\n# My First Blog Post\n"));
    let table = frontmatter(&["frontmatter/post1.md"], &[true, true]);
    assert_eq!(table.columns, ["frontmatter", "content"]);
    assert!(table.column("frontmatter")[0].starts_with("title: My First Blog Post\nauthor: John Doe"));

    let table = frontmatter(&["frontmatter/notes.txt"], &[]);
    assert_eq!(table.column("attendees"), ["[Alice, Bob, Charlie]"]);
    assert_eq!(table.column("action_items"), ["3"]);
    let others = [
        "frontmatter/doc.rst",
        "frontmatter/page.mdx",
        "frontmatter/component.astro",
        "frontmatter/template.njk",
    ];
    let table = frontmatter(&others, &[]);
    let titles = [
        "API Reference",
        "Interactive Documentation",
        "Card Component",
        "Base Template",
    ];
    assert_eq!(table.column("title"), titles);
    assert_eq!(
        table.column("props"),
        ["NULL", "NULL", "[title, description, image]", "NULL"]
    );

    // Files without frontmatter, or with an empty block, have no row
    assert_eq!(frontmatter(&["simple.yaml"], &[true]).rows.len(), 0);
    let table = frontmatter(&["frontmatter/empty_block.md", "frontmatter/post2.md"], &[]);
    assert_eq!(table.column("title"), ["Second Post"]);
}
