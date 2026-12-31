// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Users, groups, business, presence, calls, privacy settings, the `about` text and MEX.
//! From whatsmeow `user.go`, `group.go`, `presence.go`, `call.go`, `privacysettings.go`,
//! `notification.go` and `newsletter.go` (MPL-2.0).

mod business;
mod cache;
mod error;
mod events;
mod groups;
mod mex;
mod names;
mod picture;
mod presence;
mod privacy;
mod users;

pub use business::parse_verified_name;
pub use error::Error;
pub use events::{Call, CallKind, Event, GroupChange};
pub use mex::TextStatus;
pub use picture::PictureQuery;

use std::sync::{Arc, Mutex};

use crate::Client;
use crate::binary::{Jid, Node};
use crate::client::Module;
use crate::net::lock;
use crate::types::{GroupMembers, PrivacySettings};
use cache::Cache;

pub const MODULE: Module = Module {
    name: "info",
    nodes: &[("call", presence::call), ("chatstate", presence::chat_state), ("presence", presence::presence)],
    notifications: &[
        ("w:gp2", groups::notification),
        ("picture", picture::notification),
        ("devices", users::devices_notification),
        ("account_sync", account_sync),
        ("status", mex::about_notification),
    ],
    before_active: None,
    on_connected: None,
    on_disconnected: None,
};

/// Caches of this module, in `Client::info`.
#[derive(Default)]
pub struct State {
    devices: Mutex<Cache<Vec<Jid>>>,
    groups: Mutex<Cache<Arc<GroupMembers>>>,
    privacy: Mutex<Option<Arc<PrivacySettings>>>,
}

/// The server is free to send short text as a token.
fn text(node: &Node) -> String {
    String::from_utf8_lossy(node.bytes().unwrap_or_default()).into_owned()
}

fn child_text(node: &Node, tag: &str) -> String {
    node.child(tag).map(text).unwrap_or_default()
}

/// Something of the own account changed on another device.
fn account_sync(client: &Arc<Client>, node: &Node) -> bool {
    let mut handled = true;
    for child in node.children() {
        match &*child.tag {
            "privacy" => handled &= privacy::changed(client, child),
            "devices" => users::own_devices(client, child, node.attrs.jid("from")),
            "picture" => {
                let Ok(own) = client.own_jid() else { continue };
                handled &= client.dispatch(
                    &Event::Picture {
                        jid: own.to_non_ad(),
                        author: None,
                        timestamp: node.attrs.reader().opt_int("t").unwrap_or(0),
                        removed: false,
                        id: String::new(),
                    }
                    .into(),
                );
            }
            other => log::debug!("ignored an account_sync of {other}"),
        }
    }
    handled
}

impl Client {
    /// `message` calls it when the server's participant hash is another.
    pub fn forget_devices(&self, users: &[Jid]) -> crate::Result<()> {
        let mut devices = lock(&self.info.devices);
        users.iter().for_each(|user| devices.forget(&user.to_non_ad()));
        Ok(())
    }

    pub fn forget_group(&self, group: &Jid) -> crate::Result<()> {
        lock(&self.info.groups).forget(group);
        Ok(())
    }
}
