// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct SyncdSnapshotRecovery {
        1 => version: Option<Box<SyncdVersion>>,
        2 => collection_name: Option<String>,
        3 => mutation_records: Vec<SyncdPlainTextRecord>,
        4 => collection_lthash: Option<Vec<u8>>,
    }
}

message! {
    pub struct SyncdVersion {
        1 => version: Option<u64>,
    }
}

message! {
    pub struct SyncdPlainTextRecord {
        1 => value: Option<Box<super::sync_action::SyncActionData>>,
        2 => key_id: Option<Vec<u8>>,
        3 => mac: Option<Vec<u8>>,
    }
}
