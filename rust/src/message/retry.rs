// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `retry.go` (MPL-2.0).

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::asks::Ask;
use super::events::{Event, Receipt};
use super::prekeys::{key_node, parse_bundle};
use super::queue::Queue;
use super::receipt::base_receipt;
use super::receive::encryption_jid;
use super::send::{device_identity, encrypt_for, sender_key_message};
use super::{Error, kind};
use crate::binary::{Jid, Node};
use crate::crypto::DJB_TYPE;
use crate::net::lock;
use crate::proto::e2e::{DeviceSentMessage, Message};
use crate::proto::{decode, encode};
use crate::signal::Address;
use crate::store::{StoreError, now};
use crate::types::MessageInfo;
use crate::{Client, Result};

const MAX_SENT_RECEIPTS: u32 = 5;
const MAX_ANSWERS: u32 = 10;
const RECREATE_AFTER: i64 = 60 * 60;
/// New prekeys that the messages of one device can take from the store in `RECREATE_AFTER`.
const MAX_KEYS: u32 = 10;
const PHONE_DELAY: Duration = Duration::from_secs(5);
const PHONE_PAUSE: Duration = Duration::from_millis(200);

/// Counts per key; forgets the oldest key when there are too many.
pub struct Counter<K> {
    counts: HashMap<K, u32>,
    order: VecDeque<K>,
}

impl<K> Default for Counter<K> {
    fn default() -> Self {
        Self { counts: HashMap::new(), order: VecDeque::new() }
    }
}

impl<K: Hash + Eq + Clone> Counter<K> {
    const LIMIT: usize = 4096;

    /// The new count: `first` for a new key.
    fn add(&mut self, key: K, first: u32) -> u32 {
        if let Some(count) = self.counts.get_mut(&key) {
            *count = count.saturating_add(1);
            return *count;
        }
        if self.order.len() >= Self::LIMIT
            && let Some(oldest) = self.order.pop_front()
        {
            self.counts.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.counts.insert(key, first);
        first
    }
}

pub type RetryQueue = Queue<(Receipt, Node)>;
pub type PhoneQueue = Queue<(MessageInfo, Instant)>;

pub fn queue(client: &Arc<Client>, receipt: Receipt, node: Node) {
    let queued = client.message.retries.push(
        client,
        (receipt, node),
        |c| &c.message.retries,
        |client, (receipt, node)| {
            match answer(client, &receipt, &node) {
                // The server sends it again on the next connection.
                Err(crate::Error::NotConnected | crate::Error::Disconnected) => return,
                Err(error) => log::warn!("failed to answer a retry receipt: {error}"),
                Ok(()) => {}
            }
            client.send_ack(&node, None);
        },
    );
    if !queued {
        log::warn!("too many retry receipts are waiting");
    }
}

/// Encrypts a sent message again for the one device that could not read it.
fn answer(client: &Arc<Client>, receipt: &Receipt, node: &Node) -> Result<()> {
    let retry = node.child("retry").ok_or(crate::Error::MissingElement("retry"))?;
    let mut attrs = retry.attrs.reader();
    let (id, timestamp, count) = (attrs.text("id"), attrs.int("t"), attrs.uint("count"));
    attrs.finish()?;
    let source = &receipt.source;
    let (chat, sender) = (&source.chat, &source.sender);
    let sent = client.store.with(|db| db.sent(chat, id))?.ok_or(Error::NotFound)?;
    let mut message: Message = decode(&sent)?;
    if lock(&client.message.answered).add((sender.clone(), id.to_owned()), 1) >= MAX_ANSWERS {
        log::warn!("dropped a retry receipt for {id}: too many of them");
        return Ok(());
    }
    if source.is_group && !source.is_from_me {
        // The answer has the sender key of the group, so it is only for members.
        let members = client.group_members(chat)?;
        let other = client.store.with(|db| db.alternate_jid(&sender.to_non_ad()))?;
        let is_member =
            |member: &Jid| member.user == sender.user || other.as_ref().is_some_and(|other| other.user == member.user);
        if !members.members.iter().any(is_member) {
            return Err(Error::NoPermissionInGroup.into());
        }
    }
    let (kind, media) = (kind::stanza_type(&message), kind::media_type(&message));
    let extra = kind::extra_nodes(&message);
    let device = client.store.device();
    let to = client.store.transaction(|db| encryption_jid(db, &device, sender))?;
    let bundle = if node.child("keys").is_some() {
        Some(parse_bundle(node)?)
    } else if must_recreate(client, count, &to)? {
        let mut bundles = client.fetch_prekeys(std::slice::from_ref(sender))?;
        Some(bundles.remove(sender).ok_or(crate::Error::MissingElement("prekeys of the device"))?)
    } else {
        None
    };
    let encrypted = client.store.transaction(|db| {
        if source.is_group {
            let own = device.lid.as_ref().ok_or(crate::Error::NotLoggedIn)?;
            message.sender_key_distribution_message =
                sender_key_message(db, chat, own)?.sender_key_distribution_message;
        } else if source.is_from_me {
            message = Message {
                device_sent_message: Some(Box::new(DeviceSentMessage {
                    destination_jid: Some(chat.to_string()),
                    message: Some(Box::new(std::mem::take(&mut message))),
                    ..Default::default()
                })),
                ..Default::default()
            };
        }
        encrypt_for(db, &device, &to, bundle.as_ref(), &encode(&message))
    })?;
    if encrypted.new_identity {
        client.dispatch(&Event::IdentityChange { jid: to, timestamp: now(), implicit: true }.into());
    }
    let mut content = vec![encrypted.node.attr_opt("mediatype", media).attr("count", count)];
    if encrypted.is_first {
        content.push(device_identity(&device));
    }
    content.extend(extra);
    let mut again = Node::new("message").attr("type", kind).attr("id", id.to_owned()).attr("t", timestamp);
    if !source.is_group {
        again.attrs.set("device_fanout", "false");
    }
    for (from, to) in [("from", "to"), ("participant", "participant"), ("recipient", "recipient"), ("edit", "edit")] {
        if let Some(value) = node.attrs.get(from) {
            again.attrs.set(to, value.clone());
        }
    }
    client.send_node(&again.content(content))
}

fn must_recreate(client: &Client, count: u64, to: &Jid) -> Result<bool, StoreError> {
    let has_session = client.store.with(|db| db.has_session(Address::from(to).as_str()))?;
    let mut recreated = lock(&client.message.recreated);
    recreated.retain(|_, time| *time + RECREATE_AFTER > now());
    let must = !has_session || (count >= 2 && !recreated.contains_key(to));
    if must {
        recreated.insert(to.clone(), now());
    }
    Ok(must)
}

impl Client {
    /// Asks the sender to encrypt a message again, and then acknowledges the message.
    pub(super) fn ask_again(self: &Arc<Self>, node: &Node, info: MessageInfo, from: &str, with_keys: bool) -> Result<()> {
        // After a restart, the count comes from the message that is itself an answer.
        let before = match node.children() {
            [enc] if enc.tag == "enc" => enc.attrs.text("count").and_then(|count| count.parse().ok()).unwrap_or(0),
            _ => 0u32,
        };
        let has_session = self.store.with(|db| db.has_session(from))?;
        let ask = Ask { node: super::asks::without_content(node), info, from: from.to_owned(), before, with_keys };
        self.message.asks.push(self, ask, has_session);
        Ok(())
    }

    fn may_give_key(&self, from: &str) -> bool {
        let mut given = lock(&self.message.keys_given);
        given.retain(|_, (since, _)| *since + RECREATE_AFTER > now());
        let (_, count) = given.entry(from.to_owned()).or_insert((now(), 0));
        *count += 1;
        if *count > MAX_KEYS {
            log::warn!("retry receipts of one device get no more keys for now");
        }
        *count <= MAX_KEYS
    }

    /// The keys go along when that is what the sender needs.
    pub(super) fn send_retry_receipt(self: &Arc<Self>, ask: &Ask) -> Result<()> {
        let info = &ask.info;
        let needs_keys = ask.with_keys || !self.store.with(|db| db.has_session(&ask.from))?;
        let count = lock(&self.message.retried).add(info.id.clone(), ask.before.saturating_add(1));
        if count >= MAX_SENT_RECEIPTS {
            log::warn!("no more retry receipts for {}", info.id);
            return Ok(());
        }
        if count == 1 {
            self.request_from_phone(info, true);
        }
        let device = self.store.device();
        let retry = Node::new("retry")
            .attr("count", count)
            .attr("id", info.id.clone())
            .attr("t", info.timestamp)
            .attr("v", "1");
        let mut content = vec![retry, Node::new("registration").content(&device.registration_id.to_be_bytes()[..])];
        if (count > 1 || needs_keys) && self.may_give_key(&ask.from) {
            match self.store.transaction(|db| db.generate_prekey()) {
                Ok(key) => content.push(Node::new("keys").content(vec![
                    Node::new("type").content(&[DJB_TYPE][..]),
                    Node::new("identity").content(&device.identity_key.public()[..]),
                    key_node(&key),
                    key_node(&device.signed_prekey),
                    device_identity(&device),
                ])),
                Err(error) => log::error!("no prekey for a retry receipt: {error}"),
            }
        }
        let mut receipt = base_receipt(&ask.node, &info.id).attr("type", "retry");
        if info.kind == "peer_msg" && info.source.is_from_me {
            receipt.attrs.set("category", "peer");
        }
        self.send_node(&receipt.content(content))
    }

    /// Asks the own phone for its copy, if the configuration says so. `delayed` gives the sender
    /// time to send it again first.
    pub(super) fn request_from_phone(self: &Arc<Self>, info: &MessageInfo, delayed: bool) {
        if !self.config.rerequest_from_phone || !lock(&self.message.wanted).insert(info.id.clone()) {
            return;
        }
        let due = Instant::now() + if delayed { PHONE_DELAY } else { Duration::ZERO };
        let item = (info.clone(), due);
        let queued = self.message.phone_requests.push(
            self,
            item,
            |c| &c.message.phone_requests,
            |client, (info, due)| {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if !lock(&client.message.wanted).remove(&info.id) {
                    return;
                }
                let request = client.build_unavailable_request(&info.source.chat, Some(&info.source.sender), &info.id);
                if let Err(error) = client.send_peer_message(&request) {
                    log::warn!("failed to ask the phone for message {}: {error}", info.id);
                }
                std::thread::sleep(PHONE_PAUSE);
            },
        );
        if !queued {
            lock(&self.message.wanted).remove(&info.id);
        }
    }

    /// The message came after all.
    pub(super) fn cancel_phone_request(&self, id: &str) {
        if self.config.rerequest_from_phone {
            lock(&self.message.wanted).remove(id);
        }
    }
}
