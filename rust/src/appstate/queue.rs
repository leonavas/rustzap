// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::VecDeque;

/// Work that several threads bring and one at a time does, in order. Whoever gets `true` from
/// `claim` must call `next` until it gives `None`.
pub(super) struct Queue<T> {
    items: VecDeque<T>,
    busy: bool,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self { items: VecDeque::new(), busy: false }
    }
}

impl<T> Queue<T> {
    pub fn push(&mut self, item: T) {
        self.items.push_back(item);
    }

    pub fn claim(&mut self) -> bool {
        let claimed = !self.busy && !self.items.is_empty();
        self.busy |= claimed;
        claimed
    }

    pub fn next(&mut self) -> Option<T> {
        let item = self.items.pop_front();
        if item.is_none() {
            // A full sync can bring thousands of items at once.
            *self = Self::default();
        }
        item
    }
}
