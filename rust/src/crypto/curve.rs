// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! X25519 and XEdDSA, from the public Signal specification "The XEdDSA and VXEdDSA Signature Schemes".

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::montgomery::MontgomeryPoint;
use curve25519_dalek::scalar::{Scalar, clamp_integer};
use zeroize::Zeroizing;

use super::{CryptoError, DJB_TYPE, random, sha512};

pub const SIGNATURE_LEN: usize = 64;

/// A Curve25519 pair. No `Debug`: the private key must not reach a log.
#[derive(Clone)]
pub struct KeyPair {
    public: [u8; 32],
    private: Zeroizing<[u8; 32]>,
}

impl KeyPair {
    pub fn generate() -> Self {
        Self::from_random(random())
    }

    pub(crate) fn from_random(bytes: [u8; 32]) -> Self {
        Self::from_private(clamp_integer(bytes))
    }

    /// Only the public half, for vectors that do not have the other.
    #[cfg(test)]
    pub(crate) fn with_public(public: [u8; 32]) -> Self {
        Self { public, private: Zeroizing::new([0; 32]) }
    }

    pub fn from_private(private: [u8; 32]) -> Self {
        let public = EdwardsPoint::mul_base_clamped(private).to_montgomery().to_bytes();
        Self { public, private: Zeroizing::new(private) }
    }

    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    pub fn private(&self) -> &[u8; 32] {
        &self.private
    }

    pub fn agree(&self, their_public: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        shared_secret(&self.private, their_public)
    }

    pub fn sign(&self, message: &[&[u8]]) -> [u8; SIGNATURE_LEN] {
        self.sign_with(message, &random())
    }

    /// XEdDSA with the 64 random bytes given, for reproducible vectors. Use `sign` for the rest.
    ///
    /// The final specification negates the key when its Edwards point is negative. Go's signer keeps
    /// the key, hashes its raw bytes and puts the sign in the spare bit of `s`. Every WhatsApp
    /// client accepts both, but only this form gives the same bytes as Go.
    pub fn sign_with(&self, message: &[&[u8]], nonce: &[u8; 64]) -> [u8; SIGNATURE_LEN] {
        const HASH1_PREFIX: [u8; 32] = {
            let mut prefix = [0xff; 32];
            prefix[0] = 0xfe;
            prefix
        };
        let clamped = Zeroizing::new(clamp_integer(*self.private));
        let secret = Zeroizing::new(Scalar::from_bytes_mod_order(*clamped));
        let public = EdwardsPoint::mul_base(&secret).compress().to_bytes();

        let mut parts: Vec<&[u8]> = Vec::with_capacity(message.len() + 3);
        parts.extend([&HASH1_PREFIX[..], &clamped[..]]);
        parts.extend(message);
        parts.push(nonce);
        let r = Zeroizing::new(Scalar::from_bytes_mod_order_wide(&sha512(&parts)));
        let big_r = EdwardsPoint::mul_base(&r).compress().to_bytes();

        parts.clear();
        parts.extend([&big_r[..], &public[..]]);
        parts.extend(message);
        let h = Scalar::from_bytes_mod_order_wide(&sha512(&parts));
        let s = *r + h * *secret;

        let mut signature = [0; SIGNATURE_LEN];
        signature[..32].copy_from_slice(&big_r);
        signature[32..].copy_from_slice(s.as_bytes());
        signature[63] |= public[31] & 0x80;
        signature
    }
}

/// X25519. Fails on low-order points, as the Go curve25519 package does.
pub fn shared_secret(private: &[u8; 32], public: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let secret = Zeroizing::new(MontgomeryPoint(*public).mul_clamped(*private).to_bytes());
    if super::ct_eq(&secret[..], &[0; 32]) { Err(CryptoError::WeakKey) } else { Ok(secret) }
}

pub fn verify(public: &[u8; 32], message: &[&[u8]], signature: &[u8; SIGNATURE_LEN]) -> bool {
    let mut r = [0; 32];
    let mut s = [0; 32];
    r.copy_from_slice(&signature[..32]);
    s.copy_from_slice(&signature[32..]);
    // Signers older than the XEdDSA spec put the sign of the Edwards key in this spare bit.
    let sign = s[31] >> 7;
    s[31] &= 0x7f;

    let Some(point) = MontgomeryPoint(*public).to_edwards(sign) else { return false };
    let Some(s) = Option::<Scalar>::from(Scalar::from_canonical_bytes(s)) else { return false };
    let key = point.compress().to_bytes();
    let mut parts: Vec<&[u8]> = Vec::with_capacity(message.len() + 2);
    parts.extend([&r[..], &key[..]]);
    parts.extend(message);
    let h = Scalar::from_bytes_mod_order_wide(&sha512(&parts));
    EdwardsPoint::vartime_double_scalar_mul_basepoint(&-h, &point, &s).compress() == CompressedEdwardsY(r)
}

/// A one-time prekey, or the signed one when `signature` is set.
#[derive(Clone)]
pub struct PreKey {
    pub id: u32,
    pub pair: KeyPair,
    pub signature: Option<[u8; SIGNATURE_LEN]>,
}

impl PreKey {
    pub fn generate(id: u32) -> Self {
        Self { id, pair: KeyPair::generate(), signature: None }
    }

    pub fn generate_signed(id: u32, identity: &KeyPair) -> Self {
        let pair = KeyPair::generate();
        let signature = identity.sign(&[&[DJB_TYPE], pair.public()]);
        Self { id, pair, signature: Some(signature) }
    }
}
