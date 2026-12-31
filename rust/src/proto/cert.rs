// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.

message! {
    pub struct CertChain {
        1 => leaf: Option<Box<CertChainNoiseCertificate>>,
        2 => intermediate: Option<Box<CertChainNoiseCertificate>>,
    }
}

message! {
    pub struct CertChainNoiseCertificateDetails {
        1 => serial: Option<u32>,
        2 => issuer_serial: Option<u32>,
        3 => key: Option<Vec<u8>>,
        4 => not_before: Option<u64>,
        5 => not_after: Option<u64>,
    }
}

message! {
    pub struct CertChainNoiseCertificate {
        1 => details: Option<Vec<u8>>,
        2 => signature: Option<Vec<u8>>,
    }
}
