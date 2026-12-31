// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use crate::binary::Jid;

#[derive(Debug)]
pub enum Event {
    MediaRetry(Box<MediaRetry>),
}

/// The phone's answer to a request to upload old media again, still encrypted with the media key.
#[derive(Clone)]
pub struct MediaRetry {
    pub ciphertext: Vec<u8>,
    pub iv: Vec<u8>,
    /// Set instead of the ciphertext when the phone refused.
    pub error: Option<i64>,
    pub timestamp: i64,
    pub message_id: String,
    pub chat: Jid,
    pub sender: Option<Jid>,
    pub is_from_me: bool,
}

debug_only! {
    MediaRetry { error, timestamp, message_id, chat, is_from_me }
}
