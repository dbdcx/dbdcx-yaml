//! The YAML tree: the documents of a text, parsed by yaml-rust2. A scalar keeps whether it was plain, which decides its
//! type under the YAML 1.2 core schema, and aliases are copies of their anchors.

use std::collections::HashMap;

use dbdcx::Error;
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;

use crate::core;

/// The deepest nesting of collections, as in upstream.
pub const MAX_DEPTH: usize = 1000;
/// The nodes that aliases may add to a text. Each alias copies its anchor, so a few lines can ask for billions.
pub const MAX_ALIAS_NODES: usize = 1_000_000;
/// The longest text of a scalar function or of the frontmatter of a file, as in upstream: 16 MiB.
pub const MAX_INPUT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Scalar(Scalar),
    Seq(Vec<Node>),
    /// The entries in the order of the text, repeated keys included
    Map(Vec<(Node, Node)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scalar {
    pub text: String,
    /// Quoted, a block or tagged `!!str`: a string, whatever its text. Only a plain scalar can be a null, a boolean or
    /// a number
    pub string: bool,
}

impl Node {
    pub fn plain(text: impl Into<String>) -> Self {
        Self::Scalar(Scalar {
            text: text.into(),
            string: false,
        })
    }

    pub fn string(text: impl Into<String>) -> Self {
        Self::Scalar(Scalar {
            text: text.into(),
            string: true,
        })
    }

    pub fn null() -> Self {
        Self::plain("~")
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Scalar(scalar) if !scalar.string && core::is_null(&scalar.text))
    }

    /// The text of a scalar that is not null.
    pub fn scalar(&self) -> Option<&str> {
        match self {
            Self::Scalar(scalar) if !self.is_null() => Some(&scalar.text),
            _ => None,
        }
    }

    /// The text of a key: that of a scalar, also of a null. A collection as a key has none.
    pub fn key(&self) -> &str {
        match self {
            Self::Scalar(scalar) => &scalar.text,
            _ => "",
        }
    }

    /// The value of the first entry with this key, in a map.
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Self::Map(entries) => entries.iter().find(|(k, _)| k.key() == key).map(|(_, value)| value),
            _ => None,
        }
    }

    /// What `yaml_type` says: object, array, scalar or null.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Map(_) => "object",
            Self::Seq(_) => "array",
            _ if self.is_null() => "null",
            Self::Scalar(_) => "scalar",
        }
    }
}

/// When the parser stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// At the end of the text
    Never,
    /// After the first document; the rest is not parsed, as with `YAML::Load` of upstream
    First,
    /// After the row one past this many, for a sample: a document is a row, or the items of a root sequence if they are
    /// expanded. The open root sequence is kept with the items so far.
    Rows { expand_root: bool, rows: u64 },
}

/// The documents of a text.
#[derive(Debug, Default)]
pub struct Documents {
    pub documents: Vec<Node>,
    /// Whether the parser read the whole text
    pub complete: bool,
}

/// The documents of a text. An empty text has none, a document with only a comment is a null.
pub fn parse(text: &str, stop: Stop) -> Result<Documents, Error> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Tags of %TAG directives apply to the documents after them too, as in the files of Unity
    let mut parser = Parser::new_from_str(text).keep_tags(true);
    let mut builder = Builder::new(stop);
    loop {
        let (event, _) = parser.next_token().map_err(|e| Error::new(e.to_string()))?;
        match event {
            Event::StreamEnd => break,
            Event::Nothing | Event::StreamStart | Event::DocumentEnd => {}
            Event::DocumentStart => builder.anchors.clear(),
            Event::Alias(anchor) => builder.alias(anchor)?,
            Event::Scalar(text, style, anchor, tag) => {
                let string = style != TScalarStyle::Plain || tag.as_ref().is_some_and(is_str_tag);
                builder.finish(Node::Scalar(Scalar { text, string }), anchor);
            }
            Event::SequenceStart(anchor, _) => builder.open(Node::Seq(vec![]), anchor)?,
            Event::MappingStart(anchor, _) => builder.open(Node::Map(vec![]), anchor)?,
            Event::SequenceEnd | Event::MappingEnd => builder.close(),
        }
        if builder.stopped {
            builder.keep_open_root();
            return Ok(Documents {
                documents: builder.documents,
                complete: false,
            });
        }
    }
    Ok(Documents {
        documents: builder.documents,
        complete: true,
    })
}

/// Every document of a text.
pub fn parse_all(text: &str) -> Result<Vec<Node>, Error> {
    Ok(parse(text, Stop::Never)?.documents)
}

/// The first document of a text, a null without one.
pub fn parse_first(text: &str) -> Result<Node, Error> {
    let documents = parse(text, Stop::First)?.documents;
    Ok(documents.into_iter().next().unwrap_or_else(Node::null))
}

/// Whether the text parses and has at least one document.
pub fn is_valid(text: &str) -> bool {
    parse(text, Stop::Never).is_ok_and(|documents| !documents.documents.is_empty())
}

/// Fails for texts longer than [`MAX_INPUT`].
pub fn check_size(text: &str, function: &str) -> Result<(), Error> {
    if text.len() > MAX_INPUT {
        return Err(Error::new(format!(
            "YAML input to {function} ({} bytes) exceeds the maximum allowed size ({MAX_INPUT} bytes)",
            text.len()
        )));
    }
    Ok(())
}

fn is_str_tag(tag: &Tag) -> bool {
    tag.handle == "tag:yaml.org,2002:" && tag.suffix == "str"
}

/// The number of nodes of a tree.
fn count(node: &Node) -> usize {
    match node {
        Node::Scalar(_) => 1,
        Node::Seq(items) => 1 + items.iter().map(count).sum::<usize>(),
        Node::Map(entries) => 1 + entries.iter().map(|(k, v)| count(k) + count(v)).sum::<usize>(),
    }
}

struct Open {
    node: Node,
    anchor: usize,
    /// In a map, the key that waits for its value
    key: Option<Node>,
}

/// Builds the documents from the events.
struct Builder {
    stop: Stop,
    documents: Vec<Node>,
    open: Vec<Open>,
    /// The nodes of the anchors of the document, and their number
    anchors: HashMap<usize, (Node, usize)>,
    alias_nodes: usize,
    rows: u64,
    stopped: bool,
}

impl Builder {
    fn new(stop: Stop) -> Self {
        Self {
            stop,
            documents: vec![],
            open: vec![],
            anchors: HashMap::new(),
            alias_nodes: 0,
            rows: 0,
            stopped: false,
        }
    }

    fn open(&mut self, node: Node, anchor: usize) -> Result<(), Error> {
        if self.open.len() >= MAX_DEPTH {
            return Err(Error::new(format!(
                "YAML nesting exceeded the maximum depth ({MAX_DEPTH})"
            )));
        }
        self.open.push(Open {
            node,
            anchor,
            key: None,
        });
        Ok(())
    }

    fn close(&mut self) {
        if let Some(open) = self.open.pop() {
            self.finish(open.node, open.anchor);
        }
    }

    fn alias(&mut self, anchor: usize) -> Result<(), Error> {
        let (node, nodes) = self
            .anchors
            .get(&anchor)
            .ok_or("an alias refers to no anchor before it, or to a collection that contains the alias")?;
        self.alias_nodes += nodes;
        if self.alias_nodes > MAX_ALIAS_NODES {
            return Err(Error::new(format!(
                "YAML aliases expand to more than {MAX_ALIAS_NODES} nodes"
            )));
        }
        let node = node.clone();
        self.add(node);
        Ok(())
    }

    /// Adds a node that is complete, and remembers it under its anchor.
    fn finish(&mut self, node: Node, anchor: usize) {
        if anchor != 0 {
            self.anchors.insert(anchor, (node.clone(), count(&node)));
        }
        self.add(node);
    }

    fn add(&mut self, node: Node) {
        let depth = self.open.len();
        let Some(parent) = self.open.last_mut() else {
            let expanded = matches!((self.stop, &node), (Stop::Rows { expand_root: true, .. }, Node::Seq(_)));
            self.documents.push(node);
            if self.stop == Stop::First {
                self.stopped = true;
            } else if !expanded {
                self.count_row();
            }
            return;
        };
        match (&mut parent.node, parent.key.take()) {
            (Node::Seq(items), _) => {
                items.push(node);
                if depth == 1 && matches!(self.stop, Stop::Rows { expand_root: true, .. }) {
                    self.count_row();
                }
            }
            (Node::Map(entries), Some(key)) => entries.push((key, node)),
            (_, None) => parent.key = Some(node),
            (Node::Scalar(_), Some(_)) => unreachable!("only collections are open"),
        }
    }

    fn count_row(&mut self) {
        self.rows += 1;
        if let Stop::Rows { rows, .. } = self.stop
            && self.rows > rows
        {
            self.stopped = true;
        }
    }

    /// After a stop in a root sequence: the sequence with its items so far.
    fn keep_open_root(&mut self) {
        if !self.open.is_empty() {
            let root = self.open.swap_remove(0);
            self.documents.push(root.node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, Node)]) -> Node {
        Node::Map(entries.iter().map(|(k, v)| (Node::plain(*k), v.clone())).collect())
    }

    #[test]
    fn scalars_keep_their_style() {
        let node = parse_first("a: 1\nb: '1'\nc: \"x\"\nd: !!str 2\ne: |\n  t\n").unwrap();
        let strings: Vec<_> = match &node {
            Node::Map(entries) => entries
                .iter()
                .map(|(_, v)| matches!(v, Node::Scalar(s) if s.string))
                .collect(),
            _ => panic!("{node:?}"),
        };
        assert_eq!(strings, [false, true, true, true, true]);
    }

    #[test]
    fn documents_and_nulls() {
        assert_eq!(parse_all("").unwrap(), []);
        assert_eq!(parse_all("a: 1\n---\nb: 2").unwrap().len(), 2);
        let documents = parse_all("---\n# only a comment\n---\n~\n").unwrap();
        assert_eq!(documents.len(), 2);
        assert!(documents.iter().all(Node::is_null));
        assert!(parse_first("").unwrap().is_null());
        assert!(!is_valid(""));
        assert!(!is_valid("invalid: [unclosed"));
        assert!(is_valid("name: John"));
    }

    #[test]
    fn the_first_document_ignores_the_rest() {
        let node = parse_first("a: 1\n---\n[unclosed").unwrap();
        assert_eq!(node, map(&[("a", Node::plain("1"))]));
        assert!(parse_all("a: 1\n---\n[unclosed").is_err());
    }

    #[test]
    fn aliases_are_copies_with_a_limit() {
        let node = parse_first("a: &x [1, 2]\nb: *x").unwrap();
        let list = Node::Seq(vec![Node::plain("1"), Node::plain("2")]);
        assert_eq!(node, map(&[("a", list.clone()), ("b", list)]));
        let mut bomb = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..8 {
            let previous = format!("*a{}", level - 1);
            let items = vec![previous; 10].join(", ");
            bomb.push_str(&format!("a{level}: &a{level} [{items}]\n"));
        }
        let error = parse_first(&bomb).unwrap_err();
        assert!(error.0.contains("aliases expand"), "{error}");
    }

    #[test]
    fn nesting_has_a_limit() {
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(parse_first(&deep).is_err());
        let fine = "[".repeat(100) + &"]".repeat(100);
        assert!(parse_first(&fine).is_ok());
    }

    #[test]
    fn a_sample_stops_one_row_past_the_limit() {
        let text = "- 1\n- 2\n- 3\n- 4\n";
        let sample = parse(
            text,
            Stop::Rows {
                expand_root: true,
                rows: 2,
            },
        )
        .unwrap();
        assert!(!sample.complete);
        assert_eq!(
            sample.documents,
            [Node::Seq(vec![Node::plain("1"), Node::plain("2"), Node::plain("3")])]
        );
        let whole = parse(
            text,
            Stop::Rows {
                expand_root: true,
                rows: 4,
            },
        )
        .unwrap();
        assert!(whole.complete);
        let documents = parse(
            "a: 1\n---\na: 2\n---\na: 3",
            Stop::Rows {
                expand_root: true,
                rows: 1,
            },
        )
        .unwrap();
        assert_eq!(documents.documents.len(), 2);
    }

    #[test]
    fn keys_repeat_and_the_first_one_is_found() {
        let node = parse_first("a: 1\na: 2").unwrap();
        assert_eq!(node.get("a"), Some(&Node::plain("1")));
        assert!(matches!(&node, Node::Map(entries) if entries.len() == 2));
    }
}
