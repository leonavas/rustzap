// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use crate::binary::Jid;
use crate::proto::common::MessageKey;
use crate::proto::e2e;
use crate::proto::history_sync::HistorySync;
use crate::types::{MessageInfo, MessageSource, ReceiptType};

#[derive(Debug)]
pub enum Event {
    /// In a group, the sender key of a device comes first, as a message with nothing else.
    Message(Box<Message>),
    Undecryptable(Box<Undecryptable>),
    Receipt(Receipt),
    /// `notification` tells the kind and the on-demand request it answers.
    HistorySync {
        data: Box<HistorySync>,
        notification: Box<e2e::HistorySyncNotification>,
    },
    IdentityChange {
        jid: Jid,
        timestamp: i64,
        implicit: bool,
    },
}

#[derive(Clone)]
pub struct Message {
    pub info: MessageInfo,
    /// Without the device-sent, ephemeral, view-once, caption and edit wrappers.
    pub message: e2e::Message,
    /// The encoded `e2e::Message` as it came, with every wrapper and unknown field. Forwarding
    /// starts from it. Encoded again for a message that came inside a history sync.
    pub raw: Vec<u8>,
    pub is_ephemeral: bool,
    pub is_view_once: bool,
    pub is_document_with_caption: bool,
    pub is_edit: bool,
    pub is_bot_invoke: bool,
    pub is_group_mentioned: bool,
    /// Set when the phone sent this copy on request.
    pub unavailable_request_id: Option<String>,
    pub retry_count: u32,
}

impl Message {
    /// Set when this event says that a message was deleted for everyone.
    pub fn revoke(&self) -> Option<Revoke<'_>> {
        Revoke::of(&self.info, self.message.protocol_message.as_deref()?)
    }
}

/// A message was deleted for everyone. The library only reports it: what goes and what stays is up to the program.
/// The sender of the event makes the claim. Check that it wrote the message, or is an admin of the group.
#[derive(Debug, Clone, Copy)]
pub struct Revoke<'a> {
    /// The deleted message.
    pub id: &'a str,
    pub key: &'a MessageKey,
    pub chat: &'a Jid,
    /// Who deleted it.
    pub by: &'a Jid,
    /// It was the user, here or on another device.
    pub by_user: bool,
}

impl<'a> Revoke<'a> {
    pub fn of(info: &'a MessageInfo, change: &'a e2e::ProtocolMessage) -> Option<Self> {
        // A missing type is the first of the enum, a revoke.
        if change.type_.unwrap_or(e2e::ProtocolMessageType::REVOKE) != e2e::ProtocolMessageType::REVOKE {
            return None;
        }
        let key = change.key.as_deref()?;
        let id = key.id.as_deref().filter(|id| !id.is_empty())?;
        let source = &info.source;
        Some(Self { id, key, chat: &source.chat, by: &source.sender, by_user: source.is_from_me })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableKind {
    /// The server did send a ciphertext, but it could not be decrypted.
    No,
    Unknown,
    ViewOnce,
    SenderDrop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecryptFailMode {
    Show,
    Hide,
}

#[derive(Debug, Clone)]
pub struct Undecryptable {
    pub info: MessageInfo,
    pub unavailable: UnavailableKind,
    pub fail_mode: DecryptFailMode,
}

#[derive(Debug, Clone)]
pub struct Receipt {
    pub source: MessageSource,
    pub message_ids: Vec<String>,
    pub timestamp: i64,
    pub kind: ReceiptType,
    /// Author of the messages, for a receipt in a group from another own device.
    pub message_sender: Option<Jid>,
}

debug_only! {
    Message { info, is_ephemeral, is_view_once, is_document_with_caption, is_edit, unavailable_request_id, retry_count }
}
