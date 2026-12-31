// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Asks the phone to upload old media again, and reads its answer.

use std::sync::Arc;

use super::{Error, Event, MediaRetry};
use crate::binary::Node;
use crate::crypto::{CryptoError, Gcm, hkdf_sha256, random};
use crate::proto::mms_retry::{MediaRetryNotification, ServerErrorReceipt};
use crate::proto::{decode, encode};
use crate::types::MessageInfo;
use crate::{Client, Result};

pub(crate) fn retry_key(media_key: &[u8]) -> [u8; 32] {
    hkdf_sha256(media_key, &[], b"WhatsApp Media Retry Notification")
}

pub(crate) fn encrypt_receipt(id: &str, media_key: &[u8], iv: [u8; 12]) -> Result<Vec<u8>> {
    let receipt = ServerErrorReceipt { stanza_id: Some(id.to_owned()), ..Default::default() };
    Ok(Gcm::new(&retry_key(media_key)).seal(iv, id.as_bytes(), &encode(&receipt))?)
}

impl MediaRetry {
    /// Opens the answer with the key of the media. Look at `result` and `direct_path` in it.
    pub fn decrypt(&self, media_key: &[u8]) -> Result<MediaRetryNotification> {
        match self.error {
            Some(2) => return Err(Error::NotAvailableOnPhone.into()),
            Some(code) => return Err(Error::UnknownRetryError(code).into()),
            None => {}
        }
        let iv = self.iv.as_slice().try_into().map_err(|_| CryptoError::InvalidLength)?;
        let plaintext = Gcm::new(&retry_key(media_key)).open(iv, self.message_id.as_bytes(), &self.ciphertext)?;
        Ok(decode(&plaintext)?)
    }
}

pub(crate) fn parse_retry(node: &Node) -> Result<MediaRetry> {
    let missing = crate::Error::MissingElement;
    let mut attrs = node.attrs.reader();
    let (timestamp, message_id) = (attrs.int("t"), attrs.text("id").to_owned());
    attrs.finish()?;
    let mut attrs = node.child("rmr").ok_or(missing("rmr"))?.attrs.reader();
    let (chat, sender, is_from_me) = (attrs.jid("jid"), attrs.opt_jid("participant"), attrs.opt_bool("from_me"));
    attrs.finish()?;
    let chat = chat.ok_or(missing("jid"))?;
    let error = node.child("error").map(|error| error.attrs.reader().opt_int("code").unwrap_or_default());
    let (mut ciphertext, mut iv) = (Vec::new(), Vec::new());
    if error.is_none() {
        let part = |tag| node.find(&["encrypt", tag]).and_then(Node::bytes).map(<[u8]>::to_vec);
        ciphertext = part("enc_p").ok_or(missing("enc_p"))?;
        iv = part("enc_iv").ok_or(missing("enc_iv"))?;
    }
    Ok(MediaRetry { ciphertext, iv, error, timestamp, message_id, chat, sender, is_from_me })
}

pub(super) fn handle_retry(client: &Arc<Client>, node: &Node) -> bool {
    match parse_retry(node) {
        Ok(retry) => client.dispatch(&Event::MediaRetry(Box::new(retry)).into()),
        Err(error) => {
            log::warn!("invalid media retry notification: {error}");
            true
        }
    }
}

impl Client {
    /// Asks the phone to upload the media of `message` again, after a 404 or 410. The answer comes
    /// as `Event::MediaRetry`.
    pub fn send_media_retry_receipt(&self, message: &MessageInfo, media_key: &[u8]) -> Result<()> {
        let iv = random();
        let ciphertext = encrypt_receipt(&message.id, media_key, iv)?;
        let source = &message.source;
        let request = Node::new("rmr")
            .attr("jid", &source.chat)
            .attr("from_me", source.is_from_me)
            .attr_opt("participant", source.is_group.then_some(&source.sender));
        let encrypted = vec![Node::new("enc_p").content(ciphertext), Node::new("enc_iv").content(iv.to_vec())];
        let receipt = Node::new("receipt")
            .attr("id", message.id.clone())
            .attr("to", self.own_jid()?.to_non_ad())
            .attr("type", "server-error")
            .content(vec![Node::new("encrypt").content(encrypted), request]);
        self.send_node(&receipt)
    }
}
