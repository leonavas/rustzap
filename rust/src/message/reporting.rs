// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The token that lets a receiver report a message. From whatsmeow `reportingtoken.go` (MPL-2.0).

use crate::binary::{Jid, Node};
use crate::crypto::hmac_sha256;
use crate::proto::DecodeError;
use crate::proto::e2e::Message;
use crate::proto::wire::{Reader, Value, put_bytes_field};

use super::secret::{UseCase, secret_key};

/// `reportingfields.json` as a tree: field number, length of its subfields, the subfields. Without
/// the entries marked only `"m": true`: whatsmeow finds no content in them.
#[rustfmt::skip]
const FIELDS: &[u8] = &[
    1, 0,
    3, 16, 2, 0, 3, 0, 8, 0, 11, 0, 17, 4, 21, 0, 22, 0, 25, 0,
    4, 10, 1, 0, 16, 0, 17, 4, 21, 0, 22, 0,
    5, 14, 3, 0, 4, 0, 5, 0, 16, 0, 17, 4, 21, 0, 22, 0,
    6, 10, 1, 0, 17, 4, 21, 0, 22, 0, 30, 0,
    7, 14, 2, 0, 7, 0, 10, 0, 17, 4, 21, 0, 22, 0, 20, 0,
    8, 14, 2, 0, 7, 0, 9, 0, 17, 4, 21, 0, 22, 0, 21, 0,
    9, 16, 2, 0, 6, 0, 7, 0, 13, 0, 17, 4, 21, 0, 22, 0, 20, 0,
    12, 6, 1, 0, 2, 0, 15, 0,
    18, 10, 6, 0, 16, 0, 17, 4, 21, 0, 22, 0,
    26, 14, 4, 0, 5, 0, 8, 0, 13, 0, 17, 4, 21, 0, 22, 0,
    28, 16, 1, 0, 2, 0, 4, 0, 5, 0, 6, 0, 7, 4, 21, 0, 22, 0,
    49, 20, 2, 0, 3, 4, 1, 0, 2, 0, 5, 4, 21, 0, 22, 0, 8, 4, 1, 0, 2, 0,
    60, 20, 2, 0, 3, 4, 1, 0, 2, 0, 5, 4, 21, 0, 22, 0, 8, 4, 1, 0, 2, 0,
    64, 20, 2, 0, 3, 4, 1, 0, 2, 0, 5, 4, 21, 0, 22, 0, 8, 4, 1, 0, 2, 0,
    66, 16, 2, 0, 6, 0, 7, 0, 13, 0, 17, 4, 21, 0, 22, 0, 20, 0,
    88, 12, 1, 0, 2, 2, 1, 0, 3, 4, 21, 0, 22, 0,
];

fn subfields(mut fields: &'static [u8], number: u32) -> Option<&'static [u8]> {
    while let [own, len, rest @ ..] = fields {
        let (inner, next) = rest.split_at_checked(usize::from(*len))?;
        if u32::from(*own) == number {
            return Some(inner);
        }
        fields = next;
    }
    None
}

/// The reportable fields of an encoded message, sorted by number.
pub fn content(message: &[u8]) -> Result<Vec<u8>, DecodeError> {
    extract(message, FIELDS)
}

fn extract(data: &[u8], fields: &'static [u8]) -> Result<Vec<u8>, DecodeError> {
    let mut found = Vec::new();
    let mut reader = Reader::new(data);
    while !reader.is_done() {
        let start = reader.position();
        let (number, value) = match reader.field() {
            Err(DecodeError::UnsupportedWireType(_)) => return Ok(Vec::new()),
            field => field?,
        };
        match (subfields(fields, number), value) {
            (None, _) => {}
            (Some(inner @ [_, ..]), Value::Bytes(value)) => {
                let value = extract(value, inner)?;
                if !value.is_empty() {
                    let mut field = Vec::with_capacity(value.len() + 6);
                    put_bytes_field(&mut field, number, &value);
                    found.push((number, field));
                }
            }
            (Some(_), _) => found.push((number, data[start..reader.position()].to_vec())),
        }
    }
    found.sort_by_key(|(number, _)| *number);
    Ok(found.into_iter().flat_map(|(_, field)| field).collect())
}

pub fn is_reportable(message: &Message) -> bool {
    message.reaction_message.is_none()
        && message.enc_reaction_message.is_none()
        && message.enc_event_response_message.is_none()
        && message.poll_update_message.is_none()
}

pub fn token(encoded: &[u8], secret: &[u8], sender: &Jid, remote: &Jid, id: &str) -> Result<[u8; 16], DecodeError> {
    let (key, _) = secret_key(UseCase::ReportToken, remote, id, sender, secret);
    let mut token = [0; 16];
    token.copy_from_slice(&hmac_sha256(&key, &[&content(encoded)?])[..16]);
    Ok(token)
}

pub fn node(encoded: &[u8], secret: &[u8], sender: &Jid, remote: &Jid, id: &str) -> Result<Node, DecodeError> {
    let token = token(encoded, secret, sender, remote, id)?;
    Ok(Node::new("reporting").content(Node::new("reporting_token").attr("v", "2").content(&token[..])))
}
