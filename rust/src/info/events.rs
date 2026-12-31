// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

use crate::binary::Jid;
use crate::types::{
    CallMeta, ChatPresence, ChatPresenceMedia, GroupInfo, GroupLinkChange, GroupName, GroupTopic, MessageSource,
    PrivacySettings,
};

pub enum Event {
    PushName {
        jid: Jid,
        alt: Option<Jid>,
        old: String,
        new: String,
    },
    BusinessName {
        jid: Jid,
        old: String,
        new: String,
    },
    /// `last_seen` 0 is unknown.
    Presence {
        from: Jid,
        unavailable: bool,
        last_seen: i64,
    },
    ChatPresence {
        source: MessageSource,
        state: ChatPresence,
        media: ChatPresenceMedia,
    },
    Picture {
        jid: Jid,
        author: Option<Jid>,
        timestamp: i64,
        removed: bool,
        id: String,
    },
    About {
        jid: Jid,
        text: String,
        timestamp: i64,
    },
    JoinedGroup {
        reason: String,
        kind: String,
        sender: Option<Jid>,
        sender_pn: Option<Jid>,
        notify: String,
        info: Box<GroupInfo>,
    },
    Group(Box<GroupChange>),
    PrivacySettings(Box<PrivacySettings>),
    Call(Box<Call>),
}

/// Only what changed is set.
#[derive(Clone)]
pub struct GroupChange {
    pub jid: Jid,
    pub notify: String,
    pub sender: Option<Jid>,
    pub sender_pn: Option<Jid>,
    pub timestamp: i64,
    pub name: Option<GroupName>,
    pub topic: Option<GroupTopic>,
    pub locked: Option<bool>,
    pub announce: Option<bool>,
    /// Seconds; `Some(0)` is off.
    pub disappearing_timer: Option<u32>,
    pub join_approval_required: Option<bool>,
    /// The reason.
    pub deleted: Option<String>,
    pub link: Option<GroupLinkChange>,
    pub unlink: Option<GroupLinkChange>,
    pub new_invite_link: Option<String>,
    pub previous_participant_version_id: String,
    pub participant_version_id: String,
    pub join_reason: String,
    pub join: Vec<Jid>,
    pub leave: Vec<Jid>,
    pub promote: Vec<Jid>,
    pub demote: Vec<Jid>,
    pub suspended: bool,
    pub unsuspended: bool,
    /// Tags with no field here.
    pub unknown: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Call {
    pub meta: CallMeta,
    pub kind: CallKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallKind {
    Offer {
        video: bool,
    },
    /// Calls of groups: `media` is `audio` or `video`.
    OfferNotice {
        media: String,
        kind: String,
    },
    PreAccept,
    Accept,
    Reject,
    Transport,
    RelayLatency,
    Terminate {
        reason: String,
    },
    Unknown,
}

debug_only! {
    GroupChange { jid, sender, timestamp, name, topic, locked, announce, disappearing_timer, join_approval_required, deleted, link, unlink, join, leave, promote, demote, suspended, unsuspended, unknown }
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PushName { jid, .. } => f.debug_struct("PushName").field("jid", jid).finish_non_exhaustive(),
            Self::BusinessName { jid, .. } => f.debug_struct("BusinessName").field("jid", jid).finish_non_exhaustive(),
            Self::Presence { from, unavailable, last_seen } => f
                .debug_struct("Presence")
                .field("from", from)
                .field("unavailable", unavailable)
                .field("last_seen", last_seen)
                .finish(),
            Self::ChatPresence { source, state, media } => f
                .debug_struct("ChatPresence")
                .field("source", source)
                .field("state", state)
                .field("media", media)
                .finish(),
            Self::Picture { jid, timestamp, removed, id, .. } => f
                .debug_struct("Picture")
                .field("jid", jid)
                .field("timestamp", timestamp)
                .field("removed", removed)
                .field("id", id)
                .finish_non_exhaustive(),
            Self::About { jid, timestamp, .. } => {
                f.debug_struct("About").field("jid", jid).field("timestamp", timestamp).finish_non_exhaustive()
            }
            Self::JoinedGroup { reason, kind, info, .. } => f
                .debug_struct("JoinedGroup")
                .field("reason", reason)
                .field("kind", kind)
                .field("info", info)
                .finish_non_exhaustive(),
            Self::Group(change) => f.debug_tuple("Group").field(change).finish(),
            Self::PrivacySettings(settings) => f.debug_tuple("PrivacySettings").field(settings).finish(),
            Self::Call(call) => f.debug_tuple("Call").field(call).finish(),
        }
    }
}
