// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;
use std::sync::Arc;

use super::{Client, ClientEvent, Paired, QrTexts, qr};
use crate::binary::{Jid, Node};
use crate::crypto::{KeyPair, ct_eq, hmac_sha256, random, verify};
use crate::net::lock;
use crate::proto::adv::{ADVDeviceIdentity, ADVEncryptionType, ADVSignedDeviceIdentity, ADVSignedDeviceIdentityHMAC};
use crate::proto::companion_reg::DevicePropsPlatformType as Platform;
use crate::proto::{DecodeError, decode, encode};
use crate::{Error, Result};

const ACCOUNT_SIGNATURE: [u8; 2] = [6, 0];
const DEVICE_SIGNATURE: [u8; 2] = [6, 1];
const HOSTED_ACCOUNT_SIGNATURE: [u8; 2] = [6, 5];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairError {
    InvalidHmac,
    InvalidSignature,
    Malformed(DecodeError),
    PhoneNumberTooShort,
    PhoneNumberNotInternational,
    /// A code notification for another pairing, or with none pending.
    WrongReference,
}

impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHmac => f.write_str("invalid device identity HMAC"),
            Self::InvalidSignature => f.write_str("invalid account signature"),
            Self::Malformed(error) => write!(f, "malformed device identity: {error}"),
            Self::PhoneNumberTooShort => f.write_str("phone number too short"),
            Self::PhoneNumberNotInternational => f.write_str("the phone number must be international"),
            Self::WrongReference => f.write_str("code notification for another pairing"),
        }
    }
}

impl std::error::Error for PairError {}

impl From<DecodeError> for PairError {
    fn from(error: DecodeError) -> Self {
        Self::Malformed(error)
    }
}

/// The checked identity from the phone, signed by this device.
pub(crate) struct SignedPairing {
    pub account: ADVSignedDeviceIdentity,
    pub main_identity: [u8; 32],
    pub key_index: u32,
}

pub(crate) fn sign_device(account: &ADVSignedDeviceIdentity, identity: &KeyPair, nonce: &[u8; 64]) -> [u8; 64] {
    let details = account.details.as_deref().unwrap_or_default();
    let key = account.account_signature_key.as_deref().unwrap_or_default();
    identity.sign_with(&[&DEVICE_SIGNATURE, details, identity.public(), key], nonce)
}

/// Gives the account's identity key when its signature is right.
pub(crate) fn verify_account(account: &ADVSignedDeviceIdentity, identity: &[u8; 32], hosted: bool) -> Option<[u8; 32]> {
    let key: [u8; 32] = account.account_signature_key.as_deref()?.try_into().ok()?;
    let signature: [u8; 64] = account.account_signature.as_deref()?.try_into().ok()?;
    let prefix = if hosted { HOSTED_ACCOUNT_SIGNATURE } else { ACCOUNT_SIGNATURE };
    let details = account.details.as_deref().unwrap_or_default();
    verify(&key, &[&prefix, details, identity], &signature).then_some(key)
}

/// Checks the `device-identity` of a `pair-success` and signs it with `nonce` as randomness.
pub(crate) fn sign_pairing(
    container: &[u8],
    adv_secret: &[u8; 32],
    identity: &KeyPair,
    nonce: &[u8; 64],
) -> Result<SignedPairing, PairError> {
    let container: ADVSignedDeviceIdentityHMAC = decode(container)?;
    let details = container.details.unwrap_or_default();
    let hosted_account = container.account_type == Some(ADVEncryptionType::HOSTED);
    let prefix: &[u8] = if hosted_account { &HOSTED_ACCOUNT_SIGNATURE } else { &[] };
    let mac = hmac_sha256(adv_secret, &[prefix, &details]);
    if !ct_eq(&mac, container.hmac.as_deref().unwrap_or_default()) {
        return Err(PairError::InvalidHmac);
    }
    let mut account: ADVSignedDeviceIdentity = decode(&details)?;
    let info: ADVDeviceIdentity = decode(account.details.as_deref().unwrap_or_default())?;
    let hosted_device = info.device_type == Some(ADVEncryptionType::HOSTED);
    let main_identity =
        verify_account(&account, identity.public(), hosted_device).ok_or(PairError::InvalidSignature)?;
    account.device_signature = Some(sign_device(&account, identity, nonce).to_vec());
    Ok(SignedPairing { account, main_identity, key_index: info.key_index.unwrap_or(0) })
}

fn answer(id: &str, kind: &'static str, content: Node) -> Node {
    Node::new("iq").attr("to", Jid::server_jid()).attr("type", kind).attr("id", id.to_owned()).content(content)
}

pub(crate) fn success_answer(id: &str, pairing: &SignedPairing) -> Node {
    let identity = ADVSignedDeviceIdentity { account_signature_key: None, ..pairing.account.clone() };
    let identity = Node::new("device-identity").attr("key-index", pairing.key_index).content(encode(&identity));
    answer(id, "result", Node::new("pair-device-sign").content(identity))
}

pub(crate) fn error_answer(id: &str, error: &PairError) -> Node {
    let (code, text) = match error {
        PairError::InvalidHmac => ("401", "hmac-mismatch"),
        PairError::InvalidSignature => ("401", "signature-mismatch"),
        _ => ("500", "internal-error"),
    };
    answer(id, "error", Node::new("error").attr("code", code).attr("text", text))
}

pub(super) fn pair_device(client: &Arc<Client>, node: &Node, pair_device: &Node) {
    let mut answer = Node::new("iq").attr("to", Jid::server_jid()).attr("type", "result");
    if let Some(id) = node.attrs.get("id") {
        answer.attrs.set("id", id.clone());
    }
    if let Err(error) = client.send_node(&answer) {
        log::warn!("failed to acknowledge the pairing request: {error}");
    }
    let device = client.store.device();
    let kind = match client.config.platform_type {
        Platform::CHROME => "1",
        Platform::EDGE => "2",
        Platform::FIREFOX => "3",
        Platform::IE => "4",
        Platform::OPERA => "5",
        Platform::SAFARI => "6",
        Platform::UWP => "8",
        Platform::ANDROID_PHONE => "e",
        _ => "9",
    };
    let codes = pair_device
        .children_by_tag("ref")
        .filter_map(|reference| std::str::from_utf8(reference.bytes()?).ok())
        .map(|reference| qr::qr_text(reference, &device, kind))
        .collect();
    client.dispatch(&ClientEvent::Qr(QrTexts(codes)).into());
}

pub(super) fn pair_success(client: &Arc<Client>, node: &Node, pair_success: &Node) {
    super::session::set_server_time(client, node);
    let id = node.attrs.text("id").unwrap_or_default();
    let name = |tag| pair_success.child(tag).and_then(|node| node.attrs.text("name")).unwrap_or_default().to_owned();
    let (business_name, platform) = (name("biz"), name("platform"));
    let device = pair_success.child("device").map(|device| &device.attrs);
    let jid = device.and_then(|attrs| attrs.jid("jid")).cloned();
    let lid = device.and_then(|attrs| attrs.jid("lid")).cloned();

    let event = match finish(client, id, pair_success, jid.as_ref(), lid.as_ref(), &business_name, &platform) {
        Ok(jid) => {
            *lock(&client.phone_pairing) = None;
            ClientEvent::PairSuccess(Paired { jid, lid, business_name, platform })
        }
        Err(error) => {
            log::error!("pairing failed: {error}");
            client.disconnect();
            ClientEvent::PairError { jid, error }
        }
    };
    client.dispatch(&event.into());
}

fn finish(
    client: &Arc<Client>,
    id: &str,
    pair_success: &Node,
    jid: Option<&Jid>,
    lid: Option<&Jid>,
    business_name: &str,
    platform: &str,
) -> Result<Jid> {
    let device = client.store.device();
    let jid = jid.ok_or(Error::MissingElement("device jid"))?;
    let container = pair_success.child_bytes("device-identity").unwrap_or_default();
    let pairing = match sign_pairing(container, &device.adv_secret, &device.identity_key, &random()) {
        Ok(pairing) => pairing,
        Err(error) => {
            client.send_node(&error_answer(id, &error))?;
            return Err(error.into());
        }
    };
    client.store.transaction(|db| {
        if let Some(lid) = lid {
            db.put_lid_mapping(&lid.to_non_ad(), &jid.to_non_ad())?;
            db.put_identity(crate::signal::Address::from(&lid.to_non_ad()).as_str(), &pairing.main_identity)?;
        }
        Ok::<_, Error>(())
    })?;
    // The device is saved last: a failure before this leaves the store ready for another round.
    client.send_node(&success_answer(id, &pairing))?;
    client.store.update_device(|device| {
        device.jid = Some(jid.clone());
        device.lid = lid.cloned();
        device.account = pairing.account.clone();
        device.business_name = business_name.to_owned();
        device.platform = platform.to_owned();
    })?;
    Ok(jid.clone())
}
