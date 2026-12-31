// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    MissingPreviousValue,
    MismatchingLtHash,
    MismatchingPatchMac,
    MismatchingContentMac,
    MismatchingIndexMac,
    KeyNotFound,
    UpdateRejected,
    RateLimited,
    /// The collection has no version here, so the server would refuse a change. Fetch it first.
    NotSynced,
    /// The server or the phone sent something of the wrong shape.
    Malformed(&'static str),
}

impl Error {
    /// The local copy strayed from the server's: a full sync, or a recovery by the phone, solves it.
    pub fn is_broken_copy(self) -> bool {
        matches!(
            self,
            Self::MissingPreviousValue
                | Self::MismatchingLtHash
                | Self::MismatchingPatchMac
                | Self::MismatchingContentMac
                | Self::MismatchingIndexMac
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPreviousValue => f.write_str("missing value MAC of the previous SET"),
            Self::MismatchingLtHash => f.write_str("mismatching LTHash"),
            Self::MismatchingPatchMac => f.write_str("mismatching patch MAC"),
            Self::MismatchingContentMac => f.write_str("mismatching content MAC"),
            Self::MismatchingIndexMac => f.write_str("mismatching index MAC"),
            Self::KeyNotFound => f.write_str("app state key not found"),
            Self::UpdateRejected => f.write_str("server refused the app state update"),
            Self::RateLimited => f.write_str("app state fetch is rate limited"),
            Self::NotSynced => f.write_str("app state collection is not synced yet"),
            Self::Malformed(what) => write!(f, "app state has an invalid {what}"),
        }
    }
}

impl std::error::Error for Error {}
