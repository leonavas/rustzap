// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Messages from the own phone that are about the account, not a chat.
//! From whatsmeow `message.go`, `client.go` and `user.go` (MPL-2.0).

use std::sync::Arc;

use super::Error;
use super::events::{Event, Message as Received};
use super::kind::unwrap;
use super::queue::Queue;
use crate::binary::inflate;
use crate::binary::{Jid, Node, Server};
use crate::media::MediaType;
use crate::net::http::Cancel;
use crate::proto::e2e::{
    HistorySyncNotification, Message, PeerDataOperationRequestResponseMessage, PeerDataOperationRequestType,
    ProtocolMessageType,
};
use crate::proto::history_sync::{Conversation, HistorySync, HistorySyncHistorySyncType};
use crate::proto::lid_migration::LIDMigrationMappingSyncPayload;
use crate::proto::web::WebMessageInfo;
use crate::proto::{decode, encode};
use crate::store::{Db, MessageSecret, PrivacyToken, StoreError};
use crate::types::{EditAttribute, MessageInfo, MessageSource, MetaInfo, ReceiptType};
use crate::{Client, Result};

const MAX_HISTORY_FILE: u64 = 256 << 20;
const MAX_HISTORY: usize = 1 << 30;

pub type Histories = Queue<Box<HistorySyncNotification>>;

/// `false` when a handler refused an event: do not acknowledge the message.
pub fn handle(client: &Arc<Client>, info: &MessageInfo, message: &Message) -> bool {
    let inner = message.device_sent_message.as_ref().and_then(|sent| sent.message.as_deref()).unwrap_or(message);
    let Some(protocol) = inner.protocol_message.as_deref().filter(|_| info.source.is_from_me) else { return true };
    let mut accepted = true;
    if let Some(notification) = &protocol.history_sync_notification {
        if !client.message.histories.push(client, notification.clone(), |c| &c.message.histories, handle_history) {
            log::warn!("too many history syncs are waiting");
            return false;
        }
        client.send_protocol_receipt(&info.id, ReceiptType::HistorySync);
    }
    if let Some(payload) =
        protocol.lid_migration_mapping_sync_message.as_ref().and_then(|m| m.encoded_mapping_payload.as_ref())
        && let Err(error) = save_migration(client, payload)
    {
        log::warn!("failed to save the hidden id mappings: {error}");
    }
    if info.source.sender.device == 0
        && let Some(response) = &protocol.peer_data_operation_request_response_message
    {
        match response.peer_data_operation_request_type {
            Some(PeerDataOperationRequestType::PLACEHOLDER_MESSAGE_RESEND) => {
                accepted = handle_resent(client, response);
            }
            Some(PeerDataOperationRequestType::COMPANION_SYNCD_SNAPSHOT_FATAL_RECOVERY) => {
                accepted = client.handle_app_state_recovery(response).unwrap_or_else(|error| {
                    log::warn!("app state recovery: {error}");
                    false
                });
            }
            _ => {}
        }
    }
    if let Some(share) = &protocol.app_state_sync_key_share
        && let Err(error) = client.handle_app_state_key_share(share)
    {
        log::error!("failed to save app state keys: {error}");
        accepted = false;
    }
    if accepted && info.category == "peer" {
        client.send_protocol_receipt(&info.id, ReceiptType::PeerMsg);
    }
    accepted
}

fn handle_resent(client: &Arc<Client>, response: &PeerDataOperationRequestResponseMessage) -> bool {
    let mut accepted = true;
    for item in &response.peer_data_operation_result {
        let Some(answer) = &item.placeholder_message_resend_response else {
            log::warn!("the phone has no copy of a message that we asked for");
            continue;
        };
        let bytes = answer.web_message_info_bytes.as_deref().unwrap_or_default();
        let parsed = decode(bytes).map_err(Into::into).and_then(|web| client.parse_web_message(None, &web));
        match parsed {
            Ok(mut message) => {
                message.unavailable_request_id = Some(response.stanza_id.clone().unwrap_or_default());
                accepted &= client.dispatch(&Event::Message(Box::new(message)).into());
            }
            Err(error) => log::warn!("invalid message in an answer of the phone: {error}"),
        }
    }
    accepted
}

fn save_migration(client: &Client, payload: &[u8]) -> Result<()> {
    let payload: LIDMigrationMappingSyncPayload = decode(payload)?;
    client.store.transaction(|db| {
        payload.pn_to_lid_mappings.iter().try_for_each(|mapping| match (mapping.assigned_lid, mapping.pn) {
            (Some(lid), Some(pn)) => {
                db.put_lid_mapping(&Jid::new(lid.to_string(), Server::Lid), &Jid::new(pn.to_string(), Server::User))
            }
            _ => Ok(()),
        })
    })?;
    save_migration_time(client, payload.chat_db_migration_timestamp.unwrap_or(0) as i64)
}

fn save_migration_time(client: &Client, timestamp: i64) -> Result<()> {
    if timestamp > 0 && client.store.device().lid_migration_timestamp == 0 {
        client.store.update_device(|device| device.lid_migration_timestamp = timestamp)?;
    }
    Ok(())
}

fn handle_history(client: &Arc<Client>, notification: Box<HistorySyncNotification>) {
    let data = match load_history(client, &notification) {
        Ok(data) => data,
        Err(error) => return log::error!("failed to load a history sync: {error}"),
    };
    if let Err(error) = save_history(client, &data) {
        log::warn!("failed to save data of a history sync: {error}");
    }
    let (path, hash) = (notification.direct_path.clone(), notification.file_enc_sha256.clone());
    let handle = notification.enc_handle.clone();
    if !client.dispatch(&Event::HistorySync { data: Box::new(data), notification }.into()) {
        return;
    }
    if let (Some(path), Some(hash)) = (path, hash) {
        let deleted = client.delete_media(MediaType::History, &path, &hash, handle.as_deref(), &Cancel::new());
        if let Err(error) = deleted {
            log::warn!("failed to delete a history sync from the server: {error}");
        }
    }
}

fn load_history(client: &Client, notification: &HistorySyncNotification) -> Result<HistorySync> {
    let data = match &notification.initial_hist_bootstrap_inline_payload {
        Some(payload) => inflate(payload, MAX_HISTORY)?,
        None => inflate(&client.download(notification, MAX_HISTORY_FILE)?, MAX_HISTORY)?,
    };
    Ok(decode(&data)?)
}

fn save_history(client: &Client, data: &HistorySync) -> Result<()> {
    let own = client.own_jid()?.to_non_ad();
    client.store.transaction(|db| {
        if let Some(salt) = data.nct_salt.as_deref().filter(|salt| !salt.is_empty()) {
            db.put_nct_salt(Some(salt))?;
        }
        for mapping in &data.phone_number_to_lid_mappings {
            let parse = |text: &Option<String>| text.as_deref()?.parse::<Jid>().ok();
            let (Some(mut pn), Some(lid)) = (parse(&mapping.pn_jid), parse(&mapping.lid_jid)) else { continue };
            if pn.server.as_str() == "c.us" {
                pn.server = Server::User;
            }
            match db.put_lid_mapping(&lid, &pn) {
                Err(StoreError::InvalidJid) => log::warn!("ignored an invalid mapping of a history sync"),
                saved => saved?,
            }
        }
        if data.sync_type == Some(HistorySyncHistorySyncType::PUSH_NAME) {
            for user in &data.pushnames {
                let name = user.pushname.as_deref().unwrap_or_default();
                if let Some(Ok(jid)) = user.id.as_deref().filter(|_| name != "-").map(str::parse::<Jid>) {
                    db.put_push_name(&jid, name)?;
                }
            }
        }
        data.conversations.iter().try_for_each(|conversation| save_conversation(db, &own, conversation))
    })?;
    if let Some(settings) = &data.global_settings {
        save_migration_time(client, settings.chat_db_lid_migration_timestamp.unwrap_or(0))?;
    }
    if let Some(nonce) = data.companion_meta_nonce.as_deref().filter(|nonce| !nonce.is_empty())
        && nonce != client.store.device().meta_nonce
    {
        client.store.update_device(|device| device.meta_nonce = nonce.to_owned())?;
    }
    Ok(())
}

fn save_conversation(db: Db<'_>, own: &Jid, conversation: &Conversation) -> Result<(), StoreError> {
    let Some(Ok(chat)) = conversation.id.as_deref().map(str::parse::<Jid>) else { return Ok(()) };
    if let Some(token) = conversation.tc_token.as_ref().filter(|_| chat.is_user()) {
        let lid = if chat.server == Server::User { db.lid_for_pn(&chat)? } else { None };
        db.put_privacy_token(&PrivacyToken {
            user: lid.unwrap_or_else(|| chat.clone()),
            token: token.clone(),
            timestamp: conversation.tc_token_timestamp.unwrap_or(0) as i64,
            sender_timestamp: conversation.tc_token_sender_timestamp.map(|time| time as i64),
        })?;
    }
    for message in conversation.messages.iter().filter_map(|message| message.message.as_deref()) {
        let (Some(secret), Some(key)) = (&message.message_secret, &message.key) else { continue };
        let Some(id) = key.id.as_ref().filter(|id| !id.is_empty()) else { continue };
        let sender = if key.from_me == Some(true) {
            Some(own.clone())
        } else if chat.is_user() {
            Some(chat.clone())
        } else {
            key.participant.as_ref().or(message.participant.as_ref()).and_then(|sender| sender.parse().ok())
        };
        if let Some(sender) = sender {
            db.put_message_secret(&MessageSecret {
                chat: chat.clone(),
                sender,
                id: id.clone(),
                secret: secret.clone(),
            })?;
        }
    }
    Ok(())
}

impl Client {
    /// Tells the own phone that an account message was handled.
    fn send_protocol_receipt(&self, id: &str, kind: ReceiptType) {
        let sent = self.own_jid().and_then(|own| {
            self.send_node(
                &Node::new("receipt").attr("id", id.to_owned()).attr("type", kind).attr("to", own.to_non_ad()),
            )
        });
        if let Err(error) = sent {
            log::warn!("failed to send a receipt of an account message: {error}");
        }
    }

    /// Turns a message of a history sync into the same form as a received one. `chat` is `None`
    /// when the message itself must say it.
    pub fn parse_web_message(&self, chat: Option<&Jid>, web: &WebMessageInfo) -> Result<Received> {
        let key = web.key.as_deref().ok_or(Error::WrongMessageKind)?;
        let chat = match chat {
            Some(chat) => chat.clone(),
            None => key.remote_jid.as_deref().unwrap_or_default().parse()?,
        };
        let is_from_me = key.from_me == Some(true);
        let parse = |text: &str| text.parse::<Jid>();
        let sender = if is_from_me {
            match web.original_self_author_user_jid_string.as_deref().filter(|author| !author.is_empty()) {
                Some(author) => parse(author)?,
                None if chat.server == Server::Lid => self.own_lid().ok_or(crate::Error::NotLoggedIn)?.to_non_ad(),
                None => self.own_jid()?.to_non_ad(),
            }
        } else if chat.is_user() || matches!(chat.server, Server::Newsletter | Server::Bot) {
            chat.clone()
        } else {
            let named = [&web.participant, &key.participant].into_iter().flatten().find(|text| !text.is_empty());
            parse(named.ok_or(crate::Error::MissingElement("participant"))?)?
        };
        let parent = web.comment_metadata.as_ref().and_then(|comment| comment.comment_parent_key.as_deref());
        let info = MessageInfo {
            source: MessageSource::new(chat, sender, is_from_me),
            id: key.id.clone().unwrap_or_default(),
            kind: String::new(),
            push_name: web.push_name.clone().unwrap_or_default(),
            timestamp: web.message_timestamp.unwrap_or(0) as i64,
            category: String::new(),
            multicast: false,
            media_type: String::new(),
            edit: EditAttribute::None,
            bot: None,
            meta: parent.map(|parent| {
                Box::new(MetaInfo {
                    thread_message_id: parent.id.clone().unwrap_or_default(),
                    thread_message_sender: parent.participant.as_deref().and_then(|sender| sender.parse().ok()),
                    ..Default::default()
                })
            }),
            verified_name: None,
            device_sent: None,
        };
        let message = web.message.as_deref().cloned().unwrap_or_default();
        let raw = encode(&message);
        let mut message = unwrap(info, message, raw);
        if let Some(edit) = message
            .message
            .protocol_message
            .as_mut()
            .filter(|protocol| protocol.type_ == Some(ProtocolMessageType::MESSAGE_EDIT))
        {
            let edited = edit.edited_message.take().map(|edited| *edited).unwrap_or_default();
            message.info.id = edit.key.as_mut().and_then(|key| key.id.take()).unwrap_or_default();
            message.message = edited;
        }
        Ok(message)
    }
}
