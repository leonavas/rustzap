use ring::hmac;

use super::Error;
use super::blob::{Reader, put_u32};

/// How far a message may jump ahead, and how many skipped keys one chain keeps.
pub const MAX_SKIPPED: usize = 2000;
const ENTRY: usize = 4 + 32;

/// The symmetric-key ratchet of the Double Ratchet, and of Sender Keys.
pub struct Chain {
    pub key: [u8; 32],
    pub index: u32,
    /// Entries of counter and seed, oldest first. Raw, so a load is one copy.
    skipped: Vec<u8>,
}

impl Chain {
    pub fn new(key: [u8; 32], index: u32) -> Self {
        Self { key, index, skipped: Vec::new() }
    }

    /// Gives the seed of the next message and moves on.
    pub fn step(&mut self) -> Result<[u8; 32], Error> {
        let next = self.index.checked_add(1).ok_or(Error::TooFarInFuture)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        let mut seed = [0; 32];
        seed.copy_from_slice(hmac::sign(&key, &[1]).as_ref());
        self.key.copy_from_slice(hmac::sign(&key, &[2]).as_ref());
        self.index = next;
        Ok(seed)
    }

    /// The seed of message `counter`, once. Keep the change only if the message authenticates.
    pub fn seed(&mut self, counter: u32) -> Result<[u8; 32], Error> {
        let Some(gap) = counter.checked_sub(self.index) else { return self.take_skipped(counter) };
        if gap as usize > MAX_SKIPPED {
            return Err(Error::TooFarInFuture);
        }
        self.skipped.reserve(gap as usize * ENTRY);
        while self.index < counter {
            put_u32(&mut self.skipped, self.index);
            let seed = self.step()?;
            self.skipped.extend_from_slice(&seed);
        }
        let excess = self.skipped.len().saturating_sub(MAX_SKIPPED * ENTRY);
        self.skipped.drain(..excess);
        self.step()
    }

    fn take_skipped(&mut self, counter: u32) -> Result<[u8; 32], Error> {
        let wanted = counter.to_le_bytes();
        let entry = self.skipped.chunks_exact(ENTRY).position(|entry| entry[..4] == wanted);
        let start = entry.ok_or(Error::DuplicateMessage)? * ENTRY;
        let mut seed = [0; 32];
        seed.copy_from_slice(&self.skipped[start + 4..start + ENTRY]);
        self.skipped.drain(start..start + ENTRY);
        Ok(seed)
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.key);
        put_u32(out, self.index);
        put_u32(out, self.skipped.len() as u32);
        out.extend_from_slice(&self.skipped);
    }

    pub fn read(blob: &mut Reader<'_>) -> Result<Self, Error> {
        let (key, index, len) = (blob.array()?, blob.u32()?, blob.u32()? as usize);
        if !len.is_multiple_of(ENTRY) || len > MAX_SKIPPED * ENTRY {
            return Err(Error::InvalidSession);
        }
        Ok(Self { key, index, skipped: blob.take(len)?.to_vec() })
    }
}
