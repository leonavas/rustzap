// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;

use data_encoding::BASE64;

use super::{Error, Event};
use crate::binary::{Jid, Node};
use crate::client::Query;
use crate::types::ProfilePictureInfo;
use crate::{Client, Error as AnyError, Result};

#[derive(Debug, Clone, Default)]
pub struct PictureQuery {
    /// The small picture, not the full one.
    pub preview: bool,
    /// The picture you have: no answer when it is still the same.
    pub known_id: String,
    pub is_community: bool,
    /// A group that you share with the user.
    pub common_group: Option<Jid>,
}

fn parse(picture: &Node) -> Result<Option<ProfilePictureInfo>> {
    let mut attrs = picture.attrs.reader();
    match attrs.opt_int("status") {
        Some(304) => return Ok(None),
        Some(204) => return Err(Error::ProfilePictureNotSet.into()),
        _ => {}
    }
    let info = ProfilePictureInfo {
        id: attrs.text("id").to_owned(),
        url: attrs.text("url").to_owned(),
        kind: attrs.text("type").to_owned(),
        direct_path: attrs.text("direct_path").to_owned(),
        hash: attrs.opt_text("hash").and_then(|hash| BASE64.decode(hash.as_bytes()).ok()).unwrap_or_default(),
    };
    attrs.finish()?;
    Ok(Some(info))
}

pub(super) fn notification(client: &Arc<Client>, node: &Node) -> bool {
    let timestamp = node.attrs.reader().opt_int("t").unwrap_or(0);
    let mut handled = true;
    for child in node.children() {
        let removed = match &*child.tag {
            "delete" => true,
            "add" | "set" => false,
            _ => continue,
        };
        let mut attrs = child.attrs.reader();
        let id = if removed { "" } else { attrs.text("id") };
        let author = attrs.opt_jid("author");
        match attrs.jid("jid") {
            Some(jid) if attrs.ok() => {
                let event = Event::Picture { jid, author, timestamp, removed, id: id.to_owned() };
                handled &= client.dispatch(&event.into());
            }
            _ => log::debug!("ignored a picture change: {child:?}"),
        }
    }
    handled
}

impl Client {
    /// Of a user, group or community. `None` when it is still `known_id`.
    pub fn profile_picture(&self, jid: &Jid, options: &PictureQuery) -> Result<Option<ProfilePictureInfo>> {
        let mut picture = Node::new("picture")
            .attr("query", "url")
            .attr("type", if options.preview { "preview" } else { "image" })
            .attr("id", options.known_id.clone());
        let query = if options.is_community {
            picture.attrs.set("parent_group_jid", jid);
            Query::get("w:g2", jid.clone()).content(Node::new("pictures").content(picture))
        } else {
            if let Some(group) = &options.common_group {
                picture.attrs.set("common_gid", group);
            }
            if let Some(token) = self.query_token(jid) {
                picture = picture.content(token);
            }
            Query::get("w:profile:picture", Jid::server_jid()).target(jid.clone()).content(picture)
        };
        let answer = self.send_iq(query).map_err(|error| match error.iq_code() {
            Some(401) => Error::ProfilePictureUnauthorized.into(),
            Some(404) => Error::ProfilePictureNotSet.into(),
            _ => error,
        })?;
        let parent = match options.is_community {
            true => answer.child("pictures").ok_or(AnyError::MissingElement("pictures"))?,
            false => &answer,
        };
        match parent.child("picture") {
            Some(picture) => parse(picture),
            None if !options.known_id.is_empty() => Ok(None),
            None => Err(AnyError::MissingElement("picture")),
        }
    }

    /// Changes the picture of a group, or your own with `None`. `jpeg` `None` removes it.
    /// Gives the new picture's id, or `None` after a removal.
    pub fn set_picture(&self, group: Option<&Jid>, jpeg: Option<&[u8]>) -> Result<Option<String>> {
        let mut query = Query::set("w:profile:picture", Jid::server_jid());
        if let Some(group) = group {
            query = query.target(group.clone());
        }
        if let Some(jpeg) = jpeg {
            query = query.content(Node::new("picture").attr("type", "image").content(jpeg));
        }
        let answer = self.send_iq(query).map_err(|error| match error.iq_code() {
            Some(406) => Error::InvalidImage.into(),
            _ => error,
        })?;
        if jpeg.is_none() {
            return Ok(None);
        }
        let id = answer.child("picture").and_then(|picture| picture.attrs.text("id"));
        Ok(Some(id.ok_or(AnyError::MissingElement("picture id"))?.to_owned()))
    }
}
