# rustzap

A Rust port of [whatsmeow](https://github.com/tulir/whatsmeow), the Go library for the multi-device protocol of WhatsApp Web.

It covers what desktop chat apps need: pairing by QR code or phone code, history sync, direct and group messages, media, reactions, edits, receipts, presence and app state (archive, pin, mute, stars). The whatsmeow API is only partly covered; newsletters, status posts and group administration are missing.

The library is synchronous. It uses threads and needs no async runtime. The session is kept in a SQLite file. It is developed and tested on Linux, and does not support Windows.

## Example

```rust,no_run
use std::path::Path;

use rustzap::client::QrItem;
use rustzap::proto::e2e;
use rustzap::socket::Endpoint;
use rustzap::store::Store;
use rustzap::{Client, Config, Event, message};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::open(Path::new("session.db"))?;
    let is_new = store.device().jid.is_none();
    let client = Client::new(store, Config::new(Endpoint::whatsapp()))?;

    client.add_event_handler(|client, event| {
        if let Event::Message(message::Event::Message(received)) = event
            && received.message.conversation.as_deref() == Some("ping")
        {
            let chat = received.info.source.chat.clone();
            // Sending waits for the server, so it must not run in the handler.
            client.spawn("reply", move |client| {
                let reply = e2e::Message { conversation: Some("pong".to_owned()), ..Default::default() };
                if let Err(error) = client.send_message(&chat, &reply, Default::default()) {
                    eprintln!("{error}");
                }
            });
        }
        true
    });

    if is_new {
        let codes = client.qr_channel()?;
        client.connect()?;
        for item in codes {
            // Draw `text` as a QR code and scan it on the phone. It holds a secret: do not log it.
            if let QrItem::Code { text, .. } = item {
                println!("{text}");
            }
        }
    } else {
        client.connect()?;
    }
    loop {
        std::thread::park();
    }
}
```

An event handler returns `false` when it could not handle the event. The server then sends the message again.

## The bridge

The `bridge` feature adds the `rustzap` program and `rustzap::bridge`: JSON lines in, JSON lines out, one process for each account. Apps in any language can use the program.

```sh
cargo install rustzap --features bridge
```

A Rust app needs no second file. It starts its own executable again and hands it over:

```rust,ignore
fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os();
    let name = args.next();
    if args.next().is_some_and(|arg| arg == "--whatsapp-helper") {
        return rustzap::bridge::run(name.into_iter().chain(args));
    }
    // The app. It starts "/proc/self/exe --whatsapp-helper --mode=... --live <data> <cache>".
    std::process::ExitCode::SUCCESS
}
```

Binaries for Linux (x86_64 and aarch64) are in the [releases](https://github.com/leonavas/rustzap/releases).

## Security

`session.db` holds the keys of the account, not encrypted, in a file that only your user can read. See the [security policy](https://github.com/leonavas/rustzap/blob/main/SECURITY.md) for this and for how to report a vulnerability.

## License

[MPL-2.0](https://github.com/leonavas/rustzap/blob/main/LICENSE), like whatsmeow. Some independent files are also available under MIT-0; see [NOTICE](https://github.com/leonavas/rustzap/blob/main/rust/NOTICE).

rustzap is an independent project, not affiliated with WhatsApp or Meta. Unofficial clients can break WhatsApp's terms and get an account blocked.
