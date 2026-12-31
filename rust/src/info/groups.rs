// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::HashMap;
use std::sync::Arc;

use super::names::pair;
use super::{Error, Event, GroupChange, child_text, text};
use crate::binary::{Jid, Node, Server};
use crate::client::Query;
use crate::net::lock;
use crate::types::{AddressingMode, GroupInfo, GroupLinkChange, GroupMembers, GroupName, GroupParticipant, GroupTopic};
use crate::{Client, Error as AnyError, Result};

const INVITE_LINK: &str = "https://chat.whatsapp.com/";

fn parse_participant(node: &Node) -> Option<GroupParticipant> {
    let mut attrs = node.attrs.reader();
    let kind = attrs.opt_text("type");
    let jid = attrs.jid("jid")?;
    let (phone_number, lid) = match jid.server {
        Server::Lid => (attrs.opt_jid("phone_number"), Some(jid.clone())),
        Server::User => (Some(jid.clone()), attrs.opt_jid("lid")),
        _ => (None, None),
    };
    Some(GroupParticipant {
        jid,
        phone_number,
        lid,
        is_admin: matches!(kind, Some("admin" | "superadmin")),
        is_super_admin: kind == Some("superadmin"),
        display_name: attrs.opt_text("display_name").unwrap_or_default().to_owned(),
        error: attrs.opt_int("error").unwrap_or(0),
    })
}

/// The id comes as plain text or as a JID.
fn group_id(node: &Node, key: &'static str) -> Option<Jid> {
    let id = node.attrs.text(key).filter(|id| !id.is_empty());
    node.attrs.jid(key).cloned().or_else(|| {
        let id = id?;
        Some(if id.contains('@') { id.parse().ok()? } else { Jid::new(id, Server::Group) })
    })
}

fn parse_name(node: &Node) -> GroupName {
    let mut attrs = node.attrs.reader();
    GroupName {
        name: attrs.opt_text("subject").unwrap_or_default().to_owned(),
        set_at: attrs.opt_int("s_t").unwrap_or(0),
        set_by: attrs.opt_jid("s_o"),
        set_by_pn: attrs.opt_jid("s_o_pn"),
    }
}

fn needs_approval(node: &Node) -> bool {
    node.child("group_join").and_then(|join| join.attrs.text("state")) != Some("off")
}

fn parse_group(node: &Node) -> Result<GroupInfo> {
    let mut attrs = node.attrs.reader();
    let mut text_of = |key| attrs.opt_text(key).unwrap_or_default().to_owned();
    let mut group = GroupInfo {
        jid: group_id(node, "id").ok_or(AnyError::MissingElement("group id"))?,
        owner: node.attrs.jid("creator").cloned(),
        owner_pn: node.attrs.jid("creator_pn").cloned(),
        name: parse_name(node),
        topic: GroupTopic::default(),
        locked: false,
        announce: false,
        announce_version_id: text_of("a_v_id"),
        disappearing_timer: 0,
        incognito: false,
        is_parent: false,
        default_membership_approval_mode: String::new(),
        linked_parent: None,
        is_default_subgroup: false,
        join_approval_required: false,
        addressing_mode: node.attrs.text("addressing_mode").map(AddressingMode::from),
        creator_country_code: text_of("creator_country_code"),
        participant_version_id: text_of("p_v_id"),
        created: attrs.opt_int("creation").unwrap_or(0),
        participants: Vec::with_capacity(node.children().len()),
        participant_count: attrs.opt_int("size").and_then(|size| size.try_into().ok()).unwrap_or(0),
        member_add_mode: None,
        suspended: false,
    };
    for child in node.children() {
        let mut attrs = child.attrs.reader();
        match &*child.tag {
            "participant" => match parse_participant(child) {
                Some(participant) => group.participants.push(participant),
                None => log::warn!("a group has a participant without a JID"),
            },
            "description" if child.child("body").is_some() => {
                group.topic = GroupTopic {
                    topic: child_text(child, "body"),
                    id: attrs.opt_text("id").unwrap_or_default().to_owned(),
                    set_at: attrs.opt_int("t").unwrap_or(0),
                    set_by: attrs.opt_jid("participant"),
                    set_by_pn: attrs.opt_jid("participant_pn"),
                    deleted: false,
                }
            }
            "announcement" => group.announce = true,
            "locked" => group.locked = true,
            "ephemeral" => group.disappearing_timer = attrs.uint("expiration").try_into().unwrap_or(0),
            "member_add_mode" => group.member_add_mode = Some(text(child).as_str().into()),
            "linked_parent" => group.linked_parent = attrs.jid("jid"),
            "default_sub_group" => group.is_default_subgroup = true,
            "parent" => {
                group.is_parent = true;
                group.default_membership_approval_mode =
                    attrs.opt_text("default_membership_approval_mode").unwrap_or_default().to_owned();
            }
            "incognito" => group.incognito = true,
            "membership_approval_mode" => group.join_approval_required = needs_approval(child),
            "suspended" => group.suspended = true,
            other => log::debug!("unknown element {other} of a group"),
        }
        if let Err(error) = attrs.finish() {
            log::warn!("element {} of a group: {error}", child.tag);
        }
    }
    Ok(group)
}

fn members(info: &GroupInfo) -> Arc<GroupMembers> {
    Arc::new(GroupMembers {
        addressing_mode: info.addressing_mode.clone().unwrap_or(AddressingMode::Pn),
        announcement_only: info.announce,
        members: info.participants.iter().map(|participant| participant.jid.clone()).collect(),
    })
}

/// Facts about users that groups bring, with no repeats: most users are in many groups.
#[derive(Default)]
struct People {
    pairs: HashMap<Jid, Jid>,
    phones: HashMap<Jid, String>,
}

impl People {
    fn collect(&mut self, info: &GroupInfo) {
        for participant in &info.participants {
            self.pairs.extend(pair(participant.lid.as_ref(), participant.phone_number.as_ref()));
            if let Some(lid) = &participant.lid
                && !participant.display_name.is_empty()
            {
                self.phones.insert(lid.to_non_ad(), participant.display_name.clone());
            }
        }
    }

    fn keep(&self, client: &Client) {
        client.keep_pairs(&self.pairs);
        client.keep_redacted_phones(&self.phones);
    }
}

fn parse_link(node: &Node, kind: &'static str) -> Result<GroupLinkChange> {
    let group = node.child("group").ok_or(AnyError::MissingElement("linked group"))?;
    Ok(GroupLinkChange {
        kind: node.attrs.text(kind).ok_or(AnyError::MissingElement("link type"))?.into(),
        unlink_reason: node.attrs.text("unlink_reason").unwrap_or_default().to_owned(),
        jid: group_id(group, "jid").or_else(|| group_id(group, "id")).ok_or(AnyError::MissingElement("group id"))?,
        name: parse_name(group),
        is_default_subgroup: group.child("default_sub_group").is_some(),
    })
}

fn parse_change(node: &Node, pairs: &mut HashMap<Jid, Jid>) -> Result<GroupChange> {
    let mut attrs = node.attrs.reader();
    let from = attrs.jid("from");
    let mut change = GroupChange {
        jid: from.ok_or(AnyError::MissingElement("group"))?,
        notify: attrs.opt_text("notify").unwrap_or_default().to_owned(),
        sender: attrs.opt_jid("participant"),
        sender_pn: attrs.opt_jid("participant_pn"),
        timestamp: attrs.int("t"),
        name: None,
        topic: None,
        locked: None,
        announce: None,
        disappearing_timer: None,
        join_approval_required: None,
        deleted: None,
        link: None,
        unlink: None,
        new_invite_link: None,
        previous_participant_version_id: String::new(),
        participant_version_id: String::new(),
        join_reason: String::new(),
        join: Vec::new(),
        leave: Vec::new(),
        promote: Vec::new(),
        demote: Vec::new(),
        suspended: false,
        unsuspended: false,
        unknown: Vec::new(),
    };
    attrs.finish()?;
    for child in node.children() {
        let mut attrs = child.attrs.reader();
        match &*child.tag {
            tag @ ("add" | "remove" | "promote" | "demote") => {
                change.previous_participant_version_id = attrs.opt_text("prev_v_id").unwrap_or_default().to_owned();
                change.participant_version_id = attrs.opt_text("v_id").unwrap_or_default().to_owned();
                let participants = || child.children_by_tag("participant").filter_map(parse_participant);
                let list = match tag {
                    "add" => {
                        change.join_reason = attrs.opt_text("reason").unwrap_or_default().to_owned();
                        &mut change.join
                    }
                    "remove" => &mut change.leave,
                    "promote" => &mut change.promote,
                    _ => &mut change.demote,
                };
                for participant in participants() {
                    pairs.extend(pair(participant.lid.as_ref(), participant.phone_number.as_ref()));
                    list.push(participant.jid);
                }
            }
            "locked" => change.locked = Some(true),
            "unlocked" => change.locked = Some(false),
            "delete" => change.deleted = Some(attrs.opt_text("reason").unwrap_or_default().to_owned()),
            "subject" => {
                attrs.text("subject");
                attrs.int("s_t");
                change.name = Some(parse_name(child));
            }
            "description" => {
                let deleted = child.child("delete").is_some();
                if !deleted && child.child_bytes("body").is_none() {
                    return Err(AnyError::MissingElement("description body"));
                }
                change.topic = Some(GroupTopic {
                    topic: if deleted { String::new() } else { child_text(child, "body") },
                    id: attrs.text("id").to_owned(),
                    set_at: change.timestamp,
                    set_by: change.sender.clone(),
                    set_by_pn: change.sender_pn.clone(),
                    deleted,
                });
            }
            "announcement" => change.announce = Some(true),
            "not_announcement" => change.announce = Some(false),
            "invite" => change.new_invite_link = Some(format!("{INVITE_LINK}{}", attrs.text("code"))),
            "ephemeral" => change.disappearing_timer = Some(attrs.uint("expiration").try_into().unwrap_or(0)),
            "not_ephemeral" => change.disappearing_timer = Some(0),
            "link" => change.link = Some(parse_link(child, "link_type")?),
            "unlink" => change.unlink = Some(parse_link(child, "unlink_type")?),
            "membership_approval_mode" => change.join_approval_required = Some(needs_approval(child)),
            "suspended" => change.suspended = true,
            "unsuspended" => change.unsuspended = true,
            other => change.unknown.push(other.to_owned()),
        }
        attrs.finish()?;
    }
    Ok(change)
}

fn joined(client: &Client, node: &Node, create: &Node) -> Result<Event> {
    let mut info = parse_group(create.child("group").ok_or(AnyError::MissingElement("group"))?)?;
    if info.addressing_mode.is_none() {
        info.addressing_mode = node.attrs.text("addressing_mode").map(AddressingMode::from);
    }
    let mut people = People::default();
    people.collect(&info);
    people.keep(client);
    lock(&client.info.groups).put(info.jid.clone(), members(&info));
    let text_of = |node: &Node, key| node.attrs.text(key).unwrap_or_default().to_owned();
    Ok(Event::JoinedGroup {
        reason: text_of(create, "reason"),
        kind: text_of(create, "type"),
        sender: node.attrs.jid("participant").cloned(),
        sender_pn: node.attrs.jid("participant_pn").cloned(),
        notify: text_of(node, "notify"),
        info: Box::new(info),
    })
}

fn changed(client: &Client, node: &Node) -> Result<Event> {
    let mut pairs = HashMap::new();
    let change = parse_change(node, &mut pairs)?;
    client.keep_pairs(&pairs);
    if !change.join.is_empty() || !change.leave.is_empty() || change.announce.is_some() {
        lock(&client.info.groups).change(&change.jid, |group| {
            let group = Arc::make_mut(group);
            for jid in &change.join {
                if !group.members.contains(jid) {
                    group.members.push(jid.clone());
                }
            }
            group.members.retain(|jid| !change.leave.contains(jid));
            group.announcement_only = change.announce.unwrap_or(group.announcement_only);
            true
        });
    }
    Ok(Event::Group(Box::new(change)))
}

pub(super) fn notification(client: &Arc<Client>, node: &Node) -> bool {
    let event = match node.children() {
        [create] if create.tag == "create" => joined(client, node, create),
        _ => changed(client, node),
    };
    match event {
        Ok(event) => client.dispatch(&event.into()),
        Err(error) => {
            log::warn!("failed to parse a group notification: {error}: {node:?}");
            if let Some(group) = node.attrs.jid("from") {
                lock(&client.info.groups).forget(group);
            }
            true
        }
    }
}

impl Client {
    pub fn group_info(&self, group: &Jid) -> Result<GroupInfo> {
        let asked_at = lock(&self.info.groups).changes();
        let query = Node::new("query").attr("request", "interactive");
        let answer =
            self.send_iq(Query::get("w:g2", group.clone()).content(query)).map_err(|error| match error.iq_code() {
                Some(404) => Error::GroupNotFound.into(),
                Some(403) => Error::NotInGroup.into(),
                _ => error,
            })?;
        let info = parse_group(answer.child("group").ok_or(AnyError::MissingElement("group"))?)?;
        let mut people = People::default();
        people.collect(&info);
        people.keep(self);
        lock(&self.info.groups).put_answer(asked_at, info.jid.clone(), members(&info));
        Ok(info)
    }

    /// All groups of this account, with their participants.
    pub fn joined_groups(&self) -> Result<Vec<GroupInfo>> {
        let asked_at = lock(&self.info.groups).changes();
        let query = Node::new("participating").content(vec![Node::new("participants"), Node::new("description")]);
        let answer = self.send_iq(Query::get("w:g2", Jid::group_server()).content(query))?;
        let groups = answer.child("groups").ok_or(AnyError::MissingElement("groups"))?;
        let mut people = People::default();
        let mut infos = Vec::with_capacity(groups.children().len());
        for node in groups.children_by_tag("group") {
            match parse_group(node) {
                Ok(info) => {
                    people.collect(&info);
                    infos.push(info);
                }
                Err(error) => log::warn!("failed to parse a group: {error}"),
            }
        }
        people.keep(self);
        let mut cache = lock(&self.info.groups);
        for info in &infos {
            cache.put_answer(asked_at, info.jid.clone(), members(info));
        }
        Ok(infos)
    }

    /// From the cache or by a query.
    pub fn group_members(&self, group: &Jid) -> Result<Arc<GroupMembers>> {
        if let Some(known) = lock(&self.info.groups).get(group) {
            return Ok(known.clone());
        }
        self.group_info(group).map(|info| members(&info))
    }
}
