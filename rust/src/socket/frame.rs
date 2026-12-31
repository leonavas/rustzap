// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;
use std::io;

use super::websocket::{WsReader, WsWriter};
use crate::binary::DICT_VERSION;

const MAGIC: u8 = 6;
pub(super) const CONNECTION_HEADER: [u8; 4] = [b'W', b'A', MAGIC, DICT_VERSION];

const LENGTH: usize = 3;
const MAX_FRAME: usize = 1 << 24;
const IDLE_BUFFER: usize = 64 * 1024;

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    TooLarge,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::TooLarge => f.write_str("frame too large"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Writes `prefix`, the 3-byte length and the `len` bytes that `fill` appends.
pub(super) fn send<E: From<FrameError> + From<io::Error>>(
    ws: &WsWriter,
    prefix: &[u8],
    len: usize,
    fill: impl FnOnce(&mut Vec<u8>) -> Result<(), E>,
) -> Result<(), E> {
    if len >= MAX_FRAME {
        return Err(FrameError::TooLarge.into());
    }
    ws.send(prefix.len() + LENGTH + len, |out| {
        out.extend_from_slice(prefix);
        out.extend_from_slice(&(len as u32).to_be_bytes()[1..]);
        fill(out)
    })
}

/// Bytes received and not yet read as frames.
#[derive(Default)]
pub(crate) struct FrameBuffer {
    pub data: Vec<u8>,
    start: usize,
}

impl FrameBuffer {
    /// The next whole frame, borrowed so it can be decrypted in place. `None` needs more bytes in
    /// `data`, and has already dropped the frames before.
    pub fn next(&mut self) -> Option<&mut [u8]> {
        if let [a, b, c, rest @ ..] = &self.data[self.start..] {
            let len = usize::from(*a) << 16 | usize::from(*b) << 8 | usize::from(*c);
            if rest.len() >= len {
                let from = self.start + LENGTH;
                self.start = from + len;
                return Some(&mut self.data[from..from + len]);
            }
        }
        self.data.drain(..self.start);
        self.start = 0;
        if self.data.is_empty() {
            self.data.shrink_to(IDLE_BUFFER);
        }
        None
    }

    fn has_frame(&self) -> bool {
        matches!(&self.data[self.start..], [a, b, c, rest @ ..]
            if rest.len() >= usize::from(*a) << 16 | usize::from(*b) << 8 | usize::from(*c))
    }
}

/// Splits the websocket stream into frames.
pub(super) struct FrameReader {
    ws: WsReader,
    buffer: FrameBuffer,
}

impl FrameReader {
    pub fn new(ws: WsReader) -> Self {
        Self { ws, buffer: FrameBuffer::default() }
    }

    pub fn next(&mut self) -> Result<&mut [u8], FrameError> {
        while !self.buffer.has_frame() {
            self.buffer.next();
            self.ws.read_message(&mut self.buffer.data)?;
        }
        Ok(self.buffer.next().expect("the buffer has a whole frame"))
    }
}
