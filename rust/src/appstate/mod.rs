// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! App state collections: fetch, decrypt, verify, patch and recovery.

pub mod codec;
mod error;
mod events;
pub(crate) mod hash;
pub(crate) mod json;
mod mutation;
mod patch;
mod queue;
pub(crate) mod recovery;
mod sync;

pub use error::Error;
pub use events::{Action, Event, Mutation, Operation};
pub use hash::{HashState, Keys};
pub use patch::{Change, LastMessage, MessageRef, Patch, STICKER_DEFAULT};
pub use sync::State;

use crate::client::Module;

pub const MODULE: Module = Module {
    name: "appstate",
    nodes: &[],
    notifications: &[("server_sync", sync::server_sync)],
    before_active: None,
    on_connected: Some(sync::finish_first_sync),
    on_disconnected: None,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Collection {
    CriticalBlock,
    CriticalUnblockLow,
    RegularHigh,
    Regular,
    RegularLow,
}

impl Collection {
    /// In the order of the first sync.
    pub const ALL: [Self; 5] =
        [Self::CriticalBlock, Self::CriticalUnblockLow, Self::RegularHigh, Self::Regular, Self::RegularLow];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CriticalBlock => "critical_block",
            Self::CriticalUnblockLow => "critical_unblock_low",
            Self::RegularHigh => "regular_high",
            Self::Regular => "regular",
            Self::RegularLow => "regular_low",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|collection| collection.as_str() == name)
    }
}
