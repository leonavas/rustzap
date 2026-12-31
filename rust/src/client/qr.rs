// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use data_encoding::BASE64;

use super::{Client, ClientEvent};
use crate::event::Event;
use crate::net::lock;
use crate::store::Device;
use crate::{Error, Result};

const FIRST_CODE: Duration = Duration::from_secs(60);
const NEXT_CODE: Duration = Duration::from_secs(20);
/// A full round of codes; only then does the first one last longer.
const FULL_ROUND: usize = 6;

#[derive(Clone, PartialEq, Eq)]
pub enum QrItem {
    /// `text` holds the pairing secret: do not log it.
    Code {
        text: String,
        timeout: Duration,
    },
    /// The phone must turn on multi-device; the codes go on.
    ScannedWithoutMultidevice,
    /// The last item in each of these.
    Success,
    Timeout,
    ClientOutdated,
    Error(String),
}

impl fmt::Debug for QrItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Code { .. } => "code",
            Self::ScannedWithoutMultidevice => "scanned without multi-device",
            Self::Success => "success",
            Self::Timeout => "timeout",
            Self::ClientOutdated => "client outdated",
            Self::Error(error) => error,
        })
    }
}

pub(super) enum Signal {
    Codes(Vec<String>),
    Rotated,
    Item(QrItem),
}

/// The text in a QR code. `reference` comes from the server.
pub(crate) fn qr_text(reference: &str, device: &Device, client_type: &str) -> String {
    format!(
        "https://wa.me/settings/linked_devices#{reference},{},{},{},{client_type}",
        BASE64.encode(device.noise_key.public()),
        BASE64.encode(device.identity_key.public()),
        BASE64.encode(&device.adv_secret),
    )
}

/// Replaces the secret in a code made by `qr_text`.
fn with_secret(code: &str, secret: &str) -> String {
    let mut fields: Vec<&str> = code.rsplitn(3, ',').collect();
    fields[1] = secret;
    fields.reverse();
    fields.join(",")
}

impl Client {
    /// Codes one at a time, each with the time to show it. Call it before `connect` in each
    /// pairing round. After the last code it disconnects and gives `QrItem::Timeout`.
    pub fn qr_channel(self: &Arc<Self>) -> Result<Receiver<QrItem>> {
        if self.store.device().jid.is_some() {
            return Err(Error::AlreadyPaired);
        }
        if self.is_connected() {
            return Err(Error::AlreadyConnected);
        }
        let (signal, signals) = channel();
        let (items, output) = channel();
        *lock(&self.qr) = Some(signal);
        let client = Arc::downgrade(self);
        super::thread("wa-qr", move || {
            let mut codes = Vec::new().into_iter();
            let mut full_round = false;
            let mut started = false;
            let mut until = Instant::now();
            let mut current = None;
            loop {
                let signal = match started {
                    false => signals.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    true => signals.recv_timeout(until.saturating_duration_since(Instant::now())),
                };
                match signal {
                    Err(RecvTimeoutError::Disconnected) => return,
                    Ok(Signal::Item(item)) => {
                        let last = item != QrItem::ScannedWithoutMultidevice;
                        if items.send(item).is_err() || last {
                            return;
                        }
                        continue;
                    }
                    Ok(Signal::Codes(new)) => {
                        full_round = new.len() == FULL_ROUND;
                        started = true;
                        current = None;
                        codes = new.into_iter();
                    }
                    Ok(Signal::Rotated) if current.is_none() => continue,
                    Ok(Signal::Rotated) => {}
                    Err(RecvTimeoutError::Timeout) => current = None,
                }
                let Some(client) = client.upgrade() else { return };
                if current.is_none() {
                    current = codes.next();
                    until = Instant::now() + if std::mem::take(&mut full_round) { FIRST_CODE } else { NEXT_CODE };
                }
                let Some(code) = &current else {
                    client.disconnect();
                    let _ = items.send(QrItem::Timeout);
                    return;
                };
                let timeout = until.saturating_duration_since(Instant::now());
                let text = with_secret(code, &BASE64.encode(&client.store.device().adv_secret));
                if items.send(QrItem::Code { text, timeout }).is_err() {
                    client.disconnect();
                    return;
                }
            }
        })?;
        Ok(output)
    }

    pub(super) fn notify_qr(&self, event: &Event) {
        let Event::Client(event) = event else { return };
        let item = match event {
            ClientEvent::Qr(codes) => {
                if let Some(qr) = &*lock(&self.qr) {
                    let _ = qr.send(Signal::Codes(codes.0.clone()));
                }
                return;
            }
            ClientEvent::QrRotated => {
                if let Some(qr) = &*lock(&self.qr) {
                    let _ = qr.send(Signal::Rotated);
                }
                return;
            }
            ClientEvent::QrScannedWithoutMultidevice => QrItem::ScannedWithoutMultidevice,
            ClientEvent::PairSuccess(_) => QrItem::Success,
            ClientEvent::PairError { error, .. } => QrItem::Error(error.to_string()),
            ClientEvent::ClientOutdated => QrItem::ClientOutdated,
            ClientEvent::Disconnected => QrItem::Timeout,
            ClientEvent::PasskeyRequired => QrItem::Error("the phone asks for a passkey".to_owned()),
            ClientEvent::Connected
            | ClientEvent::ConnectFailure { .. }
            | ClientEvent::LoggedOut { .. }
            | ClientEvent::TemporaryBan { .. } => QrItem::Error("login state changed".to_owned()),
            _ => return,
        };
        let mut qr = lock(&self.qr);
        let last = item != QrItem::ScannedWithoutMultidevice;
        if let Some(sender) = &*qr {
            let _ = sender.send(Signal::Item(item));
        }
        if last {
            *qr = None;
        }
    }
}
