// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::num::NonZeroU32;

use ring::{digest, hmac, pbkdf2};

use super::{CryptoError, ct_eq};

fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    out.copy_from_slice(&bytes[..N]);
    out
}

/// Hashes the concatenation of the parts.
pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    parts.iter().for_each(|part| hash.update(part));
    hash.finish()
}

pub fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut hash = digest::Context::new(&digest::SHA512);
    parts.iter().for_each(|part| hash.update(part));
    array(hash.finish().as_ref())
}

pub struct Sha256(digest::Context);

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self(digest::Context::new(&digest::SHA256))
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> [u8; 32] {
        array(self.0.finish().as_ref())
    }
}

pub struct HmacSha256(hmac::Context);

impl HmacSha256 {
    pub fn new(key: &[u8]) -> Self {
        Self(hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key)))
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> [u8; 32] {
        array(self.0.sign().as_ref())
    }
}

pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = HmacSha256::new(key);
    parts.iter().for_each(|part| mac.update(part));
    mac.finish()
}

pub fn hmac_sha512(key: &[u8], parts: &[&[u8]]) -> [u8; 64] {
    let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA512, key));
    parts.iter().for_each(|part| mac.update(part));
    array(mac.sign().as_ref())
}

/// Accepts a truncated tag of `tag_len` bytes; the tag's length is checked.
pub fn hmac_sha256_verify(key: &[u8], parts: &[&[u8]], tag: &[u8], tag_len: usize) -> Result<(), CryptoError> {
    if tag.len() != tag_len || !(8..=32).contains(&tag_len) {
        return Err(CryptoError::InvalidLength);
    }
    if ct_eq(&hmac_sha256(key, parts)[..tag_len], tag) { Ok(()) } else { Err(CryptoError::Authentication) }
}

pub fn hkdf_sha256<const N: usize>(key: &[u8], salt: &[u8], info: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    hkdf_sha256_into(key, salt, info, &mut out);
    out
}

/// RFC 5869. Panics above 8160 bytes, a length the caller always fixes.
pub fn hkdf_sha256_into(key: &[u8], salt: &[u8], info: &[u8], out: &mut [u8]) {
    let extracted = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, salt), key);
    let expander = hmac::Key::new(hmac::HMAC_SHA256, extracted.as_ref());
    let mut previous: Option<hmac::Tag> = None;
    assert!(out.len() <= 255 * 32);
    for (index, chunk) in out.chunks_mut(32).enumerate() {
        let mut block = hmac::Context::with_key(&expander);
        if let Some(previous) = &previous {
            block.update(previous.as_ref());
        }
        block.update(info);
        block.update(&[index as u8 + 1]);
        let tag = block.sign();
        chunk.copy_from_slice(&tag.as_ref()[..chunk.len()]);
        previous = Some(tag);
    }
}

pub fn pbkdf2_sha256<const N: usize>(password: &[u8], salt: &[u8], rounds: NonZeroU32) -> [u8; N] {
    let mut out = [0; N];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, salt, password, &mut out);
    out
}

/// Only for the client version hash that the registration payload carries.
pub fn md5(data: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    Md5::digest(data).into()
}
