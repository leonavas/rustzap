//! Media against a false WhatsApp on the loopback. Run it without network, as `rust/README.md` says.
//! `media` checks the behaviour; `media measure` gives times and peak memory.

mod server;

use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use data_encoding::HEXLOWER;
use server::{ROOT, Server};
use rustzap::media::{self, FileRef, MediaRetry, MediaType, Upload, open};
use rustzap::net::Trust;
use rustzap::net::http::{self, Cancel, Request, Url};
use rustzap::proto::e2e::{ExtendedTextMessage, HistorySyncNotification};
use rustzap::proto::server_sync::ExternalBlobReference;
use rustzap::socket::Endpoint;
use rustzap::store::Store;
use rustzap::types::{EditAttribute, MessageInfo, MessageSource};
use rustzap::{Client, Config, Error, Event, Jid};

const MANY: u64 = 1 << 30;

fn file<'a>(upload: &'a Upload, media_type: MediaType, path: &'a str) -> FileRef<'a> {
    FileRef {
        media_type,
        direct_path: path,
        url: None,
        media_key: &upload.media_key,
        sha256: Some(&upload.file_sha256),
        enc_sha256: &upload.file_enc_sha256,
        length: Some(upload.file_length),
    }
}

fn status(error: &Error) -> Option<u16> {
    if let Error::Media(media::Error::Status(status)) = error { Some(*status) } else { None }
}

fn done(name: &str) {
    println!("ok {name}");
}

fn check_transfers(server: &Arc<Server>, client: &Arc<Client>, folder: &Path) {
    let cancel = Cancel::new();
    let plain: Vec<u8> = (0..300_001u32).map(|i| (i * i >> 7) as u8).collect();
    let source = folder.join("source");
    std::fs::write(&source, &plain).unwrap();

    let sent = client.upload_file(&source, MediaType::Video, &cancel).unwrap();
    assert_eq!((sent.file_length, sent.direct_path.as_str()), (300_001, "/ok?x=1"));
    assert_eq!((sent.url.as_str(), sent.object_id.as_str()), ("https://localhost/ok", ""));
    assert_eq!(sent.streaming_sidecar.as_ref().map(Vec::len), Some(50));
    assert_eq!(server.media_queries.load(Relaxed), 2, "a refused token is renewed once");
    done("upload from a file, sidecar, renewed token");

    let sent = client.upload(&plain, MediaType::Audio, &cancel).unwrap();
    assert!(sent.streaming_sidecar.is_none());
    assert_eq!(server.count("POST 127.0.0.1"), 1);
    done("upload from memory, next host after 500");

    let large = vec![1; 20_000_000];
    let refused = client.upload(&large, MediaType::Document, &cancel).err().unwrap();
    assert_eq!(status(&refused), Some(413));
    done("upload refused before the end of the body");

    let sent = client.upload(&plain, MediaType::Video, &cancel).unwrap();
    *server.media_key.lock().unwrap() = sent.media_key.to_vec();
    let get = |path: &str| client.download_with(&file(&sent, MediaType::Video, path), MANY, &Cancel::new());
    let out = folder.join("out");
    let get_file = |path: &str, max: u64, cancel: &Cancel| {
        client.download_to_file(&file(&sent, MediaType::Video, path), &out, max, cancel)
    };

    let before = server.connections.load(Relaxed);
    for path in ["/ok?x=1", "/ok?x=1", "/chunked?x=1", "/ok?x=1", "/chunked?x=1"] {
        assert_eq!(get(path).unwrap(), plain);
    }
    assert!(server.connections.load(Relaxed) <= before + 1);
    done("download to memory, sized and chunked, one connection");

    assert_eq!(get_file("/chunked?", MANY, &cancel).unwrap(), 300_001);
    assert_eq!(std::fs::read(&out).unwrap(), plain);
    std::fs::remove_file(&out).unwrap();
    done("download to a file");

    assert_eq!(get("/host?").unwrap(), plain);
    assert_eq!(server.count("/host?"), 2);
    done("next host after 500");
    for path in ["/busy?", "/cut?"] {
        server.fail.store(true, Relaxed);
        assert_eq!(get_file(path, MANY, &cancel).unwrap(), 300_001);
        assert_eq!((std::fs::read(&out).unwrap() == plain, server.count(path)), (true, 2));
        std::fs::remove_file(&out).unwrap();
    }
    done("same host again after 503 and after a cut body");

    for code in [403, 404, 410] {
        let path = format!("/status/{code}?");
        assert_eq!((status(&get(&path).unwrap_err()), server.count(&path)), (Some(code), 1));
    }
    done("403, 404 and 410 stop at the first host");

    let bad = |result: rustzap::Result<u64>| match result {
        Err(Error::Media(error)) => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(bad(get_file("/mac?", MANY, &cancel)), media::Error::InvalidEncHash);
    assert_eq!(bad(get_file("/short?", MANY, &cancel)), media::Error::TooShort);
    assert_eq!(bad(get_file("/ok?", 299_000, &cancel)), media::Error::TooLarge);
    assert_eq!(bad(get_file("/chunked?", 299_000, &cancel)), media::Error::TooLarge);
    assert_eq!(bad(get_file("/claim?", MANY, &cancel)), media::Error::TooLarge);
    assert_eq!(get_file("/ok?", 300_001, &cancel).unwrap(), 300_001);
    std::fs::remove_file(&out).unwrap();
    let mut wrong = file(&sent, MediaType::Video, "/ok?");
    let zeros = [0; 32];
    wrong.sha256 = Some(&zeros);
    assert_eq!(bad(client.download_to_file(&wrong, &out, MANY, &cancel)), media::Error::InvalidHash);
    wrong = file(&sent, MediaType::Image, "/ok?");
    assert_eq!(bad(client.download_to_file(&wrong, &out, MANY, &cancel)), media::Error::InvalidHmac);
    wrong = file(&sent, MediaType::Image, "/ok HTTP/1.1\r\nX: y");
    assert_eq!(bad(client.download_to_file(&wrong, &out, MANY, &cancel)), media::Error::InvalidUrl);
    done("bad MAC, hash, size and path");

    let stop = Arc::new(Cancel::new());
    let other = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        other.cancel();
    });
    let start = Instant::now();
    assert_eq!(bad(get_file("/stall?", MANY, &stop)), media::Error::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(1));
    for path in ["/stall?", "/drip?"] {
        let start = Instant::now();
        let error = get_file(path, MANY, &Cancel::after(Duration::from_millis(500))).unwrap_err();
        assert!(matches!(&error, Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut), "{error}");
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    done("cancel and time limit, also while bytes drip");

    let left: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(left.iter().all(|name| !name.to_string_lossy().contains("out")), "{left:?}");
    done("no partial file stays");

    let public = http::Client::new(http::Options {
        allow: Box::new(|ip| ip != IpAddr::from([127, 0, 0, 1])),
        ..http::Options::new(Trust::Only(ROOT.to_vec()))
    });
    let url = format!("https://localhost:{}/ok", server.port);
    let from_url = |http: &http::Client| {
        client.download_url_to_file(
            http,
            &url,
            &file(&sent, MediaType::Video, ""),
            &out,
            MANY,
            &Cancel::after(Duration::from_millis(500)),
        )
    };
    assert!(from_url(&public).is_err());
    assert_eq!(from_url(&http::Client::new(http::Options::new(Trust::Only(ROOT.to_vec())))).unwrap(), 300_001);
    done("download from a URL, with a check of the address");
}

fn check_messages(client: &Arc<Client>) {
    let (plain, cancel) = (b"invented".repeat(1000), Cancel::new());
    let sent = client.upload(&plain, MediaType::LinkThumbnail, &cancel).unwrap();
    let text = |value: &str| Some(value.to_owned());
    let bytes = |value: &[u8; 32]| Some(value.to_vec());
    let mut link = ExtendedTextMessage {
        thumbnail_direct_path: text("/ok?"),
        thumbnail_sha256: bytes(&sent.file_sha256),
        thumbnail_enc_sha256: bytes(&sent.file_enc_sha256),
        media_key: bytes(&sent.media_key),
        ..Default::default()
    };
    assert_eq!(client.download(&link, 8000).unwrap(), plain);
    link.media_key = None;
    assert!(matches!(client.download(&link, 8000), Err(Error::Media(media::Error::NoUrl))));

    let sent = client.upload(&plain, MediaType::History, &cancel).unwrap();
    let history = HistorySyncNotification {
        direct_path: text("/ok?"),
        file_sha256: bytes(&sent.file_sha256),
        file_enc_sha256: bytes(&sent.file_enc_sha256),
        media_key: bytes(&sent.media_key),
        ..Default::default()
    };
    assert_eq!(client.download(&history, 8000).unwrap(), plain);

    let sent = client.upload(&plain, MediaType::AppState, &cancel).unwrap();
    let blob = ExternalBlobReference {
        direct_path: text("/ok?"),
        file_sha256: bytes(&sent.file_sha256),
        file_enc_sha256: bytes(&sent.file_enc_sha256),
        media_key: bytes(&sent.media_key),
        ..Default::default()
    };
    assert_eq!(client.download(&blob, 8000).unwrap(), plain);
    done("link thumbnail, history sync and app state blobs");
}

fn check_http(server: &Arc<Server>) {
    let cancel = Cancel::after(Duration::from_secs(20));
    let client = |only_first: bool| {
        http::Client::new(http::Options {
            allow: Box::new(move |ip| !only_first || ip == IpAddr::from([127, 0, 0, 1])),
            https_only: false,
            ..http::Options::new(Trust::Only(ROOT.to_vec()))
        })
    };
    let headers = [("Origin", "https://web.whatsapp.com")];
    let (free, guarded) = (client(false), client(true));
    let get = |client: &http::Client, path: &str| -> std::io::Result<(u16, String, usize)> {
        let url = Url::parse(&format!("http://localhost:{}{path}", server.plain_port))?;
        let mut response = client.send(Request::get(url, &headers), &cancel)?;
        let body = response.read_to_vec(1 << 20)?;
        Ok((response.status, response.url.target().to_owned(), body.len()))
    };
    assert_eq!(get(&free, "/page").unwrap(), (200, "/page".to_owned(), 23));
    assert_eq!(get(&free, "/dir/away").unwrap(), (200, "/page".to_owned(), 23));
    assert_eq!(get(&guarded, "/dir/away").unwrap().0, 200);
    done("plain http, relative redirect");
    let error = get(&guarded, "/other").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(server.count("127.0.0.2"), 0);
    done("an address refused after a redirect gets no connection");
    assert!(get(&free, "/loop").is_err());
    assert_eq!(server.count("/loop"), 6);
    done("redirect limit");
    for path in ["headers", "interim", "chunk", "length", "lengths", "encoding", "status", "garbage", "end"] {
        let error = get(&free, &format!("/hostile/{path}")).unwrap_err();
        println!("   {path}: {error}");
    }
    done("hostile answers are errors");

    for (text, want) in [
        ("https://Example.invalid", Some("https://example.invalid/")),
        ("HTTP://a.invalid:80?q#f", Some("http://a.invalid/?q")),
        ("http://a.invalid:8080/a b/\u{e9}", Some("http://a.invalid:8080/a%20b/%C3%A9")),
        ("http://[::1]:1/x", Some("http://[::1]:1/x")),
        ("http://user@a.invalid/", None),
        ("http://a.invalid\\@b.invalid/", Some("http://a.invalid/\\@b.invalid/")),
        ("http://a.invalid:99999/", None),
        ("http://a.invalid/\r\nX: y", None),
        ("http:///x", None),
        ("ftp://a.invalid/", None),
        ("file:///etc/passwd", None),
        ("", None),
        ("h\u{e9}\u{e9}\u{e9}://", None),
    ] {
        assert_eq!(Url::parse(text).ok().map(|url| url.to_string()).as_deref(), want, "{text}");
    }
    let base = Url::parse("https://a.invalid/x/y/z?q=1").unwrap();
    for (reference, want) in [
        ("w", Some("https://a.invalid/x/y/w")),
        ("../w?a=/../b", Some("https://a.invalid/x/w?a=/../b")),
        ("../../../..", Some("https://a.invalid/")),
        ("./", Some("https://a.invalid/x/y/")),
        ("?n", Some("https://a.invalid/x/y/z?n")),
        ("//b.invalid/c", Some("https://b.invalid/c")),
        ("http://c.invalid", Some("http://c.invalid/")),
        ("javascript:x", None),
        ("", Some("https://a.invalid/x/y/z?q=1")),
    ] {
        assert_eq!(base.join(reference).ok().map(|url| url.to_string()).as_deref(), want, "{reference}");
    }
    done("URLs");
}

fn check_retry(server: &Arc<Server>, client: &Arc<Client>, retries: &mpsc::Receiver<MediaRetry>) {
    let key = server.media_key.lock().unwrap().clone();
    let group = Jid::new("120363000000000001", Jid::group_server().server);
    let sender = Jid::new("15550002222", Jid::new("", "s.whatsapp.net".into()).server);
    let message = MessageInfo {
        source: MessageSource::new(group.clone(), sender.clone(), false),
        id: "3EB0AABBCCDDEEFF0011".to_owned(),
        kind: "media".to_owned(),
        push_name: String::new(),
        timestamp: 0,
        category: String::new(),
        multicast: false,
        media_type: String::new(),
        edit: EditAttribute::None,
        bot: None,
        meta: None,
        verified_name: None,
        device_sent: None,
    };
    client.send_media_retry_receipt(&message, &key).unwrap();
    let retry = retries.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!((&retry.chat, retry.sender.as_ref(), &retry.message_id), (&group, Some(&sender), &message.id));
    assert_eq!(retry.decrypt(&key).unwrap().direct_path.as_deref(), Some("/late?x=1"));
    assert!(retry.decrypt(&[0; 32]).is_err());
    std::thread::sleep(Duration::from_millis(200));
    let nodes = server.nodes.lock().unwrap();
    assert!(nodes.iter().any(|node| node.tag == "ack" && node.attrs.text("type") == Some("mediaretry")));
    done("media retry: receipt, answer, acknowledgement");
}

fn connect(server: &Server, folder: &Path) -> (Arc<Client>, mpsc::Receiver<MediaRetry>) {
    let endpoint = Endpoint {
        host: "localhost".to_owned(),
        port: server.port,
        trust: Trust::Only(ROOT.to_vec()),
        noise_root: *server.noise_root.public(),
    };
    let store = Store::open(&folder.join("session.db")).unwrap();
    store.update_device(|device| device.jid = "15550001111:7@s.whatsapp.net".parse().ok()).unwrap();
    let client = Client::new(store, Config::new(endpoint)).unwrap();
    let (send, receive) = mpsc::channel();
    client.add_event_handler(move |_, event| {
        if let Event::Media(media::Event::MediaRetry(retry)) = event {
            send.send(MediaRetry::clone(retry)).unwrap();
        }
        true
    });
    client.connect().unwrap();
    assert!(client.wait_ready(Duration::from_secs(10)));
    (client, receive)
}

fn new_folder() -> PathBuf {
    let folder = std::env::temp_dir().join(format!("rustzap-media-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// The highest resident memory in KiB since the last call of `reset_peak`.
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn reset_peak() -> u64 {
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    peak()
}

fn measure(name: &str, rounds: usize, mut work: impl FnMut()) {
    work();
    let before = reset_peak();
    let mut times: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    let after = peak();
    times.sort_by(f64::total_cmp);
    println!("| {name} | {:.1} | {:.1} | {before} | {} |", times[rounds / 2], times[0], after - before);
}

fn measure_all() {
    let data = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../parity/bench/data"));
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("manifest.json")).expect("run parity/bench/run.sh first"))
            .unwrap();
    let media = &manifest["media"];
    let hex = |key: &str| HEXLOWER.decode(media[key].as_str().unwrap().as_bytes()).unwrap();
    let (key, hash, enc_hash) = (hex("media_key"), hex("file_sha256"), hex("file_enc_sha256"));
    let reference = FileRef {
        media_type: MediaType::Video,
        direct_path: "/ok?x=1",
        url: None,
        media_key: &key,
        sha256: Some(&hash),
        enc_sha256: &enc_hash,
        length: None,
    };
    let encrypted = data.join("media_64m.enc.bin");
    let folder = new_folder();
    let (out, cancel) = (folder.join("out"), Cancel::new());

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["serve".as_ref(), encrypted.as_os_str()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut port = [0; 6];
    child.stdout.take().unwrap().read_exact(&mut port).unwrap();
    let port: u16 = std::str::from_utf8(&port).unwrap().trim().parse().unwrap();
    let http = http::Client::new(http::Options::new(Trust::Only(ROOT.to_vec())));
    let transfer = media::Transfer { http: &http, user_agent: None, cancel: &cancel };
    let hosts = [format!("localhost:{port}")];

    println!("| 64 MiB | median ms | minimum ms | RSS before KiB | extra peak KiB |\n|---|---:|---:|---:|---:|");
    measure("TLS, decrypt, verify, write to a file", 15, || {
        let mut part = media::PartFile::create(&out).unwrap();
        assert_eq!(transfer.download(&hosts, &reference, MANY, &mut part).unwrap(), 64 << 20);
        part.keep(&out).unwrap();
    });
    let node = rustzap::Node::new("media_conn").attr("auth", "token-2").attr("ttl", "9").attr("auth_ttl", "9");
    let host = rustzap::Node::new("host").attr("hostname", hosts[0].clone());
    let connection = media::MediaConnection::parse(&node.content(vec![host])).unwrap();
    measure("two passes, encrypt, sidecar, TLS", 15, || {
        let mut source = std::fs::File::open(&out).unwrap();
        let mut file = media::Outgoing::new(&mut source, MediaType::Video, &cancel).unwrap();
        assert_eq!(transfer.upload(&connection, &mut file).unwrap().file_length, 64 << 20);
    });
    measure("TLS, decrypt, verify, in memory", 15, || {
        let mut data = Vec::new();
        transfer.download(&hosts, &reference, MANY, &mut data).unwrap();
    });
    let bytes = std::fs::read(&encrypted).unwrap();
    measure("decrypt and verify, with no network or disk (MediaDecrypt64M)", 15, || {
        assert_eq!(open(&reference, MANY, &mut &bytes[..], &mut std::io::sink()).unwrap(), 64 << 20);
    });
    let mut memory = Vec::with_capacity(64 << 20);
    measure("the same, with the result in memory", 15, || {
        memory.clear();
        open(&reference, MANY, &mut &bytes[..], &mut memory).unwrap();
    });
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}

fn main() {
    server::assert_no_network();
    let mut arguments = std::env::args_os().skip(1);
    match arguments.next() {
        Some(word) if word == "serve" => {
            let server = Server::start(arguments.next().map(PathBuf::from));
            print!("{:<6}", server.port);
            std::io::stdout().flush().unwrap();
            let _ = std::io::stdin().read(&mut [0]);
        }
        Some(word) if word == "measure" => measure_all(),
        _ => {
            let (server, folder) = (Server::start(None), new_folder());
            let (client, retries) = connect(&server, &folder);
            check_transfers(&server, &client, &folder);
            check_retry(&server, &client, &retries);
            check_messages(&client);
            client.delete_media(MediaType::History, "/v/x?y=1", &[1; 32], Some("handle"), &Cancel::new()).unwrap();
            assert_eq!(server.count("DELETE localhost"), 1);
            assert_eq!(server.count("&d_md=L3YveA&e_handle=handle&token=AQEB"), 1);
            done("delete");
            check_http(&server);
            client.disconnect();
            std::fs::remove_dir_all(folder).unwrap();
        }
    }
}
