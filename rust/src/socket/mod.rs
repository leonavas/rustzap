// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! WebSocket, WhatsApp frames and the Noise XX session. Translated from whatsmeow `socket/`
//! and `handshake.go` (MPL-2.0).

mod frame;
mod handshake;
mod noise;
mod websocket;

pub use frame::FrameError;
pub use handshake::{HandshakeError, NoiseReader, NoiseSocket, connect};
#[cfg(test)]
pub(crate) use {
    frame::FrameBuffer,
    handshake::{ReadCipher, answer_server, client_hello, verify_certificate},
};

use crate::net::Trust;

/// The server to connect to. There is no default: the real one is only what `Endpoint::whatsapp`
/// gives, so nothing reaches it by accident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub trust: Trust,
    /// The key that signs the certificate inside the Noise handshake.
    pub noise_root: [u8; 32],
}

impl Endpoint {
    /// The real WhatsApp. Use it only when the user asked to go live.
    pub fn whatsapp() -> Self {
        const ROOT_KEY: [u8; 32] = [
            0x14, 0x23, 0x75, 0x57, 0x4d, 0x0a, 0x58, 0x71, 0x66, 0xaa, 0xe7, 0x1e, 0xbe, 0x51, 0x64, 0x37, 0xc4, 0xa2,
            0x8b, 0x73, 0xe3, 0x69, 0x5c, 0x6c, 0xe1, 0xf7, 0xf9, 0x54, 0x5d, 0xa8, 0xee, 0x6b,
        ];
        Self { host: "web.whatsapp.com".to_owned(), port: 443, trust: Trust::WebPki, noise_root: ROOT_KEY }
    }
}
