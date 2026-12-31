// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::HashMap;
use std::sync::Arc;

use super::cache::Cache;
use super::names::pair;
use super::{child_text, parse_verified_name, text};
use crate::binary::{Jid, Node, Server};
use crate::client::Query;
use crate::message::participant_hash;
use crate::net::lock;
use crate::types::{IsOnWhatsApp, UserInfo};
use crate::{Client, Error, Result};

fn parse_devices(user: &Jid, node: &Node) -> Vec<Jid> {
    let devices = node.find(&["devices", "device-list"]).map(Node::children).unwrap_or_default();
    let device = |node: &Node| {
        let mut attrs = node.attrs.reader();
        let mut jid = user.with_device(attrs.opt_int("id")?.try_into().ok()?);
        if attrs.opt_bool("is_hosted") {
            jid.server = if user.server == Server::Lid { Server::HostedLid } else { Server::Hosted };
        }
        Some(jid)
    };
    devices.iter().filter(|node| node.tag == "device").filter_map(device).collect()
}

fn devices_query() -> Node {
    Node::new("devices").attr("version", "2")
}

fn verified_name_query() -> Node {
    Node::new("business").content(Node::new("verified_name"))
}

/// One device came or went. The server's hash tells if the list here is still right.
fn change_devices(cache: &mut Cache<Vec<Jid>>, user: &Jid, change: &Node, key: &'static str, hash: &'static str) {
    let device = change.child("device").and_then(|node| node.attrs.jid(key));
    let hash = change.attrs.text(hash);
    cache.change(user, |devices| {
        let (Some(device), Some(hash)) = (device, hash) else { return false };
        match &*change.tag {
            "add" if !devices.contains(device) => devices.push(device.clone()),
            "add" => {}
            "remove" => devices.retain(|known| known != device),
            _ => return false,
        }
        participant_hash(devices) == hash
    });
}

pub(super) fn devices_notification(client: &Arc<Client>, node: &Node) -> bool {
    let Some(user) = node.attrs.jid("from").map(Jid::to_non_ad) else { return true };
    let lid = node.attrs.jid("lid").map(Jid::to_non_ad);
    if let Some(pair) = pair(Some(&user), lid.as_ref()) {
        client.keep_pairs(&HashMap::from([pair]));
    }
    let mut cache = lock(&client.info.devices);
    for change in node.children() {
        change_devices(&mut cache, &user, change, "jid", "device_hash");
        if let Some(lid) = &lid {
            change_devices(&mut cache, lid, change, "lid", "device_lid_hash");
        }
    }
    true
}

pub(super) fn own_devices(client: &Arc<Client>, node: &Node, from: Option<&Jid>) {
    let Ok(pn) = client.own_jid().map(|own| own.to_non_ad()) else { return };
    let lid = client.own_lid().map(|lid| lid.to_non_ad());
    let from = from.map(Jid::to_non_ad);
    let other = match &from {
        Some(from) if *from == pn => lid.as_ref(),
        Some(from) if Some(from) == lid.as_ref() => Some(&pn),
        _ => return log::warn!("a list of own devices came from another account"),
    };
    let devices: Vec<Jid> = node.children_by_tag("device").filter_map(|node| node.attrs.jid("jid").cloned()).collect();
    let mut cache = lock(&client.info.devices);
    if node.attrs.text("dhash") != Some(&participant_hash(&devices)) {
        cache.forget(&pn);
        if let Some(lid) = &lid {
            cache.forget(lid);
        }
        return;
    }
    if let Some(other) = other {
        cache.put(other.clone(), devices.iter().map(|device| other.with_device(device.device)).collect());
    }
    if let Some(from) = from {
        cache.put(from, devices);
    }
}

impl Client {
    /// `<tctoken>` for a query about a user, when that user gave us one.
    pub(super) fn query_token(&self, user: &Jid) -> Option<Node> {
        match self.privacy_token(user) {
            Ok(token) => token.map(|token| Node::new("tctoken").content(token)),
            Err(error) => {
                log::warn!("failed to read a privacy token: {error}");
                None
            }
        }
    }

    /// The `list` of the answer.
    fn usync(&self, users: Vec<Node>, mode: &'static str, context: &'static str, fields: Vec<Node>) -> Result<Node> {
        let query = Node::new("usync")
            .attr("sid", self.generate_request_id())
            .attr("mode", mode)
            .attr("last", "true")
            .attr("index", "0")
            .attr("context", context)
            .content(vec![Node::new("query").content(fields), Node::new("list").content(users)]);
        let answer = self.send_iq(Query::get("usync", Jid::server_jid()).content(query))?;
        answer.find(&["usync", "list"]).cloned().ok_or(Error::MissingElement("usync list"))
    }

    fn usync_user(&self, jid: &Jid, with_token: bool) -> Result<Node> {
        if !jid.is_user() {
            return Err(Error::InvalidArgument("not the JID of a user"));
        }
        let user = Node::new("user").attr("jid", jid);
        Ok(if jid.is_bot() {
            user.content(Node::new("bot").content(Node::new("profile").attr("persona_id", "")))
        } else if let Some(token) = with_token.then(|| self.query_token(jid)).flatten() {
            user.content(token)
        } else {
            user
        })
    }

    /// All devices of the users, this one too, from the cache or by `usync`.
    pub fn user_devices(&self, users: &[Jid]) -> Result<Vec<Jid>> {
        let mut devices = Vec::with_capacity(users.len() * 2);
        let mut unknown = Vec::new();
        let asked_at = {
            let cache = lock(&self.info.devices);
            for user in users {
                let user = user.to_non_ad();
                match cache.get(&user) {
                    Some(known) if !known.is_empty() => devices.extend_from_slice(known),
                    // Bots have no devices.
                    _ if user.is_bot() => devices.push(user),
                    _ => unknown.push(self.usync_user(&user, false)?),
                }
            }
            cache.changes()
        };
        if unknown.is_empty() {
            return Ok(devices);
        }
        let list = self.usync(unknown, "query", "message", vec![devices_query()])?;
        let mut cache = lock(&self.info.devices);
        for user in list.children_by_tag("user") {
            let Some(jid) = user.attrs.jid("jid") else { continue };
            let found = parse_devices(jid, user);
            devices.extend_from_slice(&found);
            cache.put_answer(asked_at, jid.clone(), found);
        }
        Ok(devices)
    }

    /// About, picture id, devices, hidden id and verified name.
    pub fn user_info(self: &Arc<Self>, users: &[Jid]) -> Result<Vec<(Jid, UserInfo)>> {
        let fields =
            vec![verified_name_query(), Node::new("status"), Node::new("picture"), devices_query(), Node::new("lid")];
        let users = users.iter().map(|user| self.usync_user(&user.to_non_ad(), true)).collect::<Result<_>>()?;
        let list = self.usync(users, "full", "background", fields)?;
        let mut infos = Vec::new();
        let mut pairs = HashMap::new();
        for user in list.children_by_tag("user") {
            let Some(jid) = user.attrs.jid("jid") else { continue };
            let lid = user.child("lid").and_then(|node| node.attrs.jid("val")).cloned();
            pairs.extend(pair(Some(jid), lid.as_ref()));
            let picture = user.child("picture").and_then(|node| node.attrs.text("id"));
            let info = UserInfo {
                verified_name: verified_name(user),
                status: child_text(user, "status"),
                picture_id: picture.unwrap_or_default().to_owned(),
                devices: parse_devices(jid, user),
                lid,
            };
            infos.push((jid.clone(), info));
        }
        self.keep_pairs(&pairs);
        for (jid, info) in &infos {
            if let Some(name) = info.verified_name.as_ref().and_then(|name| name.details.verified_name.as_deref())
                && let Err(error) = self.update_business_name(jid, info.lid.as_ref(), name)
            {
                log::warn!("failed to store a business name: {error}");
            }
        }
        Ok(infos)
    }

    /// `phones` are international, with the `+`.
    pub fn is_on_whatsapp(&self, phones: &[&str]) -> Result<Vec<IsOnWhatsApp>> {
        let user = |phone: &&str| Node::new("user").content(Node::new("contact").content(format!("{phone}@c.us")));
        let fields = vec![
            Node::new("contact").attr("addressing_mode", "lid"),
            verified_name_query(),
            Node::new("disappearing_mode"),
            Node::new("username"),
        ];
        let list = self.usync(phones.iter().map(user).collect(), "query", "interactive", fields)?;
        let mut found = Vec::new();
        let mut pairs = HashMap::new();
        for user in list.children_by_tag("user") {
            let phone_number = user.attrs.jid("pn_jid").cloned();
            let jid = user.attrs.jid("jid").cloned().or_else(|| phone_number.clone());
            if jid.is_none() {
                continue;
            }
            pairs.extend(pair(jid.as_ref(), phone_number.as_ref()));
            let contact = user.child("contact");
            let query = contact.map(text).unwrap_or_default();
            found.push(IsOnWhatsApp {
                query: query.strip_suffix("@c.us").unwrap_or(&query).to_owned(),
                is_in: contact.is_some_and(|contact| contact.attrs.text("type") == Some("in")),
                jid,
                phone_number,
                verified_name: verified_name(user),
            });
        }
        self.keep_pairs(&pairs);
        Ok(found)
    }
}

fn verified_name(user: &Node) -> Option<crate::types::VerifiedName> {
    parse_verified_name(user.child("business")?).unwrap_or_else(|error| {
        log::warn!("failed to parse a verified name: {error}");
        None
    })
}
