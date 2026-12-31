// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

use super::Collection;
use crate::binary::Jid;
use crate::proto::sync_action::{
    ArchiveChatAction, ClearChatAction, ContactAction, DeleteChatAction, DeleteMessageForMeAction,
    MarkChatAsReadAction, MuteAction, PinAction, StarAction, SyncActionValue,
};

#[derive(Debug)]
pub enum Event {
    /// One for every decrypted mutation, known or not.
    Mutation(Box<Mutation>),
    /// `recovery` when the state came from a snapshot asked of the phone.
    SyncComplete {
        collection: Collection,
        version: u64,
        recovery: bool,
    },
    SyncError {
        collection: Collection,
        error: crate::Error,
        full: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Set,
    Remove,
}

#[derive(Clone)]
pub struct Mutation {
    pub collection: Collection,
    /// Of the action, as in the index: a new patch for the same index must repeat it.
    pub version: i32,
    pub operation: Operation,
    /// The decoded JSON array: the action's name, then its arguments.
    pub index: Vec<String>,
    pub timestamp_ms: i64,
    pub value: SyncActionValue,
    pub action: Action,
    pub from_full_sync: bool,
}

/// The parsed form of a `Set` the program knows.
#[derive(Clone)]
pub enum Action {
    Mute {
        chat: Jid,
        action: MuteAction,
    },
    Pin {
        chat: Jid,
        action: PinAction,
    },
    Archive {
        chat: Jid,
        action: ArchiveChatAction,
    },
    MarkChatAsRead {
        chat: Jid,
        action: MarkChatAsReadAction,
    },
    ClearChat {
        chat: Jid,
        delete_media: bool,
        action: ClearChatAction,
    },
    DeleteChat {
        chat: Jid,
        delete_media: bool,
        action: DeleteChatAction,
    },
    Star {
        chat: Jid,
        sender: Option<Jid>,
        is_from_me: bool,
        id: String,
        action: StarAction,
    },
    DeleteForMe {
        chat: Jid,
        sender: Option<Jid>,
        is_from_me: bool,
        id: String,
        action: DeleteMessageForMeAction,
    },
    Contact {
        jid: Jid,
        action: ContactAction,
    },
    PushName(String),
    UnarchiveChats(bool),
    /// Look at `Mutation::index` and `Mutation::value`. Every `Remove` is one.
    Other,
}

debug_only! {
    Mutation { collection, version, operation, timestamp_ms, action, from_full_sync }
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Mute { .. } => "Mute",
            Self::Pin { .. } => "Pin",
            Self::Archive { .. } => "Archive",
            Self::MarkChatAsRead { .. } => "MarkChatAsRead",
            Self::ClearChat { .. } => "ClearChat",
            Self::DeleteChat { .. } => "DeleteChat",
            Self::Star { .. } => "Star",
            Self::DeleteForMe { .. } => "DeleteForMe",
            Self::Contact { .. } => "Contact",
            Self::PushName(_) => "PushName",
            Self::UnarchiveChats(_) => "UnarchiveChats",
            Self::Other => "Other",
        })
    }
}
