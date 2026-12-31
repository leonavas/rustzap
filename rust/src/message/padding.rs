// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::Error;

/// Appends 1 to 15 bytes, each with the count, chosen by a random byte.
pub fn pad(message: &mut Vec<u8>, random: u8) {
    let count = match random & 0xf {
        0 => 0xf,
        count => count,
    };
    message.resize(message.len() + usize::from(count), count);
}

/// Version 3 has no padding.
pub fn unpad(message: &mut Vec<u8>, version: i64) -> Result<(), Error> {
    if version == 3 {
        return Ok(());
    }
    let count = *message.last().ok_or(Error::InvalidPadding)?;
    let kept = message.len().checked_sub(count.into()).ok_or(Error::InvalidPadding)?;
    if message[kept..].iter().any(|&byte| byte != count) {
        return Err(Error::InvalidPadding);
    }
    message.truncate(kept);
    Ok(())
}
