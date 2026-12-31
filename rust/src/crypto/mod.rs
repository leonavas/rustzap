// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Every primitive the port uses, in one place. MACs are compared in constant time.

mod cbc;
mod curve;
mod gcm;
mod hash;

pub use cbc::{CbcDecryptor, CbcEncryptor, cbc_decrypt, cbc_encrypt, ctr_xor};
pub use curve::{KeyPair, PreKey, SIGNATURE_LEN, shared_secret, verify};
pub use gcm::Gcm;
pub use hash::{
    HmacSha256, Sha256, hkdf_sha256, hkdf_sha256_into, hmac_sha256, hmac_sha256_verify, hmac_sha512, md5,
    pbkdf2_sha256, sha256, sha512,
};

use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};
use subtle::ConstantTimeEq;

/// First byte of a serialized Curve25519 public key.
pub const DJB_TYPE: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    /// Wrong key, tampered data or wrong associated data.
    Authentication,
    InvalidLength,
    InvalidPadding,
    /// The peer's public key gives an all-zero shared secret.
    WeakKey,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Authentication => "authentication failed",
            Self::InvalidLength => "invalid length",
            Self::InvalidPadding => "invalid padding",
            Self::WeakKey => "weak public key",
        })
    }
}

impl std::error::Error for CryptoError {}

pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    fill_random(&mut out);
    out
}

pub fn fill_random(out: &mut [u8]) {
    SystemRandom::new().fill(out).expect("the system has no randomness");
}

/// Constant time for equal lengths; use it for every MAC and hash that came from the network.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}
