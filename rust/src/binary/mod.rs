// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! WhatsApp's binary XML. Translated from whatsmeow `binary/` (MPL-2.0).

mod attrs;
mod decode;
mod encode;
mod jid;
mod node;
mod token;
mod tokens;
mod unpack;

pub use attrs::{AttrReader, AttrValue, Attrs, Text};
pub use decode::unmarshal;
pub use encode::marshal;
pub use jid::{Jid, Server};
pub use node::{Content, Node};
pub use tokens::DICT_VERSION;
pub use unpack::{inflate, unpack};

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryError {
    UnexpectedEnd,
    InvalidNode,
    InvalidToken(u8),
    InvalidJid,
    TooDeep,
    TrailingData,
    Inflate,
    MissingAttr(&'static str),
    InvalidAttr(&'static str),
    TooLarge,
}

impl fmt::Display for BinaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEnd => f.write_str("node ended early"),
            Self::InvalidNode => f.write_str("invalid node"),
            Self::InvalidToken(tag) => write!(f, "invalid token {tag}"),
            Self::InvalidJid => f.write_str("invalid JID"),
            Self::TooDeep => f.write_str("node nested too deep"),
            Self::TrailingData => f.write_str("leftover bytes after node"),
            Self::Inflate => f.write_str("failed to decompress"),
            Self::MissingAttr(key) => write!(f, "missing attribute {key}"),
            Self::InvalidAttr(key) => write!(f, "invalid attribute {key}"),
            Self::TooLarge => f.write_str("data too large"),
        }
    }
}

impl std::error::Error for BinaryError {}
