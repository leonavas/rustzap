// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;

use crate::client::{Client, ClientEvent};
use crate::{appstate, info, media, message};

/// What the program receives. Each module owns its own list, in its `events.rs`.
#[derive(Debug)]
pub enum Event {
    Client(ClientEvent),
    Message(message::Event),
    AppState(appstate::Event),
    Info(info::Event),
    Media(media::Event),
}

macro_rules! from_event {
    ($($ty:ty => $variant:ident),* $(,)?) => {$(
        impl From<$ty> for Event {
            fn from(event: $ty) -> Self {
                Self::$variant(event)
            }
        }
    )*};
}

from_event! {
    ClientEvent => Client,
    message::Event => Message,
    appstate::Event => AppState,
    info::Event => Info,
    media::Event => Media,
}

/// Returns `false` when the event was not handled: the server then gets no acknowledgement and
/// sends the message again. It runs on the thread that dispatches, so slow work goes elsewhere.
pub type EventHandler = Arc<dyn Fn(&Arc<Client>, &Event) -> bool + Send + Sync>;
