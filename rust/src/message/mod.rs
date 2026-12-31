// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Receiving, sending, receipts, retries, prekeys, message secrets and privacy tokens.

mod asks;
mod build;
mod error;
mod events;
mod kind;
pub(crate) mod padding;
mod prekeys;
mod protocol;
mod queue;
mod receipt;
mod receive;
pub(crate) mod reporting;
mod retry;
pub(crate) mod secret;
mod send;
mod source;
mod tokens;

pub use build::{build_edit, build_history_request, build_poll};
pub use error::Error;
pub use events::{DecryptFailMode, Event, Message, Receipt, Revoke, UnavailableKind, Undecryptable};
pub use secret::hash_poll_options;
pub use send::{SendOptions, Sent, participant_hash};

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, AtomicU8};
use std::sync::{Arc, Mutex};

use crate::binary::Jid;
use crate::client::Module;
use crate::{Client, Result};

pub const MODULE: Module = Module {
    name: "message",
    nodes: &[
        ("message", receive::handle_message),
        ("status", receive::handle_message),
        ("appdata", receive::handle_message),
        ("receipt", receipt::handle_receipt),
    ],
    notifications: &[("encrypt", prekeys::handle_notification), ("privacy_token", tokens::handle_notification)],
    before_active: Some(before_active),
    on_connected: None,
    on_disconnected: Some(receive::disconnected),
};

/// Caches of this module, in `Client::message`.
#[derive(Default)]
pub struct State {
    /// Held from the encryption of a message until the server has it.
    sending: Mutex<()>,
    /// Ciphertext hashes of delivered messages. The next transaction clears their plaintexts, which
    /// saves one disk sync per message.
    delivered: Mutex<Vec<[u8; 32]>>,
    last_cleanup: AtomicI64,
    last_prekey_upload: Mutex<i64>,
    issued_tokens: Mutex<HashMap<Jid, i64>>,
    /// 0 off, 1 online, 2 forced.
    active_receipts: AtomicU8,
    histories: protocol::Histories,
    retries: retry::RetryQueue,
    asks: asks::Asks,
    phone_requests: retry::PhoneQueue,
    /// Messages to ask the phone for.
    wanted: Mutex<HashSet<String>>,
    /// Retry receipts sent, by message.
    retried: Mutex<retry::Counter<String>>,
    /// Retry receipts answered, by device and message.
    answered: Mutex<retry::Counter<(Jid, String)>>,
    /// Since when, and how many, prekeys went in retry receipts, by the address of the sender.
    keys_given: Mutex<HashMap<String, (i64, u32)>>,
    /// When a session was made again because of a retry receipt.
    recreated: Mutex<HashMap<Jid, i64>>,
}

/// Uploads prekeys when the server or the store has few, and drops what expired.
fn before_active(client: &Arc<Client>) -> Result<()> {
    if let Err(error) = receive::clean_store(client) {
        log::warn!("failed to delete old messages: {error}");
    }
    client.refill_prekeys()
}
