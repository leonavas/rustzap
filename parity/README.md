# Parity vectors

The original whatsmeow, at revision `64f7de68`, makes this data. `overlay.sh` fetches that revision into `build/whatsmeow`. A port reads the same files and compares.
All keys and numbers are invented. The generator only accepts connections to `127.0.0.1`.

## Format

`vectors/<area>.json`: `{"area", "format": 1, "cases": [...]}`, one case per line.

| Field | Content |
|---|---|
| `name` | Name, unique in the area |
| `op` | Operation to test |
| `in` | Inputs |
| `out` | Expected output |
| `err` | Expected failure. The text is Go's and only informative: the port just has to fail |

- Bytes are lowercase hex.
- `err` with `go panic:`: Go panics. The port must return an error.
- `out.reply` together with `err`: the node that the client sends when it refuses.
- `random`, `*_random`, `salt`, `iv`: bytes that Go drew at random. The port gets them as a parameter.

Node: `{"tag", "attrs": [[key, value], ...], "content": value}`. Value: `{"t", "v"}`, with `t` one of `nil`, `str`, `jid`, `bytes`, `int`, `bool`, `nodes`.
JID: `{"user", "server", "agent"?, "device"?, "integrator"?}`; an absent field is 0.

- In Go the order of attributes is random. Here it is alphabetical, in the input and in the bytes. The port encodes in the order it gets.
- A `nil` or `""` attribute does not go into the bytes.
- When decoding a repeated attribute, the last one counts.
- `node_encode` returns the flag byte `00` first; `node_decode` gets the data without it; `frame_unpack` gets it.

## How to generate

```sh
./generate.sh              # all areas
./generate.sh crypto noise # only some
```

The output is the same on every run. `overlay/` exposes private whatsmeow functions through `go build -overlay`, with no change to the clone in `build/whatsmeow`.

## Areas

| File | Cases | Expected failures | Content |
|---|---:|---:|---|
| `binary.json` | 718 | 40 | Nodes, all tokens, JIDs, nibble/hex, lists, zlib frames, JID text |
| `binary_large.json` | 2 | 0 | Limit between `Binary20` and `Binary32` (1 MiB, 8 MB file) |
| `crypto.json` | 170 | 28 | SHA, HMAC, HKDF, AES-GCM/CBC/CTR, X25519, XEdDSA, PBKDF2 |
| `noise.json` | 41 | 23 | XX handshake with the state at each step, certificate, encrypted frames, frame splitting |
| `pairing.json` | 45 | 19 | Login and registration payloads, QR, phone code, ADV, pair-success |
| `appstate.json` | 100 | 29 | LTHash, keys, MACs, building, encoding and applying patches and snapshots, recovery |
| `media.json` | 63 | 16 | Keys by type, encryption and decryption, sidecar, hashes, upload and download requests |
| `message.json` | 92 | 20 | Padding, participant hash, secrets, reporting token, media retry |
| `signal.json` | 23 (300 steps) | 33 steps | X3DH both ways, Double Ratchet, out of order, skips, tampering |
| `signal_group.json` | 15 (170 steps) | 23 steps | Sender Keys: distribution, out of order, rotation, skips, tampering |

### Handshake certificate

The root of the certificate is invented (`certificate_root_public`, `root_public`). The port has to accept the root as a parameter in tests.
Valid certificates run from 2020 to 2100. In the handshakes, `server_hello` is the protobuf without its length; the client's `*_frame` fields have header and length.

### Signal

Each case is a conversation: `in.steps[i]` has the input of a step and `out.steps[i]` its output, or `{"err"}`. State goes from one step to the next, also after a failure.

| `do` | Effect on `by` |
|---|---|
| `process_bundle` | Starts a session with the bundle of `peer` |
| `encrypt`, `decrypt` | One message with `peer`, without padding |
| `advance`, `advance_group` | Encrypts `count` empty messages and drops them |
| `store_identity` | Stores the trusted identity of `peer` |
| `create_sender_key`, `process_sender_key`, `forget_sender_key` | Group key |
| `encrypt_group`, `decrypt_group` | One group message |

- `new_base_private`, `new_ratchet_private`, `new_signing_private`, `new_chain_key`, `new_key_id`: random values that the step creates. If a step creates a key and the field is absent, that key never shows in the conversation: use any.
- `signature_random`: the 64 XEdDSA bytes of the group message.
- `registration_id`, `one_time_prekeys` and `signed_prekey` of each party are in `in.parties`.

### Where Go is permissive

The port can be stricter on these points, so they have no case:

- The outer version byte of a `pkmsg` message, and that of the sender key distribution, are not checked.
- In `skmsg`, some bits that do not change the decoded fields (the low nibble of the version byte, for example) are accepted.

The `frame_unpack` cases with garbage after the zlib data, and `aes_cbc/edge/*`, are permissive in Go and do have a case, because the port must accept the same.

## Baseline measurements

`bench/run.sh [regex]` makes `bench/data/` if it is missing (71 MB, not in git), runs 15 interleaved rounds and prints the median. Variables: `ROUNDS`, `BENCHTIME`, `PIN="taskset -c 0-15"`.

Intel i7-13700HX, 24 threads, pinned to the P cores (0 to 15), Linux 7.3.11, go1.27.5, 2026-12-31. Other builds were running (load 4 to 7); two runs differed by about 10%.

| Measurement | Input in `bench/data/` | ns/op (median) | ns/op (minimum) | B/op | allocs/op |
|---|---|---:|---:|---:|---:|
| NodeDecode/small | `node_small.bin` | 1,430 | 1,262 | 1,488 | 44 |
| NodeDecode/1m | `node_1m.bin` | 29,057,055 | 25,095,706 | 44,826,527 | 868,809 |
| NodeEncode/small | `node_small.bin` | 1,090 | 904 | 700 | 9 |
| NodeEncode/1m | `node_1m.bin` | 17,075,657 | 15,633,876 | 6,200,272 | 59,951 |
| FrameDecrypt/small | `node_small.frame.bin` | 127 | 109 | 16 | 1 |
| FrameDecrypt/1m | `node_1m.frame.bin` | 200,886 | 183,335 | 16 | 1 |
| SignalDecryptDM | `signal_dm.json` | 29,207 | 24,693 | 15,465 | 212 |
| SignalRatchetDecryptAndReplyDM | `signal_dm_ratchet.json` | 246,821 | 209,573 | 38,696 | 531 |
| SignalDecryptGroup | `signal_group.json` | 64,110 | 56,098 | 9,683 | 101 |
| AppStatePatch1000 | `appstate_1000.bin` | 16,128,009 | 14,028,385 | 6,553,550 | 65,192 |
| MediaDecrypt64M | `media_64m.enc.bin` | 143,482,932 | 138,197,463 | 1,536 | 8 |
| SQLiteSession/load/modernc | `session_1k.bin` | 8,993 | 7,882 | 2,832 | 29 |
| SQLiteSession/store/modernc | `session_1k.bin` | 10,209 | 9,413 | 544 | 17 |
| SQLiteSession/load/mattn | `session_1k.bin` | 6,403 | 5,443 | 3,024 | 25 |
| SQLiteSession/store/mattn | `session_1k.bin` | 6,477 | 6,119 | 656 | 13 |
| HistorySync/protobuf | `history_sync.bin` | 7,504,570 | 6,771,371 | 21,043,407 | 139,246 |
| HistorySync/inflate_and_protobuf | `history_sync.zlib.bin` | 17,493,591 | 15,922,115 | 26,107,070 | 139,171 |

- `manifest.json` has the keys and the expected hashes. The `node_*.bin` files include the flag byte.
- Signal: run `setup_steps` steps as `bob`, then measure only the rest. One operation is a 200-byte message, with the session read and written in memory. In `Ratchet`, one operation decrypts a message with a new key and encrypts the reply.
- `AppStatePatch1000`: decode the protobuf, check all MACs and apply 1,000 mutations, with the store in memory.
- `MediaDecrypt64M`: SHA-256 of the encrypted file, HMAC, AES-CBC in the same buffer and SHA-256 of the result. No network or disk.
- `SQLiteSession`: 1,000 sessions of 1 KB, WAL, database in `/tmp` (tmpfs), so no disk cost. `modernc` is the driver of the Go bridge of omawhats; `mattn` is that of whatstui.

## Licenses of the generator

The generator is a development tool and is not part of the `rustzap` crate. It uses whatsmeow (MPL-2.0) and, through it, `go.mau.fi/libsignal` (GPL-3.0). A compiled generator is therefore also under the GPL-3.0. The vectors are only data, and rustzap has no code from that library.
