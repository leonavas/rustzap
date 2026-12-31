// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

constants! {
    pub enum SyncdMutationSyncdOperation {
        SET = 0,
        REMOVE = 1,
    }
}

message! {
    pub struct SyncdPatch {
        1 => version: Option<Box<SyncdVersion>>,
        2 => mutations: Vec<SyncdMutation>,
        3 => external_mutations: Option<Box<ExternalBlobReference>>,
        4 => snapshot_mac: Option<Vec<u8>>,
        5 => patch_mac: Option<Vec<u8>>,
        6 => key_id: Option<Box<KeyId>>,
    }
}

message! {
    pub struct SyncdSnapshot {
        1 => version: Option<Box<SyncdVersion>>,
        2 => records: Vec<SyncdRecord>,
        3 => mac: Option<Vec<u8>>,
        4 => key_id: Option<Box<KeyId>>,
    }
}

message! {
    pub struct SyncdMutations {
        1 => mutations: Vec<SyncdMutation>,
    }
}

message! {
    pub struct SyncdVersion {
        1 => version: Option<u64>,
    }
}

message! {
    pub struct SyncdMutation {
        1 => operation: Option<i32>,
        2 => record: Option<Box<SyncdRecord>>,
    }
}

message! {
    pub struct ExternalBlobReference {
        1 => media_key: Option<Vec<u8>>,
        2 => direct_path: Option<String>,
        3 => handle: Option<String>,
        5 => file_sha256: Option<Vec<u8>>,
        6 => file_enc_sha256: Option<Vec<u8>>,
    }
}

message! {
    pub struct KeyId {
        1 => id: Option<Vec<u8>>,
    }
}

message! {
    pub struct SyncdRecord {
        1 => index: Option<Box<SyncdIndex>>,
        2 => value: Option<Box<SyncdValue>>,
        3 => key_id: Option<Box<KeyId>>,
    }
}

message! {
    pub struct SyncdIndex {
        1 => blob: Option<Vec<u8>>,
    }
}

message! {
    pub struct SyncdValue {
        1 => blob: Option<Vec<u8>>,
    }
}
