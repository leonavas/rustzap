//! X3DH, Double Ratchet and Sender Keys, from Signal's public specifications only.
//!
//! Every function takes the `Db` of the caller's `Store::transaction`, so the ratchet, the
//! replay buffer and the prekey removal are saved together or not at all.

mod blob;
mod chain;
mod error;
pub(crate) mod group;
mod session;
mod wire;

pub use error::Error;

use std::fmt;

use crate::binary::Jid;
use crate::crypto::{DJB_TYPE, KeyPair, PreKey, random, verify};
use crate::store::{Db, Device};
use group::NewKey;
use session::{Record, State};
use wire::{PreKeyMessage, SignalMessage};

type Result<T, E = crate::Error> = std::result::Result<T, E>;

/// `user:device` or `user_domain:device`, the key of sessions, identities and sender keys.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Address(String);

/// Without the user, as with `Jid`.
impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "…:{}", self.0.rsplit(':').next().unwrap_or_default())
    }
}

impl Address {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&Jid> for Address {
    fn from(jid: &Jid) -> Self {
        Self(format!("{}:{}", jid.signal_user(), jid.device))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The public keys of another device, from the `encrypt` query or from a retry receipt.
/// Keys have no type byte. The caller checks lengths; `process_prekey_bundle` checks the signature.
#[derive(Clone)]
pub struct PreKeyBundle {
    pub registration_id: u32,
    pub identity_key: [u8; 32],
    pub signed_prekey_id: u32,
    pub signed_prekey: [u8; 32],
    pub signed_prekey_signature: [u8; 64],
    pub prekey: Option<(u32, [u8; 32])>,
}

pub enum Ciphertext {
    /// `<enc type="pkmsg">`: the peer has no session yet.
    PreKey(Vec<u8>),
    /// `<enc type="msg">`.
    Message(Vec<u8>),
}

/// The keys of this device that a session needs.
pub struct LocalKeys<'a> {
    pub identity: &'a KeyPair,
    pub signed_prekey: &'a PreKey,
    pub registration_id: u32,
}

impl<'a> From<&'a Device> for LocalKeys<'a> {
    fn from(device: &'a Device) -> Self {
        Self {
            identity: &device.identity_key,
            signed_prekey: &device.signed_prekey,
            registration_id: device.registration_id,
        }
    }
}

/// What to do with an identity key that is not the stored one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NewIdentity {
    Refuse,
    /// Trust it and drop the old sessions, but only when the rest of the operation succeeds.
    Accept,
}

/// `true` when the identity of the peer changed.
fn check_identity(db: Db<'_>, address: &Address, key: &[u8; 32], policy: NewIdentity) -> Result<bool> {
    match (db.is_trusted_identity(address.as_str(), key)?, policy) {
        (true, _) => Ok(false),
        (false, NewIdentity::Accept) => Ok(true),
        (false, NewIdentity::Refuse) => Err(Error::UntrustedIdentity.into()),
    }
}

/// Starts a session. Gives `true` when the peer has a new identity.
pub fn process_prekey_bundle(
    db: Db<'_>,
    local: LocalKeys<'_>,
    to: &Address,
    bundle: &PreKeyBundle,
    policy: NewIdentity,
) -> Result<bool> {
    process_bundle_with(db, local, to, bundle, policy, KeyPair::generate)
}

/// `new_key` gives the base key, then the ratchet key.
pub(crate) fn process_bundle_with(
    db: Db<'_>,
    local: LocalKeys<'_>,
    to: &Address,
    bundle: &PreKeyBundle,
    policy: NewIdentity,
    mut new_key: impl FnMut() -> KeyPair,
) -> Result<bool> {
    let changed = check_identity(db, to, &bundle.identity_key, policy)?;
    if !verify(&bundle.identity_key, &[&[DJB_TYPE], &bundle.signed_prekey], &bundle.signed_prekey_signature) {
        return Err(Error::InvalidSignature.into());
    }
    let (base, ratchet) = (new_key(), new_key());
    let state = State::initiate(local.identity, bundle, &base, &ratchet)?;
    let stored = if changed { None } else { db.session(to.as_str())? };
    db.put_session(to.as_str(), &Record::read(stored.as_deref())?.write(&state, None))?;
    db.put_identity(to.as_str(), &bundle.identity_key)?;
    Ok(changed)
}

/// `plaintext` is already padded. `Error::NoSession` when there is no session.
pub fn encrypt(db: Db<'_>, local: LocalKeys<'_>, to: &Address, plaintext: &[u8]) -> Result<Ciphertext> {
    let stored = db.session(to.as_str())?;
    let record = Record::read(stored.as_deref())?;
    let mut state = State::read(record.states().first().ok_or(Error::NoSession)?)?;
    if !db.is_trusted_identity(to.as_str(), &state.remote_identity)? {
        return Err(Error::UntrustedIdentity.into());
    }
    let message = state.encrypt(&local, plaintext)?;
    db.put_session(to.as_str(), &record.write(&state, Some(0)))?;
    Ok(message)
}

/// Gives the padded plaintext, and `true` when the peer has a new identity. It also removes the
/// one-time prekey that the message used.
pub fn decrypt_prekey_message(
    db: Db<'_>,
    local: LocalKeys<'_>,
    from: &Address,
    message: &[u8],
    policy: NewIdentity,
) -> Result<(Vec<u8>, bool)> {
    decrypt_prekey_with(db, local, from, message, policy, KeyPair::generate)
}

pub(crate) fn decrypt_prekey_with(
    db: Db<'_>,
    local: LocalKeys<'_>,
    from: &Address,
    message: &[u8],
    policy: NewIdentity,
    new_ratchet: impl FnOnce() -> KeyPair,
) -> Result<(Vec<u8>, bool)> {
    let message = PreKeyMessage::parse(message)?;
    let changed = check_identity(db, from, &message.identity_key, policy)?;
    let stored = if changed { None } else { db.session(from.as_str())? };
    let record = Record::read(stored.as_deref())?;
    for (position, data) in record.states().iter().enumerate() {
        let mut state = State::read(data)?;
        if state.base_key == message.base_key && state.remote_identity == message.identity_key {
            let plaintext = state.decrypt(local.identity.public(), &message.message, new_ratchet)?;
            db.put_session(from.as_str(), &record.write(&state, Some(position)))?;
            return Ok((plaintext, changed));
        }
    }
    if message.signed_prekey_id != local.signed_prekey.id {
        return Err(Error::NoPreKey.into());
    }
    let prekey = match message.prekey_id {
        Some(id) => Some(db.prekey(id)?.ok_or(Error::NoPreKey)?),
        None => None,
    };
    let mut state = State::respond(&local, prekey.as_ref(), &message)?;
    let plaintext = state.decrypt(local.identity.public(), &message.message, new_ratchet)?;
    db.put_session(from.as_str(), &record.write(&state, None))?;
    db.put_identity(from.as_str(), &message.identity_key)?;
    if let Some(id) = message.prekey_id {
        db.remove_prekey(id)?;
    }
    Ok((plaintext, changed))
}

pub fn decrypt_message(db: Db<'_>, local: LocalKeys<'_>, from: &Address, message: &[u8]) -> Result<Vec<u8>> {
    decrypt_message_with(db, local, from, message, KeyPair::generate)
}

pub(crate) fn decrypt_message_with(
    db: Db<'_>,
    local: LocalKeys<'_>,
    from: &Address,
    message: &[u8],
    new_ratchet: impl Fn() -> KeyPair,
) -> Result<Vec<u8>> {
    let message = SignalMessage::parse(message)?;
    let stored = db.session(from.as_str())?;
    let record = Record::read(stored.as_deref())?;
    let mut failure = Error::NoSession;
    for (position, data) in record.states().iter().enumerate() {
        let mut state = State::read(data)?;
        match state.decrypt(local.identity.public(), &message, &new_ratchet) {
            Ok(plaintext) => {
                if !db.is_trusted_identity(from.as_str(), &state.remote_identity)? {
                    return Err(Error::UntrustedIdentity.into());
                }
                db.put_session(from.as_str(), &record.write(&state, Some(position)))?;
                return Ok(plaintext);
            }
            // Only this one says for sure that the message belongs to this state.
            Err(crate::Error::Signal(Error::DuplicateMessage)) => failure = Error::DuplicateMessage,
            Err(crate::Error::Signal(error)) if failure == Error::NoSession => failure = error,
            Err(_) if failure == Error::NoSession => failure = Error::InvalidMessage,
            Err(_) => {}
        }
    }
    Err(failure.into())
}

/// The own sender key of a group, made on first use, as an encoded distribution message.
pub fn create_sender_key_distribution(db: Db<'_>, group: &Jid, own: &Address) -> Result<Vec<u8>> {
    group::create(db, group, own, NewKey::random)
}

pub fn process_sender_key_distribution(db: Db<'_>, group: &Jid, sender: &Address, distribution: &[u8]) -> Result<()> {
    group::process(db, group, sender, distribution)
}

/// `<enc type="skmsg">`. `plaintext` is already padded.
pub fn group_encrypt(db: Db<'_>, group: &Jid, own: &Address, plaintext: &[u8]) -> Result<Vec<u8>> {
    group::encrypt(db, group, own, plaintext, &random())
}

pub fn group_decrypt(db: Db<'_>, group: &Jid, sender: &Address, message: &[u8]) -> Result<Vec<u8>> {
    group::decrypt(db, group, sender, message)
}

debug_only! {
    PreKeyBundle { registration_id, signed_prekey_id }
}
