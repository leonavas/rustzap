// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `message.go` (MPL-2.0).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::events::{DecryptFailMode, Event, UnavailableKind, Undecryptable};
use super::secret::{Sealed, UseCase, bot_key, secret_key};
use super::send::identity_policy;
use super::{Error, kind, padding};
use crate::binary::{Jid, Node, Server};
use crate::client::nack;
use crate::crypto::sha256;
use crate::net::lock;
use crate::proto::decode;
use crate::proto::e2e::{Message, MessageSecretMessage};
use crate::signal::{self, Address};
use crate::store::{Db, Device, MessageSecret, StoreError, now};
use crate::types::{BotEditType, MessageInfo};
use crate::{Client, Result};

const CLEAN_EVERY: i64 = 12 * 60 * 60;
const META_AI_SIDE_CHAT: &str = "2942131436135992";

/// One decrypted `<enc>`. `message` is `None` when the plaintext is not valid.
struct Part {
    plaintext: Vec<u8>,
    message: Option<Message>,
    retry_count: u32,
    hash: Option<[u8; 32]>,
}

#[derive(Default)]
struct Opened {
    parts: Vec<Part>,
    /// What stopped the decryption, and the position of its `<enc>`.
    failure: Option<(crate::Error, usize)>,
    found_direct: bool,
    new_identity: Option<Jid>,
    /// The address of the sender's session.
    from: String,
}

pub fn handle_message(client: &Arc<Client>, node: Node) {
    let mut info = match client.parse_info(&node) {
        Ok(info) => info,
        Err(error) => {
            log::warn!("invalid message node: {error}");
            return client.send_ack(&node, Some(nack::PARSING));
        }
    };
    if info.source.sender.server == Server::Newsletter {
        log::debug!("ignored a newsletter message");
        return client.send_ack(&node, None);
    }
    let encs: Vec<&Node> = node.children_by_tag("enc").collect();
    if encs.is_empty() {
        return match node.child("unavailable") {
            Some(unavailable) => handle_unavailable(client, &node, unavailable, info),
            None => {
                update_names(client, &info);
                client.send_ack(&node, Some(nack::UNRECOGNIZED_STANZA));
            }
        };
    }
    if now() - client.message.last_cleanup.load(Ordering::Relaxed) > CLEAN_EVERY
        && let Err(error) = clean_store(client)
    {
        log::warn!("failed to delete old messages: {error}");
    }
    let opened = match open_all(client, &mut info, &encs) {
        Ok(opened) => opened,
        // Without an acknowledgement the server sends it again.
        Err(error) => return log::error!("failed to save message {}: {error}", info.id),
    };
    update_names(client, &info);
    if let Some(jid) = opened.new_identity {
        client.dispatch(&Event::IdentityChange { jid, timestamp: now(), implicit: true }.into());
    }
    if !opened.parts.is_empty() && opened.found_direct {
        client.message.asks.answered(&opened.from);
    }
    if !opened.parts.is_empty() {
        client.cancel_phone_request(&info.id);
    }
    let mut invalid = false;
    for Part { plaintext, message, retry_count, hash } in opened.parts {
        invalid = message.is_none();
        if let Some(message) = message {
            if !super::protocol::handle(client, &info, &message) {
                return log::warn!("a handler refused message {}", info.id);
            }
            let mut event = kind::unwrap(info.clone(), message, plaintext);
            event.retry_count = retry_count;
            if !client.dispatch(&Event::Message(Box::new(event)).into()) {
                return log::warn!("a handler refused message {}", info.id);
            }
        }
        lock(&client.message.delivered).extend(hash);
    }
    if let Some((error, position)) = opened.failure {
        return handle_failure(client, &node, info, &error, encs[position], opened.found_direct, &opened.from);
    }
    if invalid {
        client.send_ack(&node, Some(nack::INVALID_PROTOBUF));
    } else {
        client.send_delivery_receipt(&info, &node);
    }
}

fn update_names(client: &Arc<Client>, info: &MessageInfo) {
    let source = &info.source;
    let business = info.verified_name.as_ref().and_then(|name| name.details.verified_name.as_deref());
    if let Some(name) = business.filter(|name| !name.is_empty())
        && let Err(error) = client.update_business_name(&source.sender, source.sender_alt.as_ref(), name)
    {
        log::warn!("failed to save a business name: {error}");
    }
    if !matches!(&*info.push_name, "" | "-")
        && let Err(error) =
            client.update_push_name(&source.sender, source.sender_alt.as_ref(), Some(info), &info.push_name)
    {
        log::warn!("failed to save a push name: {error}");
    }
}

fn handle_unavailable(client: &Arc<Client>, node: &Node, child: &Node, info: MessageInfo) {
    update_names(client, &info);
    let unavailable = match child.attrs.text("type") {
        Some("view_once") => UnavailableKind::ViewOnce,
        Some("sender_drop") => UnavailableKind::SenderDrop,
        _ => UnavailableKind::Unknown,
    };
    log::info!("message {} is not available here: {unavailable:?}", info.id);
    let event = Undecryptable { info: info.clone(), unavailable, fail_mode: DecryptFailMode::Show };
    if !client.dispatch(&Event::Undecryptable(Box::new(event)).into()) {
        return;
    }
    if unavailable == UnavailableKind::Unknown {
        client.request_from_phone(&info, false);
    }
    client.send_ack(node, None);
}

fn handle_failure(
    client: &Arc<Client>,
    node: &Node,
    info: MessageInfo,
    error: &crate::Error,
    enc: &Node,
    found_direct: bool,
    from: &str,
) {
    let kind = enc.attrs.text("type").unwrap_or_default();
    let is_bot_reply = kind == "msmsg";
    if is_bot_reply && info.source.chat.server == Server::Bot && info.source.chat.user == META_AI_SIDE_CHAT {
        return client.send_ack(node, Some(nack::MISSING_MESSAGE_SECRET));
    }
    log::warn!("failed to decrypt message {} ({kind}): {error}", info.id);
    let no_key = matches!(error, crate::Error::Signal(signal::Error::NoSenderKey));
    let is_unavailable = kind == "skmsg" && !found_direct && no_key;
    let hides =
        |node: &Node| node.attrs.text("decrypt-fail").filter(|text| !text.is_empty()).map(|text| text == "hide");
    let hidden = hides(enc).or_else(|| hides(node.child("meta")?)).unwrap_or(false);
    let event = Undecryptable {
        info: info.clone(),
        unavailable: if is_unavailable { UnavailableKind::Unknown } else { UnavailableKind::No },
        fail_mode: if hidden { DecryptFailMode::Hide } else { DecryptFailMode::Show },
    };
    if !client.dispatch(&Event::Undecryptable(Box::new(event)).into()) {
        return;
    }
    if is_bot_reply {
        return client.send_ack(node, Some(nack::MISSING_MESSAGE_SECRET));
    }
    if let Err(error) = client.ask_again(node, info, from, is_unavailable) {
        log::error!("failed to ask for a message again: {error}");
    }
}

/// The address with which this user's sessions are stored: the hidden id when it is known. Moves
/// older sessions to it. Run it in a transaction.
pub fn encryption_jid(db: Db<'_>, device: &Device, jid: &Jid) -> Result<Jid, StoreError> {
    if jid.server != Server::User || jid.is_bot() {
        return Ok(jid.clone());
    }
    let is_own = device.jid.as_ref().is_some_and(|own| own.user == jid.user);
    let lid = match &device.lid {
        Some(lid) if is_own => Some(lid.with_device(jid.device)),
        _ => db.lid_for_pn(jid)?,
    };
    if let Some(lid) = &lid {
        db.migrate_to_lid(jid, lid)?;
    }
    Ok(lid.unwrap_or_else(|| jid.clone()))
}

fn save_mapping(db: Db<'_>, info: &MessageInfo) -> Result<(), StoreError> {
    let source = &info.source;
    let (one, other) = match (&source.sender_alt, &source.recipient_alt) {
        (Some(alt), _) => (alt, &source.sender),
        (None, Some(alt)) => (alt, &source.chat),
        (None, None) => return Ok(()),
    };
    match (&one.server, &other.server) {
        (Server::Lid, Server::User) => db.put_lid_mapping(one, other),
        (Server::User, Server::Lid) => db.put_lid_mapping(other, one),
        _ => Ok(()),
    }
}

/// Decrypts every `<enc>`. One transaction has the ratchets, the plaintexts and what must not be
/// lost with them, so a crash at any time neither loses nor reuses a key.
fn open_all(client: &Client, info: &mut MessageInfo, encs: &[&Node]) -> Result<Opened, StoreError> {
    let device = client.store.device();
    let delivered = std::mem::take(&mut *lock(&client.message.delivered));
    let opened = client.store.transaction(|db| {
        for hash in &delivered {
            db.clear_decrypted_plaintext(hash)?;
        }
        save_mapping(db, info)?;
        let from = match &info.source.sender_alt {
            Some(lid) if lid.server == Server::Lid && info.source.sender.server == Server::User => {
                db.migrate_to_lid(&info.source.sender, lid)?;
                lid.clone()
            }
            _ => encryption_jid(db, &device, &info.source.sender)?,
        };
        if from != info.source.sender {
            info.source.sender_alt = Some(from.clone());
        }
        let mut opened = Opened { from: Address::from(&from).as_str().to_owned(), ..Opened::default() };
        for (position, enc) in encs.iter().enumerate() {
            let cipher = Cipher { db, device: &device, info, from: &from };
            match cipher.open(enc, &mut opened) {
                Ok(Some(part)) => opened.parts.push(part),
                Ok(None) => {}
                Err(crate::Error::Store(error)) => return Err(error),
                // An unknown message from before the sender key that we have still has to come again.
                Err(crate::Error::Signal(signal::Error::DuplicateMessage))
                    if enc.attrs.text("type") != Some("skmsg") =>
                {
                    log::warn!("ignored message {} with an old counter", info.id);
                }
                Err(error) => {
                    opened.failure = Some((error, position));
                    break;
                }
            }
        }
        Ok(opened)
    });
    if opened.is_err() {
        lock(&client.message.delivered).extend(delivered);
    }
    opened
}

struct Cipher<'a> {
    db: Db<'a>,
    device: &'a Device,
    info: &'a MessageInfo,
    from: &'a Jid,
}

impl Cipher<'_> {
    /// `None` for what must be skipped: already processed, or of an unknown kind.
    fn open(&self, enc: &Node, opened: &mut Opened) -> Result<Option<Part>> {
        let Some(kind) = enc.attrs.text("type") else { return Ok(None) };
        let content = enc.bytes().ok_or(crate::Error::MissingElement("ciphertext"));
        let version = enc.attrs.text("v").and_then(|v| v.parse().ok()).unwrap_or(0);
        let from = self.from.to_string();
        let mut hash = None;
        let mut fresh = true;
        let plaintext = match kind {
            "pkmsg" | "msg" => {
                opened.found_direct = true;
                let content = content?;
                let is_first = kind == "pkmsg";
                let known = hash.insert(buffer_hash(content, &[if is_first { "prekey" } else { "normal" }, &from]));
                self.buffered(known, &mut fresh, || match is_first {
                    true => self.open_first(content, enc.attrs.text("state") == Some("false"), opened),
                    false => signal::decrypt_message(self.db, self.device.into(), &self.from.into(), content),
                })?
            }
            "skmsg" if self.info.source.is_group => {
                let (content, chat) = (content?, &self.info.source.chat);
                let known = hash.insert(buffer_hash(content, &["senderkey", &chat.to_string(), &from]));
                self.buffered(known, &mut fresh, || signal::group_decrypt(self.db, chat, &self.from.into(), content))?
            }
            "msmsg" if self.info.source.sender.is_bot() => Some(self.open_bot_reply(content?)?),
            _ => {
                log::warn!("ignored an unknown kind of ciphertext in message {}", self.info.id);
                None
            }
        };
        let Some(mut plaintext) = plaintext else { return Ok(None) };
        if hash.is_some() {
            padding::unpad(&mut plaintext, version)?;
        }
        if version != 2 {
            log::warn!("ignored version {version} of a message payload in {}", self.info.id);
            return Ok(None);
        }
        let message: Option<Message> = match decode(&plaintext) {
            Ok(message) => Some(message),
            Err(error) => {
                log::warn!("invalid content in message {}: {error}", self.info.id);
                None
            }
        };
        if let Some(message) = message.as_ref().filter(|_| fresh) {
            self.keep(message)?;
        }
        let retry_count = enc.attrs.text("count").and_then(|count| count.parse().ok()).unwrap_or(0);
        Ok(Some(Part { plaintext, message, retry_count, hash }))
    }

    /// Reuses the plaintext when the message came before but was not delivered to the app.
    fn buffered(
        &self,
        hash: &[u8; 32],
        fresh: &mut bool,
        decrypt: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(known) = self.db.decrypted(hash)? {
            *fresh = false;
            if known.plaintext.is_none() {
                log::debug!("message {} was already processed", self.info.id);
            }
            return Ok(known.plaintext);
        }
        let plaintext = decrypt()?;
        self.db.put_decrypted(hash, &plaintext, self.info.timestamp)?;
        Ok(Some(plaintext))
    }

    fn open_first(&self, content: &[u8], is_stateless: bool, opened: &mut Opened) -> Result<Vec<u8>> {
        let from = Address::from(self.from);
        let policy = identity_policy(self.db, self.device, self.from)?;
        let session = if is_stateless { self.db.session(from.as_str())? } else { None };
        let (plaintext, is_new) =
            signal::decrypt_prekey_message(self.db, self.device.into(), &from, content, policy)?;
        if is_stateless {
            match session {
                Some(session) => self.db.put_session(from.as_str(), &session)?,
                None => self.db.delete_session(from.as_str())?,
            }
        }
        if is_new {
            opened.new_identity = Some(self.from.clone());
        }
        Ok(plaintext)
    }

    fn open_bot_reply(&self, content: &[u8]) -> Result<Vec<u8>> {
        let (info, sender) = (self.info, &self.info.source.sender);
        let own = if sender.server == Server::Bot { &self.device.lid } else { &self.device.jid };
        let meta = info.meta.as_deref();
        let asker = meta.and_then(|meta| meta.target_sender.as_ref()).or(own.as_ref());
        let asker = asker.ok_or(crate::Error::NotLoggedIn)?;
        let question = meta.map(|meta| &*meta.target_id).unwrap_or_default();
        let (secret, _) = self.db.message_secret(&info.source.chat, asker, question)?.ok_or(Error::SecretNotFound)?;
        let sealed: MessageSecretMessage = decode(content)?;
        let sealed = Sealed { payload: sealed.enc_payload.as_ref(), iv: sealed.enc_iv.as_ref() };
        let secret = bot_key(&secret);
        let open = |id: &str| sealed.open(&secret_key(UseCase::BotReply, sender, id, asker, &secret));
        let edits = info.bot.as_ref().filter(|bot| {
            matches!(bot.edit_type, Some(BotEditType::Inner | BotEditType::Last)) && !bot.edit_target_id.is_empty()
        });
        let edited = edits.and_then(|bot| open(&bot.edit_target_id).ok());
        Ok(match edited {
            Some(plaintext) => plaintext,
            None => open(&info.id)?,
        })
    }

    /// The parts of a message that later messages need.
    fn keep(&self, message: &Message) -> Result<()> {
        let source = &self.info.source;
        let inner = message.device_sent_message.as_ref().and_then(|sent| sent.message.as_deref()).unwrap_or(message);
        let secret = message.message_context_info.as_ref().and_then(|context| context.message_secret.as_ref());
        if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
            let root = inner.root_secret_distribute_message.as_ref().and_then(|root| root.chat_jid.as_deref());
            let chat = match root.filter(|chat| source.is_from_me && !chat.is_empty()) {
                Some(chat) => chat.parse::<Jid>().ok(),
                None => Some(source.chat.clone()),
            };
            if let Some(chat) = chat {
                self.db.put_message_secret(&MessageSecret {
                    chat,
                    sender: source.sender.clone(),
                    id: self.info.id.clone(),
                    secret: secret.clone(),
                })?;
            }
        }
        let Some(keys) = &inner.sender_key_distribution_message else { return Ok(()) };
        if !source.is_group {
            log::warn!("ignored a sender key outside a group");
            return Ok(());
        }
        let keys = keys.axolotl_sender_key_distribution_message.as_deref().unwrap_or_default();
        match signal::process_sender_key_distribution(self.db, &source.chat, &self.from.into(), keys) {
            Err(crate::Error::Store(error)) => Err(error.into()),
            Err(error) => {
                log::warn!("invalid sender key in message {}: {error}", self.info.id);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }
}

fn buffer_hash(ciphertext: &[u8], parts: &[&str]) -> [u8; 32] {
    let mut data = vec![ciphertext];
    for part in parts {
        data.extend([&[0][..], part.as_bytes()]);
    }
    data.push(&[0, 0]);
    sha256(&data)
}

fn clear_delivered(client: &Client, more: impl FnOnce(Db<'_>) -> Result<(), StoreError>) -> Result<(), StoreError> {
    let delivered = std::mem::take(&mut *lock(&client.message.delivered));
    client.store.transaction(|db| {
        delivered.iter().try_for_each(|hash| db.clear_decrypted_plaintext(hash))?;
        more(db)
    })
}

pub fn clean_store(client: &Client) -> Result<(), StoreError> {
    client.message.last_cleanup.store(now(), Ordering::Relaxed);
    clear_delivered(client, |db| {
        db.delete_old_decrypted()?;
        db.delete_old_sent()?;
        db.delete_privacy_tokens_before(super::tokens::cutoff())?;
        Ok(())
    })
}

/// No later message will clear the last plaintexts.
pub fn disconnected(client: &Arc<Client>) {
    client.message.asks.clear();
    if !lock(&client.message.delivered).is_empty()
        && let Err(error) = clear_delivered(client, |_| Ok(()))
    {
        log::warn!("failed to clear delivered messages: {error}");
    }
}
