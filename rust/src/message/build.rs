// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Ready-made messages for `Client::send_message` and `Client::send_peer_message`.
//! From whatsmeow `send.go` and `msgsecret.go` (MPL-2.0).

use std::time::{SystemTime, UNIX_EPOCH};

use crate::Client;
use crate::binary::Jid;
use crate::crypto::random;
use crate::proto::common::MessageKey;
use crate::proto::e2e::{
    FutureProofMessage, Message, MessageContextInfo, PeerDataOperationRequestMessage,
    PeerDataOperationRequestMessageHistorySyncOnDemandRequest,
    PeerDataOperationRequestMessagePlaceholderMessageResendRequest, PeerDataOperationRequestType, PollCreationMessage,
    PollCreationMessageOption, ProtocolMessage, ProtocolMessageType, ReactionMessage,
};
use crate::types::MessageInfo;

pub(super) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

pub(super) fn protocol(message: ProtocolMessage) -> Message {
    Message { protocol_message: Some(Box::new(message)), ..Default::default() }
}

fn peer_request(request: PeerDataOperationRequestMessage) -> Message {
    protocol(ProtocolMessage {
        type_: Some(ProtocolMessageType::PEER_DATA_OPERATION_REQUEST_MESSAGE),
        peer_data_operation_request_message: Some(Box::new(request)),
        ..Default::default()
    })
}

impl Client {
    /// Names a message in a reply, reaction or revoke. `sender` is `None` for own messages.
    pub fn message_key(&self, chat: &Jid, sender: Option<&Jid>, id: &str) -> MessageKey {
        let device = self.store.device();
        let is_own = |jid: &Jid| [&device.jid, &device.lid].into_iter().flatten().any(|own| own.user == jid.user);
        let other = sender.filter(|jid| !is_own(jid));
        MessageKey {
            remote_jid: Some(chat.to_string()),
            from_me: Some(other.is_none()),
            id: Some(id.to_owned()),
            participant: other.filter(|_| !chat.is_user()).map(|jid| jid.to_non_ad().to_string()),
            ..Default::default()
        }
    }

    /// Deletes a message for everyone. A group admin passes the `sender` of another's message.
    pub fn build_revoke(&self, chat: &Jid, sender: Option<&Jid>, id: &str) -> Message {
        protocol(ProtocolMessage {
            type_: Some(ProtocolMessageType::REVOKE),
            key: Some(Box::new(self.message_key(chat, sender, id))),
            ..Default::default()
        })
    }

    /// An empty `text` removes the reaction.
    pub fn build_reaction(&self, chat: &Jid, sender: Option<&Jid>, id: &str, text: &str) -> Message {
        Message {
            reaction_message: Some(Box::new(ReactionMessage {
                key: Some(Box::new(self.message_key(chat, sender, id))),
                text: Some(text.to_owned()),
                sender_timestamp_ms: Some(now_ms()),
                ..Default::default()
            })),
            ..Default::default()
        }
    }

    /// Asks the phone for a copy of a message that this device could not read. The answer is an
    /// `Event::Message` with `unavailable_request_id`.
    pub fn build_unavailable_request(&self, chat: &Jid, sender: Option<&Jid>, id: &str) -> Message {
        peer_request(PeerDataOperationRequestMessage {
            peer_data_operation_request_type: Some(PeerDataOperationRequestType::PLACEHOLDER_MESSAGE_RESEND),
            placeholder_message_resend_request: vec![PeerDataOperationRequestMessagePlaceholderMessageResendRequest {
                message_key: Some(Box::new(self.message_key(chat, sender, id))),
                ..Default::default()
            }],
            ..Default::default()
        })
    }
}

/// Replaces the content of an own message.
pub fn build_edit(chat: &Jid, id: &str, content: Message) -> Message {
    let edit = protocol(ProtocolMessage {
        key: Some(Box::new(MessageKey {
            remote_jid: Some(chat.to_string()),
            from_me: Some(true),
            id: Some(id.to_owned()),
            ..Default::default()
        })),
        type_: Some(ProtocolMessageType::MESSAGE_EDIT),
        edited_message: Some(Box::new(content)),
        timestamp_ms: Some(now_ms()),
        ..Default::default()
    });
    Message {
        edited_message: Some(Box::new(FutureProofMessage { message: Some(Box::new(edit)), ..Default::default() })),
        ..Default::default()
    }
}

/// Asks the phone for `count` messages before `oldest`. The answer is an `Event::HistorySync` of
/// type `ON_DEMAND`.
pub fn build_history_request(oldest: &MessageInfo, count: i32) -> Message {
    peer_request(PeerDataOperationRequestMessage {
        peer_data_operation_request_type: Some(PeerDataOperationRequestType::HISTORY_SYNC_ON_DEMAND),
        history_sync_on_demand_request: Some(Box::new(PeerDataOperationRequestMessageHistorySyncOnDemandRequest {
            chat_jid: Some(oldest.source.chat.to_string()),
            oldest_msg_id: Some(oldest.id.clone()),
            oldest_msg_from_me: Some(oldest.source.is_from_me),
            on_demand_msg_count: Some(count),
            // The phone expects seconds here, whatever the name says.
            oldest_msg_timestamp_ms: Some(oldest.timestamp),
            ..Default::default()
        })),
        ..Default::default()
    })
}

/// `selectable` 0 lets a voter choose any number of options.
pub fn build_poll(name: &str, options: &[&str], selectable: usize) -> Message {
    let selectable = if selectable > options.len() { 0 } else { selectable as u32 };
    let option =
        |name: &&str| PollCreationMessageOption { option_name: Some((*name).to_owned()), ..Default::default() };
    Message {
        poll_creation_message: Some(Box::new(PollCreationMessage {
            name: Some(name.to_owned()),
            options: options.iter().map(option).collect(),
            selectable_options_count: Some(selectable),
            ..Default::default()
        })),
        message_context_info: Some(Box::new(MessageContextInfo {
            message_secret: Some(random::<32>().to_vec()),
            ..Default::default()
        })),
        ..Default::default()
    }
}
