<h1 align="center">
  <img src="branding/10-orbita.png" width="90" align="middle" alt="">
  <img src="branding/wordmark.svg" width="240" align="middle" alt="rustzap">
</h1>

<p align="center">
  <a href="https://crates.io/crates/rustzap"><img src="https://img.shields.io/crates/v/rustzap" alt="crates.io"></a>
  <a href="https://github.com/leonavas/rustzap/actions/workflows/ci.yml"><img src="https://github.com/leonavas/rustzap/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/leonavas/rustzap"><img src="https://api.scorecard.dev/projects/github.com/leonavas/rustzap/badge" alt="OpenSSF Scorecard"></a>
</p>

**rustzap is a Rust port of [whatsmeow](https://github.com/tulir/whatsmeow)**, the Go library for the WhatsApp Web multi-device protocol. It covers what [whatstui](https://github.com/leonavas/whatstui) and [omawhats](https://github.com/leonavas/omawhats) use. The reference is [revision `64f7de68`](https://github.com/tulir/whatsmeow/tree/64f7de68a738bd9960b30bad8072fb460454f478).

It includes pairing, history sync, direct and group messages, media, reactions, edits and receipts. It does not cover the whole whatsmeow API: see the [features and limits of each module](rust/README.md).

## Install

As a library, from [crates.io](https://crates.io/crates/rustzap):

```sh
cargo add rustzap
```

As a program that any app can start, the **bridge**. It reads commands from `stdin` and writes events to `stdout`, one JSON object per line:

```sh
cargo install rustzap --features bridge
```

The [releases](https://github.com/leonavas/rustzap/releases) have the bridge for Linux on x86_64 and aarch64. A Rust app can also run it from the library, with `rustzap::bridge`. The [crate page](rust/CRATE.md) has examples of both.

## Benchmarks

The bridge binary is **71.1% smaller** in Rust. To inflate and decode a [simulated history of 6,000 messages in 60 chats](parity/cmd/gen/benchdata.go), rustzap took **9.72 ms** and whatsmeow **17.49 ms**.

| Local binary | Size |
|---|---:|
| Go bridge with whatsmeow | 19,980,448 bytes |
| rustzap, release build with the `bridge` feature | 5,765,000 bytes |

Sizes are of the executables at hand on 2026-12-31. rustzap has all three app profiles in one file. Build options and features of the two executables can differ.

### Time per operation

Medians of 15 rounds on an Intel Core i7-13700HX with Linux, on the performance cores. The last column is the Go time divided by the Rust time. These are local measurements of isolated steps: network latency and message delivery are not part of them.

| Operation | whatsmeow · Go | rustzap · Rust | Go / Rust |
|---|---:|---:|---:|
| Decrypt a 200-byte direct message | 29.207 µs | 3.238 µs | **9.02×** |
| Decrypt with a new key and encrypt the reply | 246.821 µs | 96.335 µs | 2.56× |
| Decrypt a group message | 64.110 µs | 47.149 µs | 1.36× |
| Validate and apply 1,000 app state changes | 16.128 ms | 2.577 ms | **6.26×** |
| Decode the history protobuf | 7.505 ms | 4.135 ms | 1.82× |
| Inflate and decode the history | 17.494 ms | 9.719 ms | 1.80× |
| Decrypt and verify 64 MiB of media | 143.5 ms | 98.9 ms | 1.45× |

<details>
<summary>Binary nodes, frames and SQLite sessions</summary>

| Operation | Go | Rust | Go / Rust |
|---|---:|---:|---:|
| Decode a small node | 1,430 ns | 561 ns | 2.55× |
| Encode a small node | 1,090 ns | 291 ns | 3.75× |
| Decode a 1 MiB node | 29.057 ms | 19.430 ms | 1.50× |
| Encode a 1 MiB node | 17.076 ms | 4.724 ms | 3.61× |
| Decrypt a small frame | 127 ns | 84 ns | 1.51× |
| Decrypt a 1 MiB frame | 200.886 µs | 129.797 µs | 1.55× |
| Load a session · Go with modernc | 8.993 µs | 1.722 µs | 5.22× |
| Load a session · Go with mattn | 6.403 µs | 1.722 µs | 3.72× |
| Store a session · Go with modernc | 10.209 µs | 2.415 µs | 4.23× |
| Store a session · Go with mattn | 6.477 µs | 2.415 µs | 2.68× |

The SQLite test goes through 1,000 sessions of 1 KiB on `tmpfs`. Both comparisons of an operation use the same Rust measurement, with `rusqlite`.

</details>

In the message tests, Go kept the sessions in memory, and Rust used an open transaction on `tmpfs`, with no `fsync` per message. In the media test, Rust used `media::open` and dropped the output, and Go decrypted in place. Other builds were running on the machine, and the Go baseline moved about 10% between runs.

More detail: [inputs and Go measurements](parity/README.md#baseline-measurements), [Rust results](rust/README.md#performance), and the measurements of [messages](rust/README.md#signal-and-message), [media](rust/README.md#media) and [app state](rust/README.md#appstate-and-info).

## Build from source

Run the commands in `rust/`, so that Cargo uses the SQLite options there. The first one builds the library, the second also builds the `rustzap` program.

```sh
cd rust
cargo build --release --locked
cargo build --release --locked --features bridge
```

See also the [bridge profiles](rust/README.md#bridge) and the [parity vectors](parity/README.md), which compare rustzap with the original.

## Security

Report a vulnerability [in private](https://github.com/leonavas/rustzap/security/advisories/new). [SECURITY.md](SECURITY.md) says what counts, what the session file holds, and how to check that a release binary came from this repository. To send a change, see [CONTRIBUTING.md](CONTRIBUTING.md); for what is new, the [changelog](CHANGELOG.md).

## License

rustzap is under the [MPL-2.0](LICENSE), the same license as [whatsmeow](https://github.com/tulir/whatsmeow/blob/64f7de68a738bd9960b30bad8072fb460454f478/LICENSE). The independent Signal, JSON and QR files listed in [NOTICE](rust/NOTICE) are also available under [MIT-0](rust/LICENSE-MIT-0), with no attribution required.

You can use rustzap in commercial and proprietary apps. When you distribute a binary, keep the notices, make the source of the MPL-covered files available with your changes to them, and tell the recipients how to get it. Independent files of your app can have another license. See [sections 3.1 to 3.4 of the MPL](https://www.mozilla.org/en-US/MPL/2.0/) and [Mozilla's FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/).

rustzap is an independent project, not affiliated with WhatsApp or Meta. Unofficial clients can break WhatsApp's terms and get an account blocked.
