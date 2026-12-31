//! The measurements of `parity/README.md` that the foundation covers, on the same inputs.
//! `cargo run --release -p rustzap --example bench`

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use data_encoding::HEXLOWER;
use rustzap::binary::{Jid, Server, inflate, marshal, unmarshal, unpack};
use rustzap::crypto::{CbcDecryptor, Gcm, HmacSha256, Sha256, hkdf_sha256};
use rustzap::media::MediaType;
use rustzap::proto::{decode, encode, history_sync::HistorySync};
use rustzap::signal::{self, Address, Ciphertext, NewIdentity, PreKeyBundle};
use rustzap::store::{Store, StoreError};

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

const ROUNDS: usize = 15;
const ROUND_TIME: Duration = Duration::from_millis(200);

fn measure(name: &str, mut work: impl FnMut()) {
    let start = Instant::now();
    work();
    let count = (ROUND_TIME.as_nanos() / start.elapsed().as_nanos().max(20)).clamp(1, 5_000_000) as u32;
    let mut times: Vec<f64> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            (0..count).for_each(|_| work());
            start.elapsed().as_nanos() as f64 / f64::from(count)
        })
        .collect();
    times.sort_by(f64::total_cmp);
    let before = (BYTES.load(Relaxed), ALLOCATIONS.load(Relaxed));
    (0..10).for_each(|_| work());
    let (bytes, allocations) = (BYTES.load(Relaxed) - before.0, ALLOCATIONS.load(Relaxed) - before.1);
    println!("| {name} | {:.0} | {:.0} | {} | {} |", times[ROUNDS / 2], times[0], bytes / 10, allocations / 10);
}

/// Times only what `receive` does with each message that `prepare` makes.
fn measure_each<T>(name: &str, mut prepare: impl FnMut() -> T, mut receive: impl FnMut(T)) {
    const COUNT: u32 = 500;
    let mut times: Vec<f64> = (0..ROUNDS)
        .map(|_| {
            let mut total = Duration::ZERO;
            for _ in 0..COUNT {
                let message = prepare();
                let start = Instant::now();
                receive(message);
                total += start.elapsed();
            }
            total.as_nanos() as f64 / f64::from(COUNT)
        })
        .collect();
    times.sort_by(f64::total_cmp);
    let message = prepare();
    let before = (BYTES.load(Relaxed), ALLOCATIONS.load(Relaxed));
    receive(message);
    let (bytes, allocations) = (BYTES.load(Relaxed) - before.0, ALLOCATIONS.load(Relaxed) - before.1);
    println!("| {name} | {:.0} | {:.0} | {bytes} | {allocations} |", times[ROUNDS / 2], times[0]);
}

/// Alice and Bob each with a store in memory (`/tmp`) and one open transaction, as the Go numbers
/// have no disk either. Messages of 200 bytes.
fn measure_signal() {
    let folder = std::env::temp_dir().join(format!("rustzap-bench-signal-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let open = |name: &str| Store::open(&folder.join(name)).unwrap();
    let (alice_store, bob_store) = (open("alice.db"), open("bob.db"));
    let (alice, bob) = (alice_store.device(), bob_store.device());
    let address = |user: &str| Address::from(&Jid::new(user, Server::Lid));
    let (alice_at, bob_at) = (address("100000000000001"), address("100000000000002"));
    let group = Jid::new("120363000000000001", Server::Group);
    let text = [7; 200];
    let _: Result<(), rustzap::Error> = alice_store.transaction(|a| {
        bob_store.transaction(|b| {
            let prekey = b.generate_prekey()?;
            let bundle = PreKeyBundle {
                registration_id: bob.registration_id,
                identity_key: *bob.identity_key.public(),
                signed_prekey_id: bob.signed_prekey.id,
                signed_prekey: *bob.signed_prekey.pair.public(),
                signed_prekey_signature: bob.signed_prekey.signature.unwrap(),
                prekey: Some((prekey.id, *prekey.pair.public())),
            };
            signal::process_prekey_bundle(a, (&*alice).into(), &bob_at, &bundle, NewIdentity::Refuse)?;
            let to_bob = || match signal::encrypt(a, (&*alice).into(), &bob_at, &text).unwrap() {
                Ciphertext::PreKey(data) | Ciphertext::Message(data) => data,
            };
            let to_alice = || match signal::encrypt(b, (&*bob).into(), &alice_at, &text).unwrap() {
                Ciphertext::PreKey(data) | Ciphertext::Message(data) => data,
            };
            let read = |message: &[u8]| {
                let plaintext = signal::decrypt_message(b, (&*bob).into(), &alice_at, message).unwrap();
                assert_eq!(plaintext, text);
            };
            signal::decrypt_prekey_message(b, (&*bob).into(), &alice_at, &to_bob(), NewIdentity::Refuse)?;
            signal::decrypt_message(a, (&*alice).into(), &bob_at, &to_alice())?;
            read(&to_bob());
            measure_each("SignalDecryptDM", to_bob, |message| read(&message));
            let answer = std::cell::RefCell::new(to_alice());
            measure_each(
                "SignalRatchetDecryptAndReplyDM",
                || {
                    signal::decrypt_message(a, (&*alice).into(), &bob_at, &answer.borrow()).unwrap();
                    to_bob()
                },
                |message| {
                    read(&message);
                    *answer.borrow_mut() = to_alice();
                },
            );
            let keys = signal::create_sender_key_distribution(a, &group, &alice_at)?;
            signal::process_sender_key_distribution(b, &group, &alice_at, &keys)?;
            measure_each(
                "SignalDecryptGroup",
                || signal::group_encrypt(a, &group, &alice_at, &text).unwrap(),
                |message| assert_eq!(signal::group_decrypt(b, &group, &alice_at, &message).unwrap(), text),
            );
            Err(rustzap::Error::NotConnected)
        })
    });
    let _ = std::fs::remove_dir_all(folder);
}

fn main() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../parity/bench/data");
    let data = |name: &str| std::fs::read(format!("{folder}/{name}")).expect("run parity/bench/run.sh first");
    let manifest: serde_json::Value = serde_json::from_slice(&data("manifest.json")).unwrap();
    let hex = |value: &serde_json::Value| HEXLOWER.decode(value.as_str().unwrap().as_bytes()).unwrap();
    println!("| Measurement | median ns | minimum ns | B/op | allocs/op |\n|---|---:|---:|---:|---:|");

    measure_signal();
    let key = Gcm::new(&hex(&manifest["frame"]["key"]).try_into().unwrap());
    for size in ["small", "1m"] {
        let raw = data(&format!("node_{size}.bin"));
        let node = unmarshal(&unpack(&raw).unwrap()).unwrap();
        assert_eq!(marshal(&node).unwrap(), raw);
        measure(&format!("NodeDecode/{size}"), || {
            black_box(unmarshal(&unpack(black_box(&raw)).unwrap()).unwrap());
        });
        measure(&format!("NodeEncode/{size}"), || {
            black_box(marshal(black_box(&node)).unwrap());
        });
        let frame = data(&format!("node_{size}.frame.bin"));
        let mut buffer = frame.clone();
        measure(&format!("FrameDecrypt/{size}"), || {
            buffer.copy_from_slice(&frame);
            black_box(key.open_in_place([0; 12], &[], &mut buffer).unwrap());
        });
    }

    let session = data("session_1k.bin");
    let path = std::env::temp_dir().join(format!("rustzap-bench-{}.db", std::process::id()));
    let store = Store::open(&path).unwrap();
    let addresses: Vec<String> = (0..1000).map(|i| format!("1000{i:011}_1:{}", i % 5)).collect();
    store.transaction(|db| addresses.iter().try_for_each(|address| db.put_session(address, &session))).unwrap();
    let mut next = 0;
    measure("SQLiteSession/load", || {
        next = (next + 1) % addresses.len();
        let found = store.with(|db| db.session(&addresses[next])).unwrap();
        assert_eq!(found.unwrap().len(), session.len());
    });
    measure("SQLiteSession/store", || {
        next = (next + 1) % addresses.len();
        store.with(|db| -> Result<(), StoreError> { db.put_session(&addresses[next], &session) }).unwrap();
    });
    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }

    let (plain, packed) = (data("history_sync.bin"), data("history_sync.zlib.bin"));
    assert_eq!(encode(&decode::<HistorySync>(&plain).unwrap()).len(), plain.len());
    measure("HistorySync/protobuf", || {
        black_box(decode::<HistorySync>(black_box(&plain)).unwrap());
    });
    measure("HistorySync/inflate_and_protobuf", || {
        black_box(decode::<HistorySync>(&inflate(black_box(&packed), 1 << 30).unwrap()).unwrap());
    });

    let media = &manifest["media"];
    let encrypted = data("media_64m.enc.bin");
    let keys: [u8; 112] = hkdf_sha256(&hex(&media["media_key"]), &[], MediaType::Video.key_info());
    let (iv, cipher_key): ([u8; 16], [u8; 32]) = (keys[..16].try_into().unwrap(), keys[16..48].try_into().unwrap());
    let mut buffer = encrypted.clone();
    measure("MediaDecrypt64M", || {
        buffer.copy_from_slice(&encrypted);
        let end = buffer.len() - 10;
        let mut mac = HmacSha256::new(&keys[48..80]);
        let (mut whole, mut plain) = (Sha256::new(), Sha256::new());
        whole.update(&buffer);
        mac.update(&iv);
        mac.update(&buffer[..end]);
        assert_eq!(mac.finish()[..10], buffer[end..]);
        CbcDecryptor::new(&cipher_key, &iv).decrypt_blocks(&mut buffer[..end]).unwrap();
        let len = end - CbcDecryptor::padding_len(&buffer[..end]).unwrap();
        plain.update(&buffer[..len]);
        assert_eq!(plain.finish()[..], hex(&media["file_sha256"]));
        black_box(whole.finish());
    });
}
