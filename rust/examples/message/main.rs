//! Two clients talk through a false WhatsApp on the loopback. Run it without network, as
//! `rust/README.md` says.

mod server;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use server::{Account, ROOT, Server, TIME};
use rustzap::message::{self, Message, Receipt, SendOptions, Undecryptable};
use rustzap::net::Trust;
use rustzap::proto::e2e::{
    self, DeviceSentMessage, HistorySyncNotification, PeerDataOperationRequestResponseMessage,
    PeerDataOperationRequestResponseMessagePeerDataOperationResult as ResponseItem,
    PeerDataOperationRequestResponseMessagePeerDataOperationResultPlaceholderMessageResendResponse as ResentCopy,
    PeerDataOperationRequestType, ProtocolMessage,
};
use rustzap::proto::history_sync::{Conversation, HistorySync, HistorySyncMsg, PhoneNumberToLIDMapping};
use rustzap::proto::web::WebMessageInfo;
use rustzap::proto::{common::MessageKey, decode, encode};
use rustzap::signal::{self, Address, Ciphertext, NewIdentity, PreKeyBundle};
use rustzap::socket::Endpoint;
use rustzap::store::{Store, StoreError};
use rustzap::types::ReceiptType;
use rustzap::{Client, Config, Error, Event, Jid, Node};

const WAIT: Duration = Duration::from_secs(10);

enum Got {
    Message(Message),
    Receipt(Receipt),
    Undecryptable(Undecryptable),
    History(HistorySync),
    NewIdentity(Jid),
}

struct Person {
    client: Arc<Client>,
    pn: Jid,
    lid: Jid,
    events: mpsc::Receiver<Got>,
    /// How many of the next messages the program refuses.
    refuse: Arc<AtomicU32>,
}

impl Person {
    fn connect(server: &Server, folder: &Path, account: &Account) -> Self {
        let endpoint = Endpoint {
            host: "localhost".to_owned(),
            port: server.port,
            trust: Trust::Only(ROOT.to_vec()),
            noise_root: *server.noise_root.public(),
        };
        let store = Store::open(&folder.join(format!("{}.db", account.pn.user))).unwrap();
        store
            .update_device(|device| (device.jid, device.lid) = (Some(account.pn.clone()), Some(account.lid.clone())))
            .unwrap();
        let mut config = Config::new(endpoint);
        config.rerequest_from_phone = true;
        config.reporting_tokens = true;
        let client = Client::new(store, config).unwrap();
        let (send, events) = mpsc::channel();
        let refuse = Arc::new(AtomicU32::new(0));
        let left = refuse.clone();
        client.add_event_handler(move |_, event| {
            let Event::Message(event) = event else { return true };
            let got = match event {
                message::Event::Message(_) if left.load(Relaxed) > 0 => {
                    left.fetch_sub(1, Relaxed);
                    return false;
                }
                message::Event::Message(message) => Got::Message(Message::clone(message)),
                message::Event::Receipt(receipt) => Got::Receipt(receipt.clone()),
                message::Event::Undecryptable(failed) => Got::Undecryptable(Undecryptable::clone(failed)),
                message::Event::HistorySync { data, .. } => Got::History(HistorySync::clone(data)),
                message::Event::IdentityChange { jid, .. } => Got::NewIdentity(jid.clone()),
            };
            let _ = send.send(got);
            true
        });
        client.connect().unwrap();
        assert!(client.wait_ready(WAIT));
        Self { client, pn: account.pn.clone(), lid: account.lid.clone(), events, refuse }
    }

    fn next(&self) -> Got {
        self.events.recv_timeout(WAIT).expect("an event")
    }

    fn message(&self) -> Message {
        loop {
            match self.next() {
                // A new sender key comes as a message of its own.
                Got::Message(message) if message.message.sender_key_distribution_message.is_some() => {}
                Got::Message(message) => return message,
                Got::Undecryptable(failed) => panic!("not decrypted: {}", failed.info.id),
                _ => {}
            }
        }
    }

    fn receipt(&self, kind: ReceiptType) -> Receipt {
        loop {
            if let Got::Receipt(receipt) = self.next()
                && receipt.kind == kind
            {
                return receipt;
            }
        }
    }

    fn undecryptable(&self) -> Undecryptable {
        loop {
            if let Got::Undecryptable(failed) = self.next() {
                return failed;
            }
        }
    }

    fn send(&self, to: &Jid, message: &e2e::Message) -> message::Sent {
        self.client.send_message(to, message, SendOptions::default()).unwrap()
    }
}

/// The phone of Alice: keys, but no connection.
struct Phone {
    store: Store,
    pn: Jid,
    lid: Jid,
}

impl Phone {
    fn open(message: &Node, store: &Store, from: &Jid) -> e2e::Message {
        let (enc, device) = (message.child("enc").unwrap_or(message), store.device());
        let data = enc.bytes().unwrap();
        let from = Address::from(from);
        let mut padded = store
            .transaction(|db| match enc.attrs.text("type").unwrap() {
                "pkmsg" => {
                    signal::decrypt_prekey_message(db, (&*device).into(), &from, data, NewIdentity::Refuse).map(|v| v.0)
                }
                _ => signal::decrypt_message(db, (&*device).into(), &from, data),
            })
            .unwrap();
        padded.truncate(padded.len() - usize::from(padded[padded.len() - 1]));
        decode(&padded).unwrap()
    }

    /// Sends to the other device of the account.
    fn send(&self, server: &Server, to: &Person, category: Option<&'static str>, message: &e2e::Message) -> String {
        let id = server.next_id();
        let mut padded = encode(message);
        padded.push(1);
        let (device, address) = (self.store.device(), Address::from(&to.lid));
        let sealed = self
            .store
            .transaction(|db| {
                if !db.has_session(address.as_str())? {
                    let bundle = bundle(&server.take_bundle(&to.pn));
                    signal::process_prekey_bundle(db, (&*device).into(), &address, &bundle, NewIdentity::Refuse)?;
                }
                signal::encrypt(db, (&*device).into(), &address, &padded)
            })
            .unwrap();
        let (kind, data) = match sealed {
            Ciphertext::PreKey(data) => ("pkmsg", data),
            Ciphertext::Message(data) => ("msg", data),
        };
        let node = Node::new("message")
            .attr("from", &self.pn)
            .attr("id", id.clone())
            .attr("t", TIME)
            .attr("type", "text")
            .attr_opt("category", category)
            .content(Node::new("enc").attr("v", "2").attr("type", kind).content(data));
        server.deliver(&to.pn, node);
        id
    }
}

fn bundle(node: &Node) -> PreKeyBundle {
    let array = |node: &Node, tag: &str| <[u8; 32]>::try_from(node.child_bytes(tag).unwrap()).unwrap();
    let id = |node: &Node| node.child_bytes("id").unwrap().iter().fold(0, |id, byte| id << 8 | u32::from(*byte));
    let (signed, one) = (node.child("skey").unwrap(), node.child("key"));
    PreKeyBundle {
        registration_id: u32::from_be_bytes(node.child_bytes("registration").unwrap().try_into().unwrap()),
        identity_key: array(node, "identity"),
        signed_prekey_id: id(signed),
        signed_prekey: array(signed, "value"),
        signed_prekey_signature: signed.child_bytes("signature").unwrap().try_into().unwrap(),
        prekey: one.map(|key| (id(key), array(key, "value"))),
    }
}

fn phone(server: &Server, folder: &Path, account: &Account) -> Phone {
    let store = Store::open(&folder.join("phone.db")).unwrap();
    let device = store.device();
    let keys = store.transaction(|db| db.prekeys_to_upload(10)).unwrap();
    let id = |id: u32| Node::new("id").content(&id.to_be_bytes()[1..]);
    let one_time = keys
        .iter()
        .map(|key| Node::new("key").content(vec![id(key.id), Node::new("value").content(&key.pair.public()[..])]));
    let signed = &device.signed_prekey;
    let fixed = vec![
        Node::new("registration").content(&device.registration_id.to_be_bytes()[..]),
        Node::new("identity").content(&device.identity_key.public()[..]),
        Node::new("skey").content(vec![
            id(signed.id),
            Node::new("value").content(&signed.pair.public()[..]),
            Node::new("signature").content(&signed.signature.unwrap()[..]),
        ]),
    ];
    server.register(&account.pn, fixed, one_time.collect());
    Phone { store, pn: account.pn.clone(), lid: account.lid.clone() }
}

fn text(text: &str) -> e2e::Message {
    e2e::Message { conversation: Some(text.to_owned()), ..Default::default() }
}

fn protocol(protocol: ProtocolMessage) -> e2e::Message {
    e2e::Message { protocol_message: Some(Box::new(protocol)), ..Default::default() }
}

fn done(name: &str) {
    println!("ok {name}");
}

fn check_direct(server: &Server, alice: &Person, bob: &Person, phone: &Phone) {
    let sent = alice.send(&bob.pn.to_non_ad(), &text("first"));
    assert_eq!((&sent.chat, sent.timestamp), (&bob.lid.to_non_ad(), TIME + 1));
    let got = bob.message();
    assert_eq!((got.message.conversation.as_deref(), &got.info.id), (Some("first"), &sent.id));
    assert_eq!((&got.info.source.sender, got.info.source.sender_alt.as_ref()), (&alice.lid, Some(&alice.pn)));
    assert_eq!(decode::<e2e::Message>(&got.raw).unwrap().conversation.as_deref(), Some("first"));
    assert_eq!(alice.receipt(ReceiptType::Inactive).message_ids, [sent.id.clone()]);
    let node = server.answer_of(&alice.pn, "message", &sent.id);
    let parts = node.child("participants").unwrap().children();
    let copy = parts.iter().find(|to| to.attrs.jid("jid").unwrap().device == 0).unwrap();
    let copy = Phone::open(copy, &phone.store, &alice.lid).device_sent_message.unwrap();
    assert_eq!(copy.destination_jid, Some(bob.lid.to_non_ad().to_string()));
    assert_eq!(copy.message.unwrap().conversation.as_deref(), Some("first"));
    assert!(node.child("device-identity").is_some() && node.child("reporting").is_some());
    done("first message, receipt, copy for the own phone");

    for number in 0..20 {
        let (one, other) = if number % 3 == 0 { (bob, alice) } else { (alice, bob) };
        let body = format!("message {number}");
        one.send(&other.lid.to_non_ad(), &text(&body));
        assert_eq!(other.message().message.conversation, Some(body));
    }
    let sent = alice.send(&bob.lid.to_non_ad(), &text("read this"));
    bob.message();
    bob.client
        .mark_read(&[sent.id.clone(), "OTHER".into()], TIME, &alice.lid.to_non_ad(), None, ReceiptType::Read)
        .unwrap();
    assert_eq!(alice.receipt(ReceiptType::Read).message_ids, [sent.id.clone(), "OTHER".into()]);
    done("conversation in both directions, read receipt");

    let to = bob.lid.to_non_ad();
    alice.send(&to, &alice.client.build_reaction(&to, None, &sent.id, "+"));
    assert_eq!(bob.message().message.reaction_message.unwrap().text.as_deref(), Some("+"));
    alice.send(&to, &message::build_edit(&to, &sent.id, text("edited")));
    let edit = bob.message();
    let content = edit.message.protocol_message.unwrap().edited_message.unwrap();
    assert_eq!((edit.is_edit, edit.info.edit.as_str(), content.conversation.as_deref()), (true, "1", Some("edited")));
    alice.send(&to, &alice.client.build_revoke(&to, None, &sent.id));
    assert_eq!(bob.message().info.edit.as_str(), "7");
    done("reaction, edit, revoke");

    server.wait(&bob.pn, 1, |node| node.attrs.text("id") == Some("token-15550001111"));
    let from_bob = |node: &Node| node.tag == "message" && node.child("tctoken").is_some();
    bob.send(&alice.lid.to_non_ad(), &text("with a token"));
    alice.message();
    server.wait(&bob.pn, 1, from_bob);
    assert_eq!(bob.client.privacy_token(&alice.pn).unwrap(), Some(vec![0xab; 11]));
    done("privacy tokens, given and used");
}

fn check_group(server: &Server, alice: &Person, bob: &Person) {
    let group = &server.group;
    for number in 0..5 {
        let (one, other) = if number % 2 == 0 { (alice, bob) } else { (bob, alice) };
        let sent = one.send(group, &text("to the group"));
        let got = other.message();
        assert_eq!((got.message.conversation.as_deref(), &got.info.source.chat), (Some("to the group"), group));
        assert_eq!((&got.info.id, &got.info.source.sender), (&sent.id, &one.lid));
    }
    done("group messages");

    let options = ["Blue", "Green"];
    let sent = alice.send(group, &message::build_poll("Color?", &options, 1));
    let poll = bob.message();
    assert_eq!(poll.info.id, sent.id);
    bob.send(group, &bob.client.build_poll_vote(&poll.info, &["Green"]).unwrap());
    let vote = alice.client.decrypt_poll_vote(&alice.message()).unwrap();
    assert_eq!(vote.selected_options, [message::hash_poll_options(&["Green"])[0].to_vec()]);
    done("poll and vote");
}

fn check_retry(server: &Server, alice: &Person, bob: &Person) {
    let to = bob.lid.to_non_ad();
    let forget = |person: &Person, other: &Person| {
        let user = other.lid.signal_user();
        person.client.store.transaction(|db| db.delete_sessions(&user)).unwrap();
    };
    forget(bob, alice);
    let sent = alice.send(&to, &text("lost"));
    assert_eq!(bob.undecryptable().info.id, sent.id);
    assert_eq!(alice.receipt(ReceiptType::Retry).message_ids, [sent.id.clone()]);
    // The session of Alice is still good for her, so the first answer fails too; the second receipt
    // has the keys for a new session.
    let got = loop {
        match bob.next() {
            Got::Message(message) => break message,
            Got::Undecryptable(failed) => assert_eq!(failed.info.id, sent.id),
            _ => {}
        }
    };
    assert_eq!((got.message.conversation.as_deref(), &got.info.id), (Some("lost"), &sent.id));
    assert!(got.retry_count > 0);
    bob.send(&alice.lid.to_non_ad(), &text("again fine"));
    assert_eq!(alice.message().message.conversation.as_deref(), Some("again fine"));
    done("lost session, retry in both roles");

    let key = Address::from(&alice.lid);
    bob.client
        .store
        .transaction(|db| {
            db.delete_sender_keys(&[key.as_str().to_owned()])?;
            db.delete_sessions(&alice.lid.signal_user())
        })
        .unwrap();
    let sent = alice.send(&server.group, &text("lost in the group"));
    bob.undecryptable();
    let got = loop {
        if let Got::Message(message) = bob.next()
            && message.message.conversation.is_some()
        {
            break message;
        }
    };
    assert_eq!((&got.info.id, got.message.conversation.as_deref()), (&sent.id, Some("lost in the group")));
    alice.send(&server.group, &text("next"));
    assert_eq!(bob.message().message.conversation.as_deref(), Some("next"));
    done("retry in a group");
}

fn check_redelivery(server: &Server, alice: &Person, bob: &Person) {
    server.forget_nodes();
    bob.refuse.store(1, Relaxed);
    let sent = alice.send(&bob.lid.to_non_ad(), &text("refused at first"));
    let node = server.answer_of(&alice.pn, "message", &sent.id);
    let part = node
        .child("participants")
        .unwrap()
        .children()
        .iter()
        .find(|to| to.attrs.jid("jid").unwrap().user == bob.lid.user);
    let again = || {
        let message = Node::new("message").attr("from", &alice.lid).attr("sender_pn", &alice.pn).attr("t", TIME);
        message.attr("id", sent.id.clone()).attr("type", "text").content(part.unwrap().children().to_vec())
    };
    while bob.refuse.load(Relaxed) > 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(50));
    let about = |node: &Node| node.attrs.text("id") == Some(&sent.id);
    assert_eq!(server.wait(&bob.pn, 0, about).len(), 0, "a refused message has no receipt");
    server.deliver(&bob.pn, again());
    assert_eq!(bob.message().message.conversation.as_deref(), Some("refused at first"));
    server.wait(&bob.pn, 1, about);
    server.deliver(&bob.pn, again());
    server.wait(&bob.pn, 2, about);
    assert!(bob.events.try_recv().is_err(), "a delivered message comes once");
    done("redelivery from the buffer, then ignored");
}

fn check_phone(server: &Server, alice: &Person, bob: &Person, phone: &Phone) {
    let mut own = text("from my phone");
    own = e2e::Message {
        device_sent_message: Some(Box::new(DeviceSentMessage {
            destination_jid: Some(bob.lid.to_non_ad().to_string()),
            message: Some(Box::new(own)),
            ..Default::default()
        })),
        ..Default::default()
    };
    let id = phone.send(server, alice, None, &own);
    let got = alice.message();
    assert_eq!((got.message.conversation.as_deref(), got.info.source.is_from_me), (Some("from my phone"), true));
    assert_eq!(got.info.device_sent.unwrap().destination, bob.lid.to_non_ad().to_string());
    assert_eq!(server.answer_of(&alice.pn, "receipt", &id).attrs.text("type"), Some("sender"));
    done("message of the own phone");

    let web = |id: &str, body: &str| WebMessageInfo {
        key: Some(Box::new(MessageKey {
            remote_jid: Some(bob.lid.to_non_ad().to_string()),
            from_me: Some(false),
            id: Some(id.to_owned()),
            ..Default::default()
        })),
        message: Some(Box::new(text(body))),
        message_timestamp: Some(TIME as u64),
        message_secret: Some(vec![9; 32]),
        ..Default::default()
    };
    let history = HistorySync {
        sync_type: Some(3),
        conversations: vec![Conversation {
            id: Some(bob.lid.to_non_ad().to_string()),
            messages: vec![HistorySyncMsg { message: Some(Box::new(web("OLD", "old"))), ..Default::default() }],
            ..Default::default()
        }],
        phone_number_to_lid_mappings: vec![PhoneNumberToLIDMapping {
            pn_jid: Some("15550009999@c.us".to_owned()),
            lid_jid: Some("100000000009999@lid".to_owned()),
            ..Default::default()
        }],
        nct_salt: Some(vec![5; 32]),
        ..Default::default()
    };
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&encode(&history), 6);
    let id = phone.send(
        server,
        alice,
        Some("peer"),
        &protocol(ProtocolMessage {
            history_sync_notification: Some(Box::new(HistorySyncNotification {
                sync_type: Some(3),
                initial_hist_bootstrap_inline_payload: Some(packed),
                ..Default::default()
            })),
            ..Default::default()
        }),
    );
    let data = loop {
        if let Got::History(data) = alice.next() {
            break data;
        }
    };
    let old = data.conversations[0].messages[0].message.as_ref().unwrap();
    let old = alice.client.parse_web_message(None, old).unwrap();
    assert_eq!((old.message.conversation.as_deref(), &*old.info.id), (Some("old"), "OLD"));
    assert_eq!(alice.client.message_secret(&old.info).unwrap(), [9; 32]);
    let mapped = alice.client.store.with(|db| db.pn_for_lid(&"100000000009999@lid".parse().unwrap())).unwrap();
    assert_eq!(mapped.unwrap().user, "15550009999");
    server.wait(&alice.pn, 1, |n| n.attrs.text("id") == Some(&id) && n.attrs.text("type") == Some("hist_sync"));
    done("history sync");

    let key = e2e::AppStateSyncKey {
        key_id: Some(Box::new(e2e::AppStateSyncKeyId { key_id: Some(vec![0, 0, 0, 1]), ..Default::default() })),
        key_data: Some(Box::new(e2e::AppStateSyncKeyData {
            key_data: Some(vec![3; 32]),
            timestamp: Some(TIME),
            ..Default::default()
        })),
        ..Default::default()
    };
    let share = e2e::AppStateSyncKeyShare { keys: vec![key], ..Default::default() };
    let share = ProtocolMessage { app_state_sync_key_share: Some(Box::new(share)), ..Default::default() };
    let id = phone.send(server, alice, Some("peer"), &protocol(share));
    server.wait(&alice.pn, 1, |n| n.attrs.text("id") == Some(&id) && n.attrs.text("type") == Some("peer_msg"));
    let stored = alice.client.store.with(|db| db.app_state_key(&[0, 0, 0, 1])).unwrap();
    assert_eq!(stored.unwrap().data, [3; 32]);
    done("app state key share");

    server.forget_nodes();
    let missing = server.next_id();
    let node = Node::new("message").attr("from", &bob.lid).attr("sender_pn", &bob.pn).attr("t", TIME);
    let node = node.attr("id", missing.clone()).attr("type", "text").content(Node::new("unavailable"));
    server.deliver(&alice.pn, node);
    assert_eq!(alice.undecryptable().unavailable, message::UnavailableKind::Unknown);
    let request = server.wait(&alice.pn, 1, |node| node.attrs.text("category") == Some("peer")).pop().unwrap();
    let asked = Phone::open(&request, &phone.store, &alice.lid).protocol_message.unwrap();
    let asked = asked.peer_data_operation_request_message.unwrap();
    let key = asked.placeholder_message_resend_request[0].message_key.as_ref().unwrap();
    assert_eq!(key.id.as_deref(), Some(&*missing));
    phone.send(
        server,
        alice,
        Some("peer"),
        &protocol(ProtocolMessage {
            peer_data_operation_request_response_message: Some(Box::new(PeerDataOperationRequestResponseMessage {
                peer_data_operation_request_type: Some(PeerDataOperationRequestType::PLACEHOLDER_MESSAGE_RESEND),
                stanza_id: request.attrs.text("id").map(str::to_owned),
                peer_data_operation_result: vec![ResponseItem {
                    placeholder_message_resend_response: Some(Box::new(ResentCopy {
                        web_message_info_bytes: Some(encode(&web(&missing, "found"))),
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            })),
            ..Default::default()
        }),
    );
    let got = alice.message();
    assert_eq!((got.message.conversation.as_deref(), got.info.id), (Some("found"), missing));
    assert_eq!(got.unavailable_request_id.as_deref(), request.attrs.text("id"));
    done("unavailable message, copy from the phone");
}

fn check_hostile(server: &Server, alice: &Person, bob: &Person) {
    let base = |id: &str| {
        Node::new("message").attr("from", &bob.lid).attr("t", TIME).attr("type", "text").attr("id", id.to_owned())
    };
    let nack = |id: &str| server.answer_of(&alice.pn, "ack", id).attrs.text("error").map(str::to_owned);
    server.deliver(&alice.pn, Node::new("message").attr("id", "BAD1").attr("from", &bob.lid));
    assert_eq!(nack("BAD1").as_deref(), Some("487"));
    server.deliver(&alice.pn, base("BAD2"));
    assert_eq!(nack("BAD2").as_deref(), Some("488"));
    let mut number = 0;
    for kind in ["pkmsg", "msg", "skmsg", "msmsg", "other", ""] {
        for size in [0, 1, 2, 9, 40, 100, 5000] {
            for first in [0x33, 0x32, 0xff] {
                number += 1;
                let mut data = vec![0x0a; size];
                if let Some(byte) = data.first_mut() {
                    *byte = first;
                }
                let enc = Node::new("enc").attr("v", "2").attr("type", kind).content(data);
                let id = format!("GARBAGE{number}");
                server.deliver(&alice.pn, base(&id).content(enc));
                server.wait(&alice.pn, 1, |node| node.attrs.text("id") == Some(&id));
            }
        }
    }
    alice.client.store.transaction(|db| db.delete_sessions(&bob.lid.signal_user())).unwrap();
    bob.client.store.transaction(|db| db.delete_sessions(&alice.lid.signal_user())).unwrap();
    let first = bob.send(&alice.lid.to_non_ad(), &text("a first message"));
    let second = bob.send(&server.group, &text("a group message"));
    let mut random = 7u32;
    for (id, tag) in [(&first.id, "participants"), (&second.id, "enc")] {
        let node = server.answer_of(&bob.pn, "message", id);
        let part = node.child(tag).unwrap();
        let enc = part.child("to").and_then(|to| to.child("enc")).unwrap_or(part);
        let (kind, data) = (enc.attrs.text("type").unwrap(), enc.bytes().unwrap());
        assert_eq!(kind, if tag == "enc" { "skmsg" } else { "pkmsg" });
        for round in 0..400 {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (mut changed, at) = (data.to_vec(), (random >> 8) as usize % data.len());
            if round % 4 == 0 {
                changed.truncate(at)
            } else {
                changed[at] ^= 1 << (random >> 5 & 7)
            }
            let enc = Node::new("enc").attr("v", "2").attr("type", kind.to_owned()).content(changed);
            let id = format!("CHANGED{round}{kind}");
            let node = if kind == "skmsg" {
                base(&id).attr("from", &server.group).attr("participant", &bob.lid)
            } else {
                base(&id)
            };
            server.deliver(&alice.pn, node.content(enc));
            server.wait(&alice.pn, 1, |node| node.attrs.text("id") == Some(&id));
        }
    }
    let strange = [
        Node::new("receipt"),
        Node::new("receipt").attr("from", &server.group).attr("t", TIME).attr("id", "R1"),
        Node::new("receipt").attr("from", &bob.lid).attr("t", TIME).attr("id", "R2").attr("type", "retry"),
        Node::new("notification").attr("type", "encrypt").attr("from", &bob.lid).attr("id", "N1"),
        Node::new("notification").attr("type", "privacy_token").attr("from", &bob.lid).attr("id", "N2"),
    ];
    strange.into_iter().for_each(|node| server.deliver(&alice.pn, node));
    server.answer_of(&alice.pn, "ack", "N2");
    server.answer_of(&alice.pn, "ack", "R2");
    while alice.events.try_recv().is_ok() {}
    bob.send(&alice.lid.to_non_ad(), &text("still alive"));
    assert_eq!(alice.message().message.conversation.as_deref(), Some("still alive"));
    done("garbage from the network");
}

fn check_identity(server: &Server, alice: &Person, bob: &Person) {
    let node = Node::new("notification").attr("type", "encrypt").attr("from", bob.pn.to_non_ad()).attr("t", TIME);
    server.deliver(&alice.pn, node.attr("id", "NEW").content(Node::new("identity")));
    loop {
        if let Got::NewIdentity(jid) = alice.next() {
            assert_eq!(jid.user, bob.pn.user);
            break;
        }
    }
    let address = Address::from(&bob.lid);
    let known = alice.client.store.with(|db| db.has_session(address.as_str())).unwrap();
    assert!(!known);
    alice.send(&bob.pn.to_non_ad(), &text("new session"));
    assert_eq!(bob.message().message.conversation.as_deref(), Some("new session"));
    done("identity change, new session");

    let refused = |to: &str| alice.client.send_message(&to.parse().unwrap(), &text(""), SendOptions::default());
    assert!(matches!(refused("1:2@s.whatsapp.net"), Err(Error::Message(message::Error::RecipientHasDevice))));
    assert!(matches!(refused("1@broadcast"), Err(Error::Message(message::Error::BroadcastListUnsupported))));
    done("refused recipients");
}

fn main() {
    server::assert_no_network();
    let folder = std::env::temp_dir().join(format!("rustzap-message-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let account = |pn: &str, lid: &str| Account { pn: pn.parse().unwrap(), lid: lid.parse().unwrap() };
    let accounts = vec![
        account("15550001111@s.whatsapp.net", "100000000001111@lid"),
        account("15550001111:1@s.whatsapp.net", "100000000001111:1@lid"),
        account("15550002222:2@s.whatsapp.net", "100000000002222:2@lid"),
    ];
    let server = Server::start(accounts, "120363000000000001@g.us".parse().unwrap());
    let phone = phone(&server, &folder, &server.accounts[0]);
    assert_eq!(phone.lid.device, 0);
    let alice = Person::connect(&server, &folder, &server.accounts[1]);
    let bob = Person::connect(&server, &folder, &server.accounts[2]);
    let uploaded = alice.client.store.with(|db| db.uploaded_prekey_count()).unwrap();
    assert_eq!(uploaded, 812);
    done("login and prekey upload");
    check_direct(&server, &alice, &bob, &phone);
    check_group(&server, &alice, &bob);
    check_retry(&server, &alice, &bob);
    check_redelivery(&server, &alice, &bob);
    check_phone(&server, &alice, &bob, &phone);
    check_hostile(&server, &alice, &bob);
    check_identity(&server, &alice, &bob);
    alice.client.disconnect();
    bob.client.disconnect();
    let _ = alice.client.store.with(|db| -> Result<(), StoreError> { db.delete_old_sent().map(drop) });
    std::fs::remove_dir_all(folder).unwrap();
}
