// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::{child_text, text};
use crate::binary::{Jid, Node};
use crate::client::Query;
use crate::proto::decode;
use crate::proto::vname_cert::VerifiedNameCertificate;
use crate::types::{BusinessHours, BusinessProfile, VerifiedName};
use crate::{Client, Error, Result};

/// Of the `verified_name` child of a message, or of the `business` child of a user.
pub fn parse_verified_name(parent: &Node) -> Result<Option<VerifiedName>> {
    let Some(node) = parent.child("verified_name") else { return Ok(None) };
    let Some(certificate) = node.bytes() else { return Ok(None) };
    let certificate: VerifiedNameCertificate = decode(certificate)?;
    let mut attrs = node.attrs.reader();
    Ok(Some(VerifiedName {
        details: decode(certificate.details.as_deref().unwrap_or_default())?,
        level: attrs.opt_text("verified_level").unwrap_or_default().to_owned(),
        version: attrs.opt_int("v").unwrap_or(0),
        host_storage: attrs.opt_int("host_storage").unwrap_or(0),
        actual_actors: attrs.opt_int("actual_actors").unwrap_or(0),
        privacy_mode_ts: attrs.opt_int("privacy_mode_ts").unwrap_or(0),
    }))
}

fn parse_profile(node: &Node) -> Result<BusinessProfile> {
    let profile = node.child("profile").ok_or(Error::MissingElement("profile"))?;
    let trimmed = |node: &Node| text(node).trim().to_owned();
    let field = |tag| profile.child(tag).map(trimmed).unwrap_or_default();
    let attr = |node: &Node, key| node.attrs.text(key).unwrap_or_default().to_owned();
    let children = |tag| profile.child(tag).map(Node::children).unwrap_or_default().iter();
    let hours = children("business_hours").filter(|node| node.tag == "business_hours_config");
    Ok(BusinessProfile {
        jid: profile.attrs.jid("jid").cloned().ok_or(Error::MissingElement("profile jid"))?,
        address: child_text(profile, "address"),
        email: child_text(profile, "email"),
        description: field("description"),
        websites: profile.children_by_tag("website").map(trimmed).filter(|site| !site.is_empty()).collect(),
        categories: children("categories")
            .filter(|node| node.tag == "category")
            .map(|node| (attr(node, "id"), text(node)))
            .collect(),
        profile_options: children("profile_options").map(|node| (node.tag.to_string(), text(node))).collect(),
        hours_time_zone: profile.child("business_hours").map(|node| attr(node, "timezone")).unwrap_or_default(),
        hours: hours
            .map(|node| BusinessHours {
                day_of_week: attr(node, "day_of_week"),
                mode: attr(node, "mode"),
                open_time: attr(node, "open_time"),
                close_time: attr(node, "close_time"),
            })
            .collect(),
        latitude: field("latitude"),
        longitude: field("longitude"),
    })
}

impl Client {
    /// Of an account that is no business, the fields are empty or the query fails.
    pub fn business_profile(&self, jid: &Jid) -> Result<BusinessProfile> {
        let profile = Node::new("profile").attr("jid", jid.to_non_ad());
        let query = Node::new("business_profile").attr("v", "244").content(profile);
        let answer = self.send_iq(Query::get("w:biz", Jid::server_jid()).content(query))?;
        parse_profile(answer.child("business_profile").ok_or(Error::MissingElement("business_profile"))?)
    }
}
