// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::HashMap;

use crate::binary::Jid;

/// No lock is held during a query, so an answer may be older than a notice that came meanwhile.
/// `changes` counts those: an answer is kept only when nothing changed since it was asked for.
pub(super) struct Cache<T> {
    items: HashMap<Jid, T>,
    changes: u64,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self { items: HashMap::new(), changes: 0 }
    }
}

impl<T> Cache<T> {
    pub fn get(&self, key: &Jid) -> Option<&T> {
        self.items.get(key)
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn put_answer(&mut self, asked_at: u64, key: Jid, value: T) {
        if self.changes == asked_at {
            self.items.insert(key, value);
        }
    }

    pub fn put(&mut self, key: Jid, value: T) {
        self.changes += 1;
        self.items.insert(key, value);
    }

    pub fn forget(&mut self, key: &Jid) {
        self.changes += 1;
        self.items.remove(key);
    }

    /// `change` gives `false` when the item cannot be trusted any more.
    pub fn change(&mut self, key: &Jid, change: impl FnOnce(&mut T) -> bool) {
        self.changes += 1;
        if self.items.get_mut(key).is_some_and(|item| !change(item)) {
            self.items.remove(key);
        }
    }
}
