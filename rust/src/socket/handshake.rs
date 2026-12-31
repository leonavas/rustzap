// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fmt;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Endpoint;
use super::frame::{self, CONNECTION_HEADER, FrameError, FrameReader};
use super::noise::{NoiseHandshake, nonce};
use super::websocket::{self, UpgradeError, WsWriter};
use crate::crypto::{CryptoError, Gcm, KeyPair, ct_eq, verify};
use crate::net::lock;
use crate::proto::cert::{CertChain, CertChainNoiseCertificate, CertChainNoiseCertificateDetails};
use crate::proto::wa6::{
    HandshakeMessage, HandshakeMessageClientFinish, HandshakeMessageClientHello, HandshakeMessageServerHello,
};
use crate::proto::{DecodeError, decode, encode};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const ISSUER_SERIAL: u32 = 0;

#[derive(Debug)]
pub enum HandshakeError {
    Frame(FrameError),
    /// The websocket upgrade got this HTTP status.
    Status(u16),
    Crypto(CryptoError),
    Proto(DecodeError),
    MissingParts,
    Certificate(&'static str),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(error) => error.fmt(f),
            Self::Status(status) => write!(f, "websocket refused with status {status}"),
            Self::Crypto(error) => write!(f, "noise handshake: {error}"),
            Self::Proto(error) => write!(f, "noise handshake: {error}"),
            Self::MissingParts => f.write_str("noise handshake: missing parts"),
            Self::Certificate(reason) => write!(f, "server certificate: {reason}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

macro_rules! from_error {
    ($($ty:ty => $variant:ident),*) => {$(
        impl From<$ty> for HandshakeError {
            fn from(error: $ty) -> Self {
                Self::$variant(error)
            }
        }
    )*};
}

from_error!(FrameError => Frame, CryptoError => Crypto, DecodeError => Proto);

impl From<io::Error> for HandshakeError {
    fn from(error: io::Error) -> Self {
        Self::Frame(error.into())
    }
}

/// The sending half of an encrypted session. Any thread can send.
pub struct NoiseSocket {
    ws: WsWriter,
    write: Mutex<(Gcm, u32)>,
}

/// The receiving half, owned by one thread.
pub struct NoiseReader {
    frames: FrameReader,
    cipher: ReadCipher,
}

pub(crate) struct ReadCipher {
    key: Gcm,
    counter: u32,
}

impl ReadCipher {
    pub fn new(key: &[u8; 32], counter: u32) -> Self {
        Self { key: Gcm::new(key), counter }
    }

    /// Decrypts in place. A bad frame counts too, as on the server.
    pub fn open<'a>(&mut self, frame: &'a mut [u8]) -> Result<&'a [u8], HandshakeError> {
        let current = self.counter;
        // The Go client wraps around too; the server renews the connection long before.
        self.counter = current.wrapping_add(1);
        Ok(self.key.open_in_place(nonce(current), &[], frame)?)
    }
}

impl NoiseSocket {
    pub fn send(&self, plaintext: &[u8]) -> Result<(), HandshakeError> {
        let mut state = lock(&self.write);
        let (key, counter) = &mut *state;
        let current = *counter;
        // A failed send still burns the counter, so a nonce is never used twice.
        *counter = current.checked_add(1).ok_or(CryptoError::InvalidLength)?;
        frame::send(&self.ws, &[], plaintext.len() + Gcm::TAG_LEN, |out| {
            let from = out.len();
            out.extend_from_slice(plaintext);
            Ok(key.seal_in_place(nonce(current), &[], out, from)?)
        })
    }

    pub fn close(&self) {
        self.ws.close();
    }

    /// Drops the connection without a goodbye, for a peer that stopped answering.
    pub fn abort(&self) {
        self.ws.abort();
    }
}

impl NoiseReader {
    /// The next decrypted frame, valid until the next call. An error means the connection is over.
    pub fn next(&mut self) -> Result<&[u8], HandshakeError> {
        self.cipher.open(self.frames.next()?)
    }
}

/// Opens the websocket and runs Noise XX. `payload` is the encoded `ClientPayload`.
pub fn connect(
    endpoint: &Endpoint,
    user_agent: Option<&str>,
    noise_key: &KeyPair,
    payload: &[u8],
) -> Result<(NoiseSocket, NoiseReader), HandshakeError> {
    let (ws, reader) = websocket::connect(endpoint, user_agent, HANDSHAKE_TIMEOUT).map_err(|error| match error {
        UpgradeError::Io(error) => error.into(),
        UpgradeError::Status(status) => HandshakeError::Status(status),
    })?;
    let mut frames = FrameReader::new(reader);
    let send = |prefix: &[u8], message: &HandshakeMessage| {
        let data = encode(message);
        frame::send(&ws, prefix, data.len(), |out| {
            out.extend_from_slice(&data);
            Ok::<_, HandshakeError>(())
        })
    };

    let ephemeral = KeyPair::generate();
    send(&CONNECTION_HEADER, &client_hello(&ephemeral))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (finish, write, read) =
        answer_server(noise_key, &ephemeral, payload, frames.next()?, &endpoint.noise_root, now)?;
    send(&[], &finish)?;

    ws.set_read_timeout(None)?;
    Ok((
        NoiseSocket { ws, write: Mutex::new((Gcm::new(&write), 0)) },
        NoiseReader { frames, cipher: ReadCipher::new(&read, 0) },
    ))
}

pub(crate) fn client_hello(ephemeral: &KeyPair) -> HandshakeMessage {
    let hello = HandshakeMessageClientHello { ephemeral: Some(ephemeral.public().to_vec()), ..Default::default() };
    HandshakeMessage { client_hello: Some(Box::new(hello)), ..Default::default() }
}

/// The last handshake message and the transport keys: write, read.
pub(crate) fn answer_server(
    noise_key: &KeyPair,
    ephemeral: &KeyPair,
    payload: &[u8],
    server_hello: &[u8],
    root: &[u8; 32],
    now: u64,
) -> Result<(HandshakeMessage, [u8; 32], [u8; 32]), HandshakeError> {
    let response: HandshakeMessage = decode(server_hello)?;
    let Some(HandshakeMessageServerHello {
        ephemeral: Some(server_ephemeral),
        static_: Some(server_static),
        payload: Some(certificate),
        ..
    }) = response.server_hello.map(|hello| *hello)
    else {
        return Err(HandshakeError::MissingParts);
    };
    let server_ephemeral: [u8; 32] = server_ephemeral.try_into().map_err(|_| HandshakeError::MissingParts)?;

    let mut noise = NoiseHandshake::new(&CONNECTION_HEADER);
    noise.authenticate(ephemeral.public());
    noise.authenticate(&server_ephemeral);
    noise.mix_shared_secret(ephemeral.private(), &server_ephemeral)?;
    let server_static: [u8; 32] =
        noise.decrypt(&server_static)?.try_into().map_err(|_| HandshakeError::MissingParts)?;
    noise.mix_shared_secret(ephemeral.private(), &server_static)?;
    verify_certificate(&noise.decrypt(&certificate)?, &server_static, root, now)?;

    let encrypted_key = noise.encrypt(noise_key.public())?;
    noise.mix_shared_secret(noise_key.private(), &server_ephemeral)?;
    let encrypted_payload = noise.encrypt(payload)?;
    let finish = HandshakeMessageClientFinish {
        static_: Some(encrypted_key),
        payload: Some(encrypted_payload),
        ..Default::default()
    };
    let (write, read) = noise.finish();
    Ok((HandshakeMessage { client_finish: Some(Box::new(finish)), ..Default::default() }, write, read))
}

fn checked_details(
    certificate: Option<Box<CertChainNoiseCertificate>>,
    signer: &[u8; 32],
) -> Result<CertChainNoiseCertificateDetails, HandshakeError> {
    const MISSING: HandshakeError = HandshakeError::Certificate("missing parts");
    let certificate = certificate.ok_or(MISSING)?;
    let details = certificate.details.ok_or(MISSING)?;
    let signature = certificate.signature.ok_or(MISSING)?;
    let signature = signature.try_into().map_err(|_| HandshakeError::Certificate("wrong signature length"))?;
    if !verify(signer, &[&details], &signature) {
        return Err(HandshakeError::Certificate("wrong signature"));
    }
    Ok(decode(&details)?)
}

fn check_dates(details: &CertChainNoiseCertificateDetails, now: u64) -> Result<(), HandshakeError> {
    if now < details.not_before.unwrap_or(0) {
        return Err(HandshakeError::Certificate("not valid yet"));
    }
    if now > details.not_after.unwrap_or(0) {
        return Err(HandshakeError::Certificate("expired"));
    }
    Ok(())
}

/// Checks root -> intermediate -> leaf, the dates, and that the leaf holds the server's static key.
pub(crate) fn verify_certificate(
    chain: &[u8],
    server_static: &[u8; 32],
    root: &[u8; 32],
    now: u64,
) -> Result<(), HandshakeError> {
    let chain: CertChain = decode(chain)?;
    let intermediate = checked_details(chain.intermediate, root)?;
    if intermediate.issuer_serial.unwrap_or(0) != ISSUER_SERIAL {
        return Err(HandshakeError::Certificate("unknown issuer"));
    }
    let key = intermediate.key.as_deref().and_then(|key| key.try_into().ok());
    let key = key.ok_or(HandshakeError::Certificate("wrong key length"))?;
    let leaf = checked_details(chain.leaf, key)?;
    check_dates(&intermediate, now)?;
    if leaf.issuer_serial.unwrap_or(0) != intermediate.serial.unwrap_or(0) {
        return Err(HandshakeError::Certificate("leaf from another issuer"));
    }
    if !ct_eq(leaf.key.as_deref().unwrap_or_default(), server_static) {
        return Err(HandshakeError::Certificate("key does not match the server"));
    }
    check_dates(&leaf, now)
}
