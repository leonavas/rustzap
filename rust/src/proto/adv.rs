// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

use super::wire::Packed;

constants! {
    pub enum ADVEncryptionType {
        E2EE = 0,
        HOSTED = 1,
    }
}

message! {
    pub struct ADVSignedDeviceIdentity {
        1 => details: Option<Vec<u8>>,
        2 => account_signature_key: Option<Vec<u8>>,
        3 => account_signature: Option<Vec<u8>>,
        4 => device_signature: Option<Vec<u8>>,
    }
}

message! {
    pub struct ADVSignedDeviceIdentityHMAC {
        1 => details: Option<Vec<u8>>,
        2 => hmac: Option<Vec<u8>>,
        3 => account_type: Option<i32>,
    }
}

message! {
    pub struct ADVDeviceIdentity {
        1 => raw_id: Option<u32>,
        2 => timestamp: Option<u64>,
        3 => key_index: Option<u32>,
        4 => account_type: Option<i32>,
        5 => device_type: Option<i32>,
    }
}

message! {
    pub struct ADVKeyIndexList {
        1 => raw_id: Option<u32>,
        2 => timestamp: Option<u64>,
        3 => current_index: Option<u32>,
        4 => valid_indexes: Packed<u32>,
        5 => account_type: Option<i32>,
    }
}

message! {
    pub struct ADVSignedKeyIndexList {
        1 => details: Option<Vec<u8>>,
        2 => account_signature: Option<Vec<u8>>,
        3 => account_signature_key: Option<Vec<u8>>,
    }
}
