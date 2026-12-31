# Changelog

Versions follow [Semantic Versioning](https://semver.org/). Before 1.0, a change of the second number can break the API.

## Unreleased

- The bridge tells why WhatsApp refuses a connection: the state `refused`, with `banned`, `outdated` or `clock`. An app that treats an unknown state as "connecting" has to handle it before it updates.
- With an outdated client or a temporary ban, pairing no longer connects again every 500 ms.
- `Client::refusal()` gives the reason in the library.
- Releases have a signed build provenance and `rustzap-licenses.txt`, with the notices of all dependencies.
- Without the `bridge` feature, the compiler forbids `unsafe` code in the library.

## 0.2.0 - 2026-12-31

- The bridge is part of the library: `rustzap::bridge`, with the `bridge` feature.

## 0.1.1 - 2026-12-31

- First version on crates.io.

## 0.1.0 - 2026-12-31

- First release, with the bridge for Linux on x86_64 and aarch64.
