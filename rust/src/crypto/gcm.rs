// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};

use super::CryptoError;

/// AES-256-GCM. The caller guarantees that a nonce is never used twice with the same key.
pub struct Gcm(LessSafeKey);

impl Gcm {
    pub const TAG_LEN: usize = 16;

    pub fn new(key: &[u8; 32]) -> Self {
        Self(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("the key has 32 bytes")))
    }

    /// Encrypts `data[from..]` in place and appends the tag.
    pub fn seal_in_place(
        &self,
        nonce: [u8; 12],
        aad: &[u8],
        data: &mut Vec<u8>,
        from: usize,
    ) -> Result<(), CryptoError> {
        let tag = self
            .0
            .seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut data[from..])
            .map_err(|_| CryptoError::InvalidLength)?;
        data.extend_from_slice(tag.as_ref());
        Ok(())
    }

    pub fn seal(&self, nonce: [u8; 12], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut data = Vec::with_capacity(plaintext.len() + Self::TAG_LEN);
        data.extend_from_slice(plaintext);
        self.seal_in_place(nonce, aad, &mut data, 0)?;
        Ok(data)
    }

    pub fn open_in_place<'a>(
        &self,
        nonce: [u8; 12],
        aad: &[u8],
        data: &'a mut [u8],
    ) -> Result<&'a mut [u8], CryptoError> {
        self.0
            .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), data)
            .map_err(|_| CryptoError::Authentication)
    }

    pub fn open(&self, nonce: [u8; 12], aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut data = ciphertext.to_vec();
        let len = self.open_in_place(nonce, aad, &mut data)?.len();
        data.truncate(len);
        Ok(data)
    }
}
