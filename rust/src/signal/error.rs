use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NoSession,
    NoSenderKey,
    /// There are sender keys of this sender, but not the one that the message names.
    UnknownSenderKey,
    UntrustedIdentity,
    InvalidSignature,
    InvalidMessage,
    InvalidMac,
    UnknownVersion,
    NoPreKey,
    DuplicateMessage,
    TooFarInFuture,
    InvalidSession,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSession => f.write_str("no signal session"),
            Self::NoSenderKey => f.write_str("no sender key for this group and sender"),
            Self::UnknownSenderKey => f.write_str("the message uses an unknown sender key"),
            Self::UntrustedIdentity => f.write_str("the identity key changed"),
            Self::InvalidSignature => f.write_str("invalid signature"),
            Self::InvalidMessage => f.write_str("malformed signal message"),
            Self::InvalidMac => f.write_str("signal message authentication failed"),
            Self::UnknownVersion => f.write_str("unknown signal message version"),
            Self::NoPreKey => f.write_str("the message uses a prekey that is not in the store"),
            Self::DuplicateMessage => f.write_str("the message key was already used"),
            Self::TooFarInFuture => f.write_str("message counter too far ahead"),
            Self::InvalidSession => f.write_str("stored session is damaged"),
        }
    }
}

impl std::error::Error for Error {}
