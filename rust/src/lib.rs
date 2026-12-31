// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Port of the parts of whatsmeow that desktop apps use. Module contracts are in `README.md`.

#[macro_use]
mod debug;

pub mod appstate;
pub mod binary;
pub mod client;
pub mod crypto;
mod error;
pub mod event;
pub mod info;
pub mod media;
pub mod message;
pub mod net;
#[cfg(test)]
mod parity;
pub mod proto;
pub mod signal;
pub mod socket;
pub mod store;
pub mod types;

pub use binary::{Jid, Node, Server};
pub use client::{Client, Config};
pub use error::{Error, IqError, Result};
pub use event::Event;
