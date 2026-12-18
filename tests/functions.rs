//! The scalar functions, parse_yaml, yaml_each and yaml_array_elements through `dbdcx-driver`. The expected results are
//! those of the tests of duckdb_yaml (test/sql, MIT License, Copyright (c) 2024-2026 Teague Sterling).

use std::sync::{Arc, LazyLock};

use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::types::{Date32Type, Float64Type, Int16Type, Int64Type};
use dbdcx::arrow_array::{Array, ArrayRef, RecordBatch, StringArray};
use dbdcx::arrow_ipc::writer::StreamWriter;
use dbdcx::arrow_schema::{DataType, Field, Schema};
use dbdcx_driver::{Argument, Call, Extension, Kind, Output};

static YAML: LazyLock<Extension> = LazyLock::new(|| {
    let path = std::env::var_os("YAML_WASM").expect("YAML_WASM is set by bazel test");
    Extension::load_file(path).unwrap()
});

/// A scalar function of a column of texts, and of text constants after it; NULL is None.
fn call(function: &str, column: &[Option<&str>], constants: &[Option<&str>]) -> Result<Vec<String>, String> {
    let constants = constants.iter().map(|constant| match constant {
        Some(text) => Argument::Text((*text).into()),
        None => Argument::Null,
    });
    call_with(function, column, constants.collect())
}

/// A scalar function of a column of texts, and of constants after it.
fn call_with(function: &str, column: &[Option<&str>], constants: Vec<Argument>) -> Result<Vec<String>, String> {
    let values: ArrayRef = Arc::new(StringArray::from(column.to_vec()));
    let schema = Arc::new(Schema::new(vec![Field::new("yaml", DataType::Utf8, true)]));
    let batch = RecordBatch::try_new(schema.clone(), vec![values]).unwrap();
    let mut stream = vec![];
    let mut writer = StreamWriter::try_new(&mut stream, &schema).unwrap();
    writer.write(&batch).unwrap();
    writer.finish().unwrap();
    drop(writer);
    let mut call = Call::new(Kind::Scalar, function);
    call.arguments.push(Argument::Input(stream));
    call.arguments.extend(constants);
    let output = YAML.run(&call, &()).map_err(|e| e.0)?;
    let mut results = vec![];
    for batch in output.batches().unwrap() {
        results.extend((0..batch.num_rows()).map(|row| value(batch.column(0), row)));
    }
    Ok(results)
}

/// The result of a function for one value.
fn one(function: &str, yaml: &str, constants: &[Option<&str>]) -> String {
    let results = call(function, &[Some(yaml)], constants).unwrap_or_else(|e| panic!("{function}({yaml}): {e}"));
    results.into_iter().next().unwrap()
}

fn error(function: &str, yaml: &str, constants: &[Option<&str>]) -> String {
    call(function, &[Some(yaml)], constants).unwrap_err()
}

fn value(column: &ArrayRef, row: usize) -> String {
    if column.is_null(row) {
        return "NULL".into();
    }
    match column.data_type() {
        DataType::Utf8 => column.as_string::<i32>().value(row).into(),
        DataType::Boolean => column.as_boolean().value(row).to_string(),
        DataType::Int16 => column.as_primitive::<Int16Type>().value(row).to_string(),
        DataType::Int64 => column.as_primitive::<Int64Type>().value(row).to_string(),
        DataType::Float64 => format!("{:?}", column.as_primitive::<Float64Type>().value(row)),
        DataType::Date32 => column.as_primitive::<Date32Type>().value(row).to_string(),
        DataType::List(_) => {
            let values = column.as_list::<i32>().value(row);
            let values: Vec<_> = (0..values.len()).map(|at| value(&values, at)).collect();
            format!("[{}]", values.join(", "))
        }
        other => panic!("{other}"),
    }
}

/// A table function of texts.
fn table(function: &str, arguments: &[&str]) -> Result<Output, String> {
    table_with(
        function,
        arguments.iter().map(|text| Argument::Text((*text).into())).collect(),
    )
}

fn table_with(function: &str, arguments: Vec<Argument>) -> Result<Output, String> {
    let mut call = Call::new(Kind::Table, function);
    call.arguments = arguments;
    YAML.run(&call, &()).map_err(|e| e.0)
}

fn rows(output: &Output) -> Vec<Vec<String>> {
    let mut rows = vec![];
    for batch in output.batches().unwrap() {
        for row in 0..batch.num_rows() {
            rows.push(batch.columns().iter().map(|column| value(column, row)).collect());
        }
    }
    rows
}

fn types(output: &Output) -> Vec<DataType> {
    let batches = output.batches().unwrap();
    batches[0]
        .schema()
        .fields()
        .iter()
        .map(|field| field.data_type().clone())
        .collect()
}

const NO_PATH: &[Option<&str>] = &[None];

#[test]
fn validity_and_types() {
    let valid = call(
        "yaml_valid",
        &[Some("name: John"), Some("invalid: [unclosed"), Some(""), None],
        &[],
    );
    assert_eq!(valid.unwrap(), ["true", "false", "false", "NULL"]);
    assert_eq!(one("yaml", "a: 1", &[]), "a: 1");
    assert!(error("yaml", "invalid: [unclosed", &[]).contains("Invalid YAML"));

    let types = [
        ("name: John", "object"),
        ("[1, 2, 3]", "array"),
        ("42", "scalar"),
        ("true", "scalar"),
        ("null", "null"),
    ];
    for (yaml, expected) in types {
        assert_eq!(one("yaml_type", yaml, NO_PATH), expected, "{yaml}");
    }
    assert_eq!(one("yaml_type", "", NO_PATH), "null");
    let yaml = "{person: {name: John}, tags: [dev, mentor]}";
    assert_eq!(one("yaml_type", yaml, &[Some("$.tags")]), "array");
    assert_eq!(one("yaml_type", yaml, &[Some("$.person")]), "object");
    assert_eq!(one("yaml_type", "{name: John, age: 30}", &[Some("$.name")]), "scalar");
    assert_eq!(one("yaml_type", "{name: John}", &[Some("$.nonexistent")]), "NULL");
    assert_eq!(one("yaml_type", "name: null", &[Some("$.name")]), "null");
}

#[test]
fn extraction() {
    let yaml = "{person: {name: John, age: 30}, tags: [dev, mentor]}";
    assert_eq!(one("yaml_extract", "name: John", &[Some("$.name")]), "John");
    assert_eq!(one("yaml_extract", yaml, &[Some("$.tags")]), "[dev, mentor]");
    assert_eq!(one("yaml_extract", yaml, &[Some("$.person")]), "{name: John, age: 30}");
    assert_eq!(one("yaml_extract_path", yaml, &[Some("$.tags[1]")]), "mentor");
    assert_eq!(one("yaml_extract", "{name: John}", &[Some("$.nonexistent")]), "NULL");
    assert_eq!(one("yaml_extract", "name: null", &[Some("$.name")]), "~");
    assert_eq!(one("yaml_extract", "a: \"123\"", &[Some("$.a")]), "\"123\"");
    assert_eq!(one("yaml_extract", "a: 123", &[Some("$.a")]), "123");
    assert!(error("yaml_extract", "name: John", &[Some("no_dollar")]).contains("YAML path must start with '$'"));

    assert_eq!(one("yaml_extract_string", yaml, &[Some("$.person.name")]), "John");
    assert_eq!(one("yaml_extract_string", "{age: 30}", &[Some("$.age")]), "30");
    assert_eq!(
        one("yaml_extract_string", "{active: true}", &[Some("$.active")]),
        "true"
    );
    assert_eq!(
        one("yaml_extract_string", yaml, &[Some("$.person")]),
        "{name: John, age: 30}"
    );
    assert_eq!(
        one("yaml_extract_path_text", "{tags: [dev, mentor]}", &[Some("$.tags")]),
        "[dev, mentor]"
    );
    assert_eq!(one("yaml_extract_string", "name: null", &[Some("$.name")]), "NULL");
    assert_eq!(
        one("yaml_extract_string", "{name: John}", &[Some("$.nonexistent")]),
        "NULL"
    );
    assert!(error("yaml_extract_string", "name: John", &[Some("bad_path")]).contains("must start with '$'"));

    assert_eq!(one("yaml_value", "a: 1", &[Some("$.a")]), "1");
    assert_eq!(one("yaml_value", "a: [1]", &[Some("$.a")]), "NULL");
    assert_eq!(one("yaml_value", "a: ~", &[Some("$.a")]), "NULL");

    assert_eq!(one("yaml_exists", "name: John", &[Some("$.name")]), "true");
    assert_eq!(one("yaml_exists", "name: John", &[Some("$.age")]), "false");
    assert_eq!(
        one(
            "yaml_exists",
            "{person: {name: John, age: 30}}",
            &[Some("$.person.name")]
        ),
        "true"
    );
    assert_eq!(
        one("yaml_exists", "{person: {name: John}}", &[Some("$.person.nonexistent")]),
        "false"
    );
    assert_eq!(one("yaml_exists", "name: John", &[Some("invalid_path")]), "false");

    // Each row of a column
    let column = [
        Some("{items: [apple, banana, cherry]}"),
        Some("{items: [dog, cat]}"),
        None,
        Some("{}"),
    ];
    let lengths = call("yaml_array_length", &column, &[Some("$.items")]).unwrap();
    assert_eq!(lengths, ["3", "2", "NULL", "NULL"]);
}

#[test]
fn keys_and_lengths() {
    assert_eq!(one("yaml_array_length", "[1, 2, 3, 4, 5]", NO_PATH), "5");
    assert_eq!(one("yaml_array_length", "[]", NO_PATH), "0");
    assert_eq!(
        one("yaml_array_length", "{items: [a, b, c, d]}", &[Some("$.items")]),
        "4"
    );
    assert_eq!(one("yaml_array_length", "{name: John}", NO_PATH), "NULL");
    assert_eq!(one("yaml_array_length", "[1, 2, 3]", &[Some("$.missing")]), "NULL");
    assert_eq!(
        one(
            "yaml_array_length",
            "{data: {values: [1, 2, 3, 4, 5, 6]}}",
            &[Some("$.data.values")]
        ),
        "6"
    );

    assert_eq!(
        one("yaml_keys", "{name: John, age: 30, city: NYC}", NO_PATH),
        "[name, age, city]"
    );
    assert_eq!(one("yaml_keys", "{}", NO_PATH), "[]");
    assert_eq!(
        one("yaml_keys", "{person: {name: John, age: 30}}", &[Some("$.person")]),
        "[name, age]"
    );
    assert_eq!(one("yaml_keys", "[1, 2, 3]", NO_PATH), "NULL");
    assert_eq!(one("yaml_keys", "{name: John}", &[Some("$.missing")]), "NULL");
    let yaml = "{data: {user: {id: 1, email: test@example.com}}}";
    assert_eq!(one("yaml_keys", yaml, &[Some("$.data.user")]), "[id, email]");
}

#[test]
fn yaml_to_json() {
    assert_eq!(one("yaml_to_json", "name: John", &[]), r#"{"name":"John"}"#);
    assert_eq!(
        one("yaml_to_json", "{name: John, age: 30}", &[]),
        r#"{"name":"John","age":30}"#
    );
    assert_eq!(one("yaml_to_json", "[1, 2, 3]", &[]), "[1,2,3]");
    assert_eq!(
        one("yaml_to_json", "{a: yes, b: true, c: NO}", &[]),
        r#"{"a":"yes","b":true,"c":"NO"}"#
    );
    let numbers = "{a: 0x1F, b: 0o17, c: 007, d: +7, e: 1e3, f: .5, g: 5., h: .inf, i: -.inf, j: .nan}";
    let expected = r#"{"a":31,"b":15,"c":7,"d":7,"e":1000.0,"f":0.5,"g":5.0,"h":"Infinity","i":"-Infinity","j":"NaN"}"#;
    assert_eq!(one("yaml_to_json", numbers, &[]), expected);
    assert_eq!(
        one("yaml_to_json", "a: 2024-01-15T14:30:00+05:00", &[]),
        r#"{"a":"2024-01-15 09:30:00Z"}"#
    );
    let quoted = "i: \"123\"\nf: '0.5'\nb: \"true\"\nn: \"null\"\nt: '~'\ne: \"\"\np: 123";
    assert_eq!(
        one("yaml_to_json", quoted, &[]),
        r#"{"i":"123","f":"0.5","b":"true","n":"null","t":"~","e":"","p":123}"#
    );
    assert_eq!(one("yaml_to_json", "{a: 1, a: 2}", &[]), r#"{"a":1,"a":2}"#);
    assert_eq!(
        one("yaml_to_json", "{'a\"b': 1, \"line1\\nline2\": 3}", &[]),
        r#"{"a\"b":1,"line1\nline2":3}"#
    );
    assert_eq!(
        one("yaml_to_json", "{\"a\\x01b\": 5, café: 6}", &[]),
        r#"{"a\u0001b":5,"café":6}"#
    );
    assert_eq!(one("yaml_to_json", "", &[]), "null");
    assert_eq!(one("yaml_to_json", "a: 1\n---\nb: 2", &[]), r#"[{"a":1},{"b":2}]"#);
    assert!(error("yaml_to_json", "[unclosed", &[]).contains("Error converting YAML to JSON"));

    assert_eq!(one("json_to_yaml", r#"{"name":"John"}"#, &[]), "{name: John}");
    assert_eq!(
        one("json_to_yaml", r#"{"name":"John","age":30}"#, &[]),
        "{name: John, age: 30}"
    );
    assert_eq!(one("json_to_yaml", "[1,2,3]", &[]), "[1, 2, 3]");
    assert_eq!(
        one("json_to_yaml", r#"{"a":"yes","b":"2024-01-15"}"#, &[]),
        r#"{a: "yes", b: "2024-01-15"}"#
    );
}

#[test]
fn structure_containment_and_merging() {
    let structure = one(
        "yaml_structure",
        "{a: yes, b: true, c: 0x1F, d: 1e3, e: .inf, f: inf, g: null}",
        &[],
    );
    let expected = r#"{"a":"VARCHAR","b":"BOOLEAN","c":"UBIGINT","d":"DOUBLE","e":"DOUBLE","f":"VARCHAR","g":"NULL"}"#;
    assert_eq!(structure, expected);
    assert_eq!(
        one("yaml_structure", "a: \"123\"\nb: 123", &[]),
        r#"{"a":"VARCHAR","b":"UBIGINT"}"#
    );

    assert_eq!(one("yaml_contains", "a: 1\nb: 2", &[Some("a: 1")]), "true");
    assert_eq!(one("yaml_contains", "a: 1\nb: 2", &[Some("a: 2")]), "false");
    assert_eq!(one("yaml_contains", "[1, 2, 3]", &[Some("2")]), "true");

    assert_eq!(
        one("yaml_merge_patch", "a: 1\nb: 2", &[Some("a: 3\nc: 4")]),
        "{a: 3, b: 2, c: 4}"
    );
    assert_eq!(
        one("yaml_merge_patch", "a: \"123\"", &[Some("b: \"true\"")]),
        r#"{a: "123", b: "true"}"#
    );
    assert_eq!(one("yaml_merge_patch", "{a: 1, b: 2}", &[Some("{b: ~}")]), "{a: 1}");
}

#[test]
fn formatting() {
    assert_eq!(
        one("format_yaml", "{name: John, age: 30}", &[]),
        "{name: John, age: 30}"
    );
    assert_eq!(
        one("format_yaml", "{name: John, age: 30}", &[Some("flow")]),
        "{name: John, age: 30}"
    );
    let block = one("format_yaml", "{name: John, items: [1, 2, 3]}", &[Some("block")]);
    assert_eq!(block, "name: John\nitems:\n  - 1\n  - 2\n  - 3");
    let indented = call("format_yaml", &[Some("{a: {b: 1}}")], &[Some("block"), None]).unwrap();
    assert_eq!(indented, ["a:\n  b: 1"]);
    let options = vec![Argument::Text("block".into()), Argument::Null, Argument::Integer(4)];
    let indented = call_with("format_yaml", &[Some("{a: {b: 1}}")], options).unwrap();
    assert_eq!(indented, ["a:\n    b: 1"]);
    let options = vec![Argument::Null, Argument::Null, Argument::Integer(11)];
    let message = call_with("format_yaml", &[Some("a")], options).unwrap_err();
    assert!(
        message.contains("Invalid YAML indent '11'. Must be between 1 and 10."),
        "{message}"
    );
    let options = vec![Argument::Null, Argument::Null, Argument::Text("4".into())];
    let message = call_with("format_yaml", &[Some("a")], options).unwrap_err();
    assert!(
        message.contains("argument 4 of format_yaml, indent, is Utf8 and not Int64"),
        "{message}"
    );
    assert_eq!(one("format_yaml", "hello", &[Some("block")]), "hello");
    assert_eq!(
        one("format_yaml", "text: \"a\\nb\"", &[Some("block")]),
        "text: |-\n  a\n  b"
    );
    assert_eq!(
        one("format_yaml", "text: \"a\\nb\"", &[Some("block"), Some("quoted")]),
        "text: \"a\\nb\""
    );
    let error = error("format_yaml", "{a: 1}", &[Some("invalid")]);
    assert!(
        error.contains("Invalid YAML style 'invalid'. Valid options are 'flow' or 'block'."),
        "{error}"
    );
}

#[test]
fn parse_yaml_rows() {
    let output = table("parse_yaml", &["name: John\nage: 30\ncity: NYC"]).unwrap();
    assert_eq!(output.columns(), ["name", "age", "city"]);
    assert_eq!(rows(&output), [["John", "30", "NYC"]]);
    assert_eq!(types(&output), [DataType::Utf8, DataType::Int16, DataType::Utf8]);

    let documents = "---\nname: John\nage: 30\n---\nname: Jane\nage: 25";
    assert_eq!(rows(&table("parse_yaml", &[documents]).unwrap()).len(), 2);
    assert_eq!(
        rows(&table("parse_yaml", &[documents, "first"]).unwrap()),
        [["John", "30"]]
    );
    let sequence = "- name: Alice\n  score: 95\n- name: Bob\n  score: 87";
    assert_eq!(
        rows(&table("parse_yaml", &[sequence]).unwrap()),
        [["Alice", "95"], ["Bob", "87"]]
    );
    let arguments = vec![
        Argument::Text("[{a: 1}, {a: 2}]".into()),
        Argument::Null,
        Argument::Boolean(false),
    ];
    let kept = table_with("parse_yaml", arguments).unwrap();
    assert_eq!(rows(&kept).len(), 1);
    let arguments = vec![
        Argument::Text("a: 1".into()),
        Argument::Null,
        Argument::Text("false".into()),
    ];
    let error = table_with("parse_yaml", arguments).unwrap_err();
    assert!(
        error.contains("argument 3 of parse_yaml, expand_root_sequence, is Utf8 and not Boolean"),
        "{error}"
    );
    let arguments = vec![Argument::Text("a: 1".into()), Argument::Text("false".into())];
    let error = table_with("parse_yaml", arguments).unwrap_err();
    assert!(error.contains("Invalid multi_document mode 'false'"), "{error}");
    let nested = table("parse_yaml", &["name: John\naddress:\n  city: NYC\n  zip: 10001"]).unwrap();
    assert_eq!(rows(&nested), [["John", r#"{"city":"NYC","zip":10001}"#]]);
    assert_eq!(rows(&table("parse_yaml", &[""]).unwrap()).len(), 0);
    assert_eq!(rows(&table("parse_yaml", &["x: ~"]).unwrap()), [["NULL"]]);
    let date = table("parse_yaml", &["joined: 2023-01-15"]).unwrap();
    assert_eq!(types(&date), [DataType::Date32]);

    // The core schema
    let numbers = table("parse_yaml", &["{a: 42, b: -7, c: +7, d: 007, e: 0o17, f: 0x1F}"]).unwrap();
    assert_eq!(rows(&numbers), [["42", "-7", "7", "7", "15", "31"]]);
    let strings = table(
        "parse_yaml",
        &["{a: -0x1F, b: 0X1F, c: 0O17, d: 1_000, e: 0b101, f: 0x1p3}"],
    )
    .unwrap();
    assert_eq!(rows(&strings), [["-0x1F", "0X1F", "0O17", "1_000", "0b101", "0x1p3"]]);
    assert_eq!(types(&strings), vec![DataType::Utf8; 6]);
    let words = table(
        "parse_yaml",
        &["{a: yes, b: no, c: on, d: off, e: y, f: n, g: NO, h: tRuE}"],
    )
    .unwrap();
    assert_eq!(types(&words), vec![DataType::Utf8; 8]);
    let floats = table("parse_yaml", &["{a: 1.0, b: 1e3, c: 1.23e-4, d: .5, e: 1e400}"]).unwrap();
    assert_eq!(rows(&floats), [["1.0", "1000.0", "0.000123", "0.5", "1e400"]]);
    let large = table("parse_yaml", &["a: 9223372036854775808"]).unwrap();
    assert_eq!(
        (types(&large), rows(&large)),
        (vec![DataType::Utf8], vec![vec!["9223372036854775808".to_owned()]])
    );

    // Rows without keys are the column yaml
    let mixed = table("parse_yaml", &["a: 1\n---\n5"]).unwrap();
    assert_eq!(mixed.columns(), ["yaml"]);
    assert_eq!(rows(&mixed), [["{a: 1}"], ["5"]]);
    assert_eq!(
        rows(&table("parse_yaml", &["yaml: 1\n---\n5"]).unwrap()),
        [["{yaml: 1}"], ["5"]]
    );
    assert_eq!(
        rows(&table("parse_yaml", &["{}\n---\na: 1"]).unwrap()),
        [["NULL"], ["1"]]
    );
    assert_eq!(
        rows(&table("parse_yaml", &["- a: 1\n- a: \"2\""]).unwrap()),
        [["1"], ["\"2\""]]
    );

    let mut null = Call::new(Kind::Table, "parse_yaml");
    null.arguments.push(Argument::Null);
    assert!(
        YAML.run(&null, &())
            .unwrap_err()
            .0
            .contains("parse_yaml input cannot be NULL")
    );
}

#[test]
fn unnesting() {
    let each = table("yaml_each", &["{name: John, age: 30, active: true}"]).unwrap();
    assert_eq!(each.columns(), ["key", "value"]);
    assert_eq!(rows(&each), [["name", "John"], ["age", "30"], ["active", "true"]]);
    let nested = table(
        "yaml_each",
        &["{id: 1, data: {nested: value}, tags: [a, b], n: ~, q: \"123\"}"],
    )
    .unwrap();
    let values: Vec<_> = rows(&nested).into_iter().map(|row| row[1].clone()).collect();
    assert_eq!(values, ["1", "{nested: value}", "[a, b]", "~", "\"123\""]);
    assert_eq!(rows(&table("yaml_each", &["{}"]).unwrap()).len(), 0);
    assert!(
        table("yaml_each", &["[1]"])
            .unwrap_err()
            .contains("yaml_each requires a YAML object")
    );

    let elements = table("yaml_array_elements", &["[1, hello, true, {key: value}, [1, 2]]"]).unwrap();
    assert_eq!(elements.columns(), ["value"]);
    let values: Vec<_> = rows(&elements).into_iter().map(|row| row[0].clone()).collect();
    assert_eq!(values, ["1", "hello", "true", "{key: value}", "[1, 2]"]);
    assert_eq!(rows(&table("yaml_array_elements", &["[]"]).unwrap()).len(), 0);
    let error = table("yaml_array_elements", &["{a: 1}"]).unwrap_err();
    assert!(error.contains("yaml_array_elements requires a YAML array"));
}
