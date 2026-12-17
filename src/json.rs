//! YAML to JSON and back. A plain scalar becomes what the core schema calls it, dates and times become text in the form
//! of DuckDB, and keys become strings. Translated from src/yaml_utils.cpp of duckdb_yaml (MIT License, Copyright (c)
//! 2024-2026 Teague Sterling).

use dbdcx::Error;
use serde_json::Value;

use crate::core::{self, Core};
use crate::node::Node;

/// The JSON of a node, compact: `{"a":1,"b":[true,null]}`.
pub fn to_json(node: &Node) -> String {
    let mut out = String::new();
    write(&mut out, node);
    out
}

/// The JSON of documents: one document as it is, several as an array, none as `null`.
pub fn documents_to_json(documents: &[Node]) -> String {
    match documents {
        [] => "null".into(),
        [document] => to_json(document),
        documents => {
            let mut out = String::from("[");
            for (at, document) in documents.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write(&mut out, document);
            }
            out.push(']');
            out
        }
    }
}

fn write(out: &mut String, node: &Node) {
    match node {
        Node::Scalar(scalar) if scalar.string => match core::temporal(&scalar.text) {
            Some(temporal) => string(out, &temporal.to_text()),
            None => string(out, &scalar.text),
        },
        Node::Scalar(scalar) => match core::classify(&scalar.text) {
            Core::Null => out.push_str("null"),
            Core::Bool(value) => out.push_str(if value { "true" } else { "false" }),
            // In the decimal form of JSON, also for 0x1F, 0o17, 007 and +7
            Core::Integer(value) => out.push_str(&value.to_string()),
            Core::Float(value) if value.is_nan() => out.push_str("\"NaN\""),
            Core::Float(value) if value.is_infinite() => {
                out.push_str(if value > 0.0 { "\"Infinity\"" } else { "\"-Infinity\"" })
            }
            Core::Float(value) => out.push_str(&core::double_text(value)),
            Core::String => match core::temporal(&scalar.text) {
                Some(temporal) => string(out, &temporal.to_text()),
                None => string(out, &scalar.text),
            },
        },
        Node::Seq(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write(out, item);
            }
            out.push(']');
        }
        Node::Map(entries) => {
            out.push('{');
            for (at, (key, value)) in entries.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                string(out, key.key());
                out.push(':');
                write(out, value);
            }
            out.push('}');
        }
    }
}

/// A JSON string, with the escapes of RFC 8259.
fn string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The tree of a JSON text: strings are string scalars, the rest plain ones, and objects keep the order of their keys.
pub fn from_json(text: &str) -> Result<Node, Error> {
    let value: Value = serde_json::from_str(text).map_err(|e| Error::new(format!("invalid JSON: {e}")))?;
    Ok(node(&value))
}

fn node(value: &Value) -> Node {
    match value {
        Value::Null => Node::null(),
        Value::Bool(value) => Node::plain(value.to_string()),
        Value::Number(number) => Node::plain(number.to_string()),
        Value::String(text) => Node::string(text.clone()),
        Value::Array(items) => Node::Seq(items.iter().map(node).collect()),
        Value::Object(entries) => Node::Map(
            entries
                .iter()
                .map(|(key, value)| (Node::string(key.clone()), node(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit;
    use crate::node::{parse_all, parse_first};

    fn json(text: &str) -> String {
        documents_to_json(&parse_all(text).unwrap())
    }

    #[test]
    fn yaml_to_json() {
        assert_eq!(json("name: John"), r#"{"name":"John"}"#);
        assert_eq!(json("[1, 2, 3]"), "[1,2,3]");
        assert_eq!(json("{a: yes, b: true, c: NO}"), r#"{"a":"yes","b":true,"c":"NO"}"#);
        let numbers = "{a: 0x1F, b: 0o17, c: 007, d: +7, e: 1e3, f: .5, g: 5., h: .inf, i: -.inf, j: .nan}";
        let expected =
            r#"{"a":31,"b":15,"c":7,"d":7,"e":1000.0,"f":0.5,"g":5.0,"h":"Infinity","i":"-Infinity","j":"NaN"}"#;
        assert_eq!(json(numbers), expected);
        assert_eq!(json("a: 2024-01-15T14:30:00+05:00"), r#"{"a":"2024-01-15 09:30:00Z"}"#);
        assert_eq!(json("a\"b: 1\nc\\d: \"x\\ty\""), r#"{"a\"b":1,"c\\d":"x\ty"}"#);
        assert_eq!(json("a: 1\n---\nb: 2"), r#"[{"a":1},{"b":2}]"#);
        assert_eq!(json(""), "null");
        assert_eq!(json("a: 1\na: 2"), r#"{"a":1,"a":2}"#);
    }

    #[test]
    fn json_to_yaml() {
        let yaml = |text| emit::flow(&from_json(text).unwrap());
        assert_eq!(yaml(r#"{"name":"John","age":30}"#), "{name: John, age: 30}");
        assert_eq!(yaml("[1,2,3]"), "[1, 2, 3]");
        assert_eq!(
            yaml(r#"{"b":"true","a":null,"c":[1.5,"x, y"]}"#),
            r#"{b: "true", a: ~, c: [1.5, "x, y"]}"#
        );
        assert!(from_json("{").is_err());
        let round_trip = parse_first(&yaml(r#"{"s":"2024-01-15","n":1}"#)).unwrap();
        assert_eq!(to_json(&round_trip), r#"{"s":"2024-01-15","n":1}"#);
    }
}
