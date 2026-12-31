// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

use crate::binary::BinaryError;
use crate::client::PairError;
use crate::crypto::CryptoError;
use crate::proto::DecodeError;
use crate::socket::HandshakeError;
use crate::store::StoreError;
use crate::{appstate, info, media, message, signal};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The server's answer to a refused query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IqError {
    pub code: u16,
    pub text: String,
}

impl fmt::Display for IqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "server returned error {}: {}", self.code, self.text)
    }
}

#[derive(Debug)]
pub enum Error {
    NotConnected,
    AlreadyConnected,
    /// The connection ended before the answer came.
    Disconnected,
    TimedOut,
    /// The store has no paired device.
    NotLoggedIn,
    /// The store already has a paired device.
    AlreadyPaired,
    Iq(IqError),
    /// The server's answer lacks this part.
    MissingElement(&'static str),
    InvalidArgument(&'static str),
    Io(std::io::Error),
    Binary(BinaryError),
    Proto(DecodeError),
    Crypto(CryptoError),
    Handshake(HandshakeError),
    Store(StoreError),
    Pair(PairError),
    Signal(signal::Error),
    Message(message::Error),
    AppState(appstate::Error),
    Info(info::Error),
    Media(media::Error),
}

impl Error {
    /// The code of a refused query, for the few that mean something (404 no picture, 429 slow down).
    pub fn iq_code(&self) -> Option<u16> {
        match self {
            Self::Iq(error) => Some(error.code),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("not connected"),
            Self::AlreadyConnected => f.write_str("already connected"),
            Self::Disconnected => f.write_str("disconnected before the answer"),
            Self::TimedOut => f.write_str("timed out"),
            Self::NotLoggedIn => f.write_str("no paired device in the store"),
            Self::AlreadyPaired => f.write_str("the store already has a paired device"),
            Self::Iq(error) => error.fmt(f),
            Self::MissingElement(name) => write!(f, "server answer without {name}"),
            Self::InvalidArgument(text) => write!(f, "invalid argument: {text}"),
            Self::Io(error) => error.fmt(f),
            Self::Binary(error) => error.fmt(f),
            Self::Proto(error) => error.fmt(f),
            Self::Crypto(error) => error.fmt(f),
            Self::Handshake(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
            Self::Pair(error) => error.fmt(f),
            Self::Signal(error) => error.fmt(f),
            Self::Message(error) => error.fmt(f),
            Self::AppState(error) => error.fmt(f),
            Self::Info(error) => error.fmt(f),
            Self::Media(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

macro_rules! from_error {
    ($($ty:ty => $variant:ident),* $(,)?) => {$(
        impl From<$ty> for Error {
            fn from(error: $ty) -> Self {
                Self::$variant(error)
            }
        }
    )*};
}

from_error! {
    IqError => Iq,
    std::io::Error => Io,
    BinaryError => Binary,
    DecodeError => Proto,
    CryptoError => Crypto,
    HandshakeError => Handshake,
    StoreError => Store,
    PairError => Pair,
    signal::Error => Signal,
    message::Error => Message,
    appstate::Error => AppState,
    info::Error => Info,
    media::Error => Media,
}
