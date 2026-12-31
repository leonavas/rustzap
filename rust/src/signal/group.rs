//! Sender Keys. The HKDF label and the use of the signature are checked by the vectors.

use super::blob::{Reader, put_u32};
use super::chain::Chain;
use super::wire::{Distribution, SenderKeyMessage};
use super::{Address, Error, Result};
use crate::binary::Jid;
use crate::crypto::{KeyPair, SIGNATURE_LEN, cbc_decrypt, cbc_encrypt, hkdf_sha256, random, verify};
use crate::store::Db;

const FORMAT: u8 = 1;
const MAX_STATES: usize = 5;

struct State {
    key_id: u32,
    signing_public: [u8; 32],
    /// Only in the own sender key.
    signing_private: Option<[u8; 32]>,
    chain: Chain,
}

fn message_keys(seed: &[u8; 32]) -> ([u8; 16], [u8; 32]) {
    let out: [u8; 48] = hkdf_sha256(seed, &[], b"WhisperGroup");
    let (mut iv, mut key) = ([0; 16], [0; 32]);
    iv.copy_from_slice(&out[..16]);
    key.copy_from_slice(&out[16..]);
    (iv, key)
}

/// Newest first.
fn read(data: Option<Vec<u8>>) -> Result<Vec<State>, Error> {
    let Some(data) = data else { return Ok(Vec::new()) };
    let mut blob = Reader(&data);
    if blob.u8()? != FORMAT {
        return Err(Error::InvalidSession);
    }
    let mut states = Vec::with_capacity(1);
    while !blob.0.is_empty() {
        let (key_id, signing_public, own) = (blob.u32()?, blob.array()?, blob.u8()? != 0);
        let signing_private = own.then(|| blob.array()).transpose()?;
        states.push(State { key_id, signing_public, signing_private, chain: Chain::read(&mut blob)? });
    }
    blob.end()?;
    Ok(states)
}

fn write(states: &[State]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 160 * states.len());
    out.push(FORMAT);
    for state in states {
        put_u32(&mut out, state.key_id);
        out.extend_from_slice(&state.signing_public);
        out.push(state.signing_private.is_some().into());
        out.extend_from_slice(state.signing_private.as_ref().map_or(&[], |key| &key[..]));
        state.chain.write(&mut out);
    }
    out
}

/// Random parts of a new own sender key.
pub struct NewKey {
    pub key_id: u32,
    pub chain_key: [u8; 32],
    pub signing: KeyPair,
}

impl NewKey {
    pub fn random() -> Self {
        Self { key_id: u32::from_be_bytes(random()) >> 1, chain_key: random(), signing: KeyPair::generate() }
    }
}

pub fn create(db: Db<'_>, group: &Jid, own: &Address, new: impl FnOnce() -> NewKey) -> Result<Vec<u8>> {
    let group = group.to_string();
    let mut states = read(db.sender_key(&group, own.as_str())?)?;
    if states.is_empty() {
        let NewKey { key_id, chain_key, signing } = new();
        states.push(State {
            key_id,
            signing_public: *signing.public(),
            signing_private: Some(*signing.private()),
            chain: Chain::new(chain_key, 0),
        });
        db.put_sender_key(&group, own.as_str(), &write(&states))?;
    }
    let state = &states[0];
    let distribution = Distribution {
        key_id: state.key_id,
        iteration: state.chain.index,
        chain_key: state.chain.key,
        signing_key: state.signing_public,
    };
    Ok(distribution.encode())
}

pub fn process(db: Db<'_>, group: &Jid, sender: &Address, distribution: &[u8]) -> Result<()> {
    let new = Distribution::parse(distribution)?;
    let group = group.to_string();
    let mut states = read(db.sender_key(&group, sender.as_str())?)?;
    // The same key again: the stored chain is as new, and holds the skipped keys.
    if states.iter().any(|state| state.key_id == new.key_id && state.signing_public == new.signing_key) {
        return Ok(());
    }
    states.retain(|state| state.key_id != new.key_id);
    states.truncate(MAX_STATES - 1);
    let chain = Chain::new(new.chain_key, new.iteration);
    states.insert(0, State { key_id: new.key_id, signing_public: new.signing_key, signing_private: None, chain });
    Ok(db.put_sender_key(&group, sender.as_str(), &write(&states))?)
}

pub fn encrypt(
    db: Db<'_>,
    group: &Jid,
    own: &Address,
    plaintext: &[u8],
    nonce: &[u8; SIGNATURE_LEN],
) -> Result<Vec<u8>> {
    let group = group.to_string();
    let mut states = read(db.sender_key(&group, own.as_str())?)?;
    let state = states.first_mut().ok_or(Error::NoSenderKey)?;
    let signing = KeyPair::from_private(state.signing_private.ok_or(Error::NoSenderKey)?);
    let iteration = state.chain.index;
    let (iv, key) = message_keys(&state.chain.step()?);
    let mut message = SenderKeyMessage::encode(state.key_id, iteration, &cbc_encrypt(&key, &iv, plaintext));
    let signature = signing.sign_with(&[&message], nonce);
    message.extend_from_slice(&signature);
    db.put_sender_key(&group, own.as_str(), &write(&states))?;
    Ok(message)
}

pub fn decrypt(db: Db<'_>, group: &Jid, sender: &Address, message: &[u8]) -> Result<Vec<u8>> {
    let message = SenderKeyMessage::parse(message)?;
    let group = group.to_string();
    let mut states = read(db.sender_key(&group, sender.as_str())?)?;
    let missing = if states.is_empty() { Error::NoSenderKey } else { Error::UnknownSenderKey };
    let state = states.iter_mut().find(|state| state.key_id == message.key_id).ok_or(missing)?;
    if !verify(&state.signing_public, &[message.signed], message.signature) {
        return Err(Error::InvalidSignature.into());
    }
    let (iv, key) = message_keys(&state.chain.seed(message.iteration)?);
    let plaintext = cbc_decrypt(&key, &iv, message.ciphertext.to_vec())?;
    db.put_sender_key(&group, sender.as_str(), &write(&states))?;
    Ok(plaintext)
}
