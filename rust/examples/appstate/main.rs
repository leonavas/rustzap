//! App state and info against a false WhatsApp on the loopback. Run it without network, as
//! `rust/README.md` says. `appstate` checks the behaviour; `appstate measure` times
//! the input of `AppStatePatch1000`.

mod server;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use data_encoding::HEXLOWER;
use server::{ROOT, Random, Server, group, jid};
use rustzap::appstate::codec::{Decoder, PatchList, Source};
use rustzap::appstate::{self, Action, Collection, HashState, Keys, LastMessage, MessageRef, Operation, Patch};
use rustzap::info::{self, CallKind, PictureQuery};
use rustzap::net::Trust;
use rustzap::proto::e2e::{AppStateSyncKey, AppStateSyncKeyData, AppStateSyncKeyId, AppStateSyncKeyShare};
use rustzap::proto::sync_action::StickerAction;
use rustzap::socket::Endpoint;
use rustzap::store::Store;
use rustzap::types::{ChatPresence, ChatPresenceMedia, Presence, PrivacySetting};
use rustzap::{Client, Config, Error, Event, Node};

struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size() as u64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Memory {
    keys: HashMap<Vec<u8>, Arc<Keys>>,
    macs: RefCell<HashMap<[u8; 32], [u8; 32]>>,
}

impl Source for Memory {
    fn keys(&self, id: &[u8]) -> rustzap::Result<Arc<Keys>> {
        Ok(self.keys.get(id).ok_or(appstate::Error::KeyNotFound)?.clone())
    }

    fn value_mac(&self, index_mac: &[u8; 32]) -> rustzap::Result<Option<[u8; 32]>> {
        Ok(self.macs.borrow().get(index_mac).copied())
    }
}

/// The same work as `BenchmarkAppStatePatch1000`: key expansion, decoding, all MACs, the new hash.
fn patch_1000(data: &[u8], key_id: &[u8], key: &[u8], expected: &[u8]) {
    let keys = HashMap::from([(key_id.to_vec(), Arc::new(Keys::expand(key)))]);
    let memory = Memory { keys, macs: RefCell::default() };
    let list = PatchList { name: "critical_unblock_low", has_more: false, snapshot: None, patches: vec![(data, None)] };
    let outcome = Decoder::new(&memory).decode(&list, HashState::default());
    assert!(outcome.error.is_none() && outcome.mutations.len() == 1000);
    assert_eq!(outcome.state.hash[..], *expected);
    let now = outcome.touched.iter().filter_map(|(index, touched)| Some((*index, touched.now?)));
    memory.macs.borrow_mut().extend(now);
}

fn measure() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../parity/bench/data");
    let read = |name: &str| std::fs::read(format!("{folder}/{name}")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&read("manifest.json")).unwrap();
    let hex = |name: &str| HEXLOWER.decode(manifest["appstate"][name].as_str().unwrap().as_bytes()).unwrap();
    let (data, id, key, expected) = (read("appstate_1000.bin"), hex("key_id"), hex("key_data"), hex("expected_hash"));
    let work = || patch_1000(std::hint::black_box(&data), &id, &key, &expected);
    let mut times: Vec<u128> = (0..15)
        .map(|_| {
            let start = Instant::now();
            (0..100).for_each(|_| work());
            start.elapsed().as_nanos() / 100
        })
        .collect();
    times.sort_unstable();
    let before = (BYTES.load(Relaxed), ALLOCATIONS.load(Relaxed));
    work();
    let (bytes, allocations) = (BYTES.load(Relaxed) - before.0, ALLOCATIONS.load(Relaxed) - before.1);
    println!("| AppStatePatch1000 | {} | {} | {bytes} | {allocations} |", times[7], times[0]);
}

struct Peer {
    client: Arc<Client>,
    events: mpsc::Receiver<String>,
}

impl Peer {
    fn new(server: &Server, folder: &Path, own: &str) -> Self {
        let endpoint = Endpoint {
            host: "localhost".to_owned(),
            port: server.port,
            trust: Trust::Only(ROOT.to_vec()),
            noise_root: *server.noise_root.public(),
        };
        let store = Store::open(&folder.join(format!("{}.db", &own[..13]))).unwrap();
        store
            .update_device(|device| {
                device.jid = own.parse().ok();
                device.lid = "777:1@lid".parse().ok();
            })
            .unwrap();
        let config = Config { app_state_events_on_full_sync: true, ..Config::new(endpoint) };
        let client = Client::new(store, config).unwrap();
        let (send, events) = mpsc::channel();
        client.add_event_handler(move |_, event| {
            let text = match event {
                Event::AppState(appstate::Event::Mutation(change)) => describe(change),
                Event::AppState(appstate::Event::SyncComplete { collection, version, .. }) => {
                    format!("synced {} {version}", collection.as_str())
                }
                Event::AppState(appstate::Event::SyncError { error, .. }) => format!("sync error {error}"),
                Event::Info(event) => format!("{event:?}"),
                _ => return true,
            };
            send.send(text).is_ok()
        });
        client.connect().unwrap();
        assert!(client.wait_ready(Duration::from_secs(10)));
        Self { client, events }
    }

    fn expect(&self, wanted: &str) -> String {
        loop {
            let event = self.events.recv_timeout(Duration::from_secs(10));
            let event = event.unwrap_or_else(|_| panic!("no event with {wanted}"));
            if event.contains(wanted) {
                return event;
            }
        }
    }
}

fn describe(change: &appstate::Mutation) -> String {
    let operation = if change.operation == Operation::Set { "set" } else { "remove" };
    let action = match &change.action {
        Action::Mute { action, .. } => format!("mute {:?}", action.mute_end_timestamp),
        Action::Pin { action, .. } => format!("pin {:?}", action.pinned),
        Action::PushName(name) => format!("name {name}"),
        Action::Star { id, is_from_me, .. } => format!("star {id} {is_from_me}"),
        Action::Other => "other".to_owned(),
        _ => "known".to_owned(),
    };
    format!("{operation} {} v{} {:?} {action}", change.collection.as_str(), change.version, change.index)
}

fn done(name: &str) {
    println!("ok {name}");
}

fn check_appstate(server: &Server, one: &Peer, two: &Peer) {
    let chat = jid("15550002222@s.whatsapp.net");
    let refused = one.client.send_app_state(&Patch::pin(&chat, true));
    assert!(matches!(refused, Err(Error::AppState(appstate::Error::NotSynced))));
    let share = AppStateSyncKeyShare {
        keys: vec![AppStateSyncKey {
            key_id: Some(Box::new(AppStateSyncKeyId { key_id: Some(vec![0, 0, 0, 0, 0, 1]), ..Default::default() })),
            key_data: Some(Box::new(AppStateSyncKeyData {
                key_data: Some(vec![9; 32]),
                timestamp: Some(1),
                ..Default::default()
            })),
            ..Default::default()
        }],
        ..Default::default()
    };
    for peer in [one, two] {
        peer.client.handle_app_state_key_share(&share).unwrap();
        for name in Collection::ALL {
            peer.expect(&format!("synced {} 0", name.as_str()));
        }
    }
    done("first sync after the key share, in order");

    one.client.send_app_state(&Patch::archive(&chat, true, LastMessage::default())).unwrap();
    for peer in [one, two] {
        peer.expect(r#"set regular_low v3 ["archive", "15550002222@s.whatsapp.net"] known"#);
        peer.expect(r#"set regular_low v5 ["pin_v1", "15550002222@s.whatsapp.net"] pin Some(false)"#);
    }
    let settings = two.client.store.with(|db| db.chat_settings(&chat)).unwrap().unwrap();
    assert!(settings.archived && !settings.pinned);
    done("send, read back, notice to the other client, store");

    // Both write at once: one of them finds a newer version and tries again.
    std::thread::scope(|scope| {
        for peer in [one, two] {
            let client = &peer.client;
            let chat = &chat;
            scope.spawn(move || {
                for round in 0..20 {
                    let sent = client.send_app_state(&Patch::mute(chat, round % 2 == 0, None));
                    assert!(matches!(sent, Ok(()) | Err(Error::AppState(appstate::Error::UpdateRejected))), "{sent:?}");
                }
            });
        }
    });
    one.client.send_app_state(&Patch::push_name("Nome \"novo\" <&>")).unwrap();
    two.expect("name Nome");
    let sticker = Patch::favorite_sticker("K", StickerAction::default(), 7, Collection::RegularLow);
    one.client.send_app_state(&sticker).unwrap();
    two.expect(r#"set regular_low v7 ["favoriteSticker", "K"] other"#);
    one.client.send_app_state(&Patch::favorites(&["a".into(), "b".into()], 4, Collection::RegularHigh)).unwrap();
    two.expect(r#"set regular_high v4 ["favorites"] other"#);
    let message = MessageRef { id: "ID".to_owned(), is_from_me: true, sender: None };
    one.client.send_app_state(&Patch::star(&chat, &[message], true)).unwrap();
    two.expect("star ID true");
    std::thread::sleep(Duration::from_millis(300));
    for name in Collection::ALL {
        let state = |peer: &Peer| peer.client.store.with(|db| db.app_state_version(name.as_str())).unwrap();
        assert!(state(one) == state(two), "{}", name.as_str());
        two.client.fetch_app_state(name, true, false).unwrap();
        assert!(state(one) == state(two), "{} after a full fetch", name.as_str());
    }
    assert!(server.count(|node| node.attrs.text("id").is_some_and(|id| id.starts_with("sync-"))) > 0);
    done("conflicts, pages, equal hashes on both sides, acknowledged notices");
}

fn check_info(server: &Server, peer: &Peer) {
    let client = &peer.client;
    let (user, own) = (jid("15550002222@s.whatsapp.net"), jid("15550001111@s.whatsapp.net"));

    let devices = client.user_devices(std::slice::from_ref(&user)).unwrap();
    assert_eq!(devices, [user.clone(), jid("15550002222:5@hosted")]);
    let queries = || server.count(|node| node.attrs.text("xmlns") == Some("usync"));
    let before = queries();
    assert_eq!(client.user_devices(std::slice::from_ref(&user)).unwrap(), devices);
    assert_eq!(queries(), before);
    let change = |tag: &'static str, hash: &'static str| {
        let device = Node::new("device").attr("jid", jid("15550002222:9@s.whatsapp.net"));
        notification("devices").attr("from", &user).content(Node::new(tag).attr("device_hash", hash).content(device))
    };
    server.send(0, change("add", "2:wrong"));
    wait(server, "devices");
    client.user_devices(std::slice::from_ref(&user)).unwrap();
    assert_eq!(queries(), before + 1);
    done("devices, cache, wrong hash drops the cache");

    let info = client.user_info(std::slice::from_ref(&user)).unwrap();
    assert_eq!((info[0].1.status.as_str(), info[0].1.picture_id.as_str()), ("old about", "42"));
    assert_eq!(client.store.with(|db| db.lid_for_pn(&user)).unwrap(), Some(jid("815550002222@lid")));
    let found = client.is_on_whatsapp(&["+15550003333"]).unwrap();
    assert_eq!((found[0].query.as_str(), found[0].is_in), ("+15550003333", true));
    assert_eq!(found[0].jid, Some(jid("715550003333@lid")));
    done("user info, is on WhatsApp, LID pairs");

    let picture = |user: &str| {
        client.profile_picture(&jid(user), &PictureQuery { known_id: "42".to_owned(), ..Default::default() })
    };
    assert_eq!(picture("5@s.whatsapp.net").unwrap().unwrap().hash, [1, 2, 3]);
    assert!(picture("304@s.whatsapp.net").unwrap().is_none());
    let failure = |user: &str| match picture(user) {
        Err(Error::Info(error)) => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(failure("401@s.whatsapp.net"), info::Error::ProfilePictureUnauthorized);
    assert_eq!(failure("404@s.whatsapp.net"), info::Error::ProfilePictureNotSet);
    assert_eq!(failure("204@s.whatsapp.net"), info::Error::ProfilePictureNotSet);
    let community = PictureQuery { is_community: true, ..Default::default() };
    assert_eq!(client.profile_picture(&jid("1@g.us"), &community).unwrap().unwrap().id, "42");
    assert_eq!(client.set_picture(None, Some(b"jpeg")).unwrap().as_deref(), Some("99"));
    assert_eq!(client.set_picture(None, None).unwrap(), None);
    done("pictures and their errors, own picture");

    let groups = client.joined_groups().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!((groups[0].disappearing_timer, groups[0].topic.topic.as_str()), (86400, "text"));
    assert!(groups[0].participants[0].is_super_admin);
    let id = jid("111@g.us");
    assert_eq!(client.group_members(&id).unwrap().members, [jid("900@lid"), jid("901@lid")]);
    let phone = client.store.with(|db| db.contact(&jid("901@lid"))).unwrap().unwrap().redacted_phone;
    assert_eq!(phone, "+1*****01");
    let person = |user: &str| Node::new("participant").attr("jid", jid(user));
    let from = |content| notification("w:gp2").attr("from", &id).attr("participant", jid("900@lid")).content(content);
    server.send(
        0,
        from(vec![
            Node::new("add").attr("reason", "invite").content(person("902@lid")),
            Node::new("remove").content(person("901@lid")),
            Node::new("not_ephemeral"),
        ]),
    );
    assert!(peer.expect("Group(").contains("disappearing_timer: Some(0)"));
    assert_eq!(client.group_members(&id).unwrap().members, [jid("900@lid"), jid("902@lid")]);
    server.send(0, from(vec![Node::new("create").attr("reason", "invite").content(group("333"))]));
    peer.expect("JoinedGroup");
    assert!(matches!(client.group_info(&jid("404@g.us")), Err(Error::Info(info::Error::GroupNotFound))));
    assert!(matches!(client.group_info(&jid("403@g.us")), Err(Error::Info(info::Error::NotInGroup))));
    done("groups, members cache, group notices");

    let shop = client.business_profile(&user).unwrap();
    assert_eq!((shop.description.as_str(), shop.websites.len(), shop.hours.len()), ("invented", 1, 2));
    assert_eq!((shop.latitude.as_str(), shop.categories[0].1.as_str()), ("-23.5", "Food"));
    let status = client.text_status(&user).unwrap().unwrap();
    assert_eq!((status.text.as_str(), status.duration, status.updated_at), ("Olá 😀", Some(3600), 1700000001));
    client.set_about("a \"b\" <").unwrap();
    let failed = |id| client.send_mex_iq(id, "{}").unwrap_err();
    assert!(matches!(failed("argo"), Error::Info(info::Error::UnsupportedFormat)));
    assert!(matches!(failed("other"), Error::Info(info::Error::Mex(463))));
    done("business profile, about, MEX errors");

    let settings = client.privacy_settings().unwrap();
    assert_eq!(settings.read_receipts, Some(PrivacySetting::None));
    let category = Node::new("category").attr("name", "readreceipts").attr("value", "all");
    server.send(
        0,
        notification("account_sync")
            .attr("from", &own)
            .content(vec![Node::new("privacy").content(category), Node::new("picture")]),
    );
    assert!(peer.expect("PrivacySettings").contains("read_receipts: Some(All)"));
    peer.expect("Picture {");
    server.send(0, notification("status").attr("from", &user).content(Node::new("set").content("hi")));
    peer.expect("About {");
    done("privacy settings, account sync, about notice");

    client.send_presence(Presence::Available).unwrap();
    client.subscribe_presence(&user).unwrap();
    client.send_chat_presence(&user, &ChatPresence::Composing, ChatPresenceMedia::Audio).unwrap();
    server.send(0, Node::new("presence").attr("from", &user).attr("type", "unavailable").attr("last", "1700000000"));
    assert!(peer.expect("Presence {").contains("last_seen: 1700000000"));
    let typing = Node::new("chatstate").attr("from", &id).attr("participant", jid("900:3@lid"));
    server.send(0, typing.content(Node::new("composing").attr("media", "audio")));
    assert!(peer.expect("ChatPresence {").contains("is_group: true"));
    let offer = Node::new("offer").attr("call-id", "C").attr("call-creator", &user).content(Node::new("video"));
    let call = |child| Node::new("call").attr("from", &user).attr("id", "call-1").attr("t", "1").content(child);
    server.send(0, call(offer));
    assert!(peer.expect("Call(").contains(&format!("{:?}", CallKind::Offer { video: true })));
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.count(|node| node.tag == "ack" && node.attrs.text("class") == Some("call")) == 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let typing = |node: &Node| node.child("composing").and_then(|node| node.attrs.text("media")) == Some("audio");
    assert_eq!(server.count(|node| node.tag == "chatstate" && typing(node)), 1);
    done("presence, typing, calls");
}

fn notification(kind: &'static str) -> Node {
    Node::new("notification").attr("type", kind).attr("id", kind).attr("t", "1700000000")
}

/// Until the client acknowledged the notification with this id.
fn wait(server: &Server, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.count(|node| node.tag == "ack" && node.attrs.text("id") == Some(id)) == 0 {
        assert!(Instant::now() < deadline, "{id} was not acknowledged");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The release profile ends the process on a panic, so to get to the end is the check.
fn check_damage(server: &Server, peer: &Peer) {
    let (user, id) = (jid("15550002222@s.whatsapp.net"), jid("111@g.us"));
    let person = || Node::new("participant").attr("jid", jid("900@lid")).attr("phone_number", jid("1@s.whatsapp.net"));
    let device = || Node::new("device").attr("jid", jid("15550002222:9@s.whatsapp.net")).attr("lid", jid("8:9@lid"));
    let timer = |tag: &'static str| Node::new(tag).attr("expiration", "5").attr("code", "x").attr("v_id", "1");
    let linked = |tag: &'static str| Node::new(tag).attr("link_type", "x").attr("unlink_type", "y").content(group("5"));
    let good = [
        notification("w:gp2").attr("from", &id).attr("participant", jid("900@lid")).content(vec![
            Node::new("add").content(person()),
            Node::new("remove").content(person()),
            Node::new("subject").attr("subject", "s").attr("s_t", "1"),
            Node::new("description").attr("id", "1").content(Node::new("body").content("x")),
            timer("ephemeral"),
            timer("invite"),
            linked("link"),
            linked("unlink"),
        ]),
        notification("w:gp2").attr("from", &id).content(Node::new("create").content(group("111"))),
        notification("picture").attr("from", &user).content(Node::new("set").attr("jid", &user).attr("id", "1")),
        notification("devices").attr("from", &user).attr("lid", jid("8@lid")).content(vec![
            Node::new("add").attr("device_hash", "2:a").attr("device_lid_hash", "2:b").content(device()),
            Node::new("remove").attr("device_hash", "2:a").content(device()),
        ]),
        notification("account_sync").attr("from", jid("15550001111@s.whatsapp.net")).content(vec![
            Node::new("devices").attr("dhash", "2:x").content(device()),
            Node::new("privacy").content(Node::new("category").attr("name", "last").attr("value", "all")),
            Node::new("picture"),
        ]),
        notification("status").attr("from", &user).content(Node::new("set").content("hi")),
        notification("server_sync")
            .attr("from", rustzap::Jid::server_jid())
            .content(Node::new("collection").attr("name", "regular").attr("version", "0")),
        Node::new("presence").attr("from", &user).attr("last", "5"),
        Node::new("chatstate").attr("from", &id).attr("participant", &user).content(Node::new("paused")),
        Node::new("call").attr("from", &user).attr("t", "1").content(Node::new("offer").attr("call-creator", &user)),
    ];
    let mut random = Random(42);
    for _ in 0..3000 {
        for node in &good {
            server.send(0, random.damage(node));
        }
    }
    server.send(0, notification("status").attr("id", "end").attr("from", &user).content(Node::new("set").content("e")));
    wait(server, "end");
    while peer.events.try_recv().is_ok() {}
    done("30000 damaged notices");

    server.damage.store(7, Relaxed);
    let client = &peer.client;
    let mut accepted = 0;
    for _ in 0..1000 {
        client.forget_devices(std::slice::from_ref(&user)).unwrap();
        client.forget_group(&id).unwrap();
        accepted += usize::from(client.user_devices(std::slice::from_ref(&user)).is_ok());
        accepted += usize::from(client.user_info(std::slice::from_ref(&user)).is_ok());
        accepted += usize::from(client.is_on_whatsapp(&["+15550003333"]).is_ok());
        accepted += usize::from(client.group_members(&id).is_ok());
        accepted += usize::from(client.joined_groups().is_ok());
        accepted += usize::from(client.profile_picture(&user, &PictureQuery::default()).is_ok());
        accepted += usize::from(client.business_profile(&user).is_ok());
        accepted += usize::from(client.text_status(&user).is_ok());
        for name in Collection::ALL {
            accepted += usize::from(client.fetch_app_state(name, true, false).is_ok());
        }
    }
    server.damage.store(0, Relaxed);
    assert!(server.count(|node| node.tag == "iq") > 13_000);
    println!("ok 13000 queries with damaged answers, {accepted} still of use");
    for name in Collection::ALL {
        client.fetch_app_state(name, true, false).unwrap();
    }
    done("app state is right again after a full fetch");
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("measure") {
        return measure();
    }
    server::assert_no_network();
    let folder = std::env::temp_dir().join(format!("rustzap-appstate-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let server = Server::start();
    let one = Peer::new(&server, &folder, "15550001111:1@s.whatsapp.net");
    let two = Peer::new(&server, &folder, "15550001112:2@s.whatsapp.net");
    check_appstate(&server, &one, &two);
    check_info(&server, &one);
    check_damage(&server, &one);
    one.client.disconnect();
    two.client.disconnect();
    std::fs::remove_dir_all(&folder).unwrap();
}
