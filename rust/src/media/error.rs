// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The message has no path, no key or no hash.
    NoUrl,
    InvalidUrl,
    /// The server gave no host for media.
    NoHosts,
    TooShort,
    /// Larger than the limit of the caller.
    TooLarge,
    InvalidHmac,
    /// Of the encrypted file.
    InvalidEncHash,
    /// Of the plaintext.
    InvalidHash,
    Cancelled,
    NotAvailableOnPhone,
    /// The code that the phone sent.
    UnknownRetryError(i64),
    /// 404 and 410 mean the file expired on the server; 403 means the URL did.
    Status(u16),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoUrl => f.write_str("no media URL, key or hash"),
            Self::InvalidUrl => f.write_str("invalid media URL"),
            Self::NoHosts => f.write_str("no media host"),
            Self::TooShort => f.write_str("file too short"),
            Self::TooLarge => f.write_str("file too large"),
            Self::InvalidHmac => f.write_str("invalid media HMAC"),
            Self::InvalidEncHash => f.write_str("hash of the encrypted media does not match"),
            Self::InvalidHash => f.write_str("media hash does not match"),
            Self::Cancelled => f.write_str("media transfer cancelled"),
            Self::NotAvailableOnPhone => f.write_str("the phone no longer has the media"),
            Self::UnknownRetryError(code) => write!(f, "unknown media retry error {code}"),
            Self::Status(status) => write!(f, "media server answered {status}"),
        }
    }
}

impl std::error::Error for Error {}
