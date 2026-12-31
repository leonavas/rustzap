// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The client side of RFC 6455 that WhatsApp needs: binary messages, no extensions.

use std::io::{self, ErrorKind, Read};
use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};

use super::Endpoint;
use crate::crypto::{fill_random, random};
use crate::net::{self, TlsReader, TlsStream};

const PATH: &str = "/ws/chat";
const ACCEPT_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const MAX_RESPONSE: usize = 16 * 1024;
const MAX_MESSAGE: usize = 1 << 24;

const CONTINUATION: u8 = 0;
const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

fn bad(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

pub enum UpgradeError {
    Io(io::Error),
    Status(u16),
}

impl From<io::Error> for UpgradeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub struct WsWriter {
    stream: Arc<TlsStream>,
}

pub struct WsReader {
    tls: TlsReader,
    stream: Arc<TlsStream>,
}

pub fn connect(
    endpoint: &Endpoint,
    user_agent: Option<&str>,
    timeout: Duration,
) -> Result<(WsWriter, WsReader), UpgradeError> {
    let Endpoint { host, port, trust, .. } = endpoint;
    let (stream, mut tls) = net::connect(host, *port, trust, timeout, |_| true)?;
    let key = BASE64.encode(&random::<16>());
    let agent = match user_agent {
        Some(agent) if agent.bytes().all(|b| (0x20..0x7f).contains(&b)) => format!("User-Agent: {agent}\r\n"),
        Some(_) => return Err(bad("invalid user agent").into()),
        None => String::new(),
    };
    let request = format!(
        "GET {PATH} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nOrigin: https://{host}\r\n\
         Cache-Control: no-cache\r\nPragma: no-cache\r\n{agent}\r\n"
    );
    stream.write_all(request.as_bytes())?;

    let mut response = Vec::with_capacity(1024);
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() == MAX_RESPONSE {
            return Err(bad("websocket response too large").into());
        }
        let mut byte = [0];
        tls.read_exact(&mut byte)?;
        response.push(byte[0]);
    }
    check_response(&response, &key)?;
    Ok((WsWriter { stream: stream.clone() }, WsReader { tls, stream }))
}

fn check_response(response: &[u8], key: &str) -> Result<(), UpgradeError> {
    let text = std::str::from_utf8(response).map_err(|_| bad("invalid websocket response"))?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix("HTTP/1.1 ")?.get(..3)?.parse().ok())
        .ok_or_else(|| bad("invalid websocket response"))?;
    if status != 101 {
        return Err(UpgradeError::Status(status));
    }
    let hash = digest(&SHA1_FOR_LEGACY_USE_ONLY, &[key.as_bytes(), ACCEPT_GUID].concat());
    let expected = BASE64.encode(hash.as_ref());
    let accepted = lines
        .filter_map(|line| line.split_once(':'))
        .any(|(name, value)| name.eq_ignore_ascii_case("sec-websocket-accept") && value.trim() == expected);
    if accepted { Ok(()) } else { Err(bad("websocket key was not accepted").into()) }
}

/// Starts a masked frame in a buffer with room for the payload. Returns where the payload starts.
fn start_frame(opcode: u8, len: usize) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(14 + len);
    out.push(0x80 | opcode);
    match len {
        0..=125 => out.push(0x80 | len as u8),
        126..=0xffff => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        _ => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    let mask = out.len();
    out.extend_from_slice(&[0; 4]);
    fill_random(&mut out[mask..]);
    let start = out.len();
    (out, start)
}

fn mask_payload(frame: &mut [u8], start: usize) {
    let (head, payload) = frame.split_at_mut(start);
    let mask = [head[start - 4], head[start - 3], head[start - 2], head[start - 1]];
    for chunk in payload.chunks_mut(4) {
        chunk.iter_mut().zip(mask).for_each(|(b, m)| *b ^= m);
    }
}

impl WsWriter {
    /// Sends one binary message of exactly `len` bytes, which `fill` appends to the buffer.
    pub fn send<E: From<io::Error>>(
        &self,
        len: usize,
        fill: impl FnOnce(&mut Vec<u8>) -> Result<(), E>,
    ) -> Result<(), E> {
        let (mut frame, start) = start_frame(BINARY, len);
        fill(&mut frame)?;
        debug_assert_eq!(frame.len() - start, len);
        mask_payload(&mut frame, start);
        Ok(self.stream.write_all(&frame)?)
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    pub fn close(&self) {
        const NORMAL: [u8; 2] = 1000u16.to_be_bytes();
        let _ = send_control(&self.stream, CLOSE, &NORMAL);
        self.stream.shutdown();
    }

    pub fn abort(&self) {
        self.stream.shutdown();
    }
}

fn send_control(stream: &TlsStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let (mut frame, start) = start_frame(opcode, payload.len());
    frame.extend_from_slice(payload);
    mask_payload(&mut frame, start);
    stream.write_all(&frame)
}

impl WsReader {
    /// Appends the next binary message to `out`. An error means the connection is over.
    pub fn read_message(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        let begin = out.len();
        let mut started = false;
        loop {
            let mut head = [0; 2];
            self.tls.read_exact(&mut head)?;
            let (last, opcode) = (head[0] & 0x80 != 0, head[0] & 0x0f);
            if head[0] & 0x70 != 0 || head[1] & 0x80 != 0 {
                return Err(bad("invalid websocket frame"));
            }
            let len = match head[1] {
                126 => {
                    let mut raw = [0; 2];
                    self.tls.read_exact(&mut raw)?;
                    usize::from(u16::from_be_bytes(raw))
                }
                127 => {
                    let mut raw = [0; 8];
                    self.tls.read_exact(&mut raw)?;
                    usize::try_from(u64::from_be_bytes(raw)).unwrap_or(usize::MAX)
                }
                short => usize::from(short),
            };
            if opcode >= CLOSE {
                if !last || len > 125 {
                    return Err(bad("invalid websocket control frame"));
                }
                let mut payload = [0; 125];
                self.tls.read_exact(&mut payload[..len])?;
                match opcode {
                    PING => send_control(&self.stream, PONG, &payload[..len])?,
                    PONG => {}
                    CLOSE => return Err(ErrorKind::ConnectionAborted.into()),
                    _ => return Err(bad("unknown websocket frame")),
                }
                continue;
            }
            let expected = if started { CONTINUATION } else { BINARY };
            let position = out.len();
            if opcode != expected || len > MAX_MESSAGE - (position - begin) {
                return Err(bad("unexpected websocket message"));
            }
            started = true;
            out.resize(position + len, 0);
            self.tls.read_exact(&mut out[position..])?;
            if last {
                return Ok(());
            }
        }
    }
}
