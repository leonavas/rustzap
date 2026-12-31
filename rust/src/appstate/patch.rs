// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Changes to send. From whatsmeow `appstate/encode.go` (MPL-2.0), and from the Go bridges for what
//! whatsmeow has no builder.

use super::Collection;
use crate::binary::Jid;
use crate::proto::common::MessageKey;
use crate::proto::sync_action::{
    ArchiveChatAction, ClearChatAction, DeleteChatAction, DeleteMessageForMeAction, FavoritesAction,
    FavoritesActionFavorite, LabelAssociationAction, LabelEditAction, MarkChatAsReadAction, MuteAction, PinAction,
    PushNameSetting, StarAction, StickerAction, SyncActionMessage, SyncActionMessageRange, SyncActionValue,
};
use crate::store::now;

/// Version and collection of `favoriteSticker` when no mutation showed those of the phone.
pub const STICKER_DEFAULT: (i32, Collection) = (7, Collection::RegularLow);

/// Changes to one collection, for `Client::send_app_state`.
#[derive(Debug, Clone)]
pub struct Patch {
    pub collection: Collection,
    pub changes: Vec<Change>,
}

#[derive(Clone)]
pub struct Change {
    /// The action's name, then its arguments.
    pub index: Vec<String>,
    /// Fixed for each action.
    pub version: i32,
    pub value: SyncActionValue,
}

/// The newest message a change to a whole chat covers.
#[derive(Debug, Clone, Default)]
pub struct LastMessage {
    /// Unix seconds; 0 is now.
    pub timestamp: i64,
    pub key: Option<MessageKey>,
}

/// A message by its key. `sender` only for one of somebody else in a group.
#[derive(Debug, Clone)]
pub struct MessageRef {
    pub id: String,
    pub is_from_me: bool,
    pub sender: Option<Jid>,
}

fn range(last: LastMessage) -> Option<Box<SyncActionMessageRange>> {
    let timestamp = Some(if last.timestamp == 0 { now() } else { last.timestamp });
    let message = |key| SyncActionMessage { key: Some(Box::new(key)), timestamp, ..Default::default() };
    Some(Box::new(SyncActionMessageRange {
        last_message_timestamp: timestamp,
        messages: last.key.into_iter().map(message).collect(),
        ..Default::default()
    }))
}

fn flag(on: bool) -> String {
    if on { "1" } else { "0" }.to_owned()
}

macro_rules! change {
    ($version:expr, [$name:literal $(, $argument:expr)*], $field:ident: $value:expr) => {
        Change {
            index: vec![$name.to_owned() $(, $argument)*],
            version: $version,
            value: SyncActionValue { $field: Some(Box::new($value)), ..Default::default() },
        }
    };
}

fn message_index(name: &str, chat: &Jid, message: &MessageRef) -> Vec<String> {
    let sender = message.sender.as_ref().filter(|sender| sender.user != chat.user);
    vec![
        name.to_owned(),
        chat.to_string(),
        message.id.clone(),
        flag(message.is_from_me),
        sender.map_or_else(|| flag(false), Jid::to_string),
    ]
}

impl Patch {
    fn one(collection: Collection, change: Change) -> Self {
        Self { collection, changes: vec![change] }
    }

    /// `until_ms` is `None` for always, when `muted`.
    pub fn mute(chat: &Jid, muted: bool, until_ms: Option<i64>) -> Self {
        let mute_end_timestamp = until_ms.or(muted.then_some(-1));
        let action = MuteAction { muted: Some(muted), mute_end_timestamp, ..Default::default() };
        Self::one(Collection::RegularHigh, change!(2, ["mute", chat.to_string()], mute_action: action))
    }

    fn pin_change(chat: &Jid, pinned: bool) -> Change {
        let action = PinAction { pinned: Some(pinned), ..Default::default() };
        change!(5, ["pin_v1", chat.to_string()], pin_action: action)
    }

    pub fn pin(chat: &Jid, pinned: bool) -> Self {
        Self::one(Collection::RegularLow, Self::pin_change(chat, pinned))
    }

    /// An archived chat is also unpinned.
    pub fn archive(chat: &Jid, archived: bool, last: LastMessage) -> Self {
        let action = ArchiveChatAction { archived: Some(archived), message_range: range(last), ..Default::default() };
        let mut changes = vec![change!(3, ["archive", chat.to_string()], archive_chat_action: action)];
        if archived {
            changes.push(Self::pin_change(chat, false));
        }
        Self { collection: Collection::RegularLow, changes }
    }

    pub fn mark_chat_as_read(chat: &Jid, read: bool, last: LastMessage) -> Self {
        let action = MarkChatAsReadAction { read: Some(read), message_range: range(last), ..Default::default() };
        let change = change!(3, ["markChatAsRead", chat.to_string()], mark_chat_as_read_action: action);
        Self::one(Collection::RegularLow, change)
    }

    pub fn delete_chat(chat: &Jid, last: LastMessage, delete_media: bool) -> Self {
        let action = DeleteChatAction { message_range: range(last), ..Default::default() };
        let index = change!(6, ["deleteChat", chat.to_string(), flag(delete_media)], delete_chat_action: action);
        Self::one(Collection::RegularHigh, index)
    }

    /// Keeps starred messages and the phone's media files.
    pub fn clear_chat(chat: &Jid, last: LastMessage) -> Self {
        let action = ClearChatAction { message_range: range(last), ..Default::default() };
        let change = change!(6, ["clearChat", chat.to_string(), flag(false), flag(false)], clear_chat_action: action);
        Self::one(Collection::RegularHigh, change)
    }

    pub fn star(chat: &Jid, messages: &[MessageRef], starred: bool) -> Self {
        let action = || StarAction { starred: Some(starred), ..Default::default() };
        let changes = messages.iter().map(|message| Change {
            index: message_index("star", chat, message),
            version: 2,
            value: SyncActionValue { star_action: Some(Box::new(action())), ..Default::default() },
        });
        Self { collection: Collection::RegularHigh, changes: changes.collect() }
    }

    /// Each message comes with its time in Unix seconds.
    pub fn delete_for_me(chat: &Jid, messages: &[(MessageRef, i64)], delete_media: bool) -> Self {
        let changes = messages.iter().map(|(message, timestamp)| {
            let action = DeleteMessageForMeAction {
                delete_media: Some(delete_media),
                message_timestamp: Some(*timestamp),
                ..Default::default()
            };
            Change {
                index: message_index("deleteMessageForMe", chat, message),
                version: 3,
                value: SyncActionValue { delete_message_for_me_action: Some(Box::new(action)), ..Default::default() },
            }
        });
        Self { collection: Collection::RegularHigh, changes: changes.collect() }
    }

    pub fn push_name(name: &str) -> Self {
        let action = PushNameSetting { name: Some(name.to_owned()), ..Default::default() };
        Self::one(Collection::CriticalBlock, change!(1, ["setting_pushName"], push_name_setting: action))
    }

    /// The whole list, in its order. `version` and `collection` are those of the last `favorites`
    /// mutation: nobody else knows them.
    pub fn favorites(ids: &[String], version: i32, collection: Collection) -> Self {
        let favorites = ids.iter().map(|id| FavoritesActionFavorite { id: Some(id.clone()), ..Default::default() });
        let action = FavoritesAction { favorites: favorites.collect(), ..Default::default() };
        Self::one(collection, change!(version, ["favorites"], favorites_action: action))
    }

    /// `key` is the second item of the index. `version` and `collection` are those of the phone's
    /// own `favoriteSticker` mutations, or `STICKER_DEFAULT`.
    pub fn favorite_sticker(key: &str, action: StickerAction, version: i32, collection: Collection) -> Self {
        Self::one(collection, change!(version, ["favoriteSticker", key.to_owned()], sticker_action: action))
    }

    pub fn label_chat(chat: &Jid, label: &str, labeled: bool) -> Self {
        let action = LabelAssociationAction { labeled: Some(labeled), ..Default::default() };
        let change = change!(3, ["label_jid", label.to_owned(), chat.to_string()], label_association_action: action);
        Self::one(Collection::Regular, change)
    }

    pub fn label_message(chat: &Jid, label: &str, message_id: &str, labeled: bool) -> Self {
        let action = LabelAssociationAction { labeled: Some(labeled), ..Default::default() };
        let arguments = (label.to_owned(), chat.to_string(), message_id.to_owned());
        let change = change!(
            3,
            ["label_message", arguments.0, arguments.1, arguments.2, flag(false), flag(false)],
            label_association_action: action
        );
        Self::one(Collection::Regular, change)
    }

    pub fn label_edit(label: &str, name: &str, color: i32, deleted: bool) -> Self {
        let action = LabelEditAction {
            name: Some(name.to_owned()),
            color: Some(color),
            deleted: Some(deleted),
            ..Default::default()
        };
        Self::one(Collection::Regular, change!(3, ["label_edit", label.to_owned()], label_edit_action: action))
    }
}

debug_only! {
    Change { version }
}
