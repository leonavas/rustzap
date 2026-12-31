// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct VerifiedNameCertificate {
        1 => details: Option<Vec<u8>>,
        2 => signature: Option<Vec<u8>>,
    }
}

message! {
    pub struct VerifiedNameCertificateDetails {
        1 => serial: Option<u64>,
        4 => verified_name: Option<String>,
    }
}
