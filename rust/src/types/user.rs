// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::AddressingMode;
use crate::binary::Jid;
use crate::proto::vname_cert::VerifiedNameCertificateDetails;

#[derive(Clone, Default)]
pub struct VerifiedName {
    pub details: VerifiedNameCertificateDetails,
    /// `verified_level`: `high` is an official account.
    pub level: String,
    pub version: i64,
    pub host_storage: i64,
    pub actual_actors: i64,
    pub privacy_mode_ts: i64,
}

#[derive(Clone, Default)]
pub struct UserInfo {
    pub verified_name: Option<VerifiedName>,
    pub status: String,
    pub picture_id: String,
    pub devices: Vec<Jid>,
    pub lid: Option<Jid>,
}

/// Names of a user; empty means unknown.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ContactInfo {
    pub first_name: String,
    pub full_name: String,
    pub push_name: String,
    pub business_name: String,
    pub redacted_phone: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatSettings {
    /// 0 for not muted, `store::MUTED_FOREVER` for always.
    pub muted_until: i64,
    pub pinned: bool,
    pub archived: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfilePictureInfo {
    pub url: String,
    pub id: String,
    /// `image` or `preview`.
    pub kind: String,
    pub direct_path: String,
    pub hash: Vec<u8>,
}

#[derive(Clone)]
pub struct IsOnWhatsApp {
    pub query: String,
    pub jid: Option<Jid>,
    pub is_in: bool,
    pub phone_number: Option<Jid>,
    pub verified_name: Option<VerifiedName>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusinessHours {
    pub day_of_week: String,
    pub mode: String,
    /// Minutes after midnight, as text.
    pub open_time: String,
    pub close_time: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct BusinessProfile {
    pub jid: Jid,
    pub address: String,
    pub email: String,
    pub description: String,
    pub websites: Vec<String>,
    /// Id and name.
    pub categories: Vec<(String, String)>,
    pub profile_options: Vec<(String, String)>,
    pub hours_time_zone: String,
    pub hours: Vec<BusinessHours>,
    /// Degrees, as the server's text; empty when unknown.
    pub latitude: String,
    pub longitude: String,
}

text_enum! {
    pub enum PrivacySetting {
        All = "all",
        Contacts = "contacts",
        ContactAllowlist = "contact_allowlist",
        ContactBlacklist = "contact_blacklist",
        MatchLastSeen = "match_last_seen",
        Known = "known",
        None = "none",
        OnStandard = "on_standard",
        Off = "off",
    }
}

/// `None` is a setting the server did not send.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacySettings {
    pub group_add: Option<PrivacySetting>,
    pub last_seen: Option<PrivacySetting>,
    pub status: Option<PrivacySetting>,
    pub profile: Option<PrivacySetting>,
    pub read_receipts: Option<PrivacySetting>,
    pub call_add: Option<PrivacySetting>,
    pub online: Option<PrivacySetting>,
    pub messages: Option<PrivacySetting>,
    pub defense: Option<PrivacySetting>,
    pub stickers: Option<PrivacySetting>,
}

text_enum! {
    pub enum Presence {
        Available = "available",
        Unavailable = "unavailable",
    }
}

text_enum! {
    pub enum ChatPresence {
        Composing = "composing",
        Paused = "paused",
    }
}

text_enum! {
    pub enum ChatPresenceMedia {
        Text = "",
        Audio = "audio",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallMeta {
    pub from: Jid,
    pub timestamp: i64,
    pub creator: Option<Jid>,
    pub creator_alt: Option<Jid>,
    pub id: String,
    pub group: Option<Jid>,
}

/// Members and addressing of a group, enough to send to it and to count its receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMembers {
    pub addressing_mode: AddressingMode,
    pub announcement_only: bool,
    pub members: Vec<Jid>,
}

debug_only! {
    VerifiedName { level, version }
    UserInfo { devices, lid }
    ContactInfo {}
    ProfilePictureInfo { id, kind }
    IsOnWhatsApp { jid, is_in }
    BusinessProfile { jid }
}
