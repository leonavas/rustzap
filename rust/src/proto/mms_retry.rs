// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum MediaRetryNotificationResultType {
        GENERAL_ERROR = 0,
        SUCCESS = 1,
        NOT_FOUND = 2,
        DECRYPTION_ERROR = 3,
    }
}

message! {
    pub struct MediaRetryNotification {
        1 => stanza_id: Option<String>,
        2 => direct_path: Option<String>,
        3 => result: Option<i32>,
        4 => message_secret: Option<Vec<u8>>,
    }
}

message! {
    pub struct ServerErrorReceipt {
        1 => stanza_id: Option<String>,
    }
}
