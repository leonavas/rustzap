// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `send.go` (MPL-2.0).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64_NOPAD;

use super::Error;
use super::events::Event;
use super::receive::encryption_jid;
use super::{kind, padding, reporting};
use crate::binary::{Jid, Node, Server};
use crate::client::Query;
use crate::crypto::{random, sha256};
use crate::net::lock;
use crate::proto::ai_common::BotMetadata;
use crate::proto::e2e::{
    DeviceSentMessage, Message, MessageContextInfo, PeerDataOperationRequestType, ProtocolMessageType,
    SenderKeyDistributionMessage,
};
use crate::proto::encode;
use crate::signal::{self, Address, Ciphertext, NewIdentity, PreKeyBundle};
use crate::store::{Db, Device, MessageSecret, StoreError, now};
use crate::types::{AddressingMode, EditAttribute};
use crate::{Client, Result};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(75);
const BOT_PERSONA: &str = "867051314767696$760019659443059";
/// The Muse bot, which needs another encryption that is not ported.
const MUSE: &str = "1807055946647697";

#[derive(Debug, Clone)]
pub struct SendOptions {
    /// `None` makes a new id. Give one to show the message before it is sent.
    pub id: Option<String>,
    /// How long to wait for the server's acknowledgement.
    pub timeout: Duration,
    /// The message, and its sender, whose comment thread this one is in.
    pub thread: Option<(String, Option<Jid>)>,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self { id: None, timeout: ANSWER_TIMEOUT, thread: None }
    }
}

#[derive(Debug, Clone)]
pub struct Sent {
    pub id: String,
    /// Of the server.
    pub timestamp: i64,
    /// The own address that the chat sees.
    pub sender: Jid,
    /// The hidden id of the recipient, when a phone number was given.
    pub chat: Jid,
}

/// Hash of a device list; the server has the same one when both agree on the devices.
pub fn participant_hash(devices: &[Jid]) -> String {
    let mut names: Vec<String> = devices.iter().map(Jid::ad_string).collect();
    names.sort_unstable();
    format!("2:{}", BASE64_NOPAD.encode(&sha256(&[names.concat().as_bytes()])[..6]))
}

pub(super) fn device_identity(device: &Device) -> Node {
    Node::new("device-identity").content(encode(&device.account))
}

/// The own sender key of a group, as a message for each device.
pub(super) fn sender_key_message(db: Db<'_>, group: &Jid, own: &Jid) -> Result<Message> {
    let keys = signal::create_sender_key_distribution(db, group, &own.into())?;
    Ok(Message {
        sender_key_distribution_message: Some(Box::new(SenderKeyDistributionMessage {
            group_id: Some(group.to_string()),
            axolotl_sender_key_distribution_message: Some(keys),
            ..Default::default()
        })),
        ..Default::default()
    })
}

pub(super) struct Encrypted {
    /// `<enc>`.
    pub node: Node,
    /// The device identity must go along.
    pub is_first: bool,
    pub new_identity: bool,
}

/// What to do with a new identity key of `from`, the address of its session. The own phone cannot get
/// one while this device is linked: it would unlink it. So another key there is not the phone.
/// whatsmeow takes any key. When no key is stored, the one that signed this device is the phone's.
pub(super) fn identity_policy(db: Db<'_>, device: &Device, from: &Jid) -> Result<NewIdentity, StoreError> {
    if from.device != 0 || !is_own(device, from) {
        return Ok(NewIdentity::Accept);
    }
    let address = Address::from(from);
    let signer = device.account.account_signature_key.as_deref().and_then(|key| key.try_into().ok());
    if let Some(signer) = signer
        && db.identity(address.as_str())?.is_none()
    {
        db.put_identity(address.as_str(), signer)?;
    }
    Ok(NewIdentity::Refuse)
}

/// `bundle` starts a new session. Run it in a transaction.
pub(super) fn encrypt_for(
    db: Db<'_>,
    device: &Device,
    to: &Jid,
    bundle: Option<&PreKeyBundle>,
    plaintext: &[u8],
) -> Result<Encrypted> {
    let address = Address::from(to);
    let new_identity = match bundle {
        Some(bundle) => {
            let policy = identity_policy(db, device, to)?;
            signal::process_prekey_bundle(db, device.into(), &address, bundle, policy)?
        }
        None => false,
    };
    let mut padded = Vec::with_capacity(plaintext.len() + 16);
    padded.extend_from_slice(plaintext);
    padding::pad(&mut padded, random::<1>()[0]);
    let (kind, data, is_first) = match signal::encrypt(db, device.into(), &address, &padded)? {
        Ciphertext::PreKey(data) => ("pkmsg", data, true),
        Ciphertext::Message(data) => ("msg", data, false),
    };
    let node = Node::new("enc").attr("v", "2").attr("type", kind).content(data);
    Ok(Encrypted { node, is_first, new_identity })
}

pub(super) fn is_own(device: &Device, jid: &Jid) -> bool {
    [&device.jid, &device.lid].into_iter().flatten().any(|own| own.user == jid.user)
}

/// What goes to the devices of one message.
struct Fanout<'a> {
    devices: &'a [Jid],
    plaintext: &'a [u8],
    /// Replaces `plaintext` for the own devices.
    for_own: Option<&'a [u8]>,
    attrs: &'a [(&'static str, &'static str)],
}

#[derive(Default)]
struct Encryptions {
    /// `<to>` per device.
    nodes: Vec<Node>,
    has_first: bool,
    /// Some device is not of this account.
    reached_other: bool,
    new_identities: Vec<Jid>,
}

fn encrypt_all(
    db: Db<'_>,
    device: &Device,
    fanout: &Fanout<'_>,
    bundles: &HashMap<Jid, PreKeyBundle>,
) -> Result<Encryptions> {
    let mut done = Encryptions { nodes: Vec::with_capacity(fanout.devices.len()), ..Default::default() };
    for jid in fanout.devices {
        let is_own = is_own(device, jid);
        let plaintext = fanout.for_own.filter(|_| is_own).unwrap_or(fanout.plaintext);
        let to = encryption_jid(db, device, jid)?;
        match encrypt_for(db, device, &to, bundles.get(jid), plaintext) {
            Ok(Encrypted { mut node, is_first, new_identity }) => {
                for (key, value) in fanout.attrs {
                    node.attrs.set(*key, *value);
                }
                done.nodes.push(Node::new("to").attr("jid", jid).content(node));
                done.has_first |= is_first;
                done.reached_other |= !is_own;
                if new_identity {
                    done.new_identities.push(to);
                }
            }
            Err(error @ crate::Error::Store(_)) => return Err(error),
            Err(error) => log::warn!("failed to encrypt a message for a device: {error}"),
        }
    }
    Ok(done)
}

impl Client {
    /// Sends and waits until the server has the message. `to` is a user or a group, without device.
    /// Do not call it from an event handler: it blocks all other events.
    pub fn send_message(self: &Arc<Self>, to: &Jid, message: &Message, options: SendOptions) -> Result<Sent> {
        if to.device > 0 {
            return Err(Error::RecipientHasDevice.into());
        }
        let device = self.store.device();
        let own_pn = device.jid.as_ref().ok_or(crate::Error::NotLoggedIn)?;
        let own_lid = device.lid.as_ref().ok_or(crate::Error::NotLoggedIn)?;
        let id = options.id.unwrap_or_else(|| self.generate_message_id());
        let mut node = Node::new("message").attr("id", id.clone());
        let (mut own, mut to) = (own_lid, to.clone());
        let mut members = None;
        match to.server {
            Server::Group => {
                let group = self.group_members(&to)?;
                match group.addressing_mode {
                    AddressingMode::Lid => node.attrs.set("addressing_mode", AddressingMode::Lid),
                    _ if group.announcement_only && options.thread.is_some() => {
                        node.attrs.set("addressing_mode", AddressingMode::Pn);
                    }
                    _ => own = own_pn,
                }
                members = Some(group);
            }
            Server::Lid => {
                if let Some(pn) = self.store.with(|db| db.pn_for_lid(&to))? {
                    node.attrs.set("peer_recipient_pn", pn);
                }
            }
            Server::Bot if to.user == MUSE => return Err(Error::UnknownServer.into()),
            Server::Bot => {}
            Server::User => {
                let lid = self.find_lid(&to)?;
                node.attrs.set("peer_recipient_pn", std::mem::replace(&mut to, lid));
            }
            Server::Broadcast => return Err(Error::BroadcastListUnsupported.into()),
            _ => return Err(Error::UnknownServer.into()),
        }
        node.attrs.set("to", &to);

        let has_token = self.config.reporting_tokens && reporting::is_reportable(message);
        let mut changed;
        let message = if to.is_bot() || has_token {
            changed = message.clone();
            let context = changed.message_context_info.get_or_insert_with(Box::<MessageContextInfo>::default);
            context.message_secret.get_or_insert_with(|| random::<32>().to_vec());
            if to.is_bot() {
                context.bot_metadata.get_or_insert_with(|| {
                    Box::new(BotMetadata { persona_id: Some(BOT_PERSONA.to_owned()), ..Default::default() })
                });
            }
            &changed
        } else {
            message
        };
        let plaintext = encode(message);
        let for_own = members.is_none().then(|| {
            encode(&Message {
                device_sent_message: Some(Box::new(DeviceSentMessage {
                    destination_jid: Some(to.to_string()),
                    message: Some(Box::new(message.clone())),
                    ..Default::default()
                })),
                message_context_info: message.message_context_info.clone(),
                ..Default::default()
            })
        });

        // One at a time: two messages to the same new device would each start a session.
        let _turn = lock(&self.message.sending);
        let mut devices = match &members {
            Some(group) => self.user_devices(&group.members)?,
            None => self.user_devices(&[to.clone(), own.to_non_ad()])?,
        };
        if members.is_some() {
            devices.retain(|jid| !matches!(jid.server, Server::Hosted | Server::HostedLid));
        }
        let hash = participant_hash(&devices);
        devices.retain(|jid| jid != own_pn && jid != own_lid);
        let bundles = self.fetch_missing(&device, &devices)?;

        let (kind, media, edit) =
            (kind::stanza_type(message), kind::media_type(message), kind::edit_attribute(message));
        node.attrs.set("type", kind);
        let mut attrs = Vec::new();
        if edit != EditAttribute::None || kind == "reaction" || message.poll_update_message.is_some() {
            attrs.push(("decrypt-fail", "hide"));
        }
        if edit != EditAttribute::None {
            node.attrs.set("edit", edit);
        }
        if let Some(media) = media.filter(|_| members.is_none()) {
            attrs.push(("mediatype", media));
        }
        let secret = message.message_context_info.as_ref().and_then(|context| context.message_secret.as_ref());
        let (encrypted, group_message) = self.store.transaction(|db| {
            db.put_sent(&to, &id, &plaintext)?;
            if let Some(secret) = secret {
                db.put_message_secret(&MessageSecret {
                    chat: to.clone(),
                    sender: own.clone(),
                    id: id.clone(),
                    secret: secret.clone(),
                })?;
            }
            let fanout = |plaintext, for_own| Fanout { devices: &devices, plaintext, for_own, attrs: &attrs };
            if members.is_none() {
                let encrypted = encrypt_all(db, &device, &fanout(&plaintext, for_own.as_deref()), &bundles)?;
                if !encrypted.reached_other && devices.iter().any(|jid| !is_own(&device, jid)) {
                    return Err(signal::Error::NoSession.into());
                }
                return Ok::<_, crate::Error>((encrypted, None));
            }
            let keys = encode(&sender_key_message(db, &to, own_lid)?);
            let mut padded = plaintext.clone();
            padding::pad(&mut padded, random::<1>()[0]);
            let group_message = signal::group_encrypt(db, &to, &own_lid.into(), &padded)?;
            Ok((encrypt_all(db, &device, &fanout(&keys, None), &bundles)?, Some(group_message)))
        })?;
        if !encrypted.new_identities.is_empty() {
            // Not here: a handler that sends a message would wait for this one forever.
            self.spawn("wa-identity", |client| {
                for jid in encrypted.new_identities {
                    client.dispatch(&Event::IdentityChange { jid, timestamp: now(), implicit: true }.into());
                }
            });
        }

        let mut content = vec![Node::new("participants").content(encrypted.nodes)];
        if encrypted.has_first {
            content.push(device_identity(&device));
        }
        if let Some((thread, sender)) = options.thread {
            content.push(Node::new("meta").attr("thread_msg_id", thread).attr_opt("thread_msg_sender_jid", sender));
        }
        content.extend(kind::extra_nodes(message));
        if let Some(data) = group_message {
            node.attrs.set("phash", hash.clone());
            let enc = Node::new("enc").attr("v", "2").attr("type", "skmsg").attr_opt("mediatype", media);
            content.push(enc.content(data));
        }
        if let Some(secret) = secret.filter(|_| has_token) {
            content.push(reporting::node(&plaintext, secret, own, &to, &id)?);
        }
        if members.is_none() {
            content.extend(self.token_node(&to)?);
        }
        let answer = self.request(&node.content(content), &id, options.timeout, true)?;
        let timestamp = self.check_answer(&answer, &to, &hash)?;
        if members.is_none()
            && let Err(error) = self.renew_issued_token(&to)
        {
            log::warn!("failed to renew a privacy token: {error}");
        }
        Ok(Sent { id, timestamp, sender: own.clone(), chat: to })
    }

    /// The timestamp in the acknowledgement of a message.
    fn check_answer(&self, answer: &Node, to: &Jid, hash: &str) -> Result<i64> {
        let mut attrs = answer.attrs.reader();
        let (timestamp, error) = (attrs.opt_int("t"), attrs.opt_int("error"));
        let known = attrs.opt_text("phash").filter(|known| !known.is_empty());
        if known.is_some_and(|known| known != hash) {
            log::warn!("the server has another device list; some devices may not get the message");
            let forgotten = match to.server {
                Server::Group => self.forget_group(to),
                _ => self.forget_devices(std::slice::from_ref(to)),
            };
            if let Err(error) = forgotten {
                log::warn!("failed to forget a device list: {error}");
            }
        }
        match error {
            Some(code) if code != 0 => Err(Error::Rejected(code.try_into().unwrap_or(u16::MAX)).into()),
            _ => Ok(timestamp.unwrap_or_else(|| self.server_time())),
        }
    }

    fn find_lid(&self, pn: &Jid) -> Result<Jid> {
        if let Some(lid) = self.store.with(|db| db.lid_for_pn(pn))? {
            return Ok(lid);
        }
        let query = vec![
            Node::new("query").content(Node::new("lid")),
            Node::new("list").content(Node::new("user").attr("jid", pn)),
        ];
        let usync = Node::new("usync")
            .attr("sid", self.generate_request_id())
            .attr("mode", "query")
            .attr("last", "true")
            .attr("index", "0")
            .attr("context", "background")
            .content(query);
        let answer = self.send_iq(Query::get("usync", Jid::server_jid()).content(usync))?;
        let mut users = answer.find(&["usync", "list"]).into_iter().flat_map(|list| list.children_by_tag("user"));
        let lid = users
            .find(|user| user.attrs.jid("jid").is_some_and(|jid| jid.user == pn.user))
            .and_then(|user| user.child("lid")?.attrs.jid("val"))
            .filter(|lid| lid.server == Server::Lid && !lid.user.is_empty())
            .ok_or(Error::RecipientNotOnWhatsApp)?
            .to_non_ad();
        self.store.transaction(|db| db.put_lid_mapping(&lid, pn))?;
        Ok(lid)
    }

    /// Keys for the devices with no session.
    fn fetch_missing(&self, device: &Device, devices: &[Jid]) -> Result<HashMap<Jid, PreKeyBundle>> {
        let missing = self.store.transaction(|db| {
            let mut missing = Vec::new();
            for jid in devices {
                if !db.has_session(Address::from(&encryption_jid(db, device, jid)?).as_str())? {
                    missing.push(jid.clone());
                }
            }
            Ok::<_, StoreError>(missing)
        })?;
        self.fetch_prekeys(&missing)
    }

    /// Sends to the own phone (`category="peer"`): app state key and recovery requests, history
    /// requests. Gives the message id. `appstate` and `media` call it.
    pub fn send_peer_message(&self, message: &Message) -> Result<String> {
        let device = self.store.device();
        let to = device.jid.as_ref().ok_or(crate::Error::NotLoggedIn)?.to_non_ad();
        let id = self.generate_message_id();
        let mut node =
            Node::new("message").attr("id", id.clone()).attr("type", "text").attr("category", "peer").attr("to", &to);
        let protocol = message.protocol_message.as_deref();
        let operation = protocol.and_then(|protocol| protocol.peer_data_operation_request_message.as_ref());
        if protocol.is_some_and(|protocol| protocol.type_ == Some(ProtocolMessageType::APP_STATE_SYNC_KEY_REQUEST)) {
            node.attrs.set("push_priority", "high");
        } else if operation.and_then(|operation| operation.peer_data_operation_request_type)
            == Some(PeerDataOperationRequestType::HISTORY_SYNC_ON_DEMAND)
        {
            node.attrs.set("push_priority", "high_force");
            node.attrs.set("privacy_sensitive", "1");
        }
        let _turn = lock(&self.message.sending);
        let bundles = self.fetch_missing(&device, std::slice::from_ref(&to))?;
        let encrypted = self.store.transaction(|db| {
            let address = encryption_jid(db, &device, &to)?;
            encrypt_for(db, &device, &address, bundles.get(&to), &encode(message))
        })?;
        let mut content = vec![Node::new("meta").attr("appdata", "default"), encrypted.node];
        if encrypted.is_first {
            content.push(device_identity(&device));
        }
        let answer = self.request(&node.content(content), &id, ANSWER_TIMEOUT, true)?;
        match answer.attrs.reader().opt_int("error") {
            Some(code) if code != 0 => Err(Error::Rejected(code.try_into().unwrap_or(u16::MAX)).into()),
            _ => Ok(id),
        }
    }
}
