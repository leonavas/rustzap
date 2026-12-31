// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Patches and snapshots, with no network and no store of its own.
//! From whatsmeow `appstate/decode.go` and `encode.go` (MPL-2.0).

use std::collections::HashMap;
use std::sync::Arc;

use super::hash::{HashState, Keys, LtSum, Mac, content_mac, index_mac, patch_mac, snapshot_mac};
use super::{Error, Operation, Patch, json};
use crate::Result;
use crate::binary::Node;
use crate::crypto::{CbcDecryptor, cbc_encrypt, ct_eq};
use crate::proto::server_sync::{
    ExternalBlobReference, KeyId, SyncdIndex, SyncdMutation, SyncdMutationSyncdOperation, SyncdPatch, SyncdRecord,
    SyncdValue,
};
use crate::proto::sync_action::{SyncActionData, SyncActionValue};
use crate::proto::wire::{Reader, Value};
use crate::proto::{decode, encode};

const MAC_LEN: usize = 32;
const IV_LEN: usize = 16;

/// What the codec reads from outside.
pub trait Source {
    /// `Error::KeyNotFound` when the phone did not share it yet.
    fn keys(&self, id: &[u8]) -> Result<Arc<Keys>>;
    /// The value MAC now stored for an index.
    fn value_mac(&self, index_mac: &[u8; 32]) -> Result<Option<[u8; 32]>>;
}

fn fields<'a>(data: &'a [u8], mut visit: impl FnMut(u32, Value<'a>) -> Result<()>) -> Result<()> {
    let mut reader = Reader::new(data);
    while !reader.is_done() {
        let (number, value) = reader.field()?;
        visit(number, value)?;
    }
    Ok(())
}

/// Field 1 of the many messages that only wrap one.
fn inner<'a>(data: &'a [u8], out: &mut &'a [u8]) -> Result<()> {
    fields(data, |number, value| {
        if let (1, Value::Bytes(bytes)) = (number, value) {
            *out = bytes;
        }
        Ok(())
    })
}

fn version(data: &[u8]) -> Result<u64> {
    let mut version = 0;
    fields(data, |number, value| {
        if let (1, Value::Varint(value)) = (number, value) {
            version = value;
        }
        Ok(())
    })?;
    Ok(version)
}

/// An encrypted mutation, still in the bytes it came in. Its lengths are already checked.
struct Record<'a> {
    operation: Operation,
    index_mac: &'a Mac,
    /// IV and ciphertext.
    content: &'a [u8],
    value_mac: &'a Mac,
    key_id: &'a [u8],
}

impl<'a> Record<'a> {
    fn mutation(data: &'a [u8]) -> Result<Self> {
        let (mut operation, mut record) = (SyncdMutationSyncdOperation::SET, &[][..]);
        fields(data, |number, value| {
            match (number, value) {
                (1, Value::Varint(value)) => operation = value as i32,
                (2, Value::Bytes(bytes)) => record = bytes,
                _ => {}
            }
            Ok(())
        })?;
        let operation = match operation {
            SyncdMutationSyncdOperation::SET => Operation::Set,
            SyncdMutationSyncdOperation::REMOVE => Operation::Remove,
            _ => return Err(Error::Malformed("operation").into()),
        };
        Self::record(operation, record)
    }

    fn record(operation: Operation, data: &'a [u8]) -> Result<Self> {
        let (mut index, mut value, mut key_id) = (&[][..], &[][..], &[][..]);
        fields(data, |number, field| match (number, field) {
            (1, Value::Bytes(bytes)) => inner(bytes, &mut index),
            (2, Value::Bytes(bytes)) => inner(bytes, &mut value),
            (3, Value::Bytes(bytes)) => inner(bytes, &mut key_id),
            _ => Ok(()),
        })?;
        let (content, value_mac) = value.split_last_chunk::<MAC_LEN>().ok_or(Error::Malformed("mutation value"))?;
        if content.len() < 2 * IV_LEN || content.len() % IV_LEN != 0 {
            return Err(Error::Malformed("mutation value").into());
        }
        let index_mac = index.try_into().map_err(|_| Error::Malformed("mutation index"))?;
        Ok(Self { operation, index_mac, content, value_mac, key_id })
    }
}

/// A patch or a snapshot, still in the bytes it came in.
#[derive(Default)]
struct Block<'a> {
    version: u64,
    records: Vec<Record<'a>>,
    snapshot_mac: &'a [u8],
    patch_mac: &'a [u8],
    key_id: &'a [u8],
}

impl<'a> Block<'a> {
    fn patch(data: &'a [u8], external: Option<&'a [u8]>) -> Result<Self> {
        let mut block = Self::default();
        fields(data, |number, value| {
            match (number, value) {
                (1, Value::Bytes(bytes)) => block.version = version(bytes)?,
                (2, Value::Bytes(bytes)) if external.is_none() => block.records.push(Record::mutation(bytes)?),
                (4, Value::Bytes(bytes)) => block.snapshot_mac = bytes,
                (5, Value::Bytes(bytes)) => block.patch_mac = bytes,
                (6, Value::Bytes(bytes)) => inner(bytes, &mut block.key_id)?,
                _ => {}
            }
            Ok(())
        })?;
        if let Some(external) = external {
            fields(external, |number, value| {
                if let (1, Value::Bytes(bytes)) = (number, value) {
                    block.records.push(Record::mutation(bytes)?);
                }
                Ok(())
            })?;
        }
        Ok(block)
    }

    fn snapshot(data: &'a [u8]) -> Result<Self> {
        let mut block = Self::default();
        fields(data, |number, value| {
            match (number, value) {
                (1, Value::Bytes(bytes)) => block.version = version(bytes)?,
                (2, Value::Bytes(bytes)) => block.records.push(Record::record(Operation::Set, bytes)?),
                (3, Value::Bytes(bytes)) => block.snapshot_mac = bytes,
                (4, Value::Bytes(bytes)) => inner(bytes, &mut block.key_id)?,
                _ => {}
            }
            Ok(())
        })?;
        Ok(block)
    }
}

/// The answer to a fetch, with the external blobs already here.
#[derive(Default)]
pub struct PatchList<'a> {
    pub name: &'a str,
    pub has_more: bool,
    pub snapshot: Option<Vec<u8>>,
    /// Each patch, and its mutations when they came in a blob apart.
    pub patches: Vec<(&'a [u8], Option<Vec<u8>>)>,
}

impl<'a> PatchList<'a> {
    pub fn parse(
        collection: &'a Node,
        mut download: impl FnMut(&ExternalBlobReference) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let mut attrs = collection.attrs.reader();
        let (name, has_more) = (attrs.text("name"), attrs.opt_bool("has_more_patches"));
        attrs.finish()?;
        let snapshot = match collection.child_bytes("snapshot") {
            Some(reference) => Some(download(&decode(reference)?)?),
            None => None,
        };
        let mut patches = Vec::new();
        for node in collection.child("patches").into_iter().flat_map(|patches| patches.children_by_tag("patch")) {
            let Some(patch) = node.bytes() else { continue };
            let mut reference = None;
            fields(patch, |number, value| {
                if let (3, Value::Bytes(bytes)) = (number, value) {
                    reference = Some(bytes);
                }
                Ok(())
            })?;
            let external = match reference {
                Some(reference) => {
                    let blob = download(&decode(reference)?)?;
                    let mut found = false;
                    fields(&blob, |number, _| {
                        found |= number == 1;
                        Ok(())
                    })?;
                    if !found {
                        return Err(Error::Malformed("external patch").into());
                    }
                    Some(blob)
                }
                None => None,
            };
            patches.push((patch, external));
        }
        Ok(Self { name, has_more, snapshot, patches })
    }

    /// Every key the list needs, each once. Skips what cannot be read.
    pub fn key_ids(&self) -> Vec<&[u8]> {
        let snapshot = self.snapshot.iter().map(|data| Block::snapshot(data));
        let patches = self.patches.iter().map(|(patch, external)| Block::patch(patch, external.as_deref()));
        let mut ids = Vec::new();
        for block in snapshot.chain(patches).flatten() {
            for id in std::iter::once(block.key_id).chain(block.records.iter().map(|record| record.key_id)) {
                if ids.last() != Some(&id) {
                    ids.push(id);
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| !id.is_empty());
        ids
    }
}

pub struct Decoded<'a> {
    pub operation: Operation,
    pub version: i32,
    pub index: Vec<String>,
    pub value: Box<SyncActionValue>,
    pub index_mac: [u8; 32],
    pub value_mac: [u8; 32],
    pub key_id: &'a [u8],
    pub patch_version: u64,
}

/// The MAC an index has after the patches, and if the store had one before.
#[derive(Clone, Copy)]
pub struct Touched {
    pub now: Option<[u8; 32]>,
    pub was_stored: bool,
}

/// Follows the value MAC of each index, first in the patch at hand, then in the ones before it, then
/// in the store.
struct Ledger<'s> {
    source: &'s dyn Source,
    before: HashMap<Mac, Touched>,
    patch: HashMap<Mac, Touched>,
}

impl<'s> Ledger<'s> {
    fn new(source: &'s dyn Source) -> Self {
        Self { source, before: HashMap::new(), patch: HashMap::new() }
    }

    fn change(&mut self, sum: &mut LtSum, index: &Mac, now: Option<&Mac>) -> Result<()> {
        let known = match self.patch.get(index).or_else(|| self.before.get(index)) {
            Some(known) => *known,
            None => {
                let stored = self.source.value_mac(index)?;
                Touched { now: stored, was_stored: stored.is_some() }
            }
        };
        if let Some(now) = now {
            sum.add(now);
        }
        match &known.now {
            Some(previous) => sum.subtract(previous),
            // The phone does this for its own contact, so it is no reason to stop. The snapshot MAC decides.
            None if now.is_none() => log::debug!("app state: {}", Error::MissingPreviousValue),
            None => {}
        }
        self.patch.insert(*index, Touched { now: now.copied(), was_stored: known.was_stored });
        Ok(())
    }

    fn accept(&mut self) {
        if self.before.is_empty() {
            std::mem::swap(&mut self.before, &mut self.patch);
        } else {
            self.before.extend(self.patch.drain());
        }
    }
}

/// All that was good before the first error, which leaves no trace of the patch it is in.
pub struct Outcome<'a> {
    pub state: HashState,
    pub mutations: Vec<Decoded<'a>>,
    pub touched: HashMap<[u8; 32], Touched>,
    pub error: Option<crate::Error>,
}

pub struct Decoder<'s> {
    source: &'s dyn Source,
    #[cfg(test)]
    pub(crate) trust_macs: bool,
}

impl<'s> Decoder<'s> {
    pub fn new(source: &'s dyn Source) -> Self {
        Self {
            source,
            #[cfg(test)]
            trust_macs: false,
        }
    }

    /// Always false outside the parity tests.
    fn trusts(&self) -> bool {
        #[cfg(test)]
        return self.trust_macs;
        #[cfg(not(test))]
        false
    }

    /// Checks and decrypts the whole list on top of `state`.
    pub fn decode<'a>(&self, list: &'a PatchList<'a>, state: HashState) -> Outcome<'a> {
        let mut ledger = Ledger::new(self.source);
        let mut out = Outcome { state, mutations: Vec::new(), touched: HashMap::new(), error: None };
        let snapshot = list.snapshot.as_deref().map(|data| self.snapshot(list.name, data, &mut out, &mut ledger));
        let mut result = snapshot.unwrap_or(Ok(()));
        for (patch, external) in &list.patches {
            if result.is_err() {
                break;
            }
            result = self.patch(list.name, patch, external.as_deref(), &mut out, &mut ledger);
        }
        out.error = result.err();
        out.touched = ledger.before;
        out
    }

    fn snapshot<'a>(&self, name: &str, data: &'a [u8], out: &mut Outcome<'a>, ledger: &mut Ledger<'_>) -> Result<()> {
        let block = Block::snapshot(data)?;
        let mut sum = LtSum::new(&out.state.hash);
        for record in &block.records {
            sum.add(record.value_mac);
            ledger.patch.insert(*record.index_mac, Touched { now: Some(*record.value_mac), was_stored: false });
        }
        let state = HashState { version: block.version, hash: sum.hash() };
        let keys = self.source.keys(block.key_id)?;
        if !self.trusts() && !ct_eq(&snapshot_mac(&keys.snapshot_mac, &state, name), block.snapshot_mac) {
            return Err(Error::MismatchingLtHash.into());
        }
        self.finish(block, state, out, ledger)
    }

    fn patch<'a>(
        &self,
        name: &str,
        data: &'a [u8],
        external: Option<&'a [u8]>,
        out: &mut Outcome<'a>,
        ledger: &mut Ledger<'_>,
    ) -> Result<()> {
        let block = Block::patch(data, external)?;
        ledger.patch.clear();
        let mut sum = LtSum::new(&out.state.hash);
        for record in &block.records {
            let now = (record.operation == Operation::Set).then_some(record.value_mac);
            ledger.change(&mut sum, record.index_mac, now)?;
        }
        let state = HashState { version: block.version, hash: sum.hash() };
        let keys = self.source.keys(block.key_id)?;
        let same_hash = ct_eq(&snapshot_mac(&keys.snapshot_mac, &state, name), block.snapshot_mac);
        // As WhatsApp Web: a wrong hash is accepted under a valid patch MAC, unless something is
        // clearly missing here, a version or everything.
        let nothing_missing = Some(block.version) == out.state.version.checked_add(1)
            && (out.state.hash != [0; 128] || block.version == 1);
        if !same_hash && !nothing_missing {
            return Err(Error::MismatchingLtHash.into());
        }
        let macs = block.records.iter().map(|record| record.value_mac);
        let expected = patch_mac(&keys.patch_mac, block.snapshot_mac, macs, block.version, name);
        if !ct_eq(&expected, block.patch_mac) {
            return Err(Error::MismatchingPatchMac.into());
        }
        if !same_hash {
            log::warn!("app state {name} v{}: accepted a wrong LTHash under a valid patch MAC", block.version);
        }
        self.finish(block, state, out, ledger)
    }

    /// Decrypts the records of a block whose own MACs are good, then accepts the block.
    fn finish<'a>(
        &self,
        block: Block<'a>,
        state: HashState,
        out: &mut Outcome<'a>,
        ledger: &mut Ledger<'_>,
    ) -> Result<()> {
        let start = out.mutations.len();
        out.mutations.reserve(block.records.len());
        let mut buffer = Vec::new();
        let mut current: Option<(&[u8], Arc<Keys>)> = None;
        let mut decrypt = |record: &Record<'a>| {
            let keys = match &current {
                Some((id, keys)) if *id == record.key_id => keys,
                _ => &current.insert((record.key_id, self.source.keys(record.key_id)?)).1,
            };
            self.decrypt(record, keys, state.version, &mut buffer)
        };
        for record in &block.records {
            match decrypt(record) {
                Ok(mutation) => out.mutations.push(mutation),
                Err(error) => {
                    out.mutations.truncate(start);
                    return Err(error);
                }
            }
        }
        ledger.accept();
        out.state = state;
        Ok(())
    }

    fn decrypt<'a>(
        &self,
        record: &Record<'a>,
        keys: &Keys,
        patch_version: u64,
        buffer: &mut Vec<u8>,
    ) -> Result<Decoded<'a>> {
        let expected = content_mac(&keys.value_mac, record.operation, record.content, record.key_id);
        if !self.trusts() && !ct_eq(&expected, record.value_mac) {
            return Err(Error::MismatchingContentMac.into());
        }
        let (iv, ciphertext) =
            record.content.split_first_chunk::<IV_LEN>().ok_or(Error::Malformed("mutation value"))?;
        buffer.clear();
        buffer.extend_from_slice(ciphertext);
        CbcDecryptor::new(&keys.value_encryption, iv).decrypt_blocks(buffer)?;
        let len = buffer.len() - CbcDecryptor::padding_len(buffer)?;
        let data: SyncActionData = decode(&buffer[..len])?;
        let index = data.index.unwrap_or_default();
        if !self.trusts() && !ct_eq(&index_mac(&keys.index, &index), record.index_mac) {
            return Err(Error::MismatchingIndexMac.into());
        }
        Ok(Decoded {
            operation: record.operation,
            version: data.version.unwrap_or_default(),
            index: json::strings(&index).map_err(|_| Error::Malformed("mutation index"))?,
            value: data.value.unwrap_or_default(),
            index_mac: *record.index_mac,
            value_mac: *record.value_mac,
            key_id: record.key_id,
            patch_version,
        })
    }
}

/// Encrypts and signs `patch` on top of `state`. `iv` gives a new random one for each mutation.
pub fn encode_patch(
    patch: &Patch,
    timestamp_ms: i64,
    key_id: &[u8],
    state: &HashState,
    source: &dyn Source,
    mut iv: impl FnMut() -> [u8; 16],
) -> Result<Vec<u8>> {
    let keys = source.keys(key_id)?;
    let name = patch.collection.as_str();
    let wrapped_id = || Some(Box::new(KeyId { id: Some(key_id.to_vec()), ..Default::default() }));
    let mut sum = LtSum::new(&state.hash);
    let mut ledger = Ledger::new(source);
    let mut mutations = Vec::with_capacity(patch.changes.len());
    let mut value_macs = Vec::with_capacity(patch.changes.len());
    for change in &patch.changes {
        let index = json::write_strings(&change.index).into_bytes();
        let index_mac = index_mac(&keys.index, &index);
        let mut value = change.value.clone();
        value.timestamp = Some(timestamp_ms);
        let data = SyncActionData {
            index: Some(index),
            value: Some(Box::new(value)),
            padding: Some(Vec::new()),
            version: Some(change.version),
            ..Default::default()
        };
        let iv = iv();
        let mut blob = iv.to_vec();
        blob.extend_from_slice(&cbc_encrypt(&keys.value_encryption, &iv, &encode(&data)));
        let value_mac = content_mac(&keys.value_mac, Operation::Set, &blob, key_id);
        blob.extend_from_slice(&value_mac);
        ledger.change(&mut sum, &index_mac, Some(&value_mac))?;
        value_macs.push(value_mac);
        mutations.push(SyncdMutation {
            operation: Some(SyncdMutationSyncdOperation::SET),
            record: Some(Box::new(SyncdRecord {
                index: Some(Box::new(SyncdIndex { blob: Some(index_mac.to_vec()), ..Default::default() })),
                value: Some(Box::new(SyncdValue { blob: Some(blob), ..Default::default() })),
                key_id: wrapped_id(),
                ..Default::default()
            })),
            ..Default::default()
        });
    }
    let state = HashState { version: state.version.wrapping_add(1), hash: sum.hash() };
    let snapshot_mac = snapshot_mac(&keys.snapshot_mac, &state, name);
    let patch_mac = patch_mac(&keys.patch_mac, &snapshot_mac, value_macs.iter(), state.version, name);
    Ok(encode(&SyncdPatch {
        mutations,
        snapshot_mac: Some(snapshot_mac.to_vec()),
        patch_mac: Some(patch_mac.to_vec()),
        key_id: wrapped_id(),
        ..Default::default()
    }))
}
