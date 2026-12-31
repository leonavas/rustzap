// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::borrow::Cow;

use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use super::BinaryError;

const COMPRESSED: u8 = 2;
const MAX_NODE: usize = 64 << 20;

/// Drops the flag byte of a decrypted frame and decompresses it when the flag says so.
pub fn unpack(frame: &[u8]) -> Result<Cow<'_, [u8]>, BinaryError> {
    let (&flags, data) = frame.split_first().ok_or(BinaryError::UnexpectedEnd)?;
    if flags & COMPRESSED == 0 {
        return Ok(Cow::Borrowed(data));
    }
    inflate(data, MAX_NODE).map(Cow::Owned)
}

/// zlib with an output limit, also for history sync blobs.
pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, BinaryError> {
    decompress_to_vec_zlib_with_limit(data, limit).map_err(|_| BinaryError::Inflate)
}
