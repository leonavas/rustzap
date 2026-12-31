// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `prekeys.go` and `notification.go` (MPL-2.0).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::events::Event;
use super::send::is_own;
use crate::binary::{Jid, Node, Server};
use crate::client::Query;
use crate::crypto::{DJB_TYPE, PreKey, SIGNATURE_LEN};
use crate::net::lock;
use crate::signal::PreKeyBundle;
use crate::store::{Device, StoreError, now};
use crate::{Client, Error, Result};

const BATCH: u32 = 50;
const FIRST_BATCH: u32 = 812;
const MINIMUM: u32 = 5;
const RACE_WINDOW: i64 = 10 * 60;

pub fn key_node(key: &PreKey) -> Node {
    let id = Node::new("id").content(&key.id.to_be_bytes()[1..]);
    let value = Node::new("value").content(&key.pair.public()[..]);
    match &key.signature {
        None => Node::new("key").content(vec![id, value]),
        Some(signature) => Node::new("skey").content(vec![id, value, Node::new("signature").content(&signature[..])]),
    }
}

fn child_array<const N: usize>(node: &Node, tag: &'static str) -> Result<[u8; N]> {
    node.child_bytes(tag).and_then(|bytes| bytes.try_into().ok()).ok_or(Error::MissingElement(tag))
}

fn parse_key(node: &Node) -> Result<(u32, [u8; 32])> {
    let [a, b, c] = child_array(node, "id")?;
    Ok((u32::from_be_bytes([0, a, b, c]), child_array(node, "value")?))
}

/// Of a `<user>` in the answer to a prekey query, or of a retry receipt.
pub fn parse_bundle(node: &Node) -> Result<PreKeyBundle> {
    if node.child("error").is_some() {
        return Err(Error::MissingElement("prekeys of the device"));
    }
    let keys = node.child("keys").unwrap_or(node);
    let signed = keys.child("skey").ok_or(Error::MissingElement("skey"))?;
    let (signed_prekey_id, signed_prekey) = parse_key(signed)?;
    Ok(PreKeyBundle {
        registration_id: u32::from_be_bytes(child_array(node, "registration")?),
        identity_key: child_array(keys, "identity")?,
        signed_prekey_id,
        signed_prekey,
        signed_prekey_signature: child_array::<SIGNATURE_LEN>(signed, "signature")?,
        prekey: keys.child("key").map(parse_key).transpose()?,
    })
}

/// How many addresses of each kind a query had, with no private data.
fn describe(own: &Device, asked: &[Jid]) -> String {
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for jid in asked {
        let whose = if is_own(own, jid) { "own" } else { "other" };
        let part = if jid.device == 0 { "phone" } else { "companion" };
        *kinds.entry(format!("{whose} {part} by {:?}", jid.server)).or_default() += 1;
    }
    kinds.iter().map(|(kind, count)| format!("{count} x {kind}")).collect::<Vec<_>>().join(", ")
}

impl Client {
    /// By the address asked for. A device without usable keys is not in the answer.
    pub(super) fn fetch_prekeys(&self, devices: &[Jid]) -> Result<HashMap<Jid, PreKeyBundle>> {
        if devices.is_empty() {
            return Ok(HashMap::new());
        }
        // The server can refuse the whole query for the phone number of the own phone (400). whatsmeow
        // asks for own devices by the hidden id too, in all but groups that show phone numbers.
        let own = self.store.device();
        let asked: Vec<Jid> = devices
            .iter()
            .map(|jid| match &own.lid {
                Some(lid) if jid.server == Server::User && is_own(&own, jid) => lid.with_device(jid.device),
                _ => jid.clone(),
            })
            .collect();
        let users: Vec<Node> =
            asked.iter().map(|jid| Node::new("user").attr("jid", jid).attr("reason", "identity")).collect();
        let query = Query::get("encrypt", Jid::server_jid()).content(Node::new("key").content(users));
        let answer = self.send_iq(query).inspect_err(|error| {
            if let Some(code) = error.iq_code() {
                log::warn!("prekeys refused with {code}: {}", describe(&own, &asked));
            }
        })?;
        let list = answer.child("list").ok_or(Error::MissingElement("list"))?;
        let mut bundles = HashMap::with_capacity(devices.len());
        for user in list.children_by_tag("user") {
            let Some(jid) = user.attrs.jid("jid") else { continue };
            let jid = asked.iter().position(|asked| asked == jid).map_or(jid, |index| &devices[index]);
            match parse_bundle(user) {
                Ok(bundle) => {
                    bundles.insert(jid.clone(), bundle);
                }
                Err(error) => log::warn!("no prekeys for a device: {error}"),
            }
        }
        Ok(bundles)
    }

    fn server_prekey_count(&self) -> Result<u32> {
        let answer = self.send_iq(Query::get("encrypt", Jid::server_jid()).content(Node::new("count")))?;
        let count = answer.child("count").ok_or(Error::MissingElement("count"))?;
        let mut attrs = count.attrs.reader();
        let value = attrs.uint("value");
        attrs.finish()?;
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    }

    /// Uploads prekeys if the server or the store has few of them.
    pub(super) fn refill_prekeys(&self) -> Result<()> {
        let stored = self.store.with(|db| db.uploaded_prekey_count())?;
        let on_server = self.server_prekey_count()?;
        if stored < MINIMUM || on_server < MINIMUM {
            let count = if stored == 0 && on_server == 0 { FIRST_BATCH } else { BATCH };
            self.upload_prekeys(count)?;
        }
        Ok(())
    }

    fn upload_prekeys(&self, count: u32) -> Result<()> {
        let mut last_upload = lock(&self.message.last_prekey_upload);
        if now() - *last_upload < RACE_WINDOW && self.server_prekey_count()? >= BATCH {
            return Ok(());
        }
        let device = self.store.device();
        let keys = self.store.transaction(|db| db.prekeys_to_upload(count))?;
        let Some(last) = keys.last() else { return Ok(()) };
        let content = vec![
            Node::new("registration").content(&device.registration_id.to_be_bytes()[..]),
            Node::new("type").content(&[DJB_TYPE][..]),
            Node::new("identity").content(&device.identity_key.public()[..]),
            Node::new("list").content(keys.iter().map(key_node).collect::<Vec<_>>()),
            key_node(&device.signed_prekey),
        ];
        self.send_iq(Query::set("encrypt", Jid::server_jid()).content(content))?;
        self.store.with(|db| db.mark_prekeys_uploaded(last.id))?;
        *last_upload = now();
        log::info!("uploaded {} prekeys", keys.len());
        Ok(())
    }
}

/// Of type `encrypt`: the server has few prekeys, or a user has a new identity.
pub fn handle_notification(client: &Arc<Client>, node: &Node) -> bool {
    let Some(from) = node.attrs.jid("from") else { return true };
    if *from == Jid::server_jid() {
        let left = node.child("count").and_then(|count| count.attrs.text("value")?.parse::<u32>().ok());
        if left.is_some_and(|left| left < MINIMUM) {
            client.spawn("wa-prekeys", |client| {
                if let Err(error) = client.upload_prekeys(BATCH) {
                    log::error!("failed to upload prekeys: {error}");
                }
            });
        }
        return true;
    }
    if node.child("identity").is_none() {
        return true;
    }
    let forgotten = client.store.transaction(|db| {
        for user in [Some(from.to_non_ad()), db.alternate_jid(&from.to_non_ad())?].into_iter().flatten() {
            db.delete_identities(&user.signal_user())?;
            db.delete_sessions(&user.signal_user())?;
        }
        Ok::<_, StoreError>(())
    });
    if let Err(error) = forgotten {
        log::error!("failed to forget an old identity: {error}");
        return false;
    }
    if let Err(error) = client.reissue_token(from) {
        log::warn!("failed to give a new privacy token: {error}");
    }
    let timestamp = node.attrs.text("t").and_then(|t| t.parse().ok()).unwrap_or(0);
    client.dispatch(&Event::IdentityChange { jid: from.clone(), timestamp, implicit: false }.into())
}
