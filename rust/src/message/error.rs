// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidDisappearingTimer,
    BroadcastListUnsupported,
    UnknownServer,
    RecipientHasDevice,
    NoPermissionInGroup,
    RecipientNotOnWhatsApp,
    InvalidPadding,
    SecretNotFound,
    /// A retry receipt names a message that is not in the store.
    NotFound,
    WrongMessageKind,
    NoPrivacyToken,
    /// The code in the server's acknowledgement.
    Rejected(u16),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDisappearingTimer => f.write_str("invalid disappearing timer"),
            Self::BroadcastListUnsupported => f.write_str("sending to broadcast lists is not supported"),
            Self::UnknownServer => f.write_str("unknown recipient server"),
            Self::RecipientHasDevice => f.write_str("the recipient must have no device part"),
            Self::NoPermissionInGroup => f.write_str("no permission to send that message in the group"),
            Self::RecipientNotOnWhatsApp => f.write_str("the recipient is not on WhatsApp"),
            Self::InvalidPadding => f.write_str("invalid message padding"),
            Self::SecretNotFound => f.write_str("secret of the original message not found"),
            Self::NotFound => f.write_str("sent message not found"),
            Self::WrongMessageKind => f.write_str("the message is not of the expected kind"),
            Self::NoPrivacyToken => f.write_str("no privacy token"),
            Self::Rejected(code) => write!(f, "server refused the message with error {code}"),
        }
    }
}

impl std::error::Error for Error {}
