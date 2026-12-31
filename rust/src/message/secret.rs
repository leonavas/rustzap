// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Votes, sealed edits, reactions, comments and bot messages, encrypted with the secret of another
//! message. From whatsmeow `msgsecret.go` (MPL-2.0).

use super::Error;
use super::build::now_ms;
use super::events::Message;
use crate::binary::{Jid, Server};
use crate::crypto::{CryptoError, Gcm, hkdf_sha256, random, sha256};
use crate::proto::common::MessageKey;
use crate::proto::e2e::{self, SecretEncryptedMessageSecretEncType as SecretType};
use crate::proto::{decode, encode};
use crate::types::MessageInfo;
use crate::{Client, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UseCase {
    PollVote,
    Reaction,
    Comment,
    ReportToken,
    /// No decryption for it yet: no app needs it.
    #[cfg_attr(not(test), allow(dead_code))]
    EventResponse,
    EventEdit,
    MessageEdit,
    PollEdit,
    PollAddOption,
    /// The key already comes from `bot_key`.
    BotReply,
}

impl UseCase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PollVote => "Poll Vote",
            Self::Reaction => "Enc Reaction",
            Self::Comment => "Enc Comment",
            Self::ReportToken => "Report Token",
            Self::EventResponse => "Event Response",
            Self::EventEdit => "Event Edit",
            Self::MessageEdit => "Message Edit",
            Self::PollEdit => "Poll Edit",
            Self::PollAddOption => "Poll Add Option",
            Self::BotReply => "",
        }
    }
}

pub fn bot_key(secret: &[u8]) -> [u8; 32] {
    hkdf_sha256(secret, &[], b"Bot Message")
}

/// The key, and the data that must be authenticated with it.
pub fn secret_key(
    use_case: UseCase,
    modification_sender: &Jid,
    original_id: &str,
    original_sender: &Jid,
    secret: &[u8],
) -> ([u8; 32], Vec<u8>) {
    let (original, modification) =
        (original_sender.to_non_ad().to_string(), modification_sender.to_non_ad().to_string());
    let info = [original_id, &original, &modification, use_case.as_str()].concat();
    let associated = match use_case {
        UseCase::PollVote | UseCase::EventResponse | UseCase::BotReply => {
            [original_id, "\0", &modification].concat().into_bytes()
        }
        _ => Vec::new(),
    };
    (hkdf_sha256(secret, &[], info.as_bytes()), associated)
}

/// Payload and nonce as they came from the peer.
pub struct Sealed<'a> {
    pub payload: Option<&'a Vec<u8>>,
    pub iv: Option<&'a Vec<u8>>,
}

impl Sealed<'_> {
    pub fn open(&self, (key, associated): &([u8; 32], Vec<u8>)) -> Result<Vec<u8>, CryptoError> {
        let iv = self.iv.and_then(|iv| <[u8; 12]>::try_from(&iv[..]).ok()).ok_or(CryptoError::InvalidLength)?;
        let payload = self.payload.ok_or(CryptoError::InvalidLength)?;
        Gcm::new(key).open(iv, associated, payload)
    }
}

/// Who wrote the message that `key` names, seen from the message `info` that holds the key.
fn original_sender(info: &MessageInfo, key: &MessageKey) -> Result<Jid> {
    let text = if key.from_me == Some(true) {
        return Ok(info.source.sender.clone());
    } else if info.source.chat.is_user() {
        &key.remote_jid
    } else {
        &key.participant
    };
    let jid: Jid = text.as_deref().unwrap_or_default().parse()?;
    if jid.is_user() { Ok(jid) } else { Err(crate::Error::Binary(crate::binary::BinaryError::InvalidJid)) }
}

impl Client {
    /// The secret of a stored message, for votes and sealed edits. `info` is the original message.
    pub fn message_secret(&self, info: &MessageInfo) -> Result<Vec<u8>> {
        let found = self.store.with(|db| db.message_secret(&info.source.chat, &info.source.sender, &info.id))?;
        Ok(found.ok_or(Error::SecretNotFound)?.0)
    }

    fn open_with_secret(
        &self,
        info: &MessageInfo,
        use_case: UseCase,
        sealed: &Sealed<'_>,
        key: Option<&MessageKey>,
    ) -> Result<Vec<u8>> {
        let key = key.ok_or(Error::SecretNotFound)?;
        let id = key.id.as_deref().unwrap_or_default();
        let author = original_sender(info, key)?;
        let (secret, stored_author) =
            self.store.with(|db| db.message_secret(&info.source.chat, &author, id))?.ok_or(Error::SecretNotFound)?;
        let open = |author: &Jid| sealed.open(&secret_key(use_case, &info.source.sender, id, author, &secret));
        // The key can name the phone number while the sealing used the hidden id, or the reverse.
        match open(&author) {
            Err(CryptoError::Authentication) if author.to_non_ad() != stored_author => Ok(open(&stored_author)?),
            opened => Ok(opened?),
        }
    }

    /// The vote has the SHA-256 of each chosen option (`hash_poll_options`).
    pub fn decrypt_poll_vote(&self, message: &Message) -> Result<e2e::PollVoteMessage> {
        let update = message.message.poll_update_message.as_ref().ok_or(Error::WrongMessageKind)?;
        let vote = update.vote.as_ref().ok_or(Error::WrongMessageKind)?;
        let sealed = Sealed { payload: vote.enc_payload.as_ref(), iv: vote.enc_iv.as_ref() };
        let key = update.poll_creation_message_key.as_deref();
        Ok(decode(&self.open_with_secret(&message.info, UseCase::PollVote, &sealed, key)?)?)
    }

    pub fn decrypt_reaction(&self, message: &Message) -> Result<e2e::ReactionMessage> {
        let sealed_message = message.message.enc_reaction_message.as_ref().ok_or(Error::WrongMessageKind)?;
        let sealed = Sealed { payload: sealed_message.enc_payload.as_ref(), iv: sealed_message.enc_iv.as_ref() };
        let key = sealed_message.target_message_key.as_deref();
        Ok(decode(&self.open_with_secret(&message.info, UseCase::Reaction, &sealed, key)?)?)
    }

    pub fn decrypt_comment(&self, message: &Message) -> Result<e2e::Message> {
        let sealed_message = message.message.enc_comment_message.as_ref().ok_or(Error::WrongMessageKind)?;
        let sealed = Sealed { payload: sealed_message.enc_payload.as_ref(), iv: sealed_message.enc_iv.as_ref() };
        let key = sealed_message.target_message_key.as_deref();
        Ok(decode(&self.open_with_secret(&message.info, UseCase::Comment, &sealed, key)?)?)
    }

    /// Edits of messages, events and polls that come as `secret_encrypted_message`.
    ///
    /// The secret of a message is known to everyone who got it, so to open the edit proves who sent it,
    /// and not that they may change the target. The caller must check, before it applies the edit:
    /// - that `target_message_key` names a message of the chat of `message`, by its stored row and not by
    ///   what the key says of itself;
    /// - that the sender of `message` is the stored author of that target (an added poll option may come
    ///   from any member, when the poll allows it);
    /// - that the key inside the opened message, if there is one, names the same target.
    pub fn decrypt_secret_message(&self, message: &Message) -> Result<e2e::Message> {
        let sealed_message = message.message.secret_encrypted_message.as_ref().ok_or(Error::WrongMessageKind)?;
        let use_case = match sealed_message.secret_enc_type {
            Some(SecretType::EVENT_EDIT) => UseCase::EventEdit,
            Some(SecretType::POLL_EDIT) => UseCase::PollEdit,
            Some(SecretType::POLL_ADD_OPTION) => UseCase::PollAddOption,
            Some(SecretType::MESSAGE_EDIT) => UseCase::MessageEdit,
            _ => return Err(Error::WrongMessageKind.into()),
        };
        let sealed = Sealed { payload: sealed_message.enc_payload.as_ref(), iv: sealed_message.enc_iv.as_ref() };
        let key = sealed_message.target_message_key.as_deref();
        let mut opened: e2e::Message = decode(&self.open_with_secret(&message.info, use_case, &sealed, key)?)?;
        if opened.message_context_info.is_none() {
            opened.message_context_info = message.message.message_context_info.clone();
        }
        Ok(opened)
    }

    /// `poll` is the message that created the poll. No option clears the vote.
    pub fn build_poll_vote(&self, poll: &MessageInfo, options: &[&str]) -> Result<e2e::Message> {
        let vote = e2e::PollVoteMessage {
            selected_options: hash_poll_options(options).into_iter().map(Vec::from).collect(),
            ..Default::default()
        };
        let own = match poll.source.sender.server {
            Server::User => self.own_jid()?,
            _ => self.own_lid().ok_or(crate::Error::NotLoggedIn)?,
        };
        let source = &poll.source;
        let (secret, author) = self
            .store
            .with(|db| db.message_secret(&source.chat, &source.sender, &poll.id))?
            .ok_or(Error::SecretNotFound)?;
        let (key, associated) = secret_key(UseCase::PollVote, &own, &poll.id, &author, &secret);
        let iv: [u8; 12] = random();
        let payload = Gcm::new(&key).seal(iv, &associated, &encode(&vote))?;
        let target = MessageKey {
            remote_jid: Some(source.chat.to_string()),
            from_me: Some(source.is_from_me),
            id: Some(poll.id.clone()),
            participant: source.is_group.then(|| source.sender.to_string()),
            ..Default::default()
        };
        Ok(e2e::Message {
            poll_update_message: Some(Box::new(e2e::PollUpdateMessage {
                poll_creation_message_key: Some(Box::new(target)),
                vote: Some(Box::new(e2e::PollEncValue {
                    enc_payload: Some(payload),
                    enc_iv: Some(iv.to_vec()),
                    ..Default::default()
                })),
                sender_timestamp_ms: Some(now_ms()),
                ..Default::default()
            })),
            ..Default::default()
        })
    }
}

pub fn hash_poll_options(options: &[&str]) -> Vec<[u8; 32]> {
    options.iter().map(|option| sha256(&[option.as_bytes()])).collect()
}
