// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;

use crate::binary::{Jid, Node};
use crate::client::Query;
use crate::net::lock;
use crate::types::PrivacySettings;
use crate::{Client, Error, Result};

use super::Event;

fn apply(settings: &mut PrivacySettings, node: &Node) {
    for category in node.children_by_tag("category") {
        let (Some(name), Some(value)) = (category.attrs.text("name"), category.attrs.text("value")) else { continue };
        let field = match name {
            "groupadd" => &mut settings.group_add,
            "last" => &mut settings.last_seen,
            "status" => &mut settings.status,
            "profile" => &mut settings.profile,
            "readreceipts" => &mut settings.read_receipts,
            "online" => &mut settings.online,
            "calladd" => &mut settings.call_add,
            "messages" => &mut settings.messages,
            "defense" => &mut settings.defense,
            "stickers" => &mut settings.stickers,
            _ => continue,
        };
        *field = Some(value.into());
    }
}

fn emit(client: &Arc<Client>, settings: &PrivacySettings) -> bool {
    client.dispatch(&Event::PrivacySettings(Box::new(settings.clone())).into())
}

pub(super) fn changed(client: &Arc<Client>, node: &Node) -> bool {
    let known = lock(&client.info.privacy).as_mut().map(|settings| {
        apply(Arc::make_mut(settings), node);
        settings.clone()
    });
    if let Some(settings) = known {
        return emit(client, &settings);
    }
    client.spawn("wa-privacy", |client| match client.privacy_settings() {
        Ok(settings) => {
            emit(client, &settings);
        }
        Err(error) => log::warn!("failed to fetch the privacy settings after a change: {error}"),
    });
    true
}

impl Client {
    /// From the cache or by a query. `message` needs `read_receipts`.
    pub fn privacy_settings(&self) -> Result<Arc<PrivacySettings>> {
        if let Some(settings) = &*lock(&self.info.privacy) {
            return Ok(settings.clone());
        }
        let answer = self.send_iq(Query::get("privacy", Jid::server_jid()).content(Node::new("privacy")))?;
        let mut settings = PrivacySettings::default();
        apply(&mut settings, answer.child("privacy").ok_or(Error::MissingElement("privacy"))?);
        let settings = Arc::new(settings);
        *lock(&self.info.privacy) = Some(settings.clone());
        Ok(settings)
    }
}
