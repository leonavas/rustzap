// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::token::{self, *};
use super::{AttrValue, Attrs, BinaryError, Content, Jid, Node, Server, Text};

const MAX_DEPTH: u32 = 64;

type Result<T> = std::result::Result<T, BinaryError>;

/// Decodes one node; anything left over is an error.
pub fn unmarshal(data: &[u8]) -> Result<Node> {
    let mut decoder = Decoder { data };
    let node = decoder.node(0)?;
    if decoder.data.is_empty() { Ok(node) } else { Err(BinaryError::TrailingData) }
}

struct Decoder<'a> {
    data: &'a [u8],
}

impl<'a> Decoder<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.data.split_at_checked(len).ok_or(BinaryError::UnexpectedEnd)?;
        self.data = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn uint(&mut self, bytes: usize) -> Result<usize> {
        Ok(self.take(bytes)?.iter().fold(0, |value, &b| value << 8 | usize::from(b)))
    }

    fn list_size(&mut self, tag: u8) -> Result<usize> {
        match tag {
            LIST_EMPTY => Ok(0),
            LIST_8 => self.uint(1),
            LIST_16 => self.uint(2),
            _ => Err(BinaryError::InvalidNode),
        }
    }

    fn blob(&mut self, tag: u8) -> Result<Option<&'a [u8]>> {
        let len = match tag {
            BINARY_8 => self.uint(1)?,
            BINARY_20 => self.uint(3)? & 0xf_ffff,
            BINARY_32 => self.uint(4)?,
            _ => return Ok(None),
        };
        self.take(len).map(Some)
    }

    fn token(&mut self, tag: u8) -> Result<Option<Text>> {
        let text = match tag {
            DICTIONARY_0..=DICTIONARY_3 => {
                let index = self.byte()?;
                token::double(tag - DICTIONARY_0, index)
            }
            NIBBLE_8 | HEX_8 => return self.packed(tag).map(|text| Some(text.into())),
            _ => token::single(tag),
        };
        Ok(text.map(Text::Borrowed))
    }

    fn packed(&mut self, tag: u8) -> Result<String> {
        let start = self.byte()?;
        let bytes = self.take(usize::from(start & 0x7f))?;
        const NIBBLES: &[u8; 16] = b"0123456789-.:\xff\xff\0";
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let table = if tag == HEX_8 { HEX } else { NIBBLES };
        let mut text = Vec::with_capacity(bytes.len() * 2);
        for b in bytes {
            text.extend_from_slice(&[table[usize::from(b >> 4)], table[usize::from(b & 0xf)]]);
        }
        if start & 0x80 != 0 {
            text.pop();
        }
        String::from_utf8(text).map_err(|_| BinaryError::InvalidToken(tag))
    }

    /// A string, or `None` for the empty marker.
    fn text(&mut self) -> Result<Option<Text>> {
        let tag = self.byte()?;
        self.text_after(tag)
    }

    fn text_after(&mut self, tag: u8) -> Result<Option<Text>> {
        if tag == LIST_EMPTY {
            return Ok(None);
        }
        if let Some(raw) = self.blob(tag)? {
            return Ok(Some(String::from_utf8_lossy(raw).into_owned().into()));
        }
        self.token(tag)?.ok_or(BinaryError::InvalidToken(tag)).map(Some)
    }

    fn user(&mut self) -> Result<String> {
        Ok(self.text()?.map(Text::into_owned).unwrap_or_default())
    }

    fn server(&mut self) -> Result<Server> {
        Ok(Server::from(&*self.text()?.ok_or(BinaryError::InvalidJid)?))
    }

    fn expect_server(&mut self, expected: Server) -> Result<Server> {
        if self.server()? == expected { Ok(expected) } else { Err(BinaryError::InvalidJid) }
    }

    fn jid(&mut self, tag: u8) -> Result<Option<Jid>> {
        Ok(Some(match tag {
            JID_PAIR => {
                let user = self.user()?;
                Jid::new(user, self.server()?)
            }
            AD_JID => {
                let domain = self.byte()?;
                let device = self.byte()?;
                let user = self.text()?.ok_or(BinaryError::InvalidJid)?;
                Jid::from_ad(user.into_owned(), domain, device)
            }
            FB_JID => {
                let user = self.user()?;
                let device = self.uint(2)? as u16;
                let server = self.expect_server(Server::Messenger)?;
                Jid { device, ..Jid::new(user, server) }
            }
            INTEROP_JID => {
                let user = self.user()?;
                let device = self.uint(2)? as u16;
                let integrator = self.uint(2)? as u16;
                let server = self.expect_server(Server::Interop)?;
                Jid { device, integrator, ..Jid::new(user, server) }
            }
            _ => return Ok(None),
        }))
    }

    fn attrs(&mut self, count: usize) -> Result<Attrs> {
        let mut attrs = Vec::with_capacity(count.min(self.data.len() / 2));
        for _ in 0..count {
            let key = self.text()?.ok_or(BinaryError::InvalidNode)?;
            let tag = self.byte()?;
            let value = match self.jid(tag)? {
                Some(jid) => AttrValue::Jid(jid),
                None => AttrValue::Text(self.text_after(tag)?.unwrap_or_default()),
            };
            attrs.push((key, value));
        }
        Ok(Attrs(attrs))
    }

    fn content(&mut self, depth: u32) -> Result<Content> {
        let tag = self.byte()?;
        Ok(match tag {
            LIST_EMPTY => Content::None,
            LIST_8 | LIST_16 => {
                let size = self.list_size(tag)?;
                let mut nodes = Vec::with_capacity(size.min(self.data.len() / 2));
                for _ in 0..size {
                    nodes.push(self.node(depth + 1)?);
                }
                Content::Nodes(nodes)
            }
            _ => {
                if let Some(raw) = self.blob(tag)? {
                    Content::Bytes(raw.to_vec())
                } else if let Some(jid) = self.jid(tag)? {
                    Content::Jid(jid)
                } else {
                    Content::Text(self.token(tag)?.ok_or(BinaryError::InvalidToken(tag))?)
                }
            }
        })
    }

    fn node(&mut self, depth: u32) -> Result<Node> {
        if depth > MAX_DEPTH {
            return Err(BinaryError::TooDeep);
        }
        let list_tag = self.byte()?;
        let size = self.list_size(list_tag)?;
        let tag = self.text()?.unwrap_or_default();
        if size == 0 || tag.is_empty() {
            return Err(BinaryError::InvalidNode);
        }
        let attrs = self.attrs((size - 1) / 2)?;
        let content = if size % 2 == 0 { self.content(depth)? } else { Content::None };
        Ok(Node { tag, attrs, content })
    }
}
