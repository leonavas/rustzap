// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The encrypted form of a file: AES-256-CBC, then 10 bytes of an HMAC. Both ways work on one small
//! buffer, in one pass, for a file of any size.

use std::io::{self, ErrorKind, Read, Write};

use zeroize::Zeroizing;

use super::{Error, FileRef, MediaType};
use crate::crypto::{CbcDecryptor, CbcEncryptor, CryptoError, HmacSha256, Sha256, ct_eq, hkdf_sha256_into};

const BLOCK: usize = 16;
const MAC: usize = 10;
/// Fits in the L2 cache; the sidecar has the same step.
const CHUNK: usize = 64 * 1024;
/// Held back until the end of the file: the MAC and the longest padding that one byte can declare.
const TAIL: usize = MAC + 256;

pub(crate) struct Keys(Zeroizing<[u8; 112]>);

impl Keys {
    pub fn new(media_key: &[u8], media_type: MediaType) -> Self {
        let mut keys = Zeroizing::new([0; 112]);
        hkdf_sha256_into(media_key, &[], media_type.key_info(), &mut keys[..]);
        Self(keys)
    }

    fn part<const N: usize>(&self, from: usize) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(&self.0[from..from + N]);
        out
    }

    pub fn iv(&self) -> [u8; 16] {
        self.part(0)
    }

    pub fn cipher(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.part(16))
    }

    pub fn mac(&self) -> &[u8] {
        &self.0[48..80]
    }

    #[cfg(test)]
    pub fn reference(&self) -> &[u8] {
        &self.0[80..]
    }

    /// The HMAC that both the file and the sidecar start with.
    fn start_mac(&self) -> HmacSha256 {
        let mut mac = HmacSha256::new(self.mac());
        mac.update(&self.iv());
        mac
    }
}

/// Says which side failed, because only a network failure is worth another attempt.
#[derive(Debug)]
pub enum OpenError {
    Read(io::Error),
    Write(io::Error),
    File(crate::Error),
}

impl From<Error> for OpenError {
    fn from(error: Error) -> Self {
        Self::File(error.into())
    }
}

impl From<CryptoError> for OpenError {
    fn from(error: CryptoError) -> Self {
        Self::File(error.into())
    }
}

fn hash(bytes: Option<&[u8]>, error: Error) -> Result<[u8; 32], Error> {
    bytes.and_then(|bytes| bytes.try_into().ok()).ok_or(error)
}

/// The largest file on the server for a plaintext of `max_len` bytes.
pub(super) fn max_encrypted_len(max_len: u64) -> u64 {
    max_len.saturating_add((BLOCK + MAC) as u64)
}

/// Decrypts and checks `source`, and gives the length of the plaintext. `sink` gets data before the
/// checks at the end: the caller must throw it away after an error.
pub fn open(file: &FileRef<'_>, max_len: u64, source: &mut dyn Read, sink: &mut dyn Write) -> Result<u64, OpenError> {
    let plain_hash = hash(file.sha256, Error::InvalidHash)?;
    let mut sealed = None;
    let mut limit = max_len;
    if file.is_encrypted() {
        let enc_hash = hash(Some(file.enc_sha256), Error::InvalidEncHash)?;
        let keys = Keys::new(file.media_key, file.media_type);
        let cbc = CbcDecryptor::new(&keys.cipher(), &keys.iv());
        sealed = Some((enc_hash, Sha256::new(), keys.start_mac(), cbc));
        limit = max_encrypted_len(max_len);
    }
    let mut plain = Sha256::new();
    let mut buffer = vec![0; CHUNK + TAIL];
    let (mut filled, mut total, mut written) = (0, 0u64, 0u64);
    loop {
        let count = match source.read(&mut buffer[filled..]) {
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(OpenError::Read(error)),
        };
        total += count as u64;
        if total > limit {
            return Err(Error::TooLarge.into());
        }
        filled += count;
        if count > 0 && filled < buffer.len() {
            continue;
        }
        let last = count == 0;
        let ready = if last { filled } else { CHUNK };
        let data = &mut buffer[..ready];
        let mut len = ready;
        if let Some((_, whole, mac, cbc)) = &mut sealed {
            whole.update(data);
            len = if last { ready.checked_sub(MAC).filter(|len| *len > 0).ok_or(Error::TooShort)? } else { ready };
            mac.update(&data[..len]);
            if !last {
                cbc.decrypt_blocks(data)?;
            }
        }
        if last && let Some((enc_hash, whole, mac, mut cbc)) = sealed.take() {
            if !ct_eq(&whole.finish(), &enc_hash) {
                return Err(Error::InvalidEncHash.into());
            }
            if !ct_eq(&mac.finish()[..MAC], &data[len..]) {
                return Err(Error::InvalidHmac.into());
            }
            cbc.decrypt_blocks(&mut data[..len])?;
            len -= CbcDecryptor::padding_len(&data[..len])?;
        }
        let data = &data[..len];
        plain.update(data);
        sink.write_all(data).map_err(OpenError::Write)?;
        written += len as u64;
        if last {
            break;
        }
        buffer.copy_within(CHUNK.., 0);
        filled = TAIL;
    }
    if !ct_eq(&plain.finish(), &plain_hash) {
        return Err(Error::InvalidHash.into());
    }
    if written > max_len {
        return Err(Error::TooLarge.into());
    }
    Ok(written)
}

/// One MAC for each 64 KiB plus one block, so a player can check a video while it streams.
/// All input but the last must be whole blocks.
struct Sidecar<'a> {
    keys: &'a Keys,
    mac: HmacSha256,
    filled: usize,
    out: Vec<u8>,
}

impl<'a> Sidecar<'a> {
    fn new(keys: &'a Keys) -> Self {
        Self { keys, mac: keys.start_mac(), filled: BLOCK, out: Vec::new() }
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let (head, rest) = data.split_at(data.len().min(CHUNK + BLOCK - self.filled));
            self.mac.update(head);
            self.filled += head.len();
            if self.filled == CHUNK + BLOCK {
                let mut next = HmacSha256::new(self.keys.mac());
                next.update(&head[head.len() - BLOCK..]);
                self.out.extend_from_slice(&std::mem::replace(&mut self.mac, next).finish()[..MAC]);
                self.filled = BLOCK;
            }
            data = rest;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.filled > BLOCK || self.out.is_empty() {
            self.out.extend_from_slice(&self.mac.finish()[..MAC]);
        }
        self.out
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Sealed {
    pub file_sha256: [u8; 32],
    pub file_enc_sha256: [u8; 32],
    pub file_length: u64,
    pub upload_length: u64,
    pub sidecar: Option<Vec<u8>>,
}

struct Sealing<'a> {
    plain: Sha256,
    whole: Sha256,
    mac: HmacSha256,
    cbc: CbcEncryptor,
    sidecar: Option<Sidecar<'a>>,
    length: u64,
}

/// Reads a plaintext and gives the encrypted file.
pub(crate) struct Sealer<'a> {
    source: &'a mut dyn Read,
    /// `None` after the last block.
    state: Option<Sealing<'a>>,
    result: Option<Sealed>,
    /// The hash of an earlier pass, to refuse a source that changed since then.
    expected: Option<[u8; 32]>,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
}

impl<'a> Sealer<'a> {
    pub fn new(source: &'a mut dyn Read, keys: &'a Keys, sidecar: bool, expected: Option<[u8; 32]>) -> Self {
        let state = Sealing {
            plain: Sha256::new(),
            whole: Sha256::new(),
            mac: keys.start_mac(),
            cbc: CbcEncryptor::new(&keys.cipher(), &keys.iv()),
            sidecar: sidecar.then(|| Sidecar::new(keys)),
            length: 0,
        };
        let buffer = vec![0; CHUNK + BLOCK + MAC];
        Self { source, state: Some(state), result: None, expected, buffer, start: 0, end: 0 }
    }

    /// Encrypts the next part into the buffer. `false` at the end.
    fn fill(&mut self) -> io::Result<bool> {
        let Some(mut state) = self.state.take() else { return Ok(false) };
        let mut filled = 0;
        while filled < CHUNK {
            match self.source.read(&mut self.buffer[filled..CHUNK]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        state.plain.update(&self.buffer[..filled]);
        state.length += filled as u64;
        let last = filled < CHUNK;
        if last {
            let pad = BLOCK - filled % BLOCK;
            self.buffer[filled..filled + pad].fill(pad as u8);
            filled += pad;
        }
        let data = &mut self.buffer[..filled];
        state.cbc.encrypt_blocks(data).map_err(io::Error::other)?;
        state.mac.update(data);
        state.whole.update(data);
        if let Some(sidecar) = &mut state.sidecar {
            sidecar.update(data);
        }
        if last {
            let Sealing { plain, mut whole, mac, sidecar, length, .. } = state;
            let tag = &mac.finish()[..MAC];
            whole.update(tag);
            let file_enc_sha256 = whole.finish();
            if self.expected.is_some_and(|expected| expected != file_enc_sha256) {
                return Err(io::Error::new(ErrorKind::InvalidData, "the file changed during the upload"));
            }
            let sidecar = sidecar.map(|mut sidecar| {
                sidecar.update(tag);
                sidecar.finish()
            });
            self.buffer[filled..filled + MAC].copy_from_slice(tag);
            filled += MAC;
            let upload_length = length - length % BLOCK as u64 + (BLOCK + MAC) as u64;
            let file_sha256 = plain.finish();
            self.result = Some(Sealed { file_sha256, file_enc_sha256, file_length: length, upload_length, sidecar });
        } else {
            self.state = Some(state);
        }
        (self.start, self.end) = (0, filled);
        Ok(true)
    }

    /// Encrypts only to learn the hashes. `check` runs after each part and can stop it.
    pub fn measure(mut self, check: impl Fn() -> io::Result<()>) -> io::Result<Sealed> {
        while self.fill()? {
            check()?;
        }
        self.result.ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }
}

impl Read for Sealer<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.start == self.end && !self.fill()? {
            return Ok(0);
        }
        let count = out.len().min(self.end - self.start);
        out[..count].copy_from_slice(&self.buffer[self.start..self.start + count]);
        self.start += count;
        Ok(count)
    }
}
