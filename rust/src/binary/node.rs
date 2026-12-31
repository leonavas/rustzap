// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

use super::{AttrValue, Attrs, Jid, Text};

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Content {
    #[default]
    None,
    Nodes(Vec<Node>),
    Bytes(Vec<u8>),
    /// Encoded with the token table; `Bytes` goes raw.
    Text(Text),
    Jid(Jid),
}

impl From<Vec<Node>> for Content {
    fn from(nodes: Vec<Node>) -> Self {
        Self::Nodes(nodes)
    }
}

impl From<Node> for Content {
    fn from(node: Node) -> Self {
        Self::Nodes(vec![node])
    }
}

impl From<Vec<u8>> for Content {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

impl From<&[u8]> for Content {
    fn from(bytes: &[u8]) -> Self {
        Self::Bytes(bytes.to_vec())
    }
}

impl From<&'static str> for Content {
    fn from(text: &'static str) -> Self {
        Self::Text(text.into())
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Node {
    pub tag: Text,
    pub attrs: Attrs,
    pub content: Content,
}

impl Node {
    pub fn new(tag: impl Into<Text>) -> Self {
        Self { tag: tag.into(), ..Self::default() }
    }

    pub fn attr(mut self, key: impl Into<Text>, value: impl Into<AttrValue>) -> Self {
        self.attrs.set(key, value);
        self
    }

    pub fn attr_opt(self, key: impl Into<Text>, value: Option<impl Into<AttrValue>>) -> Self {
        match value {
            Some(value) => self.attr(key, value),
            None => self,
        }
    }

    pub fn content(mut self, content: impl Into<Content>) -> Self {
        self.content = content.into();
        self
    }

    pub fn children(&self) -> &[Node] {
        match &self.content {
            Content::Nodes(nodes) => nodes,
            _ => &[],
        }
    }

    pub fn children_by_tag<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children().iter().filter(move |node| node.tag == tag)
    }

    pub fn child(&self, tag: &str) -> Option<&Node> {
        self.children().iter().find(|node| node.tag == tag)
    }

    pub fn find(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |node, tag| node.child(tag))
    }

    /// Text or raw content; the server is free to send short text as a token.
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.content {
            Content::Bytes(bytes) => Some(bytes),
            Content::Text(text) => Some(text.as_bytes()),
            _ => None,
        }
    }

    pub fn child_bytes(&self, tag: &str) -> Option<&[u8]> {
        self.child(tag)?.bytes()
    }
}

/// Shape only: content sizes, and values of attributes that never carry personal data or tokens.
impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const SAFE: [&str; 13] =
            ["id", "type", "xmlns", "class", "code", "error", "reason", "count", "stage", "v", "t", "edit", "version"];
        write!(f, "<{}", self.tag)?;
        for (key, value) in self.attrs.iter() {
            match value {
                AttrValue::Text(text) if SAFE.contains(&key) => write!(f, " {key}={text:?}")?,
                _ => write!(f, " {key}=…")?,
            }
        }
        match &self.content {
            Content::None => f.write_str("/>"),
            Content::Bytes(bytes) => write!(f, ">{} bytes</{}>", bytes.len(), self.tag),
            Content::Jid(_) => write!(f, ">…</{}>", self.tag),
            Content::Text(text) => write!(f, ">{} chars</{}>", text.len(), self.tag),
            Content::Nodes(nodes) => {
                f.write_str(">")?;
                for node in nodes.iter().take(8) {
                    node.fmt(f)?;
                }
                if nodes.len() > 8 {
                    write!(f, "… {} nodes", nodes.len())?;
                }
                write!(f, "</{}>", self.tag)
            }
        }
    }
}
