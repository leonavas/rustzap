// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use crate::crypto::{CryptoError, Gcm, hkdf_sha256, sha256, shared_secret};

/// Exactly 32 bytes, so it is the first hash as is.
const PATTERN: &[u8; 32] = b"Noise_XX_25519_AESGCM_SHA256\0\0\0\0";

pub(super) fn nonce(counter: u32) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[8..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

/// The symmetric state of the Noise handshake.
pub(super) struct NoiseHandshake {
    hash: [u8; 32],
    salt: [u8; 32],
    key: Gcm,
    counter: u32,
}

impl NoiseHandshake {
    pub fn new(header: &[u8]) -> Self {
        let mut state = Self { hash: *PATTERN, salt: *PATTERN, key: Gcm::new(PATTERN), counter: 0 };
        state.authenticate(header);
        state
    }

    pub fn authenticate(&mut self, data: &[u8]) {
        self.hash = sha256(&[&self.hash, data]);
    }

    fn next_nonce(&mut self) -> [u8; 12] {
        self.counter += 1;
        nonce(self.counter - 1)
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = self.next_nonce();
        let ciphertext = self.key.seal(nonce, &self.hash, plaintext)?;
        self.authenticate(&ciphertext);
        Ok(ciphertext)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = self.next_nonce();
        let plaintext = self.key.open(nonce, &self.hash, ciphertext)?;
        self.authenticate(ciphertext);
        Ok(plaintext)
    }

    pub fn mix_shared_secret(&mut self, private: &[u8; 32], public: &[u8; 32]) -> Result<(), CryptoError> {
        let secret = shared_secret(private, public)?;
        let (salt, key) = self.expand(&secret[..]);
        self.salt = salt;
        self.key = Gcm::new(&key);
        self.counter = 0;
        Ok(())
    }

    fn expand(&self, data: &[u8]) -> ([u8; 32], [u8; 32]) {
        let out: [u8; 64] = hkdf_sha256(data, &self.salt, &[]);
        let (mut first, mut second) = ([0; 32], [0; 32]);
        first.copy_from_slice(&out[..32]);
        second.copy_from_slice(&out[32..]);
        (first, second)
    }

    /// The transport keys: write, read.
    pub fn finish(self) -> ([u8; 32], [u8; 32]) {
        self.expand(&[])
    }
}
