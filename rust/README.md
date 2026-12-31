# rustzap: the crate

The library and the bridge, for people who work on the code. For an overview and benchmarks, see the [main README](../README.md); for a first example, the [crate page](CRATE.md).

The package is under the [MPL-2.0](LICENSE). The independent files listed in [NOTICE](NOTICE) are also available under [MIT-0](LICENSE-MIT-0). Whoever distributes the bridge has to include the notices and say how to get the MPL source of that version.

## Build

```sh
cd rust                                       # .cargo/config.toml here has the SQLite options
cargo build --release                         # the library only
cargo build --release --features bridge       # and the program, in <target-dir>/release/rustzap
cargo test --release --lib                    # parity, reads ../parity/vectors
cargo run --release --example bench           # measurements, reads ../parity/bench/data
```

One package, `rustzap`: the library in `src/lib.rs`, and the bridge in `src/bridge/`, behind the `bridge` feature, off by default. Dependencies that only the bridge needs come with the feature. The rest of the library knows nothing of JSON, profiles or apps.

**Before you run the binary, make sure the build succeeded.** An old binary in the target dir can connect to the real WhatsApp by mistake.
To run with no network: `unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <binary> ...`.

Generated code: `tools/gen_proto.py` (pruned schema in `tools/schema.txt`) and `tools/gen_tokens.py`. For a new field, edit `schema.txt` and run the script. Both read whatsmeow from `../parity/build/whatsmeow`, which `../parity/overlay.sh` fetches.

CPU: the target is plain `x86-64`, with no `target-cpu` or `RUSTFLAGS`. `ring`, `aes` and `curve25519-dalek` detect AES-NI and AVX2 at run time. Do not set `target-cpu=native`.

## Module interfaces

Each module has a folder, `src/<module>/`, with:

| Item | Role |
|---|---|
| `MODULE: Module` | table of handlers, read by the client (`client/dispatch.rs`) |
| `Event`, in `events.rs` | events of the module, part of `crate::Event` |
| `Error`, in `error.rs` | errors of the module, part of `crate::Error` |
| `State` | caches of the module, in `client.<module>`; needs `Default` |
| `impl Client { .. }` | public API of the module, in its own folder |

**Handlers**
- `nodes`: by tag, `fn(&Arc<Client>, Node)`. The handler calls `client.send_ack(&node, None)`, or `Some(nack::..)`.
- `notifications`: by `type`, `fn(&Arc<Client>, &Node) -> bool`. On `true`, the dispatcher acknowledges.
- All of them run in order, on one thread. With more than 8192 nodes in the queue the connection starts again, and the server resends what was not acknowledged. A slow query goes in `client.spawn(name, |client| ..)`: while a handler waits, no event goes out.
- `before_active`: after login, before the server starts to deliver (prekey upload). `on_connected`: after `Connected`. `on_disconnected`: must not block.

**Client**
- `send_iq(Query::get(ns, jid).content(..).timeout(..))` gives the answer node or `Error::Iq`. It repeats once if the connection drops.
- `request(&node, id, timeout, retry)`: the same for nodes that wait for an `ack` (sending a message).
- `send_node`, `dispatch(&event.into())` (`false` = do not acknowledge), `own_jid`, `own_lid`, `server_time`, `generate_message_id`, `config`.

**Store**
- `store.with(|db| ..)` for reads; `store.transaction(|db| ..)` for more than one write. Use only `db` inside the closure: calling the store again deadlocks. Do not dispatch events there.
- `store.device()` gives a cheap copy (`Arc`); `store.update_device(|d| ..)` writes.
- The store can be erased at any moment (`StoreError::Deleted`), after a logout.

| Module | What others call | Emits |
|---|---|---|
| `signal` | `message`: `encrypt`, `decrypt_*`, `group_*`, `process_*`, always with the `Db` of the transaction | nothing |
| `message` | `appstate`, `media`: `send_peer_message`; `message_secret` | `Message` (with `raw`, the original bytes), `Undecryptable`, `Receipt`, `HistorySync`, `IdentityChange` |
| `appstate` | `message`: `handle_app_state_key_share`, `handle_app_state_recovery` | `Mutation` (collection, version, operation, index, value), `SyncComplete`, `SyncError` |
| `info` | `message`: `user_devices`, `group_members`, `privacy_settings`, `update_push_name`, `parse_verified_name`; `send_mex_iq` | presence, groups, pictures, about, calls, names |
| `media` | `message`, `appstate`: `download(&dyn Downloadable, limit)` | `MediaRetry` |

- Protobuf: `proto::{decode, encode}`. An enum is an `Option<i32>` with constants (`e2e::ProtocolMessageType::REVOKE`). An unknown field stays in `unknown` and comes back when encoding.
- `Message::context_info()` finds the context in any kind of message; `is_empty()` counts unknown fields.
- Vectors: add a file in `src/parity/` with `run("<area>", check)`.
- `Debug` shows no content, names, numbers or keys, and can go to the log: `Jid` gives only the type and the device, and a type with personal data uses `debug_only!` (`src/debug.rs`). A type with a private key has no `Debug`. For the full address, use `Display`.
- The release build uses `panic = "abort"`: a panic ends the process. No `unwrap` and no unchecked index on data from the network.

## Moving from a Go bridge

The file is still `session.db`. Tables of rustzap have the prefix `waport_`. The `whatsmeow_*` ones are only read, and those of sessions, sender keys and identities not even that.

- `store.adopt_previous()`, before connecting: imports the Go device in one transaction, with no QR code. It gives `Adopted::{Nothing, Device, Unusable}`. On `Unusable` nothing changed, and the next start tries again.
- What comes over: device keys, own identity, prekeys, app state keys and versions (the hash is checked; if it does not match, a full read follows), chat settings, contacts, LID map, message secrets, privacy tokens, and the event and retry buffers.
- What does not: Signal sessions, sender keys and other people's identities. Sessions are built again through retry requests (`message/asks.rs`, rate limited), so some messages can arrive late in the first minutes.
- `ClientEvent::ImportRefused`: the server refused the imported device at the first login. The bridge then pairs by QR code and keeps the history.
- `store.previous_account()`: `Some(jid)` means a migration (do not erase the history). No device and `None` is a logout. It holds until the first accepted login.
- `store.import_previous()`, after pairing by QR code: copies contacts, LID map, message secrets and privacy tokens. It refuses if the account is another one.

**Going back to Go:** stop `rustzap` and start the Go bridge on the same folder; its tables are untouched. There is also a copy in `<data>/before-rustzap/`. It has keys and history, and stays there after a logout. Never run both together: if the Go bridge starts later, `rustzap` does not notice.

## Dependencies and size

Measured during development by removing or changing one item at a time, from a binary of 2,896,488 bytes with the foundation only (all in `opt-level = "s"`, default SQLite):

| Change | Bytes | Decision |
|---|---:|---|
| SQLite without FTS, RTREE, STAT4 and extensions | -337,248 | yes, in `.cargo/config.toml` |
| ...and also without JSON, shared cache and old parts | -54,240 | no: little gain |
| `rustzap` in `opt-level = 3` | +105,344 | yes: by the minimums, small nodes 30%, history 22% and media 8% faster (noisy) |
| `aes`, `cbc`, `dalek`, `miniz_oxide` in `s` | -33,280 | no: they are the hot loops |
| SQLite in `opt-level = 2` | +554,880 | no: in `s` it is already 2.7 to 5 times faster than Go |
| everything in `z` / in `2` | -38,272 / +864,384 | no |
| without TLS 1.2 | -53,632 | no: link previews reach any site |
| `dalek` without tables | -39,552 | no: slows every new ratchet key |
| `dalek` serial only | -25,728 | no: needs `RUSTFLAGS` |
| without `md-5` | -6,912 | no: the version hash would no longer follow the version |

| Crate | What for |
|---|---|
| `rustls`, `ring`, `webpki-roots` | TLS; `ring` also does SHA, HMAC, HKDF, PBKDF2, AES-GCM and random numbers |
| `aes`, `cbc` | AES-CBC and CTR, which `ring` lacks |
| `curve25519-dalek` | X25519 with a fixed key and XEdDSA, which `ring` lacks |
| `rusqlite` | bundled SQLite |
| `miniz_oxide`, `md-5`, `data-encoding`, `subtle`, `zeroize`, `log` | zlib, version hash, base64/hex, constant-time comparison, key wiping, log |

Written here: protobuf, WebSocket and frames. With the same pruned schema, only the codec in the binary and `opt-level = "s"`:

| Codec | Bytes over an empty program | `history_sync.bin` | Unknown fields |
|---|---:|---:|---|
| this one | 244,424 | 4.2 ms | kept |
| `prost` 0.14 | 339,760 | 10.9 ms | lost (12,000 bytes in that file) |

## Performance

Same inputs and machine as `../parity/README.md`, P cores, median and minimum of 15 rounds, with other builds running (load 4).

| Measurement | Rust, median (min) ns | Go, median (min) ns | allocs/op Rust / Go |
|---|---:|---:|---:|
| NodeDecode/small | 561 (453) | 1,430 (1,262) | 10 / 44 |
| NodeDecode/1m | 19,429,922 (17,283,785) | 29,057,055 (25,095,706) | 149,796 / 868,809 |
| NodeEncode/small | 291 (286) | 1,090 (904) | 2 / 9 |
| NodeEncode/1m | 4,724,048 (4,600,087) | 17,075,657 (15,633,876) | 13 / 59,951 |
| FrameDecrypt/small | 84 (82) | 127 (109) | 0 / 1 |
| FrameDecrypt/1m | 129,797 (122,023) | 200,886 (183,335) | 0 / 1 |
| SQLiteSession/load | 1,722 (1,414) | 8,993 modernc, 6,403 mattn | 2 / 29 modernc, 25 mattn |
| SQLiteSession/store | 2,415 (2,077) | 10,209 modernc, 6,477 mattn | 1 / 17 modernc, 13 mattn |
| HistorySync/protobuf | 4,134,723 (3,672,315) | 7,504,570 (6,771,371) | 78,094 / 139,246 |
| HistorySync/inflate_and_protobuf | 9,719,165 (8,625,578) | 17,493,591 (15,922,115) | 78,096 / 139,171 |
| MediaDecrypt64M (primitives only) | 125,389,784 (111,518,321) | 143,482,932 (138,197,463) | 1 / 8 |

## Parity

All areas pass, with one difference stated in `src/parity/mod.rs`: `jid/parse/empty`. Go accepts empty text as an empty JID; here "no JID" is `Option::None`, and empty text is an error.
If a frame does not decrypt, Go drops it and goes on. Here the counter also moves on, but the connection drops and reconnects, and the server delivers again.

## Decisions that are not obvious

- **XEdDSA signatures** use Go's format: the key is not negated and the sign goes in the free bit. Verification accepts both forms.
- **Pairing:** the device is written last, after the answer to the server. Go writes first and erases the store if sending fails, which here would lose the migration state.
- **Reconnecting:** 0 s, 2 s, 4 s... up to 60 s. Go has no limit, and after code 515 tries only once.
- **`synchronous`** stays at FULL: losing a ratchet step in a power cut loses messages.
- **Noise root and TLS root** come in `Endpoint`, with no default. `Endpoint::whatsapp()` is the only place with the real host.

## Media

`media/` does downloads, uploads, media retries and the media connection; `net/http.rs` is the HTTP/1.1 client, which the bridge also uses.

| Function | Use |
|---|---|
| `client.download(&msg, max)` | in memory, 10 min limit; `download_with` takes a `Cancel` |
| `client.download_to_file(&msg, path, max, &cancel)` | writes to `.name.<random>.part` (0600) and renames only after checking MAC and hashes |
| `client.download_url_to_file(&http, url, &file_ref, ..)` | full URL, with the caller's `http::Client`, because of SSRF |
| `client.upload`, `upload_file` | `Upload` with key, hashes and sidecar (video only); a link thumbnail is `MediaType::LinkThumbnail` |
| `client.delete_media` | deletes the history sync blob once processed |
| `client.send_media_retry_receipt`, `MediaRetry::decrypt` | ask the phone for old media and open the answer |

- `FileRef` is also `Downloadable`: build one from the fields in your database. `file_ref()` gives `None` with no path, hash or key (`Error::NoUrl`).
- `Cancel::after(time)` is both deadline and cancellation. With an idle socket, the reaction takes up to 200 ms. DNS is not interrupted, and a connect only stops at its deadline (20 s at most).
- `Error::Status(404 | 410)` is an expired file: use the media retry. 403, 404 and 410 do not try another host.
- Link previews: `http::Client::new(http::Options { allow, https_only: false, .. })`. `allow` sees the IP of every connection, also after a redirect. The refused address ranges are in the bridge. Read the body with `read_to_vec(max)`.
- The media client trusts whatever `Endpoint::trust` trusts.

Differences from Go: an upload reads the file twice instead of using a temporary file (the hash goes in the URL), tries the next host, and renews the token once after a 401 or 403. `Retry-After` counts only in seconds, up to 60.

Measurement of 64 MiB, same machine and P cores, 15 rounds, load 3:

| Measurement | median (min) ms | Extra peak RSS |
|---|---:|---:|
| MediaDecrypt64M, with `media::open` | 98.9 (97.8); Go 143.5 (138.2) | 0 (64 KiB buffer) |
| Local TLS download to a file on tmpfs | 147.5 (140.0) | 36 KiB |
| Local TLS upload of a file, with sidecar | 432.0 (361.1) | 276 KiB |

```sh
# a local fake server with invented data; `measure` measures and needs ../parity/bench/data
unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <target-dir>/release/examples/media [measure]
```

Not there: domains with accents (IDN) in the HTTP client, which are refused; gzip and proxies. `User-Agent` goes only with `Config::user_agent`.

## appstate and info

`appstate/`: `codec` (patches and snapshots, no network or store), `hash` (LTHash and MACs), `patch` (builders), `sync` (network and store), `recovery`, `json`.
`info/`: `users`, `groups`, `picture`, `business`, `presence` (and calls), `privacy`, `mex` (and about), `names`.

| Function | Use |
|---|---|
| `fetch_app_state(collection, full, only_if_not_synced)`, `app_state_version` | a version of `None` is "never synced" |
| `send_app_state(&Patch::..)` | sends and reads back; on a conflict (409) applies what came and tries once more |
| `request_app_state_recovery` | when the full read fails too (`Error::is_broken_copy`) |
| `Event::Mutation` | every mutation: `collection`, `version`, `operation`, `index`, `value`; `action` is the ready form |
| `user_devices`, `user_info`, `is_on_whatsapp`, `profile_picture`, `set_picture(None, ..)` (your own) | usync and pictures |
| `group_info`, `joined_groups`, `group_members` (cached), `business_profile`, `privacy_settings` | |
| `text_status`, `set_about`, `send_mex_iq` | new and old about text |
| `send_presence`, `subscribe_presence`, `send_chat_presence` | |

- `favorites` and `favorite_sticker` ask for a version and a collection: use those of the last `Mutation` with the same index. With none, stickers use `STICKER_DEFAULT`.
- `Ok` from `send_app_state` means that the server accepted it. A failure to read back only goes to the log.
- A collection has one fetch or send at a time; events go out afterwards, in order, with no lock. A handler can call everything here, but a slow query goes on another thread.
- A page is a transaction. If a patch fails, the good ones before it stay, and a `SyncError` comes.
- Limits against hostile data: blob and recovery of 32 MiB, 256 key requests in 24 h, backoff of up to 24 h, JSON 64 levels deep, and "there are more patches" with no progress is an error.
- The caches of devices and groups do not keep an answer older than a notice that came during the query.
- A group notification that cannot be read: log, drop the group's cache and acknowledge, so that it does not come back forever.

Tests: `cargo test --release --lib appstate` (100 vectors) and the `appstate` example, with a local fake server and two clients, which only runs with no network. The example also sends 30,000 damaged notifications and 13,000 damaged answers. `appstate measure` measures.

| Measurement | Rust, median (min) ns | Go, median (min) ns | B/op Rust / Go | allocs/op Rust / Go |
|---|---:|---:|---:|---:|
| AppStatePatch1000 | 2,576,575 (2,317,706) | 16,128,009 (14,028,385) | 1,343,884 / 6,553,550 | 9,035 / 65,192 |

Not there: changing group participants, name and description, invite links, blocklist, changing privacy, and newsletters. The `argo` format of MEX gives `UnsupportedFormat`, as in Go.

## signal and message

`signal` was written from Signal's public protocol and the parity vectors, without opening GPL libraries. The vectors confirmed the HKDF labels, the version `0x33`, the 8-byte MAC and the protobuf fields.

- Session: a format of its own, up to 40 old states, 5 receiving chains and 2000 skipped keys per chain. Sender key: up to 5 states.
- Receiving: one transaction per `<message>` node. It stores the ratchet, the decrypted text, the sender key and the message secret. If the program refuses the event, nothing is acknowledged, and a new delivery comes out of the buffer.
- The buffered text is erased in the next transaction or on disconnect, to save one fsync per message. If the process dies before that, the last text stays for up to 14 days.
- In a group, the sender key can come as a `Message` event of its own, with no content, as in Go.
- Do not call `send_message` inside an event handler: it waits for the server and stops the other events.
- `Config::reporting_tokens` (default `false`) turns the reporting token on.
- Difference from Go: a retry in a group is only answered to a member of the group.
- **New identity key.** From another person or another device: accepted, as in Go, with an `IdentityChange`. From your own phone (device 0): refused, unlike Go. The right key is the one that signed this device at pairing, and it does not change while the device is linked.
- **The ADV signature of devices** is not checked when a session opens with someone else's device. whatsmeow does not check it either: only at pairing, for the own device. Whoever controls the server could add a false device to someone's list.
- **Prekeys of your own devices** are asked for by LID, also when the message goes to the number. The real server answered 400 to a request by the number of the own phone; the exact cause was not confirmed. A refused request leaves a line `prekeys refused with <code>` with the count by type of address, and no personal data.
- Retry requests of one device take at most 10 new prekeys per hour.

Measured in the `bench` example with the machine in use, median (minimum) in ns; open transaction on tmpfs, no fsync: DM 3,238 (2,872), Go 29,207; ratchet and reply 96,335 (94,222), Go 246,821; group 47,149 (45,000), Go 64,110. A whole message, with fsync, was not measured.

```sh
# two accounts and a phone, all invented, through a local fake server
unshare -rn sh -c 'ip link set lo up; exec "$@"' sh <target-dir>/release/examples/message
```

Not there: broadcast lists and sending a status, inline bots, newsletters, Armadillo (`v=3`), event responses, `CheckPermissions`. Bot answers and history requests were only compiled; a crash in the middle of the transaction was not simulated.

## bridge

What the apps start: JSON commands on stdin, events on stdout, one per line.

```sh
rustzap [--mode=whatstui|omawhats|desktop] --live <data> [cache]                                # the real WhatsApp
rustzap [--mode=..] --target localhost:<port> <ca.der> <Noise root in hex> <data> [cache]       # fake server, local only
```

`--live` or `--target` is required, so nothing reaches WhatsApp by mistake.
Without `--mode`: the program's name (`whatstui-bridge*`, `omawhats-bridge*`, `desktop-bridge*`) with the number of folders; then the number alone: 1 is whatstui, 2 is omawhats, or desktop if `RUSTZAP_OUTBOX` is set.
Exit code 0 at the end of the input or a logout, 1 on a failure at the start (with a `fatal` event), 2 on wrong usage.

**Parts.** One engine with no app name in it. What changes is in `profile.rs`: a `Profile` has a dialect (`dialect/rich.rs` or `plain.rs`), a database schema (`Schema::Kinds` = `app.db`, `Schema::Labels` = `whatstui.db`), limits, texts and capabilities (`Can`). `desktop` is the generic profile: like omawhats, plus command admission, `agent`, and `RUSTZAP_OUTBOX`, the only folder it sends files from. A new app is a new `Profile`; it needs code only if its dialect or database is another.

| Command | whatstui | omawhats | desktop |
|---|---|---|---|
| `history unread search msg_info chat_subs profile avatar` | yes | yes | yes |
| `chats` | yes | yes | yes |
| `members` | yes | - | - |
| `older media_list starred contacts link_preview stickers` | - | yes | yes |
| `send send_file forward react vote edit delete_msgs` | yes | yes | yes, with `send_result` and admission |
| `send_sticker star typing presence subscribe pair_phone` | - | yes | yes |
| `read` | yes | yes | yes, only up to the given message |
| `chat_action sticker_fav set_name set_about set_photo download logout` | yes | yes | yes |
| `play pause resume seek speed stop notify` | - | yes | yes |
| `agent` | - | - | yes |

| Event | whatstui | omawhats and desktop |
|---|---|---|
| connection | `qr paired connecting ready logged_out` | `state qr pair_code me offline_sync` |
| chats and messages | `sync chats history message unread status read cleared merged removed typing search members` | `sync chats history older refresh unread message status removed cleared reaction typing presence search media_list starred contacts` |
| media and profile | `media thumb avatar photo profile profile_set sticker_fav chat_subs msg_info` | `media thumb player avatar photo profile about photo_set stickers sticker_fav chat_subs msg_info link_preview` |
| others | `error` (translated text) | `error` (code); desktop also `send_result notify_open agent` |

**A refused connection** (omawhats and desktop): `{"t":"state","state":"refused","why":"banned|outdated|clock","until":<Unix seconds, 0 if not known>}`, right after an `error` with the code `connect`. The process stays alive.

| `why` | While it pairs | With a linked account |
|---|---|---|
| `banned` | tries again at `until`; with 0 it stops | stops; the app starts the process again after `until` |
| `outdated` | stops; only a new version helps | the same |
| `clock` | tries again, with pauses of 2 to 60 s | the same |

Whatstui gets only the `error`. In the library, `client.refusal()` has the reason.

**In all profiles:** a chat known by LID and by number is joined into one; a message kept in the chat does not expire, and only its author, whoever kept it or the user can undo that (`messages.kept_by`); a number typed without a country gets that of the user's own number; a disappearing message with no timer uses the chat's; app state that never synced is repaired; one send queue per chat; a new try when the first connection fails; `%` and `_` are plain text in a search; `website` is always a list; edits and deletions also count when the sender names a direct chat by our number.

**Migration.** With a Go device in `session.db`, the bridge copies the databases to `before-rustzap/`, imports the device and connects with no QR code. If another process uses the session, it does not start (`account_busy`). If the copy or the import stops halfway, it does not start either (`import_halted`); the next start tries again. If the device is no good or is refused (`import_failed`, `import_refused`), it asks for a QR code and keeps the history. Another account, or a logout, erases everything. The `whatsmeow_*` tables stay. `whatstui.db` only gains columns, and the old ones are still filled.

**Other programs it uses:** `ffmpeg`, `ffprobe`, `magick` (own picture), `mpv`. QR, D-Bus, JSON, HTML, punycode and mpv's IPC are own code. The `bridge` feature only adds `libc`.

**Deleted messages.** The library only reports: `Message::revoke()` gives the message, who deleted it, and whether that was the user. The bridge checks the right to delete, stores `messages.deleted` (1 someone else, 2 the user) and sends `"deleted": "other" | "own"`. What happens to the content is the `deleted` field of the `Profile`, by author: `Keep` (it stays), `Notice` (it goes, a notice stays) or `Vanish` (nothing stays).

| Profile | Someone else | The user |
|---|---|---|
| whatstui, omawhats | `Keep` | `Vanish` |
| desktop | `Notice` | `Notice` |

**A message that does not decrypt** waits in the `waiting` table; omawhats and desktop show a notice only after 180 s.

**Exercised** with invented accounts and a local fake server, with no network: the three profiles, pairing by QR code, migration of both databases, link previews and the refusal of internal addresses, notifications on a private D-Bus, `mpv` with no sound, import of sessions made by the two whatsmeow versions that the apps used, refusal, interruption halfway, full disk (omawhats), and deleted messages.
**Only compiled:** deleting someone else's message as an admin from another own device, requests to the phone (old media, `older` history and app state recovery, with an answer), `clear_chat` and `delete_for_me` applied by a real phone, the `BusinessName` event, pairing by code to the end, a favorite sticker downloaded from the official site, domains with accents.

## Not there yet

- Previews of pages that only answer with gzip.
- User-Agent of the WebSocket: Go sends `Go-http-client/1.1`; here nothing goes, except with `Config::user_agent`.
- WebSocket compression (not offered) and proxies.
- Unified session (`sendUnifiedSession`), and switching between active and passive by hand.
- Passkeys: out of scope; the `PasskeyRequired` event only tells the program.
