//! Compares this port with vectors made by the original whatsmeow. Format: `parity/README.md`.

mod appstate;
mod binary;
mod crypto;
mod media;
mod message;
mod noise;
mod pairing;
mod signal;

use data_encoding::HEXLOWER;
use serde::Deserialize;
use serde_json::Value;

use crate::binary::{AttrValue, Content, Jid, Node};

const WRONG_LENGTH: &str = "wrong length";

pub(crate) struct Case(Value);

/// Where this port differs on purpose. Each must still differ, or the list is out of date.
/// An empty text is no JID, and this port says that with `Option::None`.
const DIFFERENT: [&str; 1] = ["jid/parse/empty"];

/// Runs every case and reports all the failures of an area at once. `check` gives `Ok` with the
/// port's answer to compare with `out`, or `Err` when the port refused the input.
pub(crate) fn run(area: &str, mut check: impl FnMut(&Case) -> Result<(), String>) {
    let path = format!("{}/../parity/vectors/{area}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    let mut json = serde_json::Deserializer::from_str(&text);
    json.disable_recursion_limit();
    let Value::Object(mut file) = Value::deserialize(&mut json).expect("the vectors are JSON") else {
        panic!("{path} is not an object")
    };
    let Some(Value::Array(cases)) = file.remove("cases") else { panic!("{path} has no cases") };
    assert!(!cases.is_empty());
    let count = cases.len();
    let failures: Vec<String> = cases
        .into_iter()
        .map(Case)
        .filter_map(|case| match check(&case) {
            Err(_) if DIFFERENT.contains(&case.name()) => None,
            Ok(()) if DIFFERENT.contains(&case.name()) => Some(format!("{}: no longer different", case.name())),
            Err(error) if !(case.must_fail() && error.starts_with(WRONG_LENGTH)) => {
                Some(format!("{}: {error}", case.name()))
            }
            _ => None,
        })
        .collect();
    assert!(failures.is_empty(), "{area}: {} of {count} failed\n{}", failures.len(), failures.join("\n"));
}

pub(crate) fn unhex(value: &Value) -> Vec<u8> {
    HEXLOWER.decode(value.as_str().unwrap_or_default().as_bytes()).expect("valid hex")
}

impl Case {
    pub fn name(&self) -> &str {
        self.0["name"].as_str().unwrap_or_default()
    }

    pub fn op(&self) -> &str {
        self.0["op"].as_str().unwrap_or_default()
    }

    pub fn must_fail(&self) -> bool {
        self.0.get("err").is_some()
    }

    pub fn input(&self, key: &str) -> &Value {
        &self.0["in"][key]
    }

    pub fn output(&self, key: &str) -> &Value {
        &self.0["out"][key]
    }

    pub fn text(&self, key: &str) -> &str {
        self.input(key).as_str().unwrap_or_else(|| panic!("{}: no text {key}", self.name()))
    }

    pub fn bytes(&self, key: &str) -> Vec<u8> {
        unhex(self.input(key))
    }

    /// The types of this port refuse a wrong length, which counts as a refusal of the input.
    pub fn array<const N: usize>(&self, key: &str) -> Result<[u8; N], String> {
        self.bytes(key).try_into().map_err(|_| format!("{WRONG_LENGTH} of {key}"))
    }

    /// Compares hex of `out.key`.
    pub fn expect_bytes(&self, key: &str, got: &[u8]) -> Result<(), String> {
        self.same(self.output(key), &Value::from(HEXLOWER.encode(got)))
    }

    pub fn expect(&self, key: &str, got: impl Into<Value>) -> Result<(), String> {
        self.same(self.output(key), &got.into())
    }

    fn same(&self, want: &Value, got: &Value) -> Result<(), String> {
        let short = |value: &Value| value.to_string().chars().take(300).collect::<String>();
        if want == got { Ok(()) } else { Err(format!("want {} got {}", short(want), short(got))) }
    }

    /// For an operation that can fail: checks that it failed only when it had to.
    pub fn settle<T, E: std::fmt::Display>(
        &self,
        result: Result<T, E>,
        check: impl FnOnce(T) -> Result<(), String>,
    ) -> Result<(), String> {
        match (result, self.must_fail()) {
            (Ok(_), true) => Err("accepted an input that Go refuses".to_owned()),
            (Err(error), false) => Err(format!("refused: {error}")),
            (Err(_), true) => Ok(()),
            (Ok(value), false) => check(value),
        }
    }
}

pub(crate) fn jid(value: &Value) -> Jid {
    let number = |key| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    Jid {
        user: value["user"].as_str().unwrap_or_default().to_owned(),
        server: value["server"].as_str().unwrap_or_default().into(),
        device: number("device") as u16,
        agent: number("agent") as u8,
        integrator: number("integrator") as u16,
    }
}

/// `None` for `nil`, which has no form in this port.
fn scalar(value: &Value) -> Option<AttrValue> {
    let data = &value["v"];
    Some(match value["t"].as_str()? {
        "str" => data.as_str()?.to_owned().into(),
        "jid" => jid(data).into(),
        "int" => data.as_str()?.to_owned().into(),
        "bool" => data.as_bool()?.into(),
        "bytes" => String::from_utf8(unhex(data)).ok()?.into(),
        _ => return None,
    })
}

pub(crate) fn node(value: &Value) -> Node {
    let mut node = Node::new(value["tag"].as_str().unwrap_or_default().to_owned());
    for pair in value["attrs"].as_array().into_iter().flatten() {
        if let Some(attr) = scalar(&pair[1]) {
            node = node.attr(pair[0].as_str().unwrap_or_default().to_owned(), attr);
        }
    }
    let content = &value["content"];
    node.content = match content["t"].as_str() {
        Some("nodes") => Content::Nodes(content["v"].as_array().into_iter().flatten().map(self::node).collect()),
        Some("bytes") => Content::Bytes(unhex(&content["v"])),
        Some("nil") | None => Content::None,
        _ => match scalar(content) {
            Some(AttrValue::Text(text)) => Content::Text(text),
            Some(AttrValue::Jid(jid)) => Content::Jid(jid),
            None => Content::None,
        },
    };
    node
}

/// Attributes sorted, text content as bytes, no empty lists and no empty attributes: the port and Go
/// treat both forms the same.
pub(crate) fn normal(node: &Node) -> Node {
    let empty = |value: &AttrValue| matches!(value, AttrValue::Text(text) if text.is_empty());
    let mut attrs: Vec<_> = node
        .attrs
        .iter()
        .filter(|(_, value)| !empty(value))
        .map(|(key, value)| (key.to_owned(), value.clone()))
        .collect();
    attrs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Node::new(node.tag.clone());
    for (key, value) in attrs {
        out = out.attr(key, value);
    }
    out.content = match &node.content {
        Content::Nodes(nodes) if nodes.is_empty() => Content::None,
        Content::Nodes(nodes) => Content::Nodes(nodes.iter().map(normal).collect()),
        Content::Text(text) => Content::Bytes(text.as_bytes().to_vec()),
        other => other.clone(),
    };
    out
}

pub(crate) fn same_node(want: &Value, got: &Node) -> Result<(), String> {
    let (want, got) = (normal(&node(want)), normal(got));
    if want == got { Ok(()) } else { Err(format!("want {} got {}", describe(&want), describe(&got))) }
}

/// Vectors are invented data, so values may be shown.
fn describe(node: &Node) -> String {
    let value = |value: &AttrValue| match value {
        AttrValue::Text(text) => text.to_string(),
        AttrValue::Jid(jid) => jid.to_string(),
    };
    let attrs: Vec<String> = node.attrs.iter().map(|(key, data)| format!("{key}={}", value(data))).collect();
    let content = match &node.content {
        Content::Nodes(nodes) => nodes.iter().map(describe).collect(),
        Content::Bytes(bytes) => HEXLOWER.encode(&bytes[..bytes.len().min(64)]),
        Content::Text(text) => text.chars().take(64).collect(),
        Content::Jid(jid) => jid.to_string(),
        Content::None => String::new(),
    };
    format!("<{} {}>{content}</>", node.tag, attrs.join(" "))
}
