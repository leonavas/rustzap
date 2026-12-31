// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! TCP and TLS shared by the WhatsApp socket and by media transfers.

pub mod http;

use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const RECORD: usize = 16 * 1024 + 256;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Who may sign the certificate of the other side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// The public authorities.
    WebPki,
    /// Only this DER certificate, for a local server.
    Only(Vec<u8>),
}

fn new_config(trust: &Trust) -> io::Result<Arc<ClientConfig>> {
    let roots = match trust {
        Trust::WebPki => RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() },
        Trust::Only(certificate) => {
            let mut roots = RootCertStore::empty();
            roots.add(certificate.clone().into()).map_err(io::Error::other)?;
            roots
        }
    };
    // Deprecated only for having no post-quantum key exchange; aws-lc would add megabytes.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn config(trust: &Trust) -> io::Result<Arc<ClientConfig>> {
    static PUBLIC: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if *trust != Trust::WebPki {
        return new_config(trust);
    }
    if let Some(config) = PUBLIC.get() {
        return Ok(config.clone());
    }
    let config = new_config(trust)?;
    Ok(PUBLIC.get_or_init(|| config).clone())
}

/// A TLS connection that one thread reads while others write.
pub struct TlsStream {
    tcp: TcpStream,
    tls: Mutex<ClientConnection>,
    /// Taken before `tls`, and held during the TCP write to keep records in order.
    writing: Mutex<()>,
}

/// The only reader of a `TlsStream`.
pub struct TlsReader {
    stream: Arc<TlsStream>,
    raw: Box<[u8]>,
    start: usize,
    end: usize,
}

/// Asked after every step of a blocking operation, and with the error when the socket's own timeout
/// passed. An error stops the operation; `Ok` after a timeout tries again.
pub(crate) type Watch<'a> = &'a dyn Fn(Option<io::Error>) -> io::Result<()>;

/// The socket's timeout ends the operation.
const NO_WATCH: Watch<'static> = &|error| error.map_or(Ok(()), Err);

/// Runs one socket call, again when it was interrupted or when `watch` allows it after a timeout.
fn watched<T>(watch: Watch<'_>, mut call: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match call() {
            Ok(value) => {
                watch(None)?;
                return Ok(value);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => watch(Some(error))?,
            Err(error) => return Err(error),
        }
    }
}

fn write_tcp(mut tcp: &TcpStream, mut data: &[u8], watch: Watch<'_>) -> io::Result<()> {
    while !data.is_empty() {
        let count = watched(watch, || tcp.write(data))?;
        if count == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
        data = &data[count..];
    }
    Ok(())
}

/// Opens a TCP connection to the first address that answers. `allow` sees each address before its
/// connection, so a caller can refuse private networks. The addresses share `timeout`.
fn dial(host: &str, port: u16, timeout: Duration, allow: impl Fn(IpAddr) -> bool) -> io::Result<TcpStream> {
    let end = Instant::now() + timeout;
    let mut last = io::Error::new(ErrorKind::NotFound, "host has no address");
    let mut addresses = (host, port).to_socket_addrs()?;
    while let Some(address) = addresses.next() {
        if !allow(address.ip()) {
            last = io::Error::new(ErrorKind::PermissionDenied, "address not allowed");
            continue;
        }
        let left = end.saturating_duration_since(Instant::now()) / (addresses.len() as u32 + 1);
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        match TcpStream::connect_timeout(&address, left) {
            Ok(tcp) => {
                tcp.set_nodelay(true)?;
                return Ok(tcp);
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn handshake(
    mut tcp: TcpStream,
    host: &str,
    trust: &Trust,
    watch: Watch<'_>,
) -> io::Result<(Arc<TlsStream>, TlsReader)> {
    let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
    let mut tls = ClientConnection::new(config(trust)?, name).map_err(io::Error::other)?;
    // `write_all` drains the buffer on every call, so the default limit would only cut large frames.
    tls.set_buffer_limit(None);
    loop {
        while tls.wants_write() {
            watched(watch, || tls.write_tls(&mut tcp))?;
        }
        if !tls.is_handshaking() {
            break;
        }
        if watched(watch, || tls.read_tls(&mut tcp))? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if let Err(error) = tls.process_new_packets() {
            let _ = tls.write_tls(&mut tcp);
            return Err(io::Error::other(error));
        }
    }
    let stream = Arc::new(TlsStream { tcp, tls: Mutex::new(tls), writing: Mutex::new(()) });
    let raw = vec![0; RECORD].into_boxed_slice();
    Ok((stream.clone(), TlsReader { stream, raw, start: 0, end: 0 }))
}

/// `io_timeout` limits every read until `set_read_timeout` changes it. `allow` is that of `dial`.
pub fn connect(
    host: &str,
    port: u16,
    trust: &Trust,
    io_timeout: Duration,
    allow: impl Fn(IpAddr) -> bool,
) -> io::Result<(Arc<TlsStream>, TlsReader)> {
    let tcp = dial(host, port, CONNECT_TIMEOUT, allow)?;
    tcp.set_read_timeout(Some(io_timeout))?;
    tcp.set_write_timeout(Some(WRITE_TIMEOUT))?;
    handshake(tcp, host, trust, NO_WATCH)
}

impl TlsStream {
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.tcp.set_read_timeout(timeout)
    }

    /// Ends the connection and wakes the reader.
    pub fn shutdown(&self) {
        let _ = self.tcp.shutdown(Shutdown::Both);
    }

    pub fn write_all(&self, data: &[u8]) -> io::Result<()> {
        self.write_watched(data, NO_WATCH)
    }

    fn write_watched(&self, data: &[u8], watch: Watch<'_>) -> io::Result<()> {
        let _order = lock(&self.writing);
        let mut records = Vec::with_capacity(data.len() + 64);
        {
            let mut tls = lock(&self.tls);
            tls.writer().write_all(data)?;
            while tls.wants_write() {
                tls.write_tls(&mut records)?;
            }
        }
        write_tcp(&self.tcp, &records, watch)
    }
}

impl Read for TlsReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.read_watched(out, NO_WATCH)
    }
}

impl TlsReader {
    fn read_watched(&mut self, out: &mut [u8], watch: Watch<'_>) -> io::Result<usize> {
        loop {
            let answer = {
                let mut tls = lock(&self.stream.tls);
                match tls.reader().read(out) {
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    done => return done,
                }
                if self.start < self.end {
                    let mut pending = &self.raw[self.start..self.end];
                    let used = tls.read_tls(&mut pending)?;
                    self.start += used;
                    tls.process_new_packets().map_err(io::Error::other)?;
                    Some(tls.wants_write())
                } else {
                    None
                }
            };
            match answer {
                Some(true) => self.stream.write_watched(&[], watch)?,
                Some(false) => {}
                None => {
                    (self.start, self.end) = (0, 0);
                    self.end = watched(watch, || (&self.stream.tcp).read(&mut self.raw))?;
                    if self.end == 0 {
                        return Err(ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }
    }
}
