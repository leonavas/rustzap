// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::num::NonZeroU32;
use std::sync::Arc;

use data_encoding::{Encoding, Specification};

use super::{Client, ClientEvent, PairError, Query};
use crate::binary::{Jid, Node, Server};
use crate::crypto::{Gcm, KeyPair, ctr_xor, hkdf_sha256, pbkdf2_sha256, random};
use crate::net::lock;
use crate::{Error, Result};

const ROUNDS: NonZeroU32 = NonZeroU32::new(2 << 16).unwrap();
const WRAPPED_KEY: usize = 80;

/// A pairing by code that waits for the phone.
pub(crate) struct Pending {
    pub jid: Jid,
    pub ephemeral: KeyPair,
    pub code: String,
    pub reference: Vec<u8>,
}

/// The random bytes of the last step, apart so it can be reproduced.
pub(crate) struct FinishRandom {
    pub adv: [u8; 32],
    pub salt: [u8; 32],
    pub nonce: [u8; 12],
}

pub(crate) fn encode_code(bytes: [u8; 5]) -> String {
    let mut spec = Specification::new();
    spec.symbols.push_str("123456789ABCDEFGHJKLMNPQRSTVWXYZ");
    let encoding: Encoding = spec.encoding().expect("the alphabet has 32 symbols");
    encoding.encode(&bytes)
}

fn code_key(code: &str, salt: &[u8]) -> [u8; 32] {
    pbkdf2_sha256(code.as_bytes(), salt, ROUNDS)
}

/// Salt, iv and the public key encrypted with the code.
pub(crate) fn wrap_ephemeral(code: &str, public: &[u8; 32], salt: &[u8; 32], iv: &[u8; 16]) -> [u8; WRAPPED_KEY] {
    let mut out = [0; WRAPPED_KEY];
    out[..32].copy_from_slice(salt);
    out[32..48].copy_from_slice(iv);
    out[48..].copy_from_slice(public);
    ctr_xor(&code_key(code, salt), iv, &mut out[48..]);
    out
}

/// The phone number as a JID, from any text with its digits.
pub(crate) fn parse_phone(phone: &str) -> Result<Jid, PairError> {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.len() <= 6 {
        Err(PairError::PhoneNumberTooShort)
    } else if digits.starts_with('0') {
        Err(PairError::PhoneNumberNotInternational)
    } else {
        Ok(Jid::new(digits, Server::User))
    }
}

pub(crate) fn hello(
    jid: &Jid,
    wrapped: &[u8],
    noise_public: &[u8; 32],
    client_type: &str,
    display_name: &str,
    push_notification: bool,
) -> Node {
    Node::new("link_code_companion_reg")
        .attr("jid", jid)
        .attr("stage", "companion_hello")
        .attr("should_show_push_notification", push_notification)
        .content(vec![
            Node::new("link_code_pairing_wrapped_companion_ephemeral_pub").content(wrapped),
            Node::new("companion_server_auth_key_pub").content(&noise_public[..]),
            Node::new("companion_platform_id").content(client_type.to_owned()),
            Node::new("companion_platform_display").content(display_name.to_owned()),
            Node::new("link_code_pairing_nonce").content(vec![0]),
        ])
}

/// The answer to the phone's `primary_hello`, and the new ADV secret that goes with it.
pub(crate) fn finish(
    identity: &KeyPair,
    pending: &Pending,
    registration: &Node,
    random: &FinishRandom,
) -> Result<(Node, [u8; 32])> {
    if registration.child_bytes("link_code_pairing_ref") != Some(&pending.reference) {
        return Err(PairError::WrongReference.into());
    }
    let missing = Error::MissingElement;
    let wrapped = registration
        .child_bytes("link_code_pairing_wrapped_primary_ephemeral_pub")
        .and_then(|wrapped| wrapped.first_chunk::<WRAPPED_KEY>())
        .ok_or(missing("link_code_pairing_wrapped_primary_ephemeral_pub"))?;
    let primary_identity: &[u8; 32] = registration
        .child_bytes("primary_identity_pub")
        .and_then(|key| key.try_into().ok())
        .ok_or(missing("primary_identity_pub"))?;

    let (mut iv, mut primary_ephemeral) = ([0; 16], [0; 32]);
    iv.copy_from_slice(&wrapped[32..48]);
    primary_ephemeral.copy_from_slice(&wrapped[48..]);
    ctr_xor(&code_key(&pending.code, &wrapped[..32]), &iv, &mut primary_ephemeral);

    let ephemeral_secret = pending.ephemeral.agree(&primary_ephemeral)?;
    let bundle_key = hkdf_sha256(&ephemeral_secret[..], &random.salt, b"link_code_pairing_key_bundle_encryption_key");
    let bundle = [&identity.public()[..], primary_identity, &random.adv].concat();
    let bundle = [&random.salt[..], &random.nonce, &Gcm::new(&bundle_key).seal(random.nonce, &[], &bundle)?].concat();

    let identity_secret = identity.agree(primary_identity)?;
    let secret_input = zeroize::Zeroizing::new([&ephemeral_secret[..], &identity_secret[..], &random.adv].concat());
    let adv_secret = hkdf_sha256(&secret_input, &[], b"adv_secret");

    let answer =
        Node::new("link_code_companion_reg").attr("jid", &pending.jid).attr("stage", "companion_finish").content(vec![
            Node::new("link_code_pairing_wrapped_key_bundle").content(bundle),
            Node::new("companion_identity_public").content(&identity.public()[..]),
            Node::new("link_code_pairing_ref").content(&pending.reference[..]),
        ]);
    Ok((answer, adv_secret))
}

impl Client {
    /// Pairs by typing a code on the phone. Call it after the first `ClientEvent::Qr`; gives the
    /// code as `XXXX-XXXX`. `client_type` is the id of a browser (`1` is Chrome) and `display_name`
    /// must have the form `Browser (System)`, or the server refuses it.
    pub fn pair_phone(
        &self,
        phone: &str,
        push_notification: bool,
        client_type: &str,
        display_name: &str,
    ) -> Result<String> {
        let jid = parse_phone(phone)?;
        let device = self.store.device();
        if device.jid.is_some() {
            return Err(Error::AlreadyPaired);
        }
        let ephemeral = KeyPair::generate();
        let code = encode_code(random());
        let wrapped = wrap_ephemeral(&code, ephemeral.public(), &random(), &random());
        let hello = hello(&jid, &wrapped, device.noise_key.public(), client_type, display_name, push_notification);
        let answer = self.send_iq(Query::set("md", Jid::server_jid()).content(hello))?;
        let reference = answer
            .find(&["link_code_companion_reg", "link_code_pairing_ref"])
            .and_then(Node::bytes)
            .ok_or(Error::MissingElement("link_code_pairing_ref"))?
            .to_vec();
        let shown = format!("{}-{}", &code[..4], &code[4..]);
        *lock(&self.phone_pairing) = Some(Pending { jid, ephemeral, code, reference });
        Ok(shown)
    }
}

pub(super) fn notification(client: &Arc<Client>, node: &Node) -> bool {
    if let Err(error) = answer_phone(client, node) {
        log::error!("pairing by code: {error}");
    }
    true
}

fn answer_phone(client: &Arc<Client>, node: &Node) -> Result<()> {
    let registration = node.child("link_code_companion_reg").ok_or(Error::MissingElement("link_code_companion_reg"))?;
    let device = client.store.device();
    if device.jid.is_some() {
        return Err(Error::AlreadyPaired);
    }
    let reference = lock(&client.phone_pairing).as_ref().map(|pending| pending.reference.clone());
    if reference.as_deref() != registration.child_bytes("link_code_pairing_ref") || reference.is_none() {
        return Err(PairError::WrongReference.into());
    }
    if registration.attrs.text("stage") == Some("refresh_code") {
        let force_manual = matches!(registration.attrs.text("force_manual_refresh"), Some("true" | "1"));
        client.dispatch(&ClientEvent::PairCodeRefresh { force_manual }.into());
        return Ok(());
    }
    let random = FinishRandom { adv: random(), salt: random(), nonce: random() };
    let (answer, adv_secret) = {
        let pending = lock(&client.phone_pairing);
        finish(&device.identity_key, pending.as_ref().ok_or(PairError::WrongReference)?, registration, &random)?
    };
    client.store.update_device(|device| device.adv_secret = adv_secret)?;
    client.send_iq(Query::set("md", Jid::server_jid()).content(answer))?;
    Ok(())
}
