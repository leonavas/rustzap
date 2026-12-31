// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The phone's plain copy of a collection. From whatsmeow `appstate/recovery.go` (MPL-2.0).

use std::collections::HashMap;

use miniz_oxide::inflate::decompress_to_vec_with_limit;

use super::codec::{Decoded, Outcome, Source, Touched};
use super::hash::{HashState, index_mac};
use super::{Error, Operation, json};
use crate::Result;
use crate::proto::decode;
use crate::proto::syncd_recovery::SyncdSnapshotRecovery;

const MAX_LEN: usize = 32 << 20;

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 16];
    for (index, entry) in table.iter_mut().enumerate() {
        *entry = (0..4).fold(index as u32, |crc, _| crc >> 1 ^ (0xedb8_8320 & (crc & 1).wrapping_neg()));
    }
    let step = |crc: u32| crc >> 4 ^ table[crc as usize & 15];
    !data.iter().fold(!0, |crc, &byte| step(step(crc ^ u32::from(byte))))
}

/// One gzip member, with its checksum and length checked.
fn gunzip(data: &[u8]) -> Result<Vec<u8>> {
    const BAD: Error = Error::Malformed("gzip data");
    const HEADER_CRC: u8 = 2;
    const EXTRA: u8 = 4;
    const NAME: u8 = 8;
    const COMMENT: u8 = 16;
    let [0x1f, 0x8b, 8, flags, _, _, _, _, _, _, rest @ ..] = data else { return Err(BAD.into()) };
    let mut rest = rest;
    if flags & EXTRA != 0 {
        let (len, after) = rest.split_first_chunk::<2>().ok_or(BAD)?;
        rest = after.get(usize::from(u16::from_le_bytes(*len))..).ok_or(BAD)?;
    }
    for flag in [NAME, COMMENT] {
        if flags & flag != 0 {
            let end = rest.iter().position(|&byte| byte == 0).ok_or(BAD)?;
            rest = &rest[end + 1..];
        }
    }
    if flags & HEADER_CRC != 0 {
        rest = rest.get(2..).ok_or(BAD)?;
    }
    let (rest, len) = rest.split_last_chunk::<4>().ok_or(BAD)?;
    let (deflated, crc) = rest.split_last_chunk::<4>().ok_or(BAD)?;
    let plain = decompress_to_vec_with_limit(deflated, MAX_LEN).map_err(|_| BAD)?;
    if plain.len() as u32 != u32::from_le_bytes(*len) || crc32(&plain) != u32::from_le_bytes(*crc) {
        return Err(BAD.into());
    }
    Ok(plain)
}

pub(crate) fn parse(data: &[u8], compressed: bool) -> Result<SyncdSnapshotRecovery> {
    Ok(if compressed { decode(&gunzip(data)?)? } else { decode(data)? })
}

/// The recovery replaces the collection, so the outcome does not depend on what was stored.
pub(crate) fn apply<'a>(recovery: &'a mut SyncdSnapshotRecovery, source: &dyn Source) -> Result<Outcome<'a>> {
    let hash = recovery.collection_lthash.as_deref().unwrap_or_default();
    let hash = hash.try_into().map_err(|_| Error::Malformed("LTHash length"))?;
    let version = recovery.version.as_ref().and_then(|version| version.version).unwrap_or(0);
    let mut mutations = Vec::with_capacity(recovery.mutation_records.len());
    let mut touched = HashMap::with_capacity(recovery.mutation_records.len());
    for record in &mut recovery.mutation_records {
        let key_id = record.key_id.as_deref().unwrap_or_default();
        let keys = source.keys(key_id)?;
        let data = record.value.take().unwrap_or_default();
        let index = data.index.unwrap_or_default();
        let value_mac = record.mac.as_deref().unwrap_or_default();
        let value_mac = value_mac.try_into().map_err(|_| Error::Malformed("value MAC"))?;
        let index_mac = index_mac(&keys.index, &index);
        touched.insert(index_mac, Touched { now: Some(value_mac), was_stored: false });
        mutations.push(Decoded {
            operation: Operation::Set,
            version: data.version.unwrap_or_default(),
            index: json::strings(&index).map_err(|_| Error::Malformed("mutation index"))?,
            value: data.value.unwrap_or_default(),
            index_mac,
            value_mac,
            key_id,
            patch_version: version,
        });
    }
    Ok(Outcome { state: HashState { version, hash }, mutations, touched, error: None })
}
