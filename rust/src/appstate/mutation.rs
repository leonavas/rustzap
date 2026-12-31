// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! What a decrypted mutation means, and what of it the store keeps.
//! From whatsmeow `appstate.go` (MPL-2.0).

use super::codec::Decoded;
use super::{Action, Collection, Mutation, Operation};
use crate::Result;
use crate::binary::Jid;
use crate::proto::sync_action::{SyncActionValue, WASARootSecretActionRootSecretEntryStatus};
use crate::store::{ContactName, Db, MUTED_FOREVER, MessageSecret};

/// `Other` for what the program does not know, and for an action without its content.
fn action(index: &[String], value: &SyncActionValue) -> Action {
    known(index, value).unwrap_or(Action::Other)
}

fn known(index: &[String], value: &SyncActionValue) -> Option<Action> {
    let text = |position: usize| index.get(position).map(String::as_str);
    let jid = |position: usize| text(position)?.parse::<Jid>().ok().filter(|jid| !jid.user.is_empty());
    let sender = || if text(4)? == "0" { Some(None) } else { jid(4).map(Some) };
    Some(match text(0)? {
        "mute" => Action::Mute { chat: jid(1)?, action: *value.mute_action.clone()? },
        "pin_v1" => Action::Pin { chat: jid(1)?, action: *value.pin_action.clone()? },
        "archive" => Action::Archive { chat: jid(1)?, action: *value.archive_chat_action.clone()? },
        "markChatAsRead" => Action::MarkChatAsRead { chat: jid(1)?, action: *value.mark_chat_as_read_action.clone()? },
        "clearChat" => Action::ClearChat {
            chat: jid(1)?,
            delete_media: text(3) == Some("1"),
            action: *value.clear_chat_action.clone()?,
        },
        "deleteChat" => Action::DeleteChat {
            chat: jid(1)?,
            delete_media: text(2) == Some("1"),
            action: *value.delete_chat_action.clone()?,
        },
        "star" => Action::Star {
            chat: jid(1)?,
            id: text(2)?.to_owned(),
            is_from_me: text(3)? == "1",
            sender: sender()?,
            action: *value.star_action.clone()?,
        },
        "deleteMessageForMe" => Action::DeleteForMe {
            chat: jid(1)?,
            id: text(2)?.to_owned(),
            is_from_me: text(3)? == "1",
            sender: sender()?,
            action: *value.delete_message_for_me_action.clone()?,
        },
        "contact" => Action::Contact { jid: jid(1)?, action: *value.contact_action.clone()? },
        "setting_pushName" => Action::PushName(value.push_name_setting.as_ref()?.name.clone().unwrap_or_default()),
        "setting_unarchiveChats" => {
            Action::UnarchiveChats(value.unarchive_chats_setting.as_ref()?.unarchive_chats.unwrap_or_default())
        }
        _ => return None,
    })
}

impl Mutation {
    pub(super) fn new(collection: Collection, decoded: Decoded<'_>, from_full_sync: bool) -> Self {
        Self {
            collection,
            version: decoded.version,
            operation: decoded.operation,
            timestamp_ms: decoded.value.timestamp.unwrap_or_default(),
            action: match decoded.operation {
                Operation::Set => action(&decoded.index, &decoded.value),
                Operation::Remove => Action::Other,
            },
            index: decoded.index,
            value: *decoded.value,
            from_full_sync,
        }
    }

    /// Writes names, chat settings and secrets. The push name is of the device, so the caller does it.
    pub(super) fn keep(&self, db: Db<'_>, own_lid: Option<&Jid>) -> Result<()> {
        match &self.action {
            Action::Mute { chat, action } => {
                let until = match action.mute_end_timestamp.unwrap_or_default() {
                    _ if action.muted != Some(true) => 0,
                    end if end < 0 => MUTED_FOREVER,
                    end => end / 1000,
                };
                db.put_muted_until(chat, until)?;
            }
            Action::Pin { chat, action } => db.put_pinned(chat, action.pinned.unwrap_or_default())?,
            Action::Archive { chat, action } => db.put_archived(chat, action.archived.unwrap_or_default())?,
            Action::Contact { jid, action } => db.put_contact_name(&ContactName {
                jid: jid.clone(),
                first_name: action.first_name.clone().unwrap_or_default(),
                full_name: action.full_name.clone().unwrap_or_default(),
            })?,
            Action::Other => self.keep_other(db, own_lid)?,
            _ => {}
        }
        Ok(())
    }

    fn keep_other(&self, db: Db<'_>, own_lid: Option<&Jid>) -> Result<()> {
        let jid = || self.index.get(1).and_then(|text| text.parse::<Jid>().ok());
        match (self.index.first().map(String::as_str), self.operation) {
            (Some("contact"), Operation::Remove) => {
                if let Some(jid) = jid() {
                    db.put_contact_name(&ContactName { jid, first_name: String::new(), full_name: String::new() })?;
                }
            }
            (Some("nct_salt_sync"), Operation::Set) => {
                db.put_nct_salt(self.value.nct_salt_sync_action.as_ref().and_then(|action| action.salt.as_deref()))?;
            }
            (Some("nct_salt_sync"), Operation::Remove) => db.put_nct_salt(None)?,
            (Some("wasa_root_secret"), Operation::Set) => {
                let (Some(chat), Some(own_lid), Some(action)) = (jid(), own_lid, &self.value.wasa_root_secret_action)
                else {
                    return Ok(());
                };
                for entry in &action.secrets {
                    let (Some(id), Some(secret)) = (&entry.id, &entry.root_secret) else { continue };
                    db.put_message_secret(&MessageSecret {
                        chat: chat.clone(),
                        sender: own_lid.clone(),
                        id: id.clone(),
                        secret: secret.clone(),
                    })?;
                }
                let active = action
                    .secrets
                    .iter()
                    .filter(|entry| entry.status == Some(WASARootSecretActionRootSecretEntryStatus::ACTIVE))
                    .max_by_key(|entry| entry.epoch.unwrap_or_default());
                db.put_root_secret_id(&chat, active.and_then(|entry| entry.id.as_deref()).unwrap_or_default())?;
            }
            _ => {}
        }
        Ok(())
    }
}
