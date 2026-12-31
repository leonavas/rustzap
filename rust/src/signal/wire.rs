//! The four Signal messages. Field numbers come from the parity vectors.

use super::Error;
use crate::crypto::{DJB_TYPE, SIGNATURE_LEN};
use crate::proto::wire::{Reader, Value, put_bytes_field, put_varint_field};

/// High half: version of the message; low half: highest version of the sender.
const VERSION: u8 = 0x33;
pub const MAC_LEN: usize = 8;

fn put_key(out: &mut Vec<u8>, number: u32, key: &[u8; 32]) {
    let mut typed = [DJB_TYPE; 33];
    typed[1..].copy_from_slice(key);
    put_bytes_field(out, number, &typed);
}

fn parse_key(data: &[u8]) -> Result<[u8; 32], Error> {
    match data.split_first() {
        Some((&DJB_TYPE, key)) => key.try_into().map_err(|_| Error::InvalidMessage),
        _ => Err(Error::InvalidMessage),
    }
}

/// Reads the fields 1 to `N` of a protobuf, last one wins.
fn fields<const N: usize>(data: &[u8]) -> Result<[Option<Value<'_>>; N], Error> {
    let mut out = [None; N];
    let mut reader = Reader::new(data);
    while !reader.is_done() {
        let (number, value) = reader.field().map_err(|_| Error::InvalidMessage)?;
        if let Some(slot) = out.get_mut(number as usize - 1) {
            *slot = Some(value);
        }
    }
    Ok(out)
}

fn bytes(value: Option<Value<'_>>) -> Result<&[u8], Error> {
    match value {
        Some(Value::Bytes(data)) => Ok(data),
        _ => Err(Error::InvalidMessage),
    }
}

fn number(value: Option<Value<'_>>) -> Result<u32, Error> {
    match value {
        Some(Value::Varint(value)) => Ok(value as u32),
        _ => Err(Error::InvalidMessage),
    }
}

fn check_version(data: &[u8]) -> Result<&[u8], Error> {
    let (&version, rest) = data.split_first().ok_or(Error::InvalidMessage)?;
    if version >> 4 == VERSION >> 4 { Ok(rest) } else { Err(Error::UnknownVersion) }
}

pub struct SignalMessage<'a> {
    pub ratchet: [u8; 32],
    pub counter: u32,
    pub ciphertext: &'a [u8],
    /// What the MAC covers after the identities.
    pub authenticated: &'a [u8],
    pub mac: &'a [u8],
}

impl<'a> SignalMessage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let (authenticated, mac) = data.split_last_chunk::<MAC_LEN>().ok_or(Error::InvalidMessage)?;
        let [ratchet, counter, _, ciphertext] = fields(check_version(authenticated)?)?;
        Ok(Self {
            ratchet: parse_key(bytes(ratchet)?)?,
            counter: number(counter)?,
            ciphertext: bytes(ciphertext)?,
            authenticated,
            mac,
        })
    }

    /// Without the MAC, which the caller appends.
    pub fn encode(ratchet: &[u8; 32], counter: u32, previous_counter: u32, ciphertext: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(ciphertext.len() + 64);
        out.push(VERSION);
        put_key(&mut out, 1, ratchet);
        put_varint_field(&mut out, 2, counter.into());
        put_varint_field(&mut out, 3, previous_counter.into());
        put_bytes_field(&mut out, 4, ciphertext);
        out
    }
}

pub struct PreKeyMessage<'a> {
    pub prekey_id: Option<u32>,
    pub base_key: [u8; 32],
    pub identity_key: [u8; 32],
    pub signed_prekey_id: u32,
    pub message: SignalMessage<'a>,
}

impl<'a> PreKeyMessage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let [prekey_id, base_key, identity_key, message, _, signed_prekey_id] = fields(check_version(data)?)?;
        Ok(Self {
            prekey_id: prekey_id.map(|id| number(Some(id))).transpose()?,
            base_key: parse_key(bytes(base_key)?)?,
            identity_key: parse_key(bytes(identity_key)?)?,
            signed_prekey_id: number(signed_prekey_id)?,
            message: SignalMessage::parse(bytes(message)?)?,
        })
    }

    pub fn encode(
        prekey_id: Option<u32>,
        base_key: &[u8; 32],
        identity_key: &[u8; 32],
        message: &[u8],
        registration_id: u32,
        signed_prekey_id: u32,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(message.len() + 96);
        out.push(VERSION);
        if let Some(id) = prekey_id {
            put_varint_field(&mut out, 1, id.into());
        }
        put_key(&mut out, 2, base_key);
        put_key(&mut out, 3, identity_key);
        put_bytes_field(&mut out, 4, message);
        put_varint_field(&mut out, 5, registration_id.into());
        put_varint_field(&mut out, 6, signed_prekey_id.into());
        out
    }
}

pub struct SenderKeyMessage<'a> {
    pub key_id: u32,
    pub iteration: u32,
    pub ciphertext: &'a [u8],
    pub signed: &'a [u8],
    pub signature: &'a [u8; SIGNATURE_LEN],
}

impl<'a> SenderKeyMessage<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let (signed, signature) = data.split_last_chunk().ok_or(Error::InvalidMessage)?;
        let [key_id, iteration, ciphertext] = fields(check_version(signed)?)?;
        Ok(Self {
            key_id: number(key_id)?,
            iteration: number(iteration)?,
            ciphertext: bytes(ciphertext)?,
            signed,
            signature,
        })
    }

    /// Without the signature, which the caller appends.
    pub fn encode(key_id: u32, iteration: u32, ciphertext: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(ciphertext.len() + 96);
        out.push(VERSION);
        put_varint_field(&mut out, 1, key_id.into());
        put_varint_field(&mut out, 2, iteration.into());
        put_bytes_field(&mut out, 3, ciphertext);
        out
    }
}

pub struct Distribution {
    pub key_id: u32,
    pub iteration: u32,
    pub chain_key: [u8; 32],
    pub signing_key: [u8; 32],
}

impl Distribution {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let [key_id, iteration, chain_key, signing_key] = fields(check_version(data)?)?;
        Ok(Self {
            key_id: number(key_id)?,
            iteration: number(iteration)?,
            chain_key: bytes(chain_key)?.try_into().map_err(|_| Error::InvalidMessage)?,
            signing_key: parse_key(bytes(signing_key)?)?,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(96);
        out.push(VERSION);
        put_varint_field(&mut out, 1, self.key_id.into());
        put_varint_field(&mut out, 2, self.iteration.into());
        put_bytes_field(&mut out, 3, &self.chain_key);
        put_key(&mut out, 4, &self.signing_key);
        out
    }
}
