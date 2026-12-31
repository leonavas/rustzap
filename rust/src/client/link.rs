// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::Refusal;
use crate::binary::Node;
use crate::net::lock;
use crate::socket::NoiseSocket;

pub(super) enum Slot {
    Waiting,
    Answered(Node),
    /// The connection ended. `true` when a new one will come and the query may be sent again.
    Lost(bool),
}

#[derive(Default)]
pub(super) struct State {
    /// Grows with each connection and each deliberate end, so threads know theirs is over.
    pub generation: u64,
    pub socket: Option<Arc<NoiseSocket>>,
    pub connecting: bool,
    pub logged_in: bool,
    /// Logged in and receiving: `ClientEvent::Connected`.
    pub ready: bool,
    /// The connection is about to end for a reason that must not start a reconnect.
    pub expect_end: bool,
    /// The server asked for a new connection (515), as it does right after pairing.
    pub restart: bool,
    pub refused: Option<Refusal>,
    pub reconnecting: bool,
    pub failures: u32,
    pub slots: HashMap<String, Slot>,
}

impl State {
    pub fn end(&mut self, retry: bool) -> Option<Arc<NoiseSocket>> {
        self.logged_in = false;
        self.ready = false;
        for slot in self.slots.values_mut() {
            if matches!(slot, Slot::Waiting) {
                *slot = Slot::Lost(retry);
            }
        }
        self.socket.take()
    }
}

/// State of the connection, apart from `Client` so sleeping threads do not keep the client alive.
#[derive(Default)]
pub(super) struct Link {
    pub state: Mutex<State>,
    pub changed: Condvar,
}

impl Link {
    /// Waits until `ready` gives a value or time is up.
    pub fn wait<T>(&self, timeout: Duration, mut ready: impl FnMut(&mut State) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut state: MutexGuard<'_, State> = lock(&self.state);
        loop {
            if let Some(value) = ready(&mut state) {
                return Some(value);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// `false` when the connection of `generation` ended before the time was up.
    pub fn sleep(&self, generation: u64, time: Duration) -> bool {
        self.wait(time, |state| (state.generation != generation).then_some(())).is_none()
    }

    /// Ends the connection on purpose: no event, no reconnect.
    pub fn close(&self) {
        let socket = {
            let mut state = lock(&self.state);
            state.generation += 1;
            state.connecting = false;
            state.reconnecting = false;
            state.expect_end = true;
            state.restart = false;
            state.end(false)
        };
        self.changed.notify_all();
        if let Some(socket) = socket {
            socket.close();
        }
    }
}
