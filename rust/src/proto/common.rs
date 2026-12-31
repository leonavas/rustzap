// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct MessageKey {
        1 => remote_jid: Option<String>,
        2 => from_me: Option<bool>,
        3 => id: Option<String>,
        4 => participant: Option<String>,
    }
}
