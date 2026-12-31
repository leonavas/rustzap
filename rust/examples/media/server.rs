//! A false WhatsApp on the loopback: the Noise websocket and the media hosts, with invented data.

use std::io::{BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::{BASE64, BASE64URL};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustzap::binary::{Content, marshal, unmarshal, unpack};
use rustzap::crypto::{Gcm, KeyPair, Sha256, hkdf_sha256, sha256, shared_secret};
use rustzap::proto::cert::{CertChain, CertChainNoiseCertificate, CertChainNoiseCertificateDetails};
use rustzap::proto::wa6::{HandshakeMessage, HandshakeMessageServerHello};
use rustzap::proto::{decode, encode};
use rustzap::{Jid, Node};

pub const ROOT: &[u8] = include_bytes!("root.der");
const CERTIFICATE: &[u8] = include_bytes!("localhost.der");
const KEY: &[u8] = include_bytes!("localhost.key.der");

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}
type Connection = BufReader<Box<dyn Stream>>;

pub struct Server {
    pub port: u16,
    pub plain_port: u16,
    pub noise_root: KeyPair,
    /// The body of the last upload, or the file that every good path gives.
    pub stored: Mutex<Vec<u8>>,
    /// Served instead of `stored` when set, without keeping it in memory.
    pub path: Option<PathBuf>,
    pub media_key: Mutex<Vec<u8>>,
    pub connections: AtomicUsize,
    pub media_queries: AtomicUsize,
    pub requests: Mutex<Vec<String>>,
    pub nodes: Mutex<Vec<Node>>,
    /// The next request of the paths that fail at first fails.
    pub fail: AtomicBool,
}

impl Server {
    pub fn start(path: Option<PathBuf>) -> Arc<Self> {
        let (tls, plain) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let server = Arc::new(Self {
            port: tls.local_addr().unwrap().port(),
            plain_port: plain.local_addr().unwrap().port(),
            noise_root: KeyPair::generate(),
            stored: Mutex::default(),
            path,
            media_key: Mutex::default(),
            connections: AtomicUsize::new(0),
            media_queries: AtomicUsize::new(0),
            requests: Mutex::default(),
            nodes: Mutex::default(),
            fail: AtomicBool::new(false),
        });
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CERTIFICATE.into()], PrivatePkcs8KeyDer::from(KEY).into())
            .unwrap();
        let config = Arc::new(config);
        for (listener, secure) in [(tls, true), (plain, false)] {
            let (server, config) = (server.clone(), config.clone());
            std::thread::spawn(move || {
                for tcp in listener.incoming().flatten() {
                    let (server, config) = (server.clone(), config.clone());
                    server.connections.fetch_add(1, Relaxed);
                    std::thread::spawn(move || {
                        tcp.set_nodelay(true).unwrap();
                        let stream: Box<dyn Stream> = if secure {
                            Box::new(rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), tcp))
                        } else {
                            Box::new(tcp)
                        };
                        let mut connection = BufReader::with_capacity(64 * 1024, stream);
                        while server.serve(&mut connection).is_some() {}
                    });
                }
            });
        }
        server
    }

    pub fn count(&self, path: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|request| request.contains(path)).count()
    }

    /// `None` closes the connection.
    fn serve(&self, connection: &mut Connection) -> Option<()> {
        let head = read_head(connection)?;
        let mut words = head.split(' ');
        let (method, target) = (words.next()?, words.next()?);
        let header = |name: &str| {
            head.lines().filter_map(|line| line.split_once(": ")).find(|(key, _)| *key == name).map(|(_, value)| value)
        };
        let host = header("Host")?;
        self.requests.lock().unwrap().push(format!("{method} {host}{target}"));
        if target == "/ws/chat" {
            return self.websocket(connection, header("Sec-WebSocket-Key")?);
        }
        assert_eq!(header("Origin"), Some("https://web.whatsapp.com"));
        let path = target.split('?').next()?;
        match method {
            "POST" => self.receive(connection, host, target, header("Content-Length")?.parse().ok()?),
            "DELETE" => answer(connection, "200 OK", "", b""),
            _ => self.give(connection, host, path),
        }
    }

    fn receive(&self, connection: &mut Connection, host: &str, target: &str, length: usize) -> Option<()> {
        if target.starts_with("/mms/document/") {
            answer(connection, "413 Payload Too Large", "Connection: close\r\n", b"no")?;
            std::thread::sleep(Duration::from_millis(300));
            return None;
        }
        if target.starts_with("/mms/audio/") && host.starts_with("localhost") {
            answer(connection, "500 Internal Server Error", "Connection: close\r\n", b"no")?;
            std::thread::sleep(Duration::from_millis(300));
            return None;
        }
        let (mut hash, mut stored, mut left) = (Sha256::new(), Vec::new(), length);
        let mut buffer = vec![0; 64 * 1024];
        while left > 0 {
            let size = left.min(buffer.len());
            let count = connection.read(&mut buffer[..size]).ok().filter(|count| *count > 0)?;
            hash.update(&buffer[..count]);
            if self.path.is_none() {
                stored.extend_from_slice(&buffer[..count]);
            }
            left -= count;
        }
        let token = BASE64URL.encode(&hash.finish());
        assert!(target.split('?').next()?.ends_with(&token), "the token is the hash of the body");
        if !target.contains("auth=token-2&") {
            return answer(connection, "401 Unauthorized", "", b"");
        }
        *self.stored.lock().unwrap() = stored;
        let body = br#"{"extra":[{"a":[1,2]},null],"url":"https:\/\/localhost\/ok","direct_path":"/ok?x=1","handle":"h","object_id":null}"#;
        answer(connection, "200 OK", "Content-Type: application/json\r\n", body)
    }

    fn give(&self, connection: &mut Connection, host: &str, path: &str) -> Option<()> {
        if let (Some(file), "/ok") = (&self.path, path) {
            let mut file = std::fs::File::open(file).unwrap();
            let length = file.metadata().unwrap().len();
            let out = connection.get_mut();
            write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n").ok()?;
            let mut buffer = vec![0; 256 * 1024];
            loop {
                match file.read(&mut buffer).unwrap() {
                    0 => return out.flush().ok(),
                    count => out.write_all(&buffer[..count]).ok()?,
                }
            }
        }
        let file = self.stored.lock().unwrap().clone();
        let first = || self.fail.swap(false, Relaxed);
        let raw = |connection: &mut Connection, text: &[u8]| {
            connection.get_mut().write_all(text).ok()?;
            connection.get_mut().flush().ok()?;
            std::thread::sleep(Duration::from_millis(100));
            None
        };
        let half = |connection: &mut Connection| {
            let out = connection.get_mut();
            write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", file.len()).ok()?;
            out.write_all(&file[..file.len() / 2]).ok()?;
            out.flush().ok()
        };
        match path {
            "/ok" | "/late" => answer(connection, "200 OK", "", &file),
            "/chunked" => {
                let out = connection.get_mut();
                out.write_all(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n")
                    .ok()?;
                for (index, chunk) in file.chunks(7001).enumerate() {
                    write!(out, "{:x}{}\r\n", chunk.len(), if index % 2 == 0 { ";a=b" } else { "" }).ok()?;
                    out.write_all(chunk).ok()?;
                    out.write_all(b"\r\n").ok()?;
                }
                out.write_all(b"0\r\nTrailer: x\r\n\r\n").ok()?;
                out.flush().ok()
            }
            "/host" if host.starts_with("localhost") => answer(connection, "500 Internal Server Error", "", b"no"),
            "/host" => answer(connection, "200 OK", "", &file),
            "/busy" if first() => answer(connection, "503 Service Unavailable", "Retry-After: 0\r\n", b"no"),
            "/cut" if first() => {
                half(connection)?;
                None
            }
            "/busy" | "/cut" => answer(connection, "200 OK", "", &file),
            "/stall" => {
                half(connection)?;
                std::thread::sleep(Duration::from_secs(20));
                None
            }
            "/drip" => {
                let out = connection.get_mut();
                out.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\n\r\n").ok()?;
                loop {
                    out.write_all(b"x").ok()?;
                    out.flush().ok()?;
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            "/mac" => {
                let mut file = file.clone();
                *file.last_mut()? ^= 1;
                answer(connection, "200 OK", "", &file)
            }
            "/short" => answer(connection, "200 OK", "", b"short"),
            "/claim" => raw(connection, b"HTTP/1.1 200 OK\r\nContent-Length: 1152921504606846976\r\n\r\nx"),
            "/other" => {
                let location = format!("Location: http://127.0.0.2:{}/page\r\n", self.plain_port);
                answer(connection, "302 Found", &location, b"")
            }
            "/loop" => answer(connection, "302 Found", "Location: loop?again\r\n", b""),
            "/dir/away" => answer(connection, "301 Moved", "Location: ../page\r\n", b""),
            "/page" => answer(connection, "200 OK", "Content-Type: text/html\r\n", b"<title>invented</title>"),
            "/hostile/headers" => raw(connection, &[b"HTTP/1.1 200 OK\r\nA: ".to_vec(), vec![b'a'; 100_000]].concat()),
            "/hostile/interim" => raw(connection, &b"HTTP/1.1 100 Continue\r\n\r\n".repeat(1000)),
            "/hostile/chunk" => {
                raw(connection, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\nx")
            }
            "/hostile/length" => raw(connection, b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\nx"),
            "/hostile/lengths" => {
                raw(connection, b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nxx")
            }
            "/hostile/encoding" => raw(connection, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\nx"),
            "/hostile/status" => raw(connection, b"HTTP/1.1 2000 OK\r\n\r\n"),
            "/hostile/garbage" => raw(connection, &[0xff; 5000]),
            "/hostile/end" => None,
            _ => {
                let status = path.strip_prefix("/status/").unwrap_or("400");
                answer(connection, &format!("{status} Invented"), "", b"no")
            }
        }
    }

    fn websocket(&self, connection: &mut Connection, key: &str) -> Option<()> {
        let accept = digest(&SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
        let accept = BASE64.encode(accept.as_ref());
        let out = connection.get_mut();
        write!(out, "HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").ok()?;
        out.flush().ok()?;

        let first = read_message(connection)?;
        let hello: HandshakeMessage = decode(&first[7..]).unwrap();
        let client: [u8; 32] = hello.client_hello.unwrap().ephemeral.unwrap().try_into().unwrap();
        let (ephemeral, identity) = (KeyPair::generate(), KeyPair::generate());
        let mut noise = Noise::new(&first[..4]);
        noise.hash = sha256(&[&noise.hash, &client]);
        noise.hash = sha256(&[&noise.hash, ephemeral.public()]);
        noise.mix(ephemeral.private(), &client);
        let static_key = noise.seal(identity.public());
        noise.mix(identity.private(), &client);
        let certificate = noise.seal(&self.certificate(&identity));
        let hello = HandshakeMessageServerHello {
            ephemeral: Some(ephemeral.public().to_vec()),
            static_: Some(static_key),
            payload: Some(certificate),
            ..Default::default()
        };
        let hello = HandshakeMessage { server_hello: Some(Box::new(hello)), ..Default::default() };
        write_frame(connection, &encode(&hello))?;
        let finish: HandshakeMessage = decode(&read_message(connection)?[3..]).unwrap();
        let finish = finish.client_finish.unwrap();
        let client: [u8; 32] = noise.open(&finish.static_.unwrap()).try_into().unwrap();
        noise.mix(ephemeral.private(), &client);
        noise.open(&finish.payload.unwrap());
        let (read, write) = noise.expand(&[]);
        let (read, write) = (Gcm::new(&read), Gcm::new(&write));

        let (mut received, mut sent) = (0u32, 0u32);
        let mut send = |connection: &mut Connection, node: Node| {
            let data = write.seal(nonce(sent), &[], &marshal(&node).unwrap()).unwrap();
            sent += 1;
            write_frame(connection, &data)
        };
        send(connection, Node::new("success").attr("t", "1700000000"))?;
        loop {
            let message = read_message(connection)?;
            let frame = read.open(nonce(received), &[], &message[3..]).unwrap();
            received += 1;
            let node = unmarshal(&unpack(&frame).unwrap()).unwrap();
            if node.tag == "iq" {
                let mut reply = Node::new("iq").attr("from", Jid::server_jid()).attr("type", "result");
                reply = reply.attr("id", node.attrs.text("id").unwrap().to_owned());
                if node.child("media_conn").is_some() {
                    let number = self.media_queries.fetch_add(1, Relaxed) + 1;
                    let host = |name: &str| Node::new("host").attr("hostname", format!("{name}:{}", self.port));
                    let connection = Node::new("media_conn")
                        .attr("auth", format!("token-{number}"))
                        .attr("ttl", "3600")
                        .attr("auth_ttl", "3600")
                        .attr("max_buckets", "12")
                        .content(vec![host("localhost"), host("127.0.0.1")]);
                    reply.content = Content::Nodes(vec![connection]);
                }
                send(connection, reply)?;
            } else if node.attrs.text("type") == Some("server-error") {
                send(connection, self.retry_notification(&node))?;
            }
            self.nodes.lock().unwrap().push(node);
        }
    }

    /// Reads the receipt as the phone does, and answers with a new path.
    fn retry_notification(&self, receipt: &Node) -> Node {
        let id = receipt.attrs.text("id").unwrap().to_owned();
        let key = hkdf_sha256(&self.media_key.lock().unwrap(), &[], b"WhatsApp Media Retry Notification");
        let encrypt = receipt.child("encrypt").unwrap();
        let iv = encrypt.child_bytes("enc_iv").unwrap().try_into().unwrap();
        let opened = Gcm::new(&key).open(iv, id.as_bytes(), encrypt.child_bytes("enc_p").unwrap()).unwrap();
        assert!(opened.ends_with(id.as_bytes()));
        let notification = rustzap::proto::mms_retry::MediaRetryNotification {
            stanza_id: Some(id.clone()),
            direct_path: Some("/late?x=1".to_owned()),
            result: Some(1),
            ..Default::default()
        };
        let sealed = Gcm::new(&key).seal([7; 12], id.as_bytes(), &encode(&notification)).unwrap();
        let parts = vec![Node::new("enc_p").content(sealed), Node::new("enc_iv").content(vec![7u8; 12])];
        Node::new("notification")
            .attr("id", id)
            .attr("from", Jid::server_jid())
            .attr("type", "mediaretry")
            .attr("t", "1700000000")
            .content(vec![Node::new("encrypt").content(parts), receipt.child("rmr").unwrap().clone()])
    }

    fn certificate(&self, identity: &KeyPair) -> Vec<u8> {
        let middle = KeyPair::generate();
        let sign = |signer: &KeyPair, key: &KeyPair, serial, issuer_serial| {
            let details = CertChainNoiseCertificateDetails {
                serial: Some(serial),
                issuer_serial: Some(issuer_serial),
                key: Some(key.public().to_vec()),
                not_before: Some(0),
                not_after: Some(1 << 40),
                ..Default::default()
            };
            let details = encode(&details);
            let signature = Some(signer.sign(&[&details]).to_vec());
            Some(Box::new(CertChainNoiseCertificate { details: Some(details), signature, ..Default::default() }))
        };
        let (leaf, intermediate) = (sign(&middle, identity, 2, 1), sign(&self.noise_root, &middle, 1, 0));
        encode(&CertChain { leaf, intermediate, ..Default::default() })
    }
}

struct Noise {
    hash: [u8; 32],
    salt: [u8; 32],
    key: Gcm,
    counter: u32,
}

fn nonce(counter: u32) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[8..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

impl Noise {
    fn new(header: &[u8]) -> Self {
        let pattern = *b"Noise_XX_25519_AESGCM_SHA256\0\0\0\0";
        Self { hash: sha256(&[&pattern, header]), salt: pattern, key: Gcm::new(&pattern), counter: 0 }
    }

    fn expand(&self, secret: &[u8]) -> ([u8; 32], [u8; 32]) {
        let out: [u8; 64] = hkdf_sha256(secret, &self.salt, &[]);
        (out[..32].try_into().unwrap(), out[32..].try_into().unwrap())
    }

    fn mix(&mut self, private: &[u8; 32], public: &[u8; 32]) {
        let (salt, key) = self.expand(&shared_secret(private, public).unwrap()[..]);
        (self.salt, self.key, self.counter) = (salt, Gcm::new(&key), 0);
    }

    fn seal(&mut self, data: &[u8]) -> Vec<u8> {
        let sealed = self.key.seal(nonce(self.counter), &self.hash, data).unwrap();
        self.counter += 1;
        self.hash = sha256(&[&self.hash, &sealed]);
        sealed
    }

    fn open(&mut self, data: &[u8]) -> Vec<u8> {
        let opened = self.key.open(nonce(self.counter), &self.hash, data).unwrap();
        self.counter += 1;
        self.hash = sha256(&[&self.hash, data]);
        opened
    }
}

fn read_head(connection: &mut Connection) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        connection.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    String::from_utf8(head).ok()
}

fn answer(connection: &mut Connection, status: &str, headers: &str, body: &[u8]) -> Option<()> {
    let out = connection.get_mut();
    write!(out, "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}\r\n", body.len()).ok()?;
    out.write_all(body).ok()?;
    out.flush().ok()
}

/// The payload of one masked frame. This client never splits a message.
fn read_message(connection: &mut Connection) -> Option<Vec<u8>> {
    let mut exact = |size| {
        let mut data = vec![0; size];
        connection.read_exact(&mut data).ok().map(|()| data)
    };
    let head = exact(2)?;
    let length = match head[1] & 127 {
        126 => u16::from_be_bytes(exact(2)?.try_into().unwrap()) as usize,
        127 => u64::from_be_bytes(exact(8)?.try_into().unwrap()) as usize,
        short => usize::from(short),
    };
    let mask = exact(4)?;
    let mut data = exact(length)?;
    data.iter_mut().enumerate().for_each(|(index, byte)| *byte ^= mask[index % 4]);
    (head[0] & 15 == 2).then_some(data)
}

fn write_frame(connection: &mut Connection, data: &[u8]) -> Option<()> {
    let mut out = vec![0x82, 126];
    out.extend_from_slice(&(data.len() as u16 + 3).to_be_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
    out.extend_from_slice(data);
    connection.get_mut().write_all(&out).ok()?;
    connection.get_mut().flush().ok()
}

/// Refuses to run where another computer can be reached.
pub fn assert_no_network() {
    let routes = std::fs::read_to_string("/proc/net/route").unwrap();
    assert_eq!(routes.lines().count(), 1, "run this without network: see rust/README.md");
}
