// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `message.go` (MPL-2.0).

use crate::binary::{Jid, Node, Server};
use crate::types::{
    AddressingMode, BotEditType, BotInfo, BroadcastRecipient, EditAttribute, MessageInfo, MessageSource, MetaInfo,
};
use crate::{Client, Error, Result, info};

/// Hosted devices write to the chat of the normal address.
fn unhost(mut jid: Jid) -> Jid {
    jid.server = match jid.server {
        Server::Hosted => Server::User,
        Server::HostedLid => Server::Lid,
        other => other,
    };
    jid
}

fn broadcast_recipients(node: &Node) -> Vec<BroadcastRecipient> {
    let list = node.child("participants").into_iter().flat_map(|participants| participants.children_by_tag("to"));
    list.filter_map(|to| {
        let main = to.attrs.jid("jid")?.clone();
        if main.server == Server::Lid {
            Some(BroadcastRecipient { lid: main, pn: to.attrs.jid("peer_recipient_pn").cloned() })
        } else {
            Some(BroadcastRecipient { lid: to.attrs.jid("peer_recipient_lid")?.clone(), pn: Some(main) })
        }
    })
    .collect()
}

impl Client {
    /// Who sent a message, receipt or typing notice, and in which chat. Without
    /// `needs_participant` a receipt of many users in a group is fine, and its sender is the group.
    pub(crate) fn parse_source(&self, node: &Node, needs_participant: bool) -> Result<MessageSource> {
        let device = self.store.device();
        let own = device.jid.as_ref().ok_or(Error::NotLoggedIn)?;
        let is_own = |jid: &Jid| jid.user == own.user || device.lid.as_ref().is_some_and(|lid| lid.user == jid.user);
        let mut attrs = node.attrs.reader();
        let Some(from) = attrs.jid("from") else {
            attrs.finish()?;
            return Err(Error::MissingElement("from"));
        };
        let addressing_mode = attrs.opt_text("addressing_mode").map(AddressingMode::from);
        let mut source = if matches!(from.server, Server::Group | Server::Broadcast) {
            let sender = if needs_participant { attrs.jid("participant") } else { attrs.opt_jid("participant") };
            let mut source = MessageSource::new(from.clone(), sender.unwrap_or(from), false);
            source.is_group = true;
            source.sender_alt = attrs.opt_jid("participant_pn");
            if source.sender_alt.is_none() && addressing_mode != Some(AddressingMode::Lid) {
                source.sender_alt = attrs.opt_jid("participant_lid");
            }
            source.is_from_me = source.sender != source.chat && is_own(&source.sender);
            if source.chat.server == Server::Broadcast {
                source.broadcast_list_owner = attrs.opt_jid("recipient");
                if source.is_from_me {
                    source.broadcast_recipients = broadcast_recipients(node);
                }
            }
            source
        } else if from.server == Server::Newsletter {
            MessageSource::new(from.clone(), from, false)
        } else if from.is_bot() && !is_own(&from) {
            let chat = node.child("meta").and_then(|meta| meta.attrs.jid("target_chat_jid")).map(Jid::to_non_ad);
            MessageSource::new(chat.unwrap_or_else(|| from.clone()), from, false)
        } else {
            let from = unhost(from);
            let own = is_own(&from);
            let recipient = if own { attrs.opt_jid("recipient") } else { None };
            let mut source = MessageSource::new(recipient.unwrap_or_else(|| from.to_non_ad()), from, own);
            if own {
                let hidden = matches!(source.chat.server, Server::Lid | Server::HostedLid);
                source.recipient_alt = attrs.opt_jid(if hidden { "peer_recipient_pn" } else { "peer_recipient_lid" });
            } else {
                source.sender_alt =
                    attrs.opt_jid(if source.sender.server == Server::Lid { "sender_pn" } else { "sender_lid" });
            }
            source
        };
        attrs.finish()?;
        source.addressing_mode = addressing_mode;
        if let Some(alt) = &mut source.sender_alt
            && alt.device == 0
        {
            alt.device = source.sender.device;
        }
        Ok(source)
    }

    pub(super) fn parse_info(&self, node: &Node) -> Result<MessageInfo> {
        let source = self.parse_source(node, true)?;
        let mut attrs = node.attrs.reader();
        let mut info = MessageInfo {
            source,
            id: attrs.text("id").to_owned(),
            kind: attrs.opt_text("type").unwrap_or_default().to_owned(),
            push_name: attrs.opt_text("notify").unwrap_or_default().to_owned(),
            timestamp: attrs.int("t"),
            category: attrs.opt_text("category").unwrap_or_default().to_owned(),
            multicast: false,
            media_type: String::new(),
            edit: EditAttribute::from(attrs.opt_text("edit").unwrap_or_default()),
            bot: None,
            meta: None,
            verified_name: None,
            device_sent: None,
        };
        attrs.finish()?;
        for child in node.children() {
            match &*child.tag {
                "multicast" => info.multicast = true,
                "verified_name" => match info::parse_verified_name(node) {
                    Ok(name) => info.verified_name = name.map(Box::new),
                    Err(error) => log::warn!("invalid verified name in a message: {error}"),
                },
                "bot" => info.bot = Some(Box::new(parse_bot(child))),
                "meta" => info.meta = Some(Box::new(parse_meta(child))),
                "franking" | "trace" => {}
                _ => {
                    if let Some(kind) = child.attrs.text("mediatype") {
                        info.media_type = kind.to_owned();
                    }
                }
            }
        }
        Ok(info)
    }
}

fn parse_bot(node: &Node) -> BotInfo {
    let mut attrs = node.attrs.reader();
    let edit_type = attrs.opt_text("edit").map(BotEditType::from);
    let is_edit = matches!(edit_type, Some(BotEditType::Inner | BotEditType::Last | BotEditType::Full));
    let (mut target, mut timestamp) = (None, None);
    if is_edit {
        target = attrs.opt_text("edit_target_id");
        timestamp = attrs.opt_int("sender_timestamp_ms");
    }
    BotInfo {
        edit_type,
        edit_target_id: target.unwrap_or_default().to_owned(),
        edit_sender_timestamp_ms: timestamp.unwrap_or_default(),
        client_thread_id: attrs.opt_text("client_thread_id").unwrap_or_default().to_owned(),
    }
}

fn parse_meta(node: &Node) -> MetaInfo {
    let mut attrs = node.attrs.reader();
    MetaInfo {
        target_id: attrs.opt_text("target_id").unwrap_or_default().to_owned(),
        target_sender: attrs.opt_jid("target_sender_jid"),
        target_chat: attrs.opt_jid("target_chat_jid"),
        thread_message_id: attrs.opt_text("thread_msg_id").unwrap_or_default().to_owned(),
        thread_message_sender: attrs.opt_jid("thread_msg_sender_jid"),
    }
}
