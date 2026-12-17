//! The paths of the extraction functions, `$.a.b[0]`, and the dotted paths of `records`, `a.b`. Translated from
//! src/yaml_extraction_functions.cpp and src/yaml_reader_parsing.cpp of duckdb_yaml (MIT License, Copyright (c)
//! 2024-2026 Teague Sterling).

use dbdcx::Error;

use crate::node::{MAX_DEPTH, Node};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Key(String),
    /// The text between the brackets
    Index(String),
}

/// The steps of a path that starts with `$`. Keys are separated by dots, indexes are in brackets, and quotes or a
/// backslash keep dots and brackets in a key: `$."a.b"[0]`.
pub fn parse(path: &str) -> Result<Vec<Step>, Error> {
    let rest = path.strip_prefix('$').ok_or("YAML path must start with '$'")?;
    let mut steps = vec![];
    let mut key = String::new();
    let mut quoted = false;
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => key.extend(chars.next()),
            '\'' | '"' => quoted = !quoted,
            '.' | '[' if !quoted => {
                if !key.is_empty() {
                    steps.push(Step::Key(std::mem::take(&mut key)));
                }
                if c == '[' {
                    let after = chars.as_str();
                    let end = after.find(']').ok_or("Unclosed array index in path")?;
                    steps.push(Step::Index(after[..end].to_owned()));
                    chars = after[end + 1..].chars();
                }
            }
            c => key.push(c),
        }
    }
    if !key.is_empty() {
        steps.push(Step::Key(key));
    }
    if steps.len() > MAX_DEPTH {
        return Err(Error::new(format!(
            "YAML path nesting exceeds the maximum depth ({MAX_DEPTH})"
        )));
    }
    Ok(steps)
}

/// The node at a path; None if it does not exist.
pub fn extract<'a>(node: &'a Node, steps: &[Step]) -> Result<Option<&'a Node>, Error> {
    let mut node = node;
    for step in steps {
        let next = match (step, node) {
            (Step::Index(index), Node::Seq(items)) => {
                let index: usize = index
                    .trim()
                    .parse()
                    .map_err(|_| Error::new(format!("Invalid array index: {index}")))?;
                items.get(index)
            }
            (Step::Key(key), Node::Map(_)) => node.get(key),
            _ => None,
        };
        match next {
            Some(next) => node = next,
            None => return Ok(None),
        }
    }
    Ok(Some(node))
}

/// The node at a dotted path of keys, for `records`; None if it does not exist.
pub fn navigate<'a>(node: &'a Node, path: &str) -> Option<&'a Node> {
    path.split('.').try_fold(node, |node, key| node.get(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::parse_first;

    fn key(k: &str) -> Step {
        Step::Key(k.into())
    }

    #[test]
    fn paths() {
        assert_eq!(parse("$").unwrap(), []);
        assert_eq!(parse("$.a.b").unwrap(), [key("a"), key("b")]);
        assert_eq!(
            parse("$.a[0].b").unwrap(),
            [key("a"), Step::Index("0".into()), key("b")]
        );
        assert_eq!(parse("$[1]").unwrap(), [Step::Index("1".into())]);
        assert_eq!(parse("$.\"a.b\".c").unwrap(), [key("a.b"), key("c")]);
        assert_eq!(parse("$.a\\.b").unwrap(), [key("a.b")]);
        assert_eq!(parse("no_dollar").unwrap_err().0, "YAML path must start with '$'");
        assert_eq!(parse("$.a[0").unwrap_err().0, "Unclosed array index in path");
    }

    #[test]
    fn extraction() {
        let node = parse_first("{person: {name: John}, tags: [dev, mentor], n: ~}").unwrap();
        let at = |path: &str| extract(&node, &parse(path).unwrap()).unwrap().cloned();
        assert_eq!(at("$.person.name"), Some(Node::plain("John")));
        assert_eq!(at("$.tags[1]"), Some(Node::plain("mentor")));
        assert_eq!(at("$.tags[2]"), None);
        assert_eq!(at("$.person[0]"), None);
        assert_eq!(at("$.missing.x"), None);
        assert!(at("$.n").unwrap().is_null());
        assert!(extract(&node, &parse("$.tags[x]").unwrap()).is_err());
        assert_eq!(navigate(&node, "person.name"), Some(&Node::plain("John")));
    }
}
