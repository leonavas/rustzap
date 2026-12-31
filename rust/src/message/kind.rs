// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Wrappers around a message and the attributes that depend on its kind.
//! From whatsmeow `send.go` and `types/events/events.go` (MPL-2.0).

use super::events::Message as Received;
use crate::proto::e2e::{
    self, FutureProofMessage, Message, ProtocolMessageType, SecretEncryptedMessageSecretEncType as SecretType,
};
use crate::types::{DeviceSentMeta, EditAttribute, MessageInfo};

type Slot = fn(&mut Message) -> &mut Option<Box<FutureProofMessage>>;

macro_rules! wrappers {
    ($($field:ident)*) => {
        const WRAPPERS_MUT: &[Slot] = &[$(|m| &mut m.$field),*];

        fn wrapped(message: &Message, at: usize) -> Option<&Message> {
            const WRAPPERS: &[fn(&Message) -> &Option<Box<FutureProofMessage>>] = &[$(|m| &m.$field),*];
            WRAPPERS[at](message).as_deref()?.message.as_deref()
        }
    };
}

// In the order that whatsmeow removes them.
wrappers! {
    bot_invoke_message
    ephemeral_message
    view_once_message
    view_once_message_v2
    view_once_message_v2_extension
    spoiler_message
    bot_forwarded_message
    group_mentioned_message
    audio_sticker_message
    lottie_sticker_message
    document_with_caption_message
    edited_message
}
const BOT_INVOKE: usize = 0;
const EPHEMERAL: usize = 1;
const VIEW_ONCE: [usize; 3] = [2, 3, 4];
const GROUP_MENTIONED: usize = 7;
const DOCUMENT_WITH_CAPTION: usize = 10;
const EDITED: usize = 11;

/// Takes the wrappers off. `raw` is the encoded form of `message`.
pub fn unwrap(mut info: MessageInfo, mut message: Message, raw: Vec<u8>) -> Received {
    let mut context = message.message_context_info.clone();
    if let Some(sent) = message.device_sent_message.as_mut()
        && let Some(inner) = sent.message.take()
    {
        info.device_sent = Some(Box::new(DeviceSentMeta {
            destination: sent.destination_jid.take().unwrap_or_default(),
            participant_hash: sent.phash.take().unwrap_or_default(),
        }));
        message = *inner;
    }
    let mut removed = [false; WRAPPERS_MUT.len()];
    for (slot, removed) in WRAPPERS_MUT.iter().zip(&mut removed) {
        if let Some(inner) = slot(&mut message).as_mut().and_then(|wrapper| wrapper.message.take()) {
            message = *inner;
            *removed = true;
        }
    }
    if message.message_context_info.is_none() {
        message.message_context_info = context.take();
    }
    Received {
        info,
        message,
        raw,
        is_ephemeral: removed[EPHEMERAL],
        is_view_once: VIEW_ONCE.iter().any(|&at| removed[at]),
        is_document_with_caption: removed[DOCUMENT_WITH_CAPTION],
        is_edit: removed[EDITED],
        is_bot_invoke: removed[BOT_INVOKE],
        is_group_mentioned: removed[GROUP_MENTIONED],
        unavailable_request_id: None,
        retry_count: 0,
    }
}

/// The message inside all the wrappers.
pub fn innermost(message: &Message) -> &Message {
    let sent = message.device_sent_message.as_ref().and_then(|sent| sent.message.as_deref());
    (0..WRAPPERS_MUT.len()).fold(sent.unwrap_or(message), |inner, at| wrapped(inner, at).unwrap_or(inner))
}

fn is_event_edit(message: &Message) -> bool {
    message.secret_encrypted_message.as_ref().is_some_and(|m| m.secret_enc_type == Some(SecretType::EVENT_EDIT))
}

/// The `type` attribute.
pub fn stanza_type(message: &Message) -> &'static str {
    let inner = innermost(message);
    if inner.reaction_message.is_some() || inner.enc_reaction_message.is_some() {
        "reaction"
    } else if inner.event_message.is_some() || is_event_edit(inner) {
        "event"
    } else if inner.poll_creation_message.is_some() || inner.poll_update_message.is_some() {
        "poll"
    } else if media_type(message).is_some() {
        "media"
    } else {
        "text"
    }
}

/// The `mediatype` attribute.
pub fn media_type(message: &Message) -> Option<&'static str> {
    let m = innermost(message);
    let is = |flag: Option<bool>, yes, no| if flag == Some(true) { yes } else { no };
    Some(if m.extended_text_message.as_ref().is_some_and(|text| text.title.is_some()) {
        "url"
    } else if m.image_message.is_some() {
        "image"
    } else if m.sticker_message.is_some() {
        "sticker"
    } else if m.document_message.is_some() {
        "document"
    } else if let Some(audio) = &m.audio_message {
        is(audio.ptt, "ptt", "audio")
    } else if let Some(video) = &m.video_message {
        is(video.gif_playback, "gif", "video")
    } else if m.contact_message.is_some() {
        "vcard"
    } else if m.contacts_array_message.is_some() {
        "contact_array"
    } else if m.list_message.is_some() {
        "list"
    } else if m.list_response_message.is_some() {
        "list_response"
    } else if m.buttons_response_message.is_some() {
        "buttons_response"
    } else if m.order_message.is_some() {
        "order"
    } else if m.product_message.is_some() {
        "product"
    } else if m.interactive_response_message.is_some() {
        "native_flow_response"
    } else {
        return None;
    })
}

/// The `edit` attribute.
pub fn edit_attribute(message: &Message) -> EditAttribute {
    let from_me =
        |key: &Option<Box<crate::proto::common::MessageKey>>| key.as_ref().is_some_and(|key| key.from_me == Some(true));
    if let Some(inner) = message.edited_message.as_ref().and_then(|wrapper| wrapper.message.as_deref()) {
        return edit_attribute(inner);
    }
    if let Some(protocol) = message.protocol_message.as_ref().filter(|protocol| protocol.key.is_some()) {
        // A missing type is the first of the enum, a revoke.
        return match protocol.type_.unwrap_or_default() {
            ProtocolMessageType::REVOKE if from_me(&protocol.key) => EditAttribute::SenderRevoke,
            ProtocolMessageType::REVOKE => EditAttribute::AdminRevoke,
            ProtocolMessageType::MESSAGE_EDIT if protocol.edited_message.is_some() => EditAttribute::MessageEdit,
            _ => EditAttribute::None,
        };
    }
    if message.reaction_message.as_ref().is_some_and(|m| m.text.as_deref().unwrap_or_default().is_empty()) {
        return EditAttribute::SenderRevoke;
    }
    let undo_keep =
        |m: &e2e::KeepInChatMessage| from_me(&m.key) && m.keep_type == Some(e2e::KeepType::UNDO_KEEP_FOR_ALL);
    if message.keep_in_chat_message.as_deref().is_some_and(undo_keep) {
        EditAttribute::SenderRevoke
    } else if message.pin_in_chat_message.is_some() {
        EditAttribute::PinInChat
    } else if is_event_edit(message) {
        EditAttribute::MessageEdit
    } else {
        EditAttribute::None
    }
}

/// What goes with the ciphertext, besides the identity: `<meta>` for polls and events, `<biz>`.
pub fn extra_nodes(message: &Message) -> Vec<crate::Node> {
    use crate::Node;
    let mut nodes = Vec::new();
    match stanza_type(message) {
        "poll" => {
            let kind = if message.poll_update_message.is_some() { "vote" } else { "creation" };
            nodes.push(Node::new("meta").attr("polltype", kind));
        }
        "event" => {
            let kind = if is_event_edit(message) { "edit" } else { "creation" };
            nodes.push(Node::new("meta").attr("event_type", kind));
        }
        _ => {}
    }
    let inner = innermost(message);
    if inner.buttons_message.is_some() {
        nodes.push(Node::new("biz").content(Node::new("buttons")));
    } else if let Some(list) = &inner.list_message {
        let kind = match list.list_type {
            Some(e2e::ListMessageListType::SINGLE_SELECT) => "single_select",
            Some(e2e::ListMessageListType::PRODUCT_LIST) => "product_list",
            _ => "unknown",
        };
        nodes.push(Node::new("biz").content(Node::new("list").attr("v", "2").attr("type", kind)));
    }
    nodes
}
