// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    ProfilePictureUnauthorized,
    ProfilePictureNotSet,
    NotInGroup,
    GroupNotFound,
    InvalidImage,
    NoPushName,
    UnsupportedFormat,
    /// Error of the MEX (GraphQL) answer.
    Mex(i64),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProfilePictureUnauthorized => f.write_str("the profile picture is hidden from you"),
            Self::ProfilePictureNotSet => f.write_str("no profile picture"),
            Self::NotInGroup => f.write_str("not a participant of the group"),
            Self::GroupNotFound => f.write_str("the group does not exist"),
            Self::InvalidImage => f.write_str("not a valid image"),
            Self::NoPushName => f.write_str("no push name set"),
            Self::UnsupportedFormat => f.write_str("the answer uses the argo format"),
            Self::Mex(code) => write!(f, "MEX query failed with code {code}"),
        }
    }
}

impl std::error::Error for Error {}
