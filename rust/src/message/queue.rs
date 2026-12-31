// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::Client;
use crate::net::lock;

/// More waiting work than this means that somebody floods us.
const LIMIT: usize = 4096;

/// Work in order on one thread, which lives only while there is work.
pub struct Queue<T>(Mutex<(VecDeque<T>, bool)>);

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Send + 'static> Queue<T> {
    /// `select` finds this same queue from the thread. `false` when the queue is full.
    pub fn push(&self, client: &Arc<Client>, item: T, select: fn(&Client) -> &Self, run: fn(&Arc<Client>, T)) -> bool {
        let mut state = lock(&self.0);
        if state.0.len() >= LIMIT {
            return false;
        }
        state.0.push_back(item);
        if !state.1 {
            state.1 = client.spawn("wa-message", move |client| {
                while let Some(item) = select(client).next() {
                    run(client, item);
                }
            });
        }
        true
    }

    fn next(&self) -> Option<T> {
        let mut state = lock(&self.0);
        let item = state.0.pop_front();
        state.1 = item.is_some();
        item
    }
}
