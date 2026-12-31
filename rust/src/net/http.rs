// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! A small HTTP/1.1 client: keep-alive, chunked and sized bodies, redirects, time limits, cancel and
//! a check of every address before the connection. No compression, cookies, proxy or HTTP/2.

use std::fmt;
use std::io::{self, ErrorKind, Read};
use std::net::{IpAddr, Ipv6Addr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{TlsReader, TlsStream, Trust, Watch, dial, handshake, lock, watched, write_tcp};

/// How often a stalled socket looks at the time limits and at `Cancel`.
const TICK: Duration = Duration::from_millis(200);
const BUFFER: usize = 16 * 1024;
const SEND_BUFFER: usize = 64 * 1024;
const MAX_INTERIM: usize = 8;
const MAX_IDLE_CONNECTIONS: usize = 3;
const MAX_IDLE_TIME: Duration = Duration::from_secs(30);

fn bad(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

/// Stops a transfer from another thread, or at a moment fixed when it is made.
#[derive(Debug, Default)]
pub struct Cancel {
    stop: AtomicBool,
    end: Option<Instant>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn after(limit: Duration) -> Self {
        Self { stop: AtomicBool::new(false), end: Instant::now().checked_add(limit) }
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// The time that is left, or `limit` when that is less.
    pub fn left(&self, limit: Duration) -> Duration {
        self.end.map_or(limit, |end| limit.min(end.saturating_duration_since(Instant::now())))
    }

    pub fn check(&self) -> io::Result<()> {
        if self.is_cancelled() {
            Err(io::Error::new(ErrorKind::ConnectionAborted, "cancelled"))
        } else if self.end.is_some_and(|end| Instant::now() >= end) {
            Err(ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }

    /// Waits; an error means that it was cancelled or that the time is over.
    pub fn sleep(&self, time: Duration) -> io::Result<()> {
        let end = Instant::now() + time;
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(TICK));
        }
    }

    fn until(&self, limit: Duration) -> impl Fn(Option<io::Error>) -> io::Result<()> {
        let end = Instant::now() + limit;
        move |_| {
            self.check()?;
            if Instant::now() >= end { Err(ErrorKind::TimedOut.into()) } else { Ok(()) }
        }
    }
}

/// An absolute `http` or `https` address, already safe to put in a request.
#[derive(Clone, PartialEq, Eq)]
pub struct Url {
    secure: bool,
    host: String,
    port: u16,
    target: String,
}

fn strip_scheme<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(scheme.len())?;
    if head.eq_ignore_ascii_case(scheme) { rest.strip_prefix("://") } else { None }
}

fn has_scheme(text: &str) -> bool {
    let end = text.find([':', '/', '?', '#']);
    end.is_some_and(|end| end > 0 && text.as_bytes()[end] == b':')
}

fn encode_target(text: &str) -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let text = text.split('#').next().unwrap_or_default();
    let mut out = String::with_capacity(text.len() + 1);
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        match byte {
            0..0x20 | 0x7f => return Err(invalid("control character in the URL")),
            b' ' | b'"' | b'<' | b'>' | 0x80.. => {
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 15)]));
            }
            _ => out.push(char::from(byte)),
        }
    }
    Ok(out)
}

/// Joins a relative path to the folder of `base` and removes `.` and `..`.
fn join_path(base: &str, path: &str) -> String {
    let base = base.split('?').next().unwrap_or_default();
    let (path, query) = path.split_at(path.find(['?', '#']).unwrap_or(path.len()));
    let mut parts: Vec<&str> = base.split('/').skip(1).collect();
    parts.pop();
    let mut pieces = path.split('/').peekable();
    while let Some(piece) = pieces.next() {
        let last = pieces.peek().is_none();
        match piece {
            "." | ".." => {
                if piece == ".." {
                    parts.pop();
                }
                if last {
                    parts.push("");
                }
            }
            _ => parts.push(piece),
        }
    }
    format!("/{}{query}", parts.join("/"))
}

impl Url {
    pub fn parse(text: &str) -> io::Result<Self> {
        let (secure, rest) = match (strip_scheme(text, "https"), strip_scheme(text, "http")) {
            (Some(rest), _) => (true, rest),
            (_, Some(rest)) => (false, rest),
            _ => return Err(invalid("not an http URL")),
        };
        let (authority, target) = rest.split_at(rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len()));
        let (host, port) = match authority.strip_prefix('[') {
            Some(rest) => {
                let (host, port) = rest.split_once(']').ok_or_else(|| invalid("invalid host"))?;
                host.parse::<Ipv6Addr>().map_err(|_| invalid("invalid host"))?;
                (
                    host,
                    if port.is_empty() { "" } else { port.strip_prefix(':').ok_or_else(|| invalid("invalid port"))? },
                )
            }
            None => {
                let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
                let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
                if host.is_empty() || host.len() > 253 || !host.bytes().all(valid) {
                    return Err(invalid("invalid host"));
                }
                (host, port)
            }
        };
        let port = match port {
            "" if secure => 443,
            "" => 80,
            text if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().map_err(|_| invalid("invalid port"))?,
            _ => return Err(invalid("invalid port")),
        };
        Ok(Self { secure, host: host.to_ascii_lowercase(), port, target: encode_target(target)? })
    }

    /// Resolves a `Location` header or a link inside a page.
    pub fn join(&self, reference: &str) -> io::Result<Self> {
        let reference = reference.trim();
        if has_scheme(reference) {
            return Self::parse(reference);
        }
        if reference.starts_with("//") {
            return Self::parse(&format!("{}:{reference}", self.scheme()));
        }
        let target = match reference.as_bytes().first() {
            None | Some(b'#') => return Ok(self.clone()),
            Some(b'/') => encode_target(reference)?,
            Some(b'?') => encode_target(&format!("{}{reference}", self.target.split('?').next().unwrap_or_default()))?,
            Some(_) => encode_target(&join_path(&self.target, reference))?,
        };
        Ok(Self { target, ..self.clone() })
    }

    fn scheme(&self) -> &'static str {
        if self.secure { "https" } else { "http" }
    }

    fn authority(&self) -> String {
        let default = if self.secure { 443 } else { 80 };
        let (open, close) = if self.host.contains(':') { ("[", "]") } else { ("", "") };
        let port = if self.port == default { String::new() } else { format!(":{}", self.port) };
        format!("{open}{}{close}{port}", self.host)
    }

    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// In lower case, without brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Path and query.
    pub fn target(&self) -> &str {
        &self.target
    }

    fn same_server(&self, other: &Self) -> bool {
        (self.secure, self.port, &self.host) == (other.secure, other.port, &other.host)
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}{}", self.scheme(), self.authority(), self.target)
    }
}

/// Host only: the rest of a media URL gives access to the file.
impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}/…", self.scheme(), self.authority())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Delete,
}

pub struct Request<'a> {
    pub method: Method,
    pub url: Url,
    /// `Host`, `Content-Length` and `Connection` are not for the caller.
    pub headers: &'a [(&'a str, &'a str)],
    /// The length and the source. A source with another length fails the request.
    pub body: Option<(u64, &'a mut dyn Read)>,
}

impl<'a> Request<'a> {
    pub fn get(url: Url, headers: &'a [(&'a str, &'a str)]) -> Self {
        Self { method: Method::Get, url, headers, body: None }
    }

    fn head(&self) -> io::Result<Vec<u8>> {
        let method = match self.method {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Delete => "DELETE",
        };
        let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}\r\n", self.url.target, self.url.authority());
        for (name, value) in self.headers {
            let valid = |text: &str| text.bytes().all(|b| b >= 0x20 && b != 0x7f);
            if name.is_empty() || name.contains([':', ' ']) || !valid(name) || !valid(value) {
                return Err(invalid("invalid header"));
            }
            head.extend([name, ": ", value, "\r\n"]);
        }
        if let Some((length, _)) = &self.body {
            head.push_str(&format!("Content-Length: {length}\r\n"));
        }
        head.push_str("\r\n");
        Ok(head.into_bytes())
    }
}

pub struct Options {
    pub trust: Trust,
    /// Sees the address of every connection, also after a redirect; `false` refuses it.
    pub allow: Box<dyn Fn(IpAddr) -> bool + Send + Sync>,
    pub https_only: bool,
    pub max_redirects: usize,
    /// Status line and headers together, also the trailers of a chunked body.
    pub max_head: usize,
    pub connect_timeout: Duration,
    pub tls_timeout: Duration,
    /// From the end of the request to the end of the answer's headers.
    pub head_timeout: Duration,
    /// The longest time without progress in a body.
    pub idle_timeout: Duration,
}

impl Options {
    pub fn new(trust: Trust) -> Self {
        Self {
            trust,
            allow: Box::new(|_| true),
            https_only: true,
            max_redirects: 5,
            max_head: 64 * 1024,
            connect_timeout: Duration::from_secs(20),
            tls_timeout: Duration::from_secs(10),
            head_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(30),
        }
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Arc<TlsStream>, TlsReader),
}

struct Connection {
    stream: Stream,
    server: Url,
    buffer: Box<[u8]>,
    start: usize,
    end: usize,
    parked: Instant,
}

impl Connection {
    fn open(options: &Options, url: &Url, cancel: &Cancel) -> io::Result<Self> {
        let tcp = dial(&url.host, url.port, cancel.left(options.connect_timeout), &options.allow)?;
        tcp.set_read_timeout(Some(TICK))?;
        tcp.set_write_timeout(Some(TICK))?;
        let stream = if url.secure {
            let (stream, reader) = handshake(tcp, &url.host, &options.trust, &cancel.until(options.tls_timeout))?;
            Stream::Tls(stream, reader)
        } else {
            Stream::Plain(tcp)
        };
        let buffer = vec![0; BUFFER].into_boxed_slice();
        Ok(Self { stream, server: url.clone(), buffer, start: 0, end: 0, parked: Instant::now() })
    }

    fn is_alive(&self) -> bool {
        let tcp = match &self.stream {
            Stream::Plain(tcp) => tcp,
            Stream::Tls(stream, _) => &stream.tcp,
        };
        let quiet = |tcp: &TcpStream| matches!(tcp.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock);
        self.parked.elapsed() < MAX_IDLE_TIME
            && tcp.set_nonblocking(true).is_ok()
            && quiet(tcp)
            && tcp.set_nonblocking(false).is_ok()
    }

    fn write_all(&mut self, data: &[u8], watch: Watch<'_>) -> io::Result<()> {
        match &self.stream {
            Stream::Plain(tcp) => write_tcp(tcp, data, watch),
            Stream::Tls(stream, _) => stream.write_watched(data, watch),
        }
    }

    fn read_stream(stream: &mut Stream, out: &mut [u8], watch: Watch<'_>) -> io::Result<usize> {
        match stream {
            Stream::Plain(tcp) => watched(watch, || tcp.read(out)),
            Stream::Tls(_, reader) => reader.read_watched(out, watch),
        }
    }

    /// Fills the empty buffer. `false` at the end of the stream.
    fn fill(&mut self, watch: Watch<'_>) -> io::Result<bool> {
        (self.start, self.end) = (0, 0);
        self.end = Self::read_stream(&mut self.stream, &mut self.buffer, watch)?;
        Ok(self.end > 0)
    }

    fn read(&mut self, out: &mut [u8], watch: Watch<'_>) -> io::Result<usize> {
        if self.start == self.end {
            if out.len() >= BUFFER {
                return Self::read_stream(&mut self.stream, out, watch);
            }
            if !self.fill(watch)? {
                return Ok(0);
            }
        }
        let count = out.len().min(self.end - self.start);
        out[..count].copy_from_slice(&self.buffer[self.start..self.start + count]);
        self.start += count;
        Ok(count)
    }

    /// One line without its end, which counts against `budget`.
    fn read_line(&mut self, budget: &mut usize, watch: Watch<'_>) -> io::Result<String> {
        let mut line = Vec::new();
        loop {
            if self.start == self.end && !self.fill(watch)? {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            let data = &self.buffer[self.start..self.end];
            let end = data.iter().position(|b| *b == b'\n');
            let count = end.map_or(data.len(), |end| end + 1);
            *budget = budget.checked_sub(count).ok_or_else(|| bad("the headers are too large"))?;
            line.extend_from_slice(&data[..count]);
            self.start += count;
            if end.is_some() {
                line.pop();
                line.pop_if(|b| *b == b'\r');
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
        }
    }

    fn read_headers(&mut self, budget: &mut usize, watch: Watch<'_>) -> io::Result<Vec<(String, String)>> {
        let mut headers = Vec::new();
        loop {
            let line = self.read_line(budget, watch)?;
            if line.is_empty() {
                return Ok(headers);
            }
            match line.split_once(':') {
                Some((name, value)) if !name.is_empty() && !name.contains([' ', '\t']) => {
                    headers.push((name.to_owned(), value.trim().to_owned()));
                }
                _ => return Err(bad("invalid header")),
            }
        }
    }

    /// The status, whether it is HTTP/1.1, and the headers. Skips interim answers.
    fn read_head(&mut self, max: usize, watch: Watch<'_>) -> io::Result<(u16, bool, Vec<(String, String)>)> {
        let mut budget = max;
        for _ in 0..MAX_INTERIM {
            let line = self.read_line(&mut budget, watch)?;
            let (keep, rest) = match (line.strip_prefix("HTTP/1.1 "), line.strip_prefix("HTTP/1.0 ")) {
                (Some(rest), _) => (true, rest),
                (_, Some(rest)) => (false, rest),
                _ => return Err(bad("invalid status line")),
            };
            let digits = rest.split(' ').next().unwrap_or_default();
            let status = digits.parse().ok().filter(|status| (100..1000).contains(status) && digits.len() == 3);
            let status = status.ok_or_else(|| bad("invalid status line"))?;
            let headers = self.read_headers(&mut budget, watch)?;
            if status == 101 {
                return Err(bad("unexpected protocol change"));
            }
            if status >= 200 {
                return Ok((status, keep, headers));
            }
        }
        Err(bad("too many interim answers"))
    }
}

fn find<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers.iter().filter(move |(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

enum Framing {
    Length(u64),
    /// Bytes left in the chunk. `first` is true before the first chunk, which has no line end before it.
    Chunked {
        left: u64,
        first: bool,
    },
    UntilClose,
    Done,
}

fn framing(status: u16, headers: &[(String, String)]) -> io::Result<Framing> {
    if matches!(status, 204 | 304) {
        return Ok(Framing::Done);
    }
    let mut encodings = find(headers, "transfer-encoding");
    if let Some(encoding) = encodings.next() {
        return if encoding.eq_ignore_ascii_case("chunked") && encodings.next().is_none() {
            Ok(Framing::Chunked { left: 0, first: true })
        } else {
            Err(bad("unknown transfer encoding"))
        };
    }
    let mut lengths = find(headers, "content-length");
    let Some(length) = lengths.next() else { return Ok(Framing::UntilClose) };
    if lengths.any(|other| other != length) || !length.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("invalid content length"));
    }
    match length.parse() {
        Ok(0) => Ok(Framing::Done),
        Ok(length) => Ok(Framing::Length(length)),
        Err(_) => Err(bad("invalid content length")),
    }
}

/// `Read` gives the body. The connection is used again only when the body was read to its end.
pub struct Response<'a> {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// After the redirects.
    pub url: Url,
    client: &'a Client,
    cancel: &'a Cancel,
    connection: Option<Connection>,
    framing: Framing,
    keep: bool,
}

impl Response<'_> {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// What the server declared; do not trust it for an allocation.
    pub fn content_length(&self) -> Option<u64> {
        match self.framing {
            Framing::Length(length) => Some(length),
            Framing::Done => Some(0),
            _ => None,
        }
    }

    /// Reads the rest of the body; an error when it is longer than `max`.
    pub fn read_to_vec(&mut self, max: usize) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.by_ref().take(max as u64 + 1).read_to_end(&mut data)?;
        if data.len() > max { Err(bad("the answer is too large")) } else { Ok(data) }
    }

    fn finish(&mut self) {
        self.framing = Framing::Done;
        if let Some(connection) = self.connection.take()
            && self.keep
            && connection.start == connection.end
        {
            self.client.park(connection);
        }
    }

    /// Reads the size of the next chunk; after the last one, the trailers.
    fn next_chunk(&mut self, first: bool) -> io::Result<u64> {
        let Some(connection) = &mut self.connection else { return Ok(0) };
        let watch = self.cancel.until(self.client.options.idle_timeout);
        let mut budget = self.client.options.max_head;
        if !first && !connection.read_line(&mut budget, &watch)?.is_empty() {
            return Err(bad("invalid chunk"));
        }
        let line = connection.read_line(&mut budget, &watch)?;
        let size = line.split(';').next().unwrap_or_default().trim_end();
        if size.is_empty() || size.len() > 15 || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("invalid chunk size"));
        }
        let size = u64::from_str_radix(size, 16).map_err(|_| bad("invalid chunk size"))?;
        if size == 0 {
            connection.read_headers(&mut budget, &watch)?;
        }
        Ok(size)
    }
}

impl Read for Response<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let Framing::Chunked { left: 0, first } = self.framing {
            let left = self.next_chunk(first)?;
            self.framing = Framing::Chunked { left, first: false };
            if left == 0 {
                self.finish();
            }
        }
        let limit = match self.framing {
            Framing::Done => return Ok(0),
            Framing::UntilClose => u64::MAX,
            Framing::Length(left) | Framing::Chunked { left, .. } => left,
        };
        let Some(connection) = &mut self.connection else { return Ok(0) };
        let size = usize::try_from(limit).unwrap_or(usize::MAX).min(out.len());
        let count = connection.read(&mut out[..size], &self.cancel.until(self.client.options.idle_timeout))?;
        match &mut self.framing {
            Framing::UntilClose if count == 0 => self.finish(),
            Framing::Length(_) | Framing::Chunked { .. } if count == 0 => return Err(ErrorKind::UnexpectedEof.into()),
            Framing::Length(left) => {
                *left -= count as u64;
                if *left == 0 {
                    self.finish();
                }
            }
            Framing::Chunked { left, .. } => *left -= count as u64,
            _ => {}
        }
        Ok(count)
    }
}

/// Keeps a few idle connections. The options are fixed, so a kept connection passed the same checks.
pub struct Client {
    options: Options,
    idle: Mutex<Vec<Connection>>,
}

impl Client {
    pub fn new(options: Options) -> Self {
        Self { options, idle: Mutex::default() }
    }

    fn park(&self, mut connection: Connection) {
        connection.parked = Instant::now();
        let mut idle = lock(&self.idle);
        idle.retain(Connection::is_alive);
        if idle.len() == MAX_IDLE_CONNECTIONS {
            idle.remove(0);
        }
        idle.push(connection);
    }

    fn unpark(&self, url: &Url) -> Option<Connection> {
        let mut idle = lock(&self.idle);
        idle.retain(Connection::is_alive);
        let position = idle.iter().position(|connection| connection.server.same_server(url))?;
        Some(idle.swap_remove(position))
    }

    /// Closes the kept connections.
    pub fn close_idle(&self) {
        lock(&self.idle).clear();
    }

    /// Gives the answer for any status. Only `GET` follows redirects.
    pub fn send<'a>(&'a self, mut request: Request<'_>, cancel: &'a Cancel) -> io::Result<Response<'a>> {
        let mut redirects = 0;
        loop {
            if self.options.https_only && !request.url.secure {
                return Err(invalid("only https is allowed"));
            }
            let response = self.send_once(&mut request, cancel)?;
            let moved = matches!(response.status, 301 | 302 | 303 | 307 | 308) && request.method == Method::Get;
            let Some(location) = response.header("location").filter(|_| moved) else { return Ok(response) };
            if redirects == self.options.max_redirects {
                return Err(bad("too many redirects"));
            }
            redirects += 1;
            request.url = request.url.join(location)?;
        }
    }

    fn send_once<'a>(&'a self, request: &mut Request<'_>, cancel: &'a Cancel) -> io::Result<Response<'a>> {
        cancel.check()?;
        // The server may close a kept connection at any moment, and a body cannot be sent twice.
        if request.method == Method::Get
            && let Some(connection) = self.unpark(&request.url)
        {
            match self.exchange(connection, request, cancel) {
                Err(error) if is_lost(&error) => cancel.check()?,
                other => return other,
            }
        }
        self.exchange(Connection::open(&self.options, &request.url, cancel)?, request, cancel)
    }

    fn exchange<'a>(
        &'a self,
        mut connection: Connection,
        request: &mut Request<'_>,
        cancel: &'a Cancel,
    ) -> io::Result<Response<'a>> {
        connection.write_all(&request.head()?, &cancel.until(self.options.idle_timeout))?;
        let mut unsent = None;
        if let Some((length, body)) = &mut request.body {
            match self.send_body(&mut connection, *length, *body, cancel) {
                // A server that refuses a file answers and closes before it read everything.
                Err(BodyError::Connection(error)) if is_lost(&error) => unsent = Some(error),
                Err(BodyError::Connection(error) | BodyError::Source(error)) => return Err(error),
                Ok(()) => {}
            }
        }
        let head = connection.read_head(self.options.max_head, &cancel.until(self.options.head_timeout));
        let (status, keep, headers) = match (head, unsent.take()) {
            (Ok((status, _, headers)), Some(_)) => (status, false, headers),
            (Err(_), Some(error)) => return Err(error),
            (head, None) => head?,
        };
        let framing = framing(status, &headers)?;
        let close = find(&headers, "connection")
            .any(|value| value.split(',').any(|option| option.trim().eq_ignore_ascii_case("close")));
        let keep = keep && !close && !matches!(framing, Framing::UntilClose);
        let done = matches!(framing, Framing::Done);
        let (url, connection) = (request.url.clone(), Some(connection));
        let mut response = Response { status, headers, url, client: self, cancel, connection, framing, keep };
        if done {
            response.finish();
        }
        Ok(response)
    }

    fn send_body(
        &self,
        connection: &mut Connection,
        mut left: u64,
        body: &mut dyn Read,
        cancel: &Cancel,
    ) -> Result<(), BodyError> {
        let mut buffer = vec![0; SEND_BUFFER];
        while left > 0 {
            let size = usize::try_from(left).unwrap_or(SEND_BUFFER).min(SEND_BUFFER);
            let count = body.read(&mut buffer[..size]).map_err(BodyError::Source)?;
            if count == 0 {
                return Err(BodyError::Source(ErrorKind::UnexpectedEof.into()));
            }
            let watch = cancel.until(self.options.idle_timeout);
            connection.write_all(&buffer[..count], &watch).map_err(BodyError::Connection)?;
            left -= count as u64;
        }
        match body.read(&mut buffer[..1]).map_err(BodyError::Source)? {
            0 => Ok(()),
            _ => Err(BodyError::Source(invalid("the body is longer than its length"))),
        }
    }
}

enum BodyError {
    Connection(io::Error),
    Source(io::Error),
}

/// The other side closed the connection.
fn is_lost(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof)
}
