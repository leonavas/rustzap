# Security

## Report a problem

Use [private vulnerability reporting](https://github.com/leonavas/rustzap/security/advisories/new). Do not open a public issue, and do not send a real `session.db`, QR code, phone number or message: an invented account is enough.

Say what an attacker needs, what they get, and the version. One person maintains rustzap, so there is no fixed time for an answer. The fix comes out in a new version, with an advisory on GitHub that credits you if you want.

Only the latest version on [crates.io](https://crates.io/crates/rustzap) gets fixes.

## What counts

- Anything the WhatsApp server, another WhatsApp user, a media host or a page in a link preview can do beyond the protocol: run code, read or write files, crash the process, forge or read messages, reach internal addresses.
- Mistakes in Noise, Signal, media or app state cryptography, also when whatsmeow has the same one. In that case, tell [whatsmeow](https://github.com/tulir/whatsmeow) too.
- Keys, message content or phone numbers in the log.
- Another user of the same computer who gets to the session or the files.
- The release workflow and the published files.

These do not count: a program that already runs as the same user, an account blocked by WhatsApp, and the keys in `parity/` and `rust/examples/`, which are invented for tests.

## What to know before you use it

- rustzap has had no independent security audit.
- `session.db` has the keys of the account, **not encrypted**. The bridge also keeps messages and media that way. Files are created for your user only (0600); use disk encryption for more.
- After a migration from a Go bridge, `before-rustzap/` keeps a copy of the keys and the history, also after a logout. Delete it when you no longer need it.
- A QR or pairing code gives access to the account while it is valid. Do not log it.
- The library has no `unsafe` code of its own: without the `bridge` feature, the compiler forbids it. The bridge uses it for system calls. SQLite and parts of `ring` are C and assembly.
- The bridge starts `ffmpeg`, `ffprobe`, `magick` and `mpv` from your system, on files that other people sent. Keep them up to date.

## Check a download

Releases after v0.2.0 have a signed [build provenance](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations). It proves that this repository's workflow made the file:

```sh
sha256sum -c rustzap-x86_64.sha256
gh attestation verify rustzap-x86_64 --repo leonavas/rustzap
```

The `.sha256` alone only shows that the download is complete.
