// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::link::Link;
use super::{Client, ClientEvent, IqKind, Query, client_payload, spawn, thread};
use crate::binary::{Jid, unmarshal, unpack};
use crate::crypto::random;
use crate::net::lock;
use crate::socket::{self, NoiseReader};
use crate::{Error, Result};

const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);
const KEEPALIVE_MIN_MS: u64 = 20_000;
const KEEPALIVE_SPREAD_MS: u64 = 10_000;
const KEEPALIVE_DEADLINE: Duration = Duration::from_secs(10);
const KEEPALIVE_GIVE_UP: Duration = Duration::from_secs(3 * 60);

impl Client {
    /// Opens the connection and returns after the handshake. A store with no device gets
    /// `ClientEvent::Qr` next; a paired one gets `Connected`, or an event that tells why not.
    pub fn connect(self: &Arc<Self>) -> Result<()> {
        self.connect_after(None)
    }

    /// Does nothing when the state moved on from the generation `after`.
    fn connect_after(self: &Arc<Self>, after: Option<u64>) -> Result<()> {
        let generation = {
            let mut state = lock(&self.link.state);
            if after.is_some_and(|after| after != state.generation) {
                return Err(Error::Disconnected);
            }
            if state.socket.is_some() || state.connecting {
                return Err(Error::AlreadyConnected);
            }
            state.generation += 1;
            state.connecting = true;
            state.expect_end = false;
            state.restart = false;
            state.refused = None;
            state.generation
        };
        let result = self.open(generation);
        if result.is_err() {
            let mut state = lock(&self.link.state);
            if state.generation == generation {
                state.connecting = false;
            }
        }
        result
    }

    fn open(self: &Arc<Self>, generation: u64) -> Result<()> {
        if self.store.is_deleted() {
            return Err(crate::store::StoreError::Deleted.into());
        }
        let device = self.store.device();
        let payload = client_payload(&device, &self.config)?;
        let (socket, reader) =
            socket::connect(&self.config.endpoint, self.config.user_agent.as_deref(), &device.noise_key, &payload)?;
        {
            let mut state = lock(&self.link.state);
            if state.generation != generation {
                socket.abort();
                return Err(Error::Disconnected);
            }
            state.connecting = false;
            state.socket = Some(Arc::new(socket));
        }
        self.link.changed.notify_all();
        let client = Arc::downgrade(self);
        let is_reading = thread("wa-read", move || read(&client, generation, reader));
        if is_reading.is_err() {
            let mut state = lock(&self.link.state);
            if state.generation == generation
                && let Some(socket) = state.end(true)
            {
                socket.abort();
            }
            return is_reading;
        }
        let (client, link) = (Arc::downgrade(self), self.link.clone());
        if !spawn("wa-keepalive", move || keep_alive(&client, &link, generation)) {
            self.reset_connection();
        }
        Ok(())
    }

    /// Ends the connection. No `Disconnected` event, no reconnect.
    pub fn disconnect(&self) {
        self.link.close();
    }

    /// Drops the connection as if the network had failed, so the reconnect starts.
    pub fn reset_connection(&self) {
        let socket = lock(&self.link.state).socket.clone();
        if let Some(socket) = socket {
            socket.abort();
        }
    }

    /// Waits for `ClientEvent::Connected`. `false` when it did not come in `timeout`.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        self.link.wait(timeout, |state| state.ready.then_some(())).is_some()
    }

    fn connection_ended(self: &Arc<Self>, generation: u64) {
        let expected = {
            let mut state = lock(&self.link.state);
            if state.generation != generation {
                return;
            }
            let expected = state.expect_end;
            state.end(!expected);
            state.generation += 1;
            expected
        };
        self.link.changed.notify_all();
        super::dispatch::disconnected(self);
        if !expected {
            self.dispatch(&ClientEvent::Disconnected.into());
            self.start_reconnect();
        }
    }

    pub(super) fn start_reconnect(self: &Arc<Self>) {
        if !self.config.auto_reconnect || self.store.is_deleted() || self.store.device().jid.is_none() {
            return;
        }
        {
            let mut state = lock(&self.link.state);
            if state.reconnecting || state.socket.is_some() || state.connecting {
                return;
            }
            state.reconnecting = true;
        }
        let (client, link) = (Arc::downgrade(self), self.link.clone());
        if !spawn("wa-reconnect", move || reconnect(&client, &link)) {
            reconnect(&Arc::downgrade(self), &self.link);
        }
    }
}

fn read(client: &Weak<Client>, generation: u64, mut reader: NoiseReader) {
    loop {
        let frame = match reader.next() {
            Ok(frame) => frame,
            Err(error) => {
                log::debug!("connection ended: {error}");
                break;
            }
        };
        let node = unpack(frame).and_then(|data| unmarshal(&data));
        let Some(client) = client.upgrade() else { return };
        match node {
            Ok(node) => client.receive(generation, node),
            Err(error) => log::warn!("dropped a frame: {error}"),
        }
    }
    if let Some(client) = client.upgrade() {
        client.connection_ended(generation);
    }
}

fn keep_alive(client: &Weak<Client>, link: &Link, generation: u64) {
    let mut last_success = Instant::now();
    let mut failures = 0;
    loop {
        let spread = u64::from(u16::from_be_bytes(random())) * KEEPALIVE_SPREAD_MS / u64::from(u16::MAX);
        if !link.sleep(generation, Duration::from_millis(KEEPALIVE_MIN_MS + spread)) {
            return;
        }
        let Some(client) = client.upgrade() else { return };
        let ping = Query::new(IqKind::Get, "w:p", Jid::server_jid()).timeout(KEEPALIVE_DEADLINE).no_retry();
        match client.send_iq(ping) {
            Ok(_) | Err(Error::Iq(_)) => {
                last_success = Instant::now();
                if failures > 0 {
                    failures = 0;
                    client.dispatch(&ClientEvent::KeepAliveRestored.into());
                }
            }
            Err(Error::Disconnected) => return,
            Err(error) => {
                failures += 1;
                log::warn!("keepalive failed: {error}");
                client.dispatch(&ClientEvent::KeepAliveTimeout { failures }.into());
                if client.config.auto_reconnect && last_success.elapsed() > KEEPALIVE_GIVE_UP {
                    client.reset_connection();
                }
            }
        }
    }
}

fn reconnect(client: &Weak<Client>, link: &Link) {
    loop {
        let (delay, generation) = {
            let mut state = lock(&link.state);
            let delay = Duration::from_secs(u64::from(state.failures) * 2).min(MAX_RECONNECT_DELAY);
            state.failures = state.failures.saturating_add(1);
            (delay, state.generation)
        };
        log::debug!("reconnecting in {delay:?}");
        let current = delay.is_zero() || link.sleep(generation, delay);
        let connected = match client.upgrade() {
            Some(client) if current => match client.connect_after(Some(generation)) {
                Ok(()) | Err(Error::AlreadyConnected) => true,
                Err(error) => {
                    log::warn!("reconnect failed: {error}");
                    false
                }
            },
            _ => true,
        };
        let mut state = lock(&link.state);
        if connected || state.expect_end {
            state.reconnecting = false;
            return;
        }
    }
}
