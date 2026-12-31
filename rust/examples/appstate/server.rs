//! A false WhatsApp on the loopback for several clients: login, app state collections and queries
//! about users and groups, all with invented data.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use data_encoding::BASE64;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use rustzap::binary::{AttrValue, Content, marshal, unmarshal, unpack};
use rustzap::crypto::{Gcm, KeyPair, hkdf_sha256, sha256, shared_secret};
use rustzap::proto::cert::{CertChain, CertChainNoiseCertificate, CertChainNoiseCertificateDetails};
use rustzap::proto::server_sync::{SyncdPatch, SyncdVersion};
use rustzap::proto::wa6::{HandshakeMessage, HandshakeMessageServerHello};
use rustzap::proto::{decode, encode};
use rustzap::{Jid, Node};

pub const ROOT: &[u8] = include_bytes!("../media/root.der");
const CERTIFICATE: &[u8] = include_bytes!("../media/localhost.der");
const KEY: &[u8] = include_bytes!("../media/localhost.key.der");
const POLL: Duration = Duration::from_millis(2);

type Connection = BufReader<StreamOwned<ServerConnection, TcpStream>>;

pub struct Server {
    pub port: u16,
    pub noise_root: KeyPair,
    /// Of each connection, in order.
    outgoing: Mutex<Vec<Sender<Node>>>,
    collections: Mutex<HashMap<String, Vec<Vec<u8>>>>,
    /// What the clients sent, by connection.
    pub received: Mutex<Vec<(usize, Node)>>,
    /// Other than 0: the answers are damaged, each in another way.
    pub damage: AtomicU64,
}

impl Server {
    pub fn start() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            noise_root: KeyPair::generate(),
            outgoing: Mutex::default(),
            collections: Mutex::default(),
            received: Mutex::default(),
            damage: AtomicU64::new(0),
        });
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CERTIFICATE.into()], PrivatePkcs8KeyDer::from(KEY).into())
            .unwrap();
        let (config, shared) = (Arc::new(config), server.clone());
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let (send, receive) = channel();
                let number = {
                    let mut outgoing = shared.outgoing.lock().unwrap();
                    outgoing.push(send);
                    outgoing.len() - 1
                };
                let (server, config) = (shared.clone(), config.clone());
                std::thread::spawn(move || {
                    tcp.set_nodelay(true).unwrap();
                    tcp.set_read_timeout(Some(POLL)).unwrap();
                    let tls = StreamOwned::new(ServerConnection::new(config).unwrap(), tcp);
                    server.serve(&mut BufReader::with_capacity(64 * 1024, tls), number, &receive)
                });
            }
        });
        server
    }

    pub fn send(&self, connection: usize, node: Node) {
        let _ = self.outgoing.lock().unwrap()[connection].send(node);
    }

    pub fn count(&self, wanted: impl Fn(&Node) -> bool) -> usize {
        self.received.lock().unwrap().iter().filter(|(_, node)| wanted(node)).count()
    }

    fn serve(&self, connection: &mut Connection, number: usize, outgoing: &Receiver<Node>) -> Option<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.extend(exact(connection, 1)?);
        }
        let head = String::from_utf8(head).ok()?;
        let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))?;
        let accept = digest(&SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
        let accept = BASE64.encode(accept.as_ref());
        let out = connection.get_mut();
        write!(out, "HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").ok()?;
        out.flush().ok()?;
        let (read, write) = self.handshake(connection)?;
        let (mut received, mut sent) = (0u32, 0u32);
        let mut send = |connection: &mut Connection, node: &Node| {
            // Damage can make a node that has no wire form.
            let Ok(data) = marshal(node) else { return Some(()) };
            let data = write.seal(nonce(sent), &[], &data).unwrap();
            sent += 1;
            write_frame(connection, &data)
        };
        send(connection, &Node::new("success").attr("t", "1700000000"))?;
        loop {
            while let Ok(node) = outgoing.try_recv() {
                send(connection, &node)?;
            }
            match connection.fill_buf() {
                Ok([]) => return None,
                Ok(_) => {}
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                Err(_) => return None,
            }
            let message = read_message(connection)?;
            let frame = read.open(nonce(received), &[], &message[3..]).unwrap();
            received += 1;
            let node = unmarshal(&unpack(&frame).unwrap()).unwrap();
            if node.tag == "iq" {
                let mut answer = self.answer(number, &node);
                let seed = self.damage.load(Relaxed);
                if seed != 0 {
                    self.damage.fetch_add(1, Relaxed);
                    let mut random = Random(seed);
                    answer.content = Content::Nodes(answer.children().iter().map(|n| random.damage(n)).collect());
                }
                if marshal(&answer).is_err() {
                    answer.content = Content::None;
                }
                send(connection, &answer)?;
            }
            self.received.lock().unwrap().push((number, node));
        }
    }

    fn handshake(&self, connection: &mut Connection) -> Option<(Gcm, Gcm)> {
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
        Some((Gcm::new(&read), Gcm::new(&write)))
    }

    fn certificate(&self, identity: &KeyPair) -> Vec<u8> {
        let middle = KeyPair::generate();
        let sign = |signer: &KeyPair, key: &KeyPair, serial, issuer_serial| {
            let details = encode(&CertChainNoiseCertificateDetails {
                serial: Some(serial),
                issuer_serial: Some(issuer_serial),
                key: Some(key.public().to_vec()),
                not_before: Some(0),
                not_after: Some(1 << 40),
                ..Default::default()
            });
            let signature = Some(signer.sign(&[&details]).to_vec());
            Some(Box::new(CertChainNoiseCertificate { details: Some(details), signature, ..Default::default() }))
        };
        let (leaf, intermediate) = (sign(&middle, identity, 2, 1), sign(&self.noise_root, &middle, 1, 0));
        encode(&CertChain { leaf, intermediate, ..Default::default() })
    }

    fn answer(&self, number: usize, query: &Node) -> Node {
        let iq = Node::new("iq")
            .attr("from", Jid::server_jid())
            .attr("id", query.attrs.text("id").unwrap().to_owned())
            .attr("type", "result");
        let failed = |code: &'static str| {
            let error = Node::new("error").attr("code", code).attr("text", "invented");
            iq.clone().attr("type", "error").content(error)
        };
        let to = query.attrs.jid("to").unwrap();
        match query.attrs.text("xmlns").unwrap_or_default() {
            "w:sync:app:state" => iq.content(self.sync(number, query.find(&["sync", "collection"]).unwrap())),
            "usync" => iq.content(usync(query.child("usync").unwrap())),
            "w:g2" if query.child("participating").is_some() => {
                let bare = Node::new("group").attr("subject", "no id");
                iq.content(Node::new("groups").content(vec![group("111"), bare, group("222")]))
            }
            "w:g2" if query.child("pictures").is_some() => iq.content(Node::new("pictures").content(picture())),
            "w:g2" if to.user == "404" => failed("404"),
            "w:g2" if to.user == "403" => failed("403"),
            "w:g2" => iq.content(group(&to.user)),
            "w:profile:picture" if query.attrs.text("type") == Some("set") => {
                iq.content(Node::new("picture").attr("id", "99"))
            }
            "w:profile:picture" => match &*query.attrs.jid("target").unwrap().user {
                "401" => failed("401"),
                "404" => failed("404"),
                "204" => iq.content(Node::new("picture").attr("status", "204")),
                "304" => iq,
                _ => iq.content(picture()),
            },
            "w:biz" => iq.content(business()),
            "privacy" => iq.content(Node::new("privacy").content(vec![
                category("readreceipts", "none"),
                category("last", "contact_blacklist"),
                category("new", "x"),
            ])),
            "w:mex" => {
                let query = query.child("query").unwrap();
                let body = String::from_utf8(query.bytes().unwrap().to_vec()).unwrap();
                let answer = match query.attrs.text("query_id").unwrap() {
                    "24072923595647473" => {
                        assert_eq!(body, r#"{"variables":{"input":[{"jid":"15550002222@s.whatsapp.net"}]}}"#);
                        r#"{"data":{"other":[1,{"a":null}],"xwa2_text_status_list":[{"jid":"x","text":"Ol\u00e1 \ud83d\ude00","emoji":{"content":"z"},"ephemeral_duration_sec":3600,"last_update_time":"1700000001"}]}}"#
                    }
                    "9152604461510864" => {
                        let wanted = r#"{"variables":{"input":{"ephemeral_duration_sec":-1,"text":"a \"b\" \u003c"}}}"#;
                        assert_eq!(body, wanted);
                        r#"{"data":{"ok":true}}"#
                    }
                    "argo" => return iq.content(Node::new("result").attr("format", "argo").content("x")),
                    _ => r#"{"data":null,"errors":[{"message":"no","extensions":{"error_code":463,"x":[]}}]}"#,
                };
                iq.content(Node::new("result").content(answer.as_bytes()))
            }
            _ => iq,
        }
    }

    /// Accepts a patch only on top of the newest version, as WhatsApp does.
    fn sync(&self, number: usize, collection: &Node) -> Node {
        let name = collection.attrs.text("name").unwrap().to_owned();
        let version: usize = collection.attrs.text("version").map_or(0, |version| version.parse().unwrap());
        let mut collections = self.collections.lock().unwrap();
        let patches = collections.entry(name.clone()).or_default();
        let list = |patches: &[Vec<u8>]| {
            Node::new("patches")
                .content(patches.iter().map(|patch| Node::new("patch").content(&patch[..])).collect::<Vec<_>>())
        };
        let answer = Node::new("collection").attr("name", name.clone());
        if let Some(patch) = collection.child_bytes("patch") {
            if version != patches.len() {
                let error = Node::new("error").attr("code", "409");
                return Node::new("sync")
                    .content(answer.attr("type", "error").content(vec![error, list(&patches[version..])]));
            }
            let mut patch: SyncdPatch = decode(patch).unwrap();
            let version = SyncdVersion { version: Some(version as u64 + 1), ..Default::default() };
            patch.version = Some(Box::new(version));
            patches.push(encode(&patch));
            let notice = Node::new("notification")
                .attr("type", "server_sync")
                .attr("from", Jid::server_jid())
                .attr("id", format!("sync-{name}-{}", patches.len()))
                .content(Node::new("collection").attr("name", name).attr("version", patches.len()));
            for (index, client) in self.outgoing.lock().unwrap().iter().enumerate() {
                if index != number {
                    let _ = client.send(notice.clone());
                }
            }
            return Node::new("sync").content(answer);
        }
        // Two for each page.
        let end = patches.len().min(version + 2);
        let answer = answer.attr("has_more_patches", end < patches.len());
        Node::new("sync").content(answer.content(list(&patches[version.min(end)..end])))
    }
}

fn category(name: &'static str, value: &'static str) -> Node {
    Node::new("category").attr("name", name).attr("value", value)
}

pub fn jid(text: &str) -> Jid {
    text.parse().unwrap()
}

fn picture() -> Node {
    Node::new("picture")
        .attr("id", "42")
        .attr("url", "https://localhost/p")
        .attr("type", "image")
        .attr("direct_path", "/p")
        .attr("hash", "AQID")
}

fn business() -> Node {
    let hours = |day: &'static str| {
        Node::new("business_hours_config")
            .attr("day_of_week", day)
            .attr("mode", "specific_hours")
            .attr("open_time", "540")
            .attr("close_time", "1080")
    };
    let profile = Node::new("profile").attr("jid", jid("15550002222@s.whatsapp.net")).content(vec![
        Node::new("address").content("Rua 1"),
        Node::new("email").content("shop@example.com"),
        Node::new("description").content(" invented \n"),
        Node::new("website").content("https://example.com"),
        Node::new("website").content(" "),
        Node::new("latitude").content("-23.5"),
        Node::new("categories").content(Node::new("category").attr("id", "7").content("Food")),
        Node::new("business_hours").attr("timezone", "America/Sao_Paulo").content(vec![hours("mon"), hours("tue")]),
    ]);
    Node::new("business_profile").content(profile)
}

pub fn group(id: &str) -> Node {
    let person = |user: &str| {
        Node::new("participant")
            .attr("jid", jid(&format!("{user}@lid")))
            .attr("phone_number", jid(&format!("1{user}@s.whatsapp.net")))
    };
    Node::new("group")
        .attr("id", id.to_owned())
        .attr("subject", "Invented")
        .attr("s_t", "1700000000")
        .attr("addressing_mode", "lid")
        .attr("size", "2")
        .content(vec![
            person("900").attr("type", "superadmin"),
            person("901").attr("display_name", "+1*****01"),
            Node::new("ephemeral").attr("expiration", "86400"),
            Node::new("member_add_mode").content("admin_add"),
            Node::new("description").attr("id", "D").attr("t", "5").content(Node::new("body").content("text")),
        ])
}

fn usync(query: &Node) -> Node {
    let user = |user: &Node| {
        if let Some(contact) = user.child_bytes("contact") {
            let digits: String = String::from_utf8_lossy(contact).chars().filter(char::is_ascii_digit).collect();
            return Node::new("user")
                .attr("jid", jid(&format!("7{digits}@lid")))
                .attr("pn_jid", jid(&format!("{digits}@s.whatsapp.net")))
                .content(Node::new("contact").attr("type", "in").content(contact));
        }
        let jid = user.attrs.jid("jid").unwrap();
        let device = |id: &'static str| Node::new("device").attr("id", id);
        let list = vec![device("0"), device("5").attr("is_hosted", "true"), device("70000"), device("x")];
        Node::new("user").attr("jid", jid).content(vec![
            Node::new("status").content("old about"),
            Node::new("picture").attr("id", "42"),
            Node::new("lid").attr("val", Jid::new(format!("8{}", jid.user), rustzap::Server::Lid)),
            Node::new("devices").content(Node::new("device-list").content(list)),
        ])
    };
    let users: Vec<Node> = query.child("list").unwrap().children().iter().map(user).collect();
    Node::new("usync").content(Node::new("list").content(users))
}

/// xorshift: the same damage on every run.
pub struct Random(pub u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % below as u64) as usize
    }

    fn value(&mut self) -> AttrValue {
        match self.next(7) {
            0 => "-1".into(),
            1 => "99999999999999999999999".into(),
            2 => "9223372036854775807".into(),
            3 => "é\u{0}@:.".into(),
            4 => jid("5.255:65535@hosted.lid").into(),
            5 => Jid::group_server().into(),
            _ => "x".into(),
        }
    }

    pub fn damage(&mut self, node: &Node) -> Node {
        let mut out = Node::new(node.tag.clone());
        for (key, value) in node.attrs.iter() {
            match self.next(8) {
                0 => {}
                1 => out.attrs.set(key.to_owned(), self.value()),
                _ => out.attrs.set(key.to_owned(), value.clone()),
            }
        }
        out.content = match &node.content {
            _ if self.next(12) == 0 => Content::None,
            _ if self.next(12) == 0 => Content::Bytes(vec![0xff, 0x80, 0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]),
            Content::Nodes(nodes) => {
                let mut children = Vec::new();
                for child in nodes {
                    match self.next(10) {
                        0 => {}
                        1 => children.extend([self.damage(child), self.damage(child)]),
                        _ => children.push(self.damage(child)),
                    }
                }
                Content::Nodes(children)
            }
            Content::Bytes(bytes) if self.next(3) == 0 && !bytes.is_empty() => {
                let mut bytes = bytes.clone();
                let position = self.next(bytes.len());
                match self.next(2) {
                    0 => bytes.truncate(position),
                    _ => bytes[position] ^= 1 << self.next(8),
                }
                Content::Bytes(bytes)
            }
            other => other.clone(),
        };
        out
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

fn exact(connection: &mut Connection, size: usize) -> Option<Vec<u8>> {
    let mut data = vec![0; size];
    let mut done = 0;
    while done < size {
        match connection.read(&mut data[done..]) {
            Ok(0) => return None,
            Ok(count) => done += count,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    Some(data)
}

/// The payload of one masked frame. This client never splits a message.
fn read_message(connection: &mut Connection) -> Option<Vec<u8>> {
    let head = exact(connection, 2)?;
    let length = match head[1] & 127 {
        126 => u16::from_be_bytes(exact(connection, 2)?.try_into().unwrap()) as usize,
        127 => u64::from_be_bytes(exact(connection, 8)?.try_into().unwrap()) as usize,
        short => usize::from(short),
    };
    let mask = exact(connection, 4)?;
    let mut data = exact(connection, length)?;
    data.iter_mut().enumerate().for_each(|(index, byte)| *byte ^= mask[index % 4]);
    (head[0] & 15 == 2).then_some(data)
}

fn write_frame(connection: &mut Connection, data: &[u8]) -> Option<()> {
    let mut out = vec![0x82, 127];
    out.extend_from_slice(&(data.len() as u64 + 3).to_be_bytes());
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
