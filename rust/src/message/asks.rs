// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Retry receipts that wait to go out. After an import of keys with no sessions each message that
//! waited on the server needs one, and the server and the senders must not get them all at once.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::binary::{Jid, Node};
use crate::net::lock;
use crate::types::MessageInfo;
use crate::Client;

const LIMIT: usize = 4096;
/// How long the other messages of a device wait for the answer to its first receipt: the answer
/// starts a session, and then they need no keys.
const HOLD: Duration = Duration::from_secs(10);
const BURST: f64 = 20.0;
const PER_SECOND: f64 = 15.0;

pub struct Ask {
    /// The message without its contents.
    pub node: Node,
    pub info: MessageInfo,
    /// The address of the session.
    pub from: String,
    /// The count of the message itself, when it is an answer.
    pub before: u32,
    pub with_keys: bool,
}

#[derive(Default)]
struct State {
    waiting: Vec<(Instant, Ask)>,
    /// Devices with no session that have a receipt to answer, and until when the others wait.
    asked: HashMap<String, Instant>,
    is_running: bool,
}

#[derive(Default)]
pub struct Asks {
    state: Mutex<State>,
    changed: Condvar,
}

impl Asks {
    /// The acknowledgement goes after the receipt: what is lost here comes again from the server.
    pub fn push(&self, client: &Arc<Client>, ask: Ask, has_session: bool) {
        let now = Instant::now();
        let mut state = lock(&self.state);
        if state.waiting.len() >= LIMIT {
            log::warn!("too many retry receipts wait; the server sends {} again later", ask.info.id);
            return;
        }
        let due = match state.asked.get(&ask.from) {
            _ if has_session => now,
            Some(until) => (*until).max(now),
            None => {
                state.asked.insert(ask.from.clone(), now + HOLD);
                now
            }
        };
        state.waiting.push((due, ask));
        if !state.is_running {
            state.is_running = client.spawn("wa-retry", |client| client.message.asks.run(client));
        }
        self.changed.notify_all();
    }

    /// A message of this device was decrypted: the others need no more waiting.
    pub fn answered(&self, from: &str) {
        let mut state = lock(&self.state);
        if state.asked.remove(from).is_none() {
            return;
        }
        let now = Instant::now();
        state.waiting.iter_mut().filter(|(_, ask)| ask.from == from).for_each(|(due, _)| *due = now);
        self.changed.notify_all();
    }

    /// The server sends again what had no acknowledgement.
    pub fn clear(&self) {
        let mut state = lock(&self.state);
        state.waiting.clear();
        state.asked.clear();
        self.changed.notify_all();
    }

    fn run(&self, client: &Arc<Client>) {
        let (mut tokens, mut filled) = (BURST, Instant::now());
        while let Some(ask) = self.next() {
            tokens = (tokens + filled.elapsed().as_secs_f64() * PER_SECOND).min(BURST);
            filled = Instant::now();
            if tokens < 1.0 {
                std::thread::sleep(Duration::from_secs_f64((1.0 - tokens) / PER_SECOND));
            }
            tokens -= 1.0;
            match client.send_retry_receipt(&ask) {
                Err(crate::Error::NotConnected | crate::Error::Disconnected) => continue,
                Err(error) => log::warn!("failed to send a retry receipt for {}: {error}", ask.info.id),
                Ok(()) => {}
            }
            client.send_ack(&ask.node, None);
        }
    }

    /// Statuses go last: chats matter more.
    fn next(&self) -> Option<Ask> {
        let mut state = lock(&self.state);
        loop {
            let now = Instant::now();
            let is_status = |ask: &Ask| ask.info.source.chat == Jid::status_broadcast();
            let first = state.waiting.iter().enumerate().min_by_key(|(_, (due, ask))| (*due > now, is_status(ask), *due));
            let Some((index, due)) = first.map(|(index, (due, _))| (index, *due)) else {
                state.is_running = false;
                return None;
            };
            if due <= now {
                return Some(state.waiting.remove(index).1);
            }
            let earliest = state.waiting.iter().map(|(due, _)| *due).min().unwrap_or(due);
            state = self
                .changed
                .wait_timeout(state, earliest.saturating_duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// `node` with what a receipt and an acknowledgement need.
pub fn without_content(node: &Node) -> Node {
    let mut light = Node::new(node.tag.clone());
    light.attrs = node.attrs.clone();
    light
}
