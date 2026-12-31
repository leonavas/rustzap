// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::token::{self, *};
use super::{AttrValue, BinaryError, Content, Jid, Node, Server};

type Result<T> = std::result::Result<T, BinaryError>;

/// Encodes a node, with the leading "not compressed" flag byte.
pub fn marshal(node: &Node) -> Result<Vec<u8>> {
    let mut encoder = Encoder { out: Vec::with_capacity(256) };
    encoder.out.push(0);
    encoder.node(node)?;
    Ok(encoder.out)
}

struct Encoder {
    out: Vec<u8>,
}

fn has_value(value: &AttrValue) -> bool {
    !matches!(value, AttrValue::Text(text) if text.is_empty())
}

fn all_in(text: &str, hex: bool) -> bool {
    text.len() <= PACKED_MAX
        && text.bytes().all(|b| match b {
            b'0'..=b'9' => true,
            b'A'..=b'F' => hex,
            b'-' | b'.' => !hex,
            _ => false,
        })
}

impl Encoder {
    fn node(&mut self, node: &Node) -> Result<()> {
        if node.tag == "0" {
            self.out.extend_from_slice(&[LIST_8, LIST_EMPTY]);
            return Ok(());
        }
        let attrs = node.attrs.iter().filter(|(_, value)| has_value(value)).count();
        let has_content = !matches!(node.content, Content::None);
        self.list_start(1 + 2 * attrs + usize::from(has_content))?;
        self.text(&node.tag)?;
        for (key, value) in node.attrs.iter().filter(|(_, value)| has_value(value)) {
            self.text(key)?;
            match value {
                AttrValue::Text(text) => self.text(text)?,
                AttrValue::Jid(jid) => self.jid(jid)?,
            }
        }
        match &node.content {
            Content::None => Ok(()),
            Content::Bytes(bytes) => self.raw(bytes),
            Content::Text(text) => self.text(text),
            Content::Jid(jid) => self.jid(jid),
            Content::Nodes(nodes) => {
                self.list_start(nodes.len())?;
                nodes.iter().try_for_each(|node| self.node(node))
            }
        }
    }

    fn list_start(&mut self, size: usize) -> Result<()> {
        match size {
            0 => self.out.push(LIST_EMPTY),
            1..=0xff => self.out.extend_from_slice(&[LIST_8, size as u8]),
            0x100..=0xffff => {
                self.out.push(LIST_16);
                self.out.extend_from_slice(&(size as u16).to_be_bytes());
            }
            _ => return Err(BinaryError::TooLarge),
        }
        Ok(())
    }

    fn raw(&mut self, data: &[u8]) -> Result<()> {
        let len = u32::try_from(data.len()).map_err(|_| BinaryError::TooLarge)?.to_be_bytes();
        match data.len() {
            0..=0xff => self.out.extend_from_slice(&[BINARY_8, len[3]]),
            0x100..=0xf_ffff => self.out.extend_from_slice(&[BINARY_20, len[1], len[2], len[3]]),
            _ => {
                self.out.push(BINARY_32);
                self.out.extend_from_slice(&len);
            }
        }
        self.out.extend_from_slice(data);
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        match token::find(text) {
            Some(Token::Single(index)) => self.out.push(index),
            Some(Token::Double(dictionary, index)) => {
                self.out.extend_from_slice(&[DICTIONARY_0 + dictionary, index]);
            }
            None if all_in(text, false) => self.packed(text, NIBBLE_8),
            None if all_in(text, true) => self.packed(text, HEX_8),
            None => return self.raw(text.as_bytes()),
        }
        Ok(())
    }

    fn packed(&mut self, text: &str, kind: u8) {
        let odd = (text.len() % 2) as u8;
        self.out.extend_from_slice(&[kind, text.len().div_ceil(2) as u8 | odd << 7]);
        let pack = |b: u8| match b {
            b'0'..=b'9' => b - b'0',
            b'A'..=b'F' => b - b'A' + 10,
            b'-' => 10,
            b'.' => 11,
            _ => 15,
        };
        for pair in text.as_bytes().chunks(2) {
            let low = pair.get(1).map_or(15, |&b| pack(b));
            self.out.push(pack(pair[0]) << 4 | low);
        }
    }

    fn jid(&mut self, jid: &Jid) -> Result<()> {
        let hosted = matches!(jid.server, Server::Hosted | Server::HostedLid);
        if hosted || (jid.is_user() && jid.device > 0) {
            let device = u8::try_from(jid.device).map_err(|_| BinaryError::InvalidJid)?;
            self.out.extend_from_slice(&[AD_JID, jid.domain(), device]);
            return self.text(&jid.user);
        }
        match jid.server {
            Server::Messenger => {
                self.out.push(FB_JID);
                self.text(&jid.user)?;
                self.out.extend_from_slice(&jid.device.to_be_bytes());
            }
            Server::Interop => {
                self.out.push(INTEROP_JID);
                self.text(&jid.user)?;
                self.out.extend_from_slice(&jid.device.to_be_bytes());
                self.out.extend_from_slice(&jid.integrator.to_be_bytes());
            }
            _ => {
                self.out.push(JID_PAIR);
                if jid.user.is_empty() {
                    self.out.push(LIST_EMPTY);
                } else {
                    self.text(&jid.user)?;
                }
            }
        }
        self.text(jid.server.as_str())
    }
}
