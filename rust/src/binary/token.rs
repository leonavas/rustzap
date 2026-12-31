// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use super::tokens::{BLOB, HASHED, LONGEST, OFFSETS, SINGLE_COUNT};

pub const LIST_EMPTY: u8 = 0;
pub const DICTIONARY_0: u8 = 236;
pub const DICTIONARY_3: u8 = 239;
pub const INTEROP_JID: u8 = 245;
pub const FB_JID: u8 = 246;
pub const AD_JID: u8 = 247;
pub const LIST_8: u8 = 248;
pub const LIST_16: u8 = 249;
pub const JID_PAIR: u8 = 250;
pub const HEX_8: u8 = 251;
pub const BINARY_8: u8 = 252;
pub const BINARY_20: u8 = 253;
pub const BINARY_32: u8 = 254;
pub const NIBBLE_8: u8 = 255;
pub const PACKED_MAX: usize = 127;

pub enum Token {
    Single(u8),
    Double(u8, u8),
}

fn at(index: usize) -> &'static str {
    &BLOB[usize::from(OFFSETS[index])..usize::from(OFFSETS[index + 1])]
}

pub fn single(tag: u8) -> Option<&'static str> {
    let index = usize::from(tag);
    (index > 0 && index < SINGLE_COUNT).then(|| at(index))
}

pub fn double(dictionary: u8, index: u8) -> Option<&'static str> {
    let index = SINGLE_COUNT + usize::from(dictionary) * 256 + usize::from(index);
    (index + 1 < OFFSETS.len()).then(|| at(index))
}

pub fn find(text: &str) -> Option<Token> {
    if text.len() > LONGEST {
        return None;
    }
    let hash = text.bytes().fold(0x811c_9dc5_u32, |hash, b| (hash ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let mut slot = (hash ^ hash >> 15) as usize % HASHED.len();
    let index = loop {
        let index = usize::from(HASHED[slot]).checked_sub(1)?;
        if at(index) == text {
            break index;
        }
        slot = (slot + 1) % HASHED.len();
    };
    Some(match index.checked_sub(SINGLE_COUNT) {
        None => Token::Single(index as u8),
        Some(double) => Token::Double((double / 256) as u8, (double % 256) as u8),
    })
}
