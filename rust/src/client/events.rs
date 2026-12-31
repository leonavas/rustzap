// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;

use crate::binary::Jid;

#[derive(Debug)]
pub enum ClientEvent {
    /// Texts for QR codes, to show one after another. `Client::qr_channel` does the timing.
    Qr(QrTexts),
    /// The secret inside the QR codes changed; the codes of the last `Qr` are no longer valid.
    QrRotated,
    /// The phone scanned the code but has no multi-device support.
    QrScannedWithoutMultidevice,
    PairSuccess(Paired),
    PairError {
        jid: Option<Jid>,
        error: crate::Error,
    },
    /// Ask for a new phone code: the server dropped the current one.
    PairCodeRefresh {
        force_manual: bool,
    },
    /// The phone wants a passkey, which this port does not support.
    PasskeyRequired,
    /// Logged in and ready. It comes again after each reconnect.
    Connected,
    /// The connection fell; the client reconnects by itself.
    Disconnected,
    KeepAliveTimeout {
        failures: u32,
    },
    KeepAliveRestored,
    /// The device was unlinked. The store is already erased.
    LoggedOut {
        reason: ConnectFailure,
    },
    /// The server refused the first login of the device that came from the Go bridge. The store is
    /// empty and ready to pair; the history of the account must stay. See `Store::adopt_previous`.
    ImportRefused {
        reason: ConnectFailure,
    },
    /// Another client uses the same keys. No reconnect.
    StreamReplaced,
    TemporaryBan {
        code: TempBan,
        expires_in: i64,
    },
    /// The server refuses this version of the client.
    ClientOutdated,
    ConnectFailure {
        reason: ConnectFailure,
        message: String,
    },
    StreamError {
        code: String,
    },
    /// What waited on the server while offline.
    OfflineSyncPreview {
        total: i64,
        app_data: i64,
        messages: i64,
        notifications: i64,
        receipts: i64,
    },
    OfflineSyncCompleted {
        count: i64,
    },
}

#[derive(Clone)]
pub struct Paired {
    pub jid: Jid,
    pub lid: Option<Jid>,
    pub business_name: String,
    pub platform: String,
}

debug_only! {
    Paired { jid, lid, platform }
}

/// They hold the secret that authenticates the pairing, so `Debug` shows only how many there are.
#[derive(Clone, PartialEq, Eq)]
pub struct QrTexts(pub Vec<String>);

impl fmt::Debug for QrTexts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} codes", self.0.len())
    }
}

/// The `reason` of a refused login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectFailure(pub u16);

impl ConnectFailure {
    pub const LOGGED_OUT: Self = Self(401);
    pub const TEMP_BANNED: Self = Self(402);
    pub const MAIN_DEVICE_GONE: Self = Self(403);
    pub const CLIENT_OUTDATED: Self = Self(405);
    pub const UNKNOWN_LOGOUT: Self = Self(406);
    pub const INTERNAL_ERROR: Self = Self(500);
    pub const UNAVAILABLE: Self = Self(503);

    pub fn is_logged_out(self) -> bool {
        matches!(self, Self::LOGGED_OUT | Self::MAIN_DEVICE_GONE | Self::UNKNOWN_LOGOUT)
    }

    /// The server's own trouble; the reconnect solves it.
    pub fn is_temporary(self) -> bool {
        matches!(self, Self::INTERNAL_ERROR | Self::UNAVAILABLE)
    }
}

/// Why the server refused a connection for good. See `Client::refusal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: ConnectFailure,
    /// Seconds until the end of a temporary ban. 0 when the server gave none.
    pub expires_in: i64,
    pub message: String,
}

impl fmt::Display for ConnectFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.0 {
            401 => "logged out from another device",
            402 => "account temporarily banned",
            403 => "primary device was logged out",
            405 => "client is out of date",
            406 => "logged out for unknown reason",
            409 => "client user agent was rejected",
            _ => "unknown error",
        };
        write!(f, "{}: {text}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempBan(pub i64);

impl fmt::Display for TempBan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.0 {
            101 => "too many messages to people who do not have you in their address books",
            102 => "too many people blocked you",
            103 => "too many groups with people who do not have you in their address books",
            104 => "the same message to too many people",
            106 => "too many messages to a broadcast list",
            _ => "possible violation of the terms of service",
        };
        write!(f, "{}: {text}", self.0)
    }
}
