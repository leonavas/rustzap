// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use aes::Aes256;
use aes::cipher::{Array, BlockCipherEncrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit};

use super::CryptoError;

const BLOCK: usize = 16;

/// Streaming AES-256-CBC for media; the caller feeds whole blocks and does the padding.
pub struct CbcEncryptor(cbc::Encryptor<Aes256>);

impl CbcEncryptor {
    pub fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
        Self(cbc::Encryptor::new(&(*key).into(), &(*iv).into()))
    }

    pub fn encrypt_blocks(&mut self, data: &mut [u8]) -> Result<(), CryptoError> {
        let (blocks, rest) = Array::slice_as_chunks_mut(data);
        if !rest.is_empty() {
            return Err(CryptoError::InvalidLength);
        }
        self.0.encrypt_blocks(blocks);
        Ok(())
    }
}

pub struct CbcDecryptor(cbc::Decryptor<Aes256>);

impl CbcDecryptor {
    pub fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
        Self(cbc::Decryptor::new(&(*key).into(), &(*iv).into()))
    }

    pub fn decrypt_blocks(&mut self, data: &mut [u8]) -> Result<(), CryptoError> {
        let (blocks, rest) = Array::slice_as_chunks_mut(data);
        if !rest.is_empty() {
            return Err(CryptoError::InvalidLength);
        }
        self.0.decrypt_blocks(blocks);
        Ok(())
    }

    /// How many bytes at the end of the plaintext are padding. Like Go, it does not check the
    /// padding bytes: the MAC came first, and some senders do not follow PKCS#7.
    pub fn padding_len(plaintext_end: &[u8]) -> Result<usize, CryptoError> {
        let &pad = plaintext_end.last().ok_or(CryptoError::InvalidPadding)?;
        let len = usize::from(pad);
        if len > plaintext_end.len() { Err(CryptoError::InvalidPadding) } else { Ok(len) }
    }
}

/// AES-256-CBC with PKCS#7 padding.
pub fn cbc_encrypt(key: &[u8; 32], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let pad = BLOCK - plaintext.len() % BLOCK;
    let mut data = Vec::with_capacity(plaintext.len() + pad);
    data.extend_from_slice(plaintext);
    data.resize(plaintext.len() + pad, pad as u8);
    CbcEncryptor::new(key, iv).encrypt_blocks(&mut data).expect("the data is padded to whole blocks");
    data
}

/// Check the MAC first: CBC does not authenticate.
pub fn cbc_decrypt(key: &[u8; 32], iv: &[u8; 16], mut data: Vec<u8>) -> Result<Vec<u8>, CryptoError> {
    if data.is_empty() {
        return Err(CryptoError::InvalidLength);
    }
    CbcDecryptor::new(key, iv).decrypt_blocks(&mut data)?;
    let pad = CbcDecryptor::padding_len(&data)?;
    data.truncate(data.len() - pad);
    Ok(data)
}

/// AES-256-CTR with a 128-bit big-endian counter; only the pairing code uses it, for 32 bytes.
pub fn ctr_xor(key: &[u8; 32], iv: &[u8; 16], data: &mut [u8]) {
    let cipher = Aes256::new(&(*key).into());
    let mut counter = u128::from_be_bytes(*iv);
    for chunk in data.chunks_mut(BLOCK) {
        let mut block = counter.to_be_bytes().into();
        cipher.encrypt_block(&mut block);
        chunk.iter_mut().zip(block.iter()).for_each(|(b, k)| *b ^= k);
        counter = counter.wrapping_add(1);
    }
}
