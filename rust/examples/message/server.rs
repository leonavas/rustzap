//! A false WhatsApp on the loopback that routes messages between its clients, with invented data.

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use data_encoding::BASE64;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustzap::binary::{marshal, unmarshal, unpack};
use rustzap::crypto::{Gcm, KeyPair, hkdf_sha256, sha256, shared_secret};
use rustzap::proto::cert::{CertChain, CertChainNoiseCertificate, CertChainNoiseCertificateDetails};
use rustzap::proto::wa6::{ClientPayload, HandshakeMessage, HandshakeMessageServerHello};
use rustzap::proto::{decode, encode};
use rustzap::{Jid, Node};

pub const ROOT: &[u8] = include_bytes!("../media/root.der");
const CERTIFICATE: &[u8] = include_bytes!("../media/localhost.der");
const KEY: &[u8] = include_bytes!("../media/localhost.key.der");
pub const TIME: i64 = 1_700_000_000;

type Tls = rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>;
type Connection = BufReader<Tls>;

/// One linked device, by the user and device of its phone number address.
pub struct Account {
    pub pn: Jid,
    pub lid: Jid,
}

#[derive(Default)]
struct Keys {
    /// `registration`, `type`, `identity` and `skey` of the upload.
    fixed: Vec<Node>,
    one_time: Vec<Node>,
}

#[derive(Default)]
struct State {
    out: HashMap<Jid, mpsc::Sender<Node>>,
    keys: HashMap<Jid, Keys>,
    nodes: Vec<(Jid, Node)>,
    next: u32,
}

pub struct Server {
    pub port: u16,
    pub noise_root: KeyPair,
    pub accounts: Vec<Account>,
    pub group: Jid,
    state: Mutex<State>,
}

impl Server {
    pub fn start(accounts: Vec<Account>, group: Jid) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Arc::new(Self { port, noise_root: KeyPair::generate(), accounts, group, state: Mutex::default() });
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CERTIFICATE.into()], PrivatePkcs8KeyDer::from(KEY).into())
            .unwrap();
        let (config, accepted) = (Arc::new(config), server.clone());
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let (server, config) = (accepted.clone(), config.clone());
                std::thread::spawn(move || {
                    tcp.set_nodelay(true).unwrap();
                    let tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), tcp);
                    server.serve(&mut BufReader::new(tls));
                });
            }
        });
        server
    }

    fn account(&self, jid: &Jid) -> &Account {
        let same = |known: &Jid| known.user == jid.user && known.device == jid.device;
        self.accounts.iter().find(|account| same(&account.pn) || same(&account.lid)).expect("a known device")
    }

    fn lid_of(&self, pn: &Jid) -> Jid {
        self.accounts.iter().find(|account| account.pn.user == pn.user).unwrap().lid.to_non_ad()
    }

    /// Sends a node to a device, that connected at least once.
    pub fn deliver(&self, to: &Jid, node: Node) {
        let state = self.state.lock().unwrap();
        let _ = state.out[&self.account(to).pn].send(node);
    }

    /// The nodes from a device that `wanted` accepts, once there are `count` of them.
    pub fn wait(&self, from: &Jid, count: usize, wanted: impl Fn(&Node) -> bool) -> Vec<Node> {
        for _ in 0..500 {
            let state = self.state.lock().unwrap();
            let found: Vec<Node> = state
                .nodes
                .iter()
                .filter(|(jid, node)| jid == from && wanted(node))
                .map(|(_, node)| node.clone())
                .collect();
            if found.len() >= count {
                return found;
            }
            drop(state);
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the server did not get {count} nodes from {from}");
    }

    pub fn answer_of(&self, from: &Jid, tag: &str, id: &str) -> Node {
        self.wait(from, 1, |node| node.tag == *tag && node.attrs.text("id") == Some(id)).pop().unwrap()
    }

    pub fn forget_nodes(&self) {
        self.state.lock().unwrap().nodes.clear();
    }

    /// As the upload of a device that does not connect.
    pub fn register(&self, device: &Jid, fixed: Vec<Node>, one_time: Vec<Node>) {
        self.state.lock().unwrap().keys.insert(device.clone(), Keys { fixed, one_time });
    }

    pub fn take_bundle(&self, device: &Jid) -> Node {
        let mut state = self.state.lock().unwrap();
        let keys = state.keys.get_mut(&self.account(device).pn).expect("uploaded keys");
        let mut content = keys.fixed.clone();
        content.extend(keys.one_time.pop());
        Node::new("user").attr("jid", device).content(content)
    }

    fn query(&self, from: &Jid, node: &Node) -> Vec<Node> {
        let Some(child) = node.children().first() else { return Vec::new() };
        match (node.attrs.text("xmlns").unwrap_or_default(), &*child.tag) {
            ("encrypt", "count") => {
                let state = self.state.lock().unwrap();
                let count = state.keys.get(from).map_or(0, |keys| keys.one_time.len());
                vec![Node::new("count").attr("value", count as u32)]
            }
            ("encrypt", "registration") => {
                let list = node.child("list").unwrap().children().to_vec();
                let fixed = node.children().iter().filter(|part| part.tag != "list").cloned().collect();
                let mut state = self.state.lock().unwrap();
                let keys = state.keys.entry(from.clone()).or_default();
                keys.fixed = fixed;
                keys.one_time.extend(list);
                Vec::new()
            }
            ("encrypt", "key") => {
                let users = child.children().iter().map(|user| self.take_bundle(user.attrs.jid("jid").unwrap()));
                vec![Node::new("list").content(users.collect::<Vec<_>>())]
            }
            ("usync", _) => {
                let users = child.child("list").unwrap().children().iter().map(|user| {
                    let jid = user.attrs.jid("jid").unwrap();
                    let devices: Vec<Node> = self
                        .accounts
                        .iter()
                        .filter(|account| account.pn.user == jid.user || account.lid.user == jid.user)
                        .map(|account| Node::new("device").attr("id", u32::from(account.pn.device)))
                        .collect();
                    let mut content = vec![Node::new("devices").content(Node::new("device-list").content(devices))];
                    if jid.server == rustzap::binary::Server::User {
                        content.push(Node::new("lid").attr("val", self.lid_of(jid)));
                    }
                    Node::new("user").attr("jid", jid).content(content)
                });
                vec![Node::new("usync").content(Node::new("list").content(users.collect::<Vec<_>>()))]
            }
            ("w:g2", _) => {
                let mut members: Vec<Node> = Vec::new();
                for account in &self.accounts {
                    let lid = account.lid.to_non_ad();
                    if !members.iter().any(|member| member.attrs.jid("jid") == Some(&lid)) {
                        let member = Node::new("participant").attr("jid", &lid);
                        members.push(member.attr("phone_number", account.pn.to_non_ad()));
                    }
                }
                let group = Node::new("group").attr("id", self.group.user.clone()).attr("addressing_mode", "lid");
                vec![group.attr("creation", TIME).attr("s_t", TIME).content(members)]
            }
            ("privacy", "privacy") => vec![
                Node::new("privacy").content(Node::new("category").attr("name", "readreceipts").attr("value", "all")),
            ],
            ("privacy", "tokens") => {
                let token = &child.children()[0];
                let to = token.attrs.jid("jid").unwrap();
                let sender = self.account(from);
                let given = Node::new("token").attr("t", rustzap::store::now()).attr("type", "trusted_contact");
                let given = given.content(vec![0xab; 11]);
                let known = self.accounts.iter().find(|account| account.lid.user == to.user && account.pn.device > 0);
                let notification = Node::new("notification")
                    .attr("type", "privacy_token")
                    .attr("id", format!("token-{}", from.user))
                    .attr("from", sender.pn.to_non_ad())
                    .attr("sender_lid", sender.lid.to_non_ad())
                    .attr("t", TIME)
                    .content(Node::new("tokens").content(given));
                self.deliver(&known.unwrap().pn, notification);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Gives each device its part of the message, as the real server does.
    fn route(&self, from: &Jid, node: &Node) {
        let sender = self.account(from);
        let id = node.attrs.text("id").unwrap().to_owned();
        let to = node.attrs.jid("to").unwrap();
        let mut base = Node::new("message").attr("id", id.clone()).attr("t", TIME).attr("notify", "Invented name");
        for key in ["type", "edit"] {
            if let Some(value) = node.attrs.get(key) {
                base.attrs.set(key.to_owned(), value.clone());
            }
        }
        let is_group = to == &self.group;
        let shared: Vec<Node> = node.children_by_tag("enc").cloned().collect();
        let identity = node.child("device-identity").cloned();
        let parts = node.child("participants").into_iter().flat_map(|list| list.children_by_tag("to"));
        let mut targets: Vec<(Jid, Vec<Node>)> =
            parts.map(|part| (part.attrs.jid("jid").unwrap().clone(), part.children().to_vec())).collect();
        if targets.is_empty() {
            let only = node.attrs.jid("participant").unwrap_or(to);
            targets.push((only.clone(), Vec::new()));
        }
        for (target, mut encs) in targets {
            encs.extend(shared.iter().cloned());
            encs.extend(identity.clone());
            let mut message = base.clone().content(encs);
            if is_group {
                message = message
                    .attr("from", to)
                    .attr("participant", &sender.lid)
                    .attr("participant_pn", &sender.pn)
                    .attr("addressing_mode", "lid");
            } else if self.account(&target).pn.user == sender.pn.user {
                message = message.attr("from", &sender.lid).attr("recipient", to);
            } else {
                message = message.attr("from", &sender.lid).attr("sender_pn", &sender.pn);
            }
            if self.state.lock().unwrap().out.contains_key(&self.account(&target).pn) {
                self.deliver(&target, message);
            }
        }
        let mut ack = Node::new("ack").attr("class", "message").attr("id", id).attr("from", to).attr("t", TIME + 1);
        if let Some(hash) = node.attrs.get("phash") {
            ack.attrs.set("phash", hash.clone());
        }
        self.deliver(from, ack);
    }

    fn handle(&self, from: &Jid, node: Node) {
        self.state.lock().unwrap().nodes.push((from.clone(), node.clone()));
        match &*node.tag {
            "iq" => {
                let reply = Node::new("iq").attr("from", Jid::server_jid()).attr("type", "result");
                let id = node.attrs.text("id").unwrap().to_owned();
                self.deliver(from, reply.attr("id", id).content(self.query(from, &node)));
            }
            "message" => self.route(from, &node),
            "receipt" => {
                let sender = self.account(from);
                let to = node.attrs.jid("to").unwrap();
                let mut receipt = Node::new("receipt").attr("t", TIME).content(node.content.clone());
                for (key, value) in node.attrs.iter().filter(|(key, _)| !matches!(*key, "to" | "participant" | "t")) {
                    receipt.attrs.set(key.to_owned(), value.clone());
                }
                let target = if to == &self.group {
                    receipt = receipt.attr("from", to).attr("participant", &sender.lid);
                    node.attrs.jid("participant").unwrap()
                } else {
                    receipt = receipt.attr("from", &sender.lid);
                    to
                };
                let connected = |account: &&Account| {
                    account.lid.user == target.user && self.state.lock().unwrap().out.contains_key(&account.pn)
                };
                if let Some(target) = self.accounts.iter().find(connected).filter(|_| target.user != sender.lid.user) {
                    self.deliver(&target.pn, receipt);
                }
            }
            _ => {}
        }
    }

    fn serve(self: &Arc<Self>, connection: &mut Connection) -> Option<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            connection.read_exact(&mut byte).ok()?;
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).ok()?;
        let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))?;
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
        let payload: ClientPayload = decode(&noise.open(&finish.payload.unwrap())).unwrap();
        let (read, write) = noise.expand(&[]);
        let (read, write) = (Gcm::new(&read), Gcm::new(&write));
        let user = payload.username.unwrap().to_string();
        let own = Jid::new(user, rustzap::binary::Server::User).with_device(payload.device.unwrap() as u16);

        let (sender, outgoing) = mpsc::channel();
        let lid = &self.account(&own).lid;
        sender.send(Node::new("success").attr("t", TIME).attr("lid", lid)).unwrap();
        self.state.lock().unwrap().out.insert(own.clone(), sender);
        // One thread for both directions: the socket has no split, so it polls.
        connection.get_ref().get_ref().set_read_timeout(Some(Duration::from_millis(2))).unwrap();
        let (mut received, mut sent, mut pending) = (0u32, 0u32, Vec::new());
        loop {
            while let Ok(node) = outgoing.try_recv() {
                let data = write.seal(nonce(sent), &[], &marshal(&node).unwrap()).unwrap();
                sent += 1;
                write_frame(connection, &data)?;
            }
            let mut buffer = [0; 16 * 1024];
            match connection.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => pending.extend_from_slice(&buffer[..count]),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                }
                Err(_) => break,
            }
            let mut rest = &pending[..];
            while let Some((message, next)) = split_message(rest) {
                rest = next;
                let Some(message) = message else { continue };
                let frame = read.open(nonce(received), &[], &message[3..]).unwrap();
                received += 1;
                self.handle(&own, unmarshal(&unpack(&frame).unwrap()).unwrap());
            }
            pending = rest.to_vec();
        }
        Some(())
    }

    pub fn next_id(&self) -> String {
        let mut state = self.state.lock().unwrap();
        state.next += 1;
        format!("3EB0{:018}", state.next)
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

/// The payload of the first masked frame, `None` inside for a control frame, and what follows it.
fn split_message(data: &[u8]) -> Option<(Option<Vec<u8>>, &[u8])> {
    let (head, rest) = data.split_at_checked(2)?;
    let (length, rest) = match head[1] & 127 {
        126 => {
            rest.split_at_checked(2).map(|(size, rest)| (u16::from_be_bytes(size.try_into().unwrap()).into(), rest))?
        }
        127 => {
            let (size, rest) = rest.split_at_checked(8)?;
            (u64::from_be_bytes(size.try_into().unwrap()) as usize, rest)
        }
        short => (usize::from(short), rest),
    };
    let (mask, rest) = rest.split_at_checked(4)?;
    let (body, rest) = rest.split_at_checked(length)?;
    let body = body.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]).collect();
    Some(((head[0] & 15 == 2).then_some(body), rest))
}

fn read_message(connection: &mut Connection) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        if let Some((message, _)) = split_message(&data) {
            return message;
        }
        let mut byte = [0];
        connection.read_exact(&mut byte).ok()?;
        data.push(byte[0]);
    }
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
