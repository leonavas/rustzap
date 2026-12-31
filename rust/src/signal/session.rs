//! X3DH and the Double Ratchet. The specifications leave the constants to the application; the ones
//! here (HKDF labels, 8-byte MAC, `previous_counter` = sent messages - 1) are checked by the vectors.

use super::blob::{Reader, put_u32};
use super::chain::Chain;
use super::wire::{MAC_LEN, PreKeyMessage, SignalMessage};
use super::{Ciphertext, Error, LocalKeys, PreKeyBundle, Result};
use crate::crypto::{
    DJB_TYPE, KeyPair, PreKey, cbc_decrypt, cbc_encrypt, hkdf_sha256, hmac_sha256, hmac_sha256_verify, shared_secret,
};

const FORMAT: u8 = 1;
const MAX_RECEIVING: usize = 5;
const MAX_ARCHIVED: usize = 40;

fn two_keys(input: &[u8], salt: &[u8], label: &[u8]) -> ([u8; 32], [u8; 32]) {
    let out: [u8; 64] = hkdf_sha256(input, salt, label);
    let (mut first, mut second) = ([0; 32], [0; 32]);
    first.copy_from_slice(&out[..32]);
    second.copy_from_slice(&out[32..]);
    (first, second)
}

/// X3DH. Each pair is a private key and the public key of the other side, in the order DH1 to DH4.
fn agree(pairs: &[(&KeyPair, &[u8; 32])]) -> Result<([u8; 32], [u8; 32])> {
    let mut input = zeroize::Zeroizing::new([0xff; 32 * 5]);
    for (index, (own, theirs)) in pairs.iter().enumerate() {
        input[32 * (index + 1)..][..32].copy_from_slice(&own.agree(theirs)?[..]);
    }
    Ok(two_keys(&input[..32 * (pairs.len() + 1)], &[], b"WhisperText"))
}

struct MessageKeys {
    cipher: [u8; 32],
    mac: [u8; 32],
    iv: [u8; 16],
}

impl MessageKeys {
    fn new(seed: &[u8; 32]) -> Self {
        let out: [u8; 80] = hkdf_sha256(seed, &[], b"WhisperMessageKeys");
        let mut keys = Self { cipher: [0; 32], mac: [0; 32], iv: [0; 16] };
        keys.cipher.copy_from_slice(&out[..32]);
        keys.mac.copy_from_slice(&out[32..64]);
        keys.iv.copy_from_slice(&out[64..]);
        keys
    }
}

struct Sending {
    private: [u8; 32],
    public: [u8; 32],
    chain: Chain,
}

struct Receiving {
    ratchet: [u8; 32],
    chain: Chain,
}

/// What the peer still needs to start its side; sent until its first answer.
#[derive(Clone, Copy)]
struct Pending {
    prekey_id: Option<u32>,
    signed_prekey_id: u32,
}

pub struct State {
    pub remote_identity: [u8; 32],
    /// The initiator's base key, which names the session.
    pub base_key: [u8; 32],
    root: [u8; 32],
    sending: Sending,
    previous_counter: u32,
    pending: Option<Pending>,
    receiving: Vec<Receiving>,
}

impl State {
    /// As the initiator. The bundle's signature is already checked.
    pub fn initiate(identity: &KeyPair, bundle: &PreKeyBundle, base: &KeyPair, ratchet: &KeyPair) -> Result<Self> {
        let signed = &bundle.signed_prekey;
        let pairs = [(identity, signed), (base, &bundle.identity_key), (base, signed)];
        let (root, chain) = match &bundle.prekey {
            Some((_, prekey)) => agree(&[pairs[0], pairs[1], pairs[2], (base, prekey)])?,
            None => agree(&pairs)?,
        };
        let (root, sending) = two_keys(&ratchet.agree(signed)?[..], &root, b"WhisperRatchet");
        Ok(Self {
            remote_identity: bundle.identity_key,
            base_key: *base.public(),
            root,
            sending: Sending { private: *ratchet.private(), public: *ratchet.public(), chain: Chain::new(sending, 0) },
            previous_counter: 0,
            pending: Some(Pending {
                prekey_id: bundle.prekey.as_ref().map(|(id, _)| *id),
                signed_prekey_id: bundle.signed_prekey_id,
            }),
            receiving: vec![Receiving { ratchet: *signed, chain: Chain::new(chain, 0) }],
        })
    }

    /// As the peer of the initiator.
    pub fn respond(local: &LocalKeys<'_>, prekey: Option<&PreKey>, message: &PreKeyMessage<'_>) -> Result<Self> {
        let signed = &local.signed_prekey.pair;
        let base = &message.base_key;
        let pairs = [(signed, &message.identity_key), (local.identity, base), (signed, base)];
        let (root, chain) = match prekey {
            Some(prekey) => agree(&[pairs[0], pairs[1], pairs[2], (&prekey.pair, base)])?,
            None => agree(&pairs)?,
        };
        Ok(Self {
            remote_identity: message.identity_key,
            base_key: *base,
            root,
            sending: Sending { private: *signed.private(), public: *signed.public(), chain: Chain::new(chain, 0) },
            previous_counter: 0,
            pending: None,
            receiving: Vec::new(),
        })
    }

    fn mac_parts<'a>(sender: &'a [u8; 32], receiver: &'a [u8; 32], message: &'a [u8]) -> [&'a [u8]; 5] {
        [&[DJB_TYPE], sender, &[DJB_TYPE], receiver, message]
    }

    pub fn encrypt(&mut self, local: &LocalKeys<'_>, plaintext: &[u8]) -> Result<Ciphertext> {
        let counter = self.sending.chain.index;
        let keys = MessageKeys::new(&self.sending.chain.step()?);
        let ciphertext = cbc_encrypt(&keys.cipher, &keys.iv, plaintext);
        let mut message = SignalMessage::encode(&self.sending.public, counter, self.previous_counter, &ciphertext);
        let own = local.identity.public();
        let mac = hmac_sha256(&keys.mac, &Self::mac_parts(own, &self.remote_identity, &message));
        message.extend_from_slice(&mac[..MAC_LEN]);
        Ok(match self.pending {
            None => Ciphertext::Message(message),
            Some(Pending { prekey_id, signed_prekey_id }) => Ciphertext::PreKey(PreKeyMessage::encode(
                prekey_id,
                &self.base_key,
                own,
                &message,
                local.registration_id,
                signed_prekey_id,
            )),
        })
    }

    /// On an error the state is no longer valid: drop it and keep the stored one.
    pub fn decrypt(
        &mut self,
        own_identity: &[u8; 32],
        message: &SignalMessage<'_>,
        fresh: impl FnOnce() -> KeyPair,
    ) -> Result<Vec<u8>> {
        let known = self.receiving.iter().position(|receiving| receiving.ratchet == message.ratchet);
        let index = match known {
            Some(index) => index,
            None => {
                let secret = shared_secret(&self.sending.private, &message.ratchet)?;
                let (root, chain) = two_keys(&secret[..], &self.root, b"WhisperRatchet");
                self.root = root;
                if self.receiving.len() >= MAX_RECEIVING {
                    self.receiving.remove(0);
                }
                self.receiving.push(Receiving { ratchet: message.ratchet, chain: Chain::new(chain, 0) });
                self.receiving.len() - 1
            }
        };
        let keys = MessageKeys::new(&self.receiving[index].chain.seed(message.counter)?);
        let parts = Self::mac_parts(&self.remote_identity, own_identity, message.authenticated);
        hmac_sha256_verify(&keys.mac, &parts, message.mac, MAC_LEN).map_err(|_| Error::InvalidMac)?;
        let plaintext = cbc_decrypt(&keys.cipher, &keys.iv, message.ciphertext.to_vec())?;

        if known.is_none() {
            let ratchet = fresh();
            let (root, chain) = two_keys(&ratchet.agree(&message.ratchet)?[..], &self.root, b"WhisperRatchet");
            self.root = root;
            self.previous_counter = self.sending.chain.index.wrapping_sub(1);
            self.sending =
                Sending { private: *ratchet.private(), public: *ratchet.public(), chain: Chain::new(chain, 0) };
        }
        self.pending = None;
        Ok(plaintext)
    }

    fn write(&self, out: &mut Vec<u8>) {
        for key in [&self.remote_identity, &self.base_key, &self.root, &self.sending.private, &self.sending.public] {
            out.extend_from_slice(key);
        }
        self.sending.chain.write(out);
        put_u32(out, self.previous_counter);
        let (flags, prekey, signed) = match self.pending {
            None => (0, 0, 0),
            Some(Pending { prekey_id: None, signed_prekey_id }) => (1, 0, signed_prekey_id),
            Some(Pending { prekey_id: Some(id), signed_prekey_id }) => (2, id, signed_prekey_id),
        };
        out.push(flags);
        put_u32(out, prekey);
        put_u32(out, signed);
        for receiving in &self.receiving {
            out.extend_from_slice(&receiving.ratchet);
            receiving.chain.write(out);
        }
    }

    pub fn read(data: &[u8]) -> Result<Self> {
        let mut blob = Reader(data);
        let (remote_identity, base_key, root) = (blob.array()?, blob.array()?, blob.array()?);
        let sending = Sending { private: blob.array()?, public: blob.array()?, chain: Chain::read(&mut blob)? };
        let previous_counter = blob.u32()?;
        let (flags, prekey, signed_prekey_id) = (blob.u8()?, blob.u32()?, blob.u32()?);
        let pending = (flags != 0).then_some(Pending { prekey_id: (flags == 2).then_some(prekey), signed_prekey_id });
        let mut receiving = Vec::with_capacity(MAX_RECEIVING);
        while !blob.0.is_empty() {
            receiving.push(Receiving { ratchet: blob.array()?, chain: Chain::read(&mut blob)? });
        }
        Ok(Self { remote_identity, base_key, root, sending, previous_counter, pending, receiving })
    }
}

/// A stored session: the state in use, then older ones, the last used first. Only the state that a
/// message needs is decoded.
pub struct Record<'a>(Vec<&'a [u8]>);

impl<'a> Record<'a> {
    pub fn read(data: Option<&'a [u8]>) -> Result<Self> {
        let Some(data) = data else { return Ok(Self(Vec::new())) };
        let mut blob = Reader(data);
        if blob.u8()? != FORMAT {
            return Err(Error::InvalidSession.into());
        }
        let mut states = Vec::with_capacity(1);
        while !blob.0.is_empty() {
            let len = blob.u32()? as usize;
            states.push(blob.take(len)?);
        }
        Ok(Self(states))
    }

    pub fn states(&self) -> &[&'a [u8]] {
        &self.0
    }

    /// `state` comes first; it replaces the one at `position`, or is a new one.
    pub fn write(&self, state: &State, position: Option<usize>) -> Vec<u8> {
        let others = || self.0.iter().enumerate().filter(|(at, _)| Some(*at) != position).take(MAX_ARCHIVED);
        let mut out = Vec::with_capacity(512 + others().map(|(_, state)| state.len() + 4).sum::<usize>());
        out.extend_from_slice(&[FORMAT, 0, 0, 0, 0]);
        state.write(&mut out);
        let len = (out.len() - 5) as u32;
        out[1..5].copy_from_slice(&len.to_le_bytes());
        for (_, state) in others() {
            put_u32(&mut out, state.len() as u32);
            out.extend_from_slice(state);
        }
        out
    }
}
