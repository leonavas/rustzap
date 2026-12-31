// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Keys, MACs and the LTHash. From whatsmeow `appstate/hash.go`, `keys.go` and `lthash/` (MPL-2.0).

use ring::hmac;
use zeroize::Zeroizing;

use super::Operation;
use crate::crypto::hkdf_sha256;
use crate::store::LtHash;

pub(crate) type Mac = [u8; 32];

fn mac(key: &hmac::Key, parts: &[&[u8]]) -> Mac {
    let mut context = hmac::Context::with_key(key);
    parts.iter().for_each(|part| context.update(part));
    let mut out = [0; 32];
    // The content MAC is half of an HMAC-SHA512; the others have exactly 32 bytes.
    out.copy_from_slice(&context.sign().as_ref()[..32]);
    out
}

/// What one app state sync key expands to. No `Debug`: all of it is secret.
pub struct Keys {
    pub(crate) index: hmac::Key,
    pub(crate) value_encryption: Zeroizing<[u8; 32]>,
    pub(crate) value_mac: hmac::Key,
    pub(crate) snapshot_mac: hmac::Key,
    pub(crate) patch_mac: hmac::Key,
}

impl Keys {
    pub fn expand(data: &[u8]) -> Self {
        let raw = Zeroizing::new(expand(data));
        let sha256 = |from: usize| hmac::Key::new(hmac::HMAC_SHA256, &raw[from..from + 32]);
        let mut value_encryption = Zeroizing::new([0; 32]);
        value_encryption.copy_from_slice(&raw[32..64]);
        Self {
            index: sha256(0),
            value_encryption,
            value_mac: hmac::Key::new(hmac::HMAC_SHA512, &raw[64..96]),
            snapshot_mac: sha256(96),
            patch_mac: sha256(128),
        }
    }
}

pub(crate) fn expand(data: &[u8]) -> [u8; 160] {
    hkdf_sha256(data, &[], b"WhatsApp Mutation Keys")
}

pub(crate) fn index_mac(key: &hmac::Key, index: &[u8]) -> Mac {
    mac(key, &[index])
}

/// `content` is the IV and the ciphertext; `key` is for HMAC-SHA512.
pub(crate) fn content_mac(key: &hmac::Key, operation: Operation, content: &[u8], key_id: &[u8]) -> Mac {
    let operation = match operation {
        Operation::Set => 1,
        Operation::Remove => 2,
    };
    mac(key, &[&[operation], key_id, content, &(key_id.len() as u64 + 1).to_be_bytes()])
}

pub(crate) fn snapshot_mac(key: &hmac::Key, state: &HashState, name: &str) -> Mac {
    mac(key, &[&state.hash, &state.version.to_be_bytes(), name.as_bytes()])
}

pub(crate) fn patch_mac<'a>(
    key: &hmac::Key,
    snapshot_mac: &[u8],
    value_macs: impl Iterator<Item = &'a Mac>,
    version: u64,
    name: &str,
) -> Mac {
    let mut context = hmac::Context::with_key(key);
    context.update(snapshot_mac);
    value_macs.for_each(|mac| context.update(mac));
    context.update(&version.to_be_bytes());
    context.update(name.as_bytes());
    let mut out = [0; 32];
    out.copy_from_slice(context.sign().as_ref());
    out
}

/// Version and hash of a collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashState {
    pub version: u64,
    pub hash: LtHash,
}

impl Default for HashState {
    fn default() -> Self {
        Self { version: 0, hash: [0; 128] }
    }
}

/// Adds and removes value MACs from a hash, in any order.
pub(crate) struct LtSum {
    extract: hmac::Key,
    sum: [u16; 64],
}

impl LtSum {
    pub fn new(hash: &LtHash) -> Self {
        let mut sum = [0; 64];
        for (word, bytes) in sum.iter_mut().zip(hash.chunks_exact(2)) {
            *word = u16::from_le_bytes([bytes[0], bytes[1]]);
        }
        Self { extract: hmac::Key::new(hmac::HMAC_SHA256, &[]), sum }
    }

    pub fn hash(&self) -> LtHash {
        let mut out = [0; 128];
        for (word, bytes) in self.sum.iter().zip(out.chunks_exact_mut(2)) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn add(&mut self, value_mac: &Mac) {
        let words = self.words(value_mac);
        self.sum.iter_mut().zip(words).for_each(|(sum, word)| *sum = sum.wrapping_add(word));
    }

    pub fn subtract(&mut self, value_mac: &Mac) {
        let words = self.words(value_mac);
        self.sum.iter_mut().zip(words).for_each(|(sum, word)| *sum = sum.wrapping_sub(word));
    }

    /// HKDF of 128 bytes with an empty salt. This is the hot loop of a sync: it keeps the key of
    /// the empty salt and hashes each block in one call.
    fn words(&self, value_mac: &Mac) -> [u16; 64] {
        const INFO: &[u8; 24] = b"WhatsApp Patch Integrity";
        let key = hmac::Key::new(hmac::HMAC_SHA256, hmac::sign(&self.extract, value_mac).as_ref());
        let mut block = [0; 32 + INFO.len() + 1];
        block[32..56].copy_from_slice(INFO);
        let mut out = [0; 64];
        for (index, words) in out.chunks_exact_mut(16).enumerate() {
            block[56] = index as u8 + 1;
            let tag = hmac::sign(&key, if index == 0 { &block[32..] } else { &block });
            block[..32].copy_from_slice(tag.as_ref());
            for (word, bytes) in words.iter_mut().zip(tag.as_ref().chunks_exact(2)) {
                *word = u16::from_le_bytes([bytes[0], bytes[1]]);
            }
        }
        out
    }
}
