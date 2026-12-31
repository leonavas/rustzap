// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

#[macro_use]
pub mod wire;

pub mod adv;
pub mod ai_common;
pub mod ai_common_deprecated;
pub mod cert;
pub mod common;
pub mod companion_reg;
pub mod e2e;
pub mod history_sync;
pub mod lid_migration;
pub mod mms_retry;
pub mod server_sync;
pub mod sync_action;
pub mod syncd_recovery;
pub mod vname_cert;
pub mod wa6;
pub mod web;

pub use wire::{DecodeError, Message, decode, encode};

impl e2e::Message {
    /// The context (reply, mentions, forwarded) of whatever kind of message this is.
    pub fn context_info(&self) -> Option<&e2e::ContextInfo> {
        self.numbers().iter().find_map(|&number| {
            let inner = self.field(number)?.as_message()?;
            inner
                .numbers()
                .iter()
                .find_map(|&n| inner.field(n)?.as_message()?.as_any().downcast_ref::<e2e::ContextInfo>())
        })
    }

    /// True when nothing but `messageContextInfo` is set, counting fields outside the schema.
    pub fn is_empty(&self) -> bool {
        const CONTEXT: u32 = 35;
        self.unknown.is_empty()
            && !self.numbers().iter().any(|&n| n != CONTEXT && self.field(n).is_some_and(|f| f.is_set()))
    }
}
