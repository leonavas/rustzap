// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::VerifiedName;
use crate::binary::Jid;

text_enum! {
    pub enum AddressingMode {
        Pn = "pn",
        Lid = "lid",
    }
}

text_enum! {
    pub enum ReceiptType {
        Delivered = "",
        Sender = "sender",
        Retry = "retry",
        Read = "read",
        ReadSelf = "read-self",
        Played = "played",
        PlayedSelf = "played-self",
        ServerError = "server-error",
        Inactive = "inactive",
        PeerMsg = "peer_msg",
        HistorySync = "hist_sync",
    }
}

text_enum! {
    pub enum EditAttribute {
        None = "",
        MessageEdit = "1",
        PinInChat = "2",
        AdminEdit = "3",
        SenderRevoke = "7",
        AdminRevoke = "8",
    }
}

text_enum! {
    pub enum BotEditType {
        First = "first",
        Inner = "inner",
        Last = "last",
        Full = "full",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadcastRecipient {
    pub lid: Jid,
    pub pn: Option<Jid>,
}

/// Where a message, receipt or typing notice came from, as the server sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSource {
    pub chat: Jid,
    pub sender: Jid,
    pub is_from_me: bool,
    pub is_group: bool,
    pub addressing_mode: Option<AddressingMode>,
    /// The sender's other address (phone number or hidden id).
    pub sender_alt: Option<Jid>,
    pub recipient_alt: Option<Jid>,
    pub broadcast_list_owner: Option<Jid>,
    pub broadcast_recipients: Vec<BroadcastRecipient>,
}

impl MessageSource {
    pub fn new(chat: Jid, sender: Jid, is_from_me: bool) -> Self {
        Self {
            is_group: chat.is_group(),
            chat,
            sender,
            is_from_me,
            addressing_mode: None,
            sender_alt: None,
            recipient_alt: None,
            broadcast_list_owner: None,
            broadcast_recipients: Vec::new(),
        }
    }

    pub fn is_incoming_broadcast(&self) -> bool {
        (!self.is_from_me || self.broadcast_list_owner.is_some()) && self.chat.is_broadcast_list()
    }
}

/// Of a message sent from another device of this account.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceSentMeta {
    pub destination: String,
    pub participant_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInfo {
    pub edit_type: Option<BotEditType>,
    pub edit_target_id: String,
    pub edit_sender_timestamp_ms: i64,
    pub client_thread_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetaInfo {
    pub target_id: String,
    pub target_sender: Option<Jid>,
    pub target_chat: Option<Jid>,
    pub thread_message_id: String,
    pub thread_message_sender: Option<Jid>,
}

#[derive(Clone)]
pub struct MessageInfo {
    pub source: MessageSource,
    pub id: String,
    /// The `type` attribute: `text`, `media`, `poll`, `reaction`.
    pub kind: String,
    pub push_name: String,
    pub timestamp: i64,
    pub category: String,
    pub multicast: bool,
    pub media_type: String,
    pub edit: EditAttribute,
    pub bot: Option<Box<BotInfo>>,
    pub meta: Option<Box<MetaInfo>>,
    pub verified_name: Option<Box<VerifiedName>>,
    pub device_sent: Option<Box<DeviceSentMeta>>,
}

debug_only! {
    DeviceSentMeta {}
    MessageInfo { source, id, kind, timestamp, category, multicast, media_type, edit, bot, meta }
}
