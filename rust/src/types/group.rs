// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::AddressingMode;
use crate::binary::Jid;

text_enum! {
    pub enum MemberAddMode {
        Admin = "admin_add",
        AllMembers = "all_member_add",
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct GroupName {
    pub name: String,
    pub set_at: i64,
    pub set_by: Option<Jid>,
    pub set_by_pn: Option<Jid>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct GroupTopic {
    pub topic: String,
    pub id: String,
    pub set_at: i64,
    pub set_by: Option<Jid>,
    pub set_by_pn: Option<Jid>,
    pub deleted: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct GroupParticipant {
    /// Phone number or hidden id, by the group's addressing mode.
    pub jid: Jid,
    pub phone_number: Option<Jid>,
    pub lid: Option<Jid>,
    pub is_admin: bool,
    pub is_super_admin: bool,
    pub display_name: String,
    /// Code of a failed add; 0 when fine.
    pub error: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupInfo {
    pub jid: Jid,
    pub owner: Option<Jid>,
    pub owner_pn: Option<Jid>,
    pub name: GroupName,
    pub topic: GroupTopic,
    pub locked: bool,
    pub announce: bool,
    pub announce_version_id: String,
    /// Seconds of the disappearing message timer; 0 is off.
    pub disappearing_timer: u32,
    pub incognito: bool,
    pub is_parent: bool,
    pub default_membership_approval_mode: String,
    pub linked_parent: Option<Jid>,
    pub is_default_subgroup: bool,
    pub join_approval_required: bool,
    pub addressing_mode: Option<AddressingMode>,
    pub created: i64,
    pub creator_country_code: String,
    pub participant_version_id: String,
    pub participants: Vec<GroupParticipant>,
    pub participant_count: usize,
    pub member_add_mode: Option<MemberAddMode>,
    pub suspended: bool,
}

text_enum! {
    pub enum GroupLinkType {
        Parent = "parent_group",
        Sub = "sub_group",
        Sibling = "sibling_group",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupLinkChange {
    pub kind: GroupLinkType,
    /// `unlink_group` or `delete_parent`; empty for a link.
    pub unlink_reason: String,
    pub jid: Jid,
    pub name: GroupName,
    pub is_default_subgroup: bool,
}

debug_only! {
    GroupName { set_at, set_by }
    GroupTopic { id, set_at, set_by, deleted }
    GroupParticipant { jid, is_admin, is_super_admin, error }
}
