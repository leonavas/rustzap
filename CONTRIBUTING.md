# Contributing

Security problems go through [SECURITY.md](SECURITY.md), not through issues.

- For a large change, open an issue first.
- One subject for each pull request, with small commits.
- The reference is whatsmeow at the revision in the [README](README.md). If the behavior is different on purpose, say why.
- Never use a real account, number, message or key in code, tests or issues. [Parity vectors](parity/README.md) are made from invented data.
- A new dependency needs a reason. `cargo deny` checks its license, its source and known vulnerabilities.
- `unsafe` is only for `src/bridge`.

Run this in `rust/`, as the CI does:

```sh
cargo test --release --lib --bins --locked --features bridge
cargo deny --all-features --locked check
```

The code is explained in the [crate's README](rust/README.md). Your contribution comes under the license of the files it changes: [MPL-2.0](LICENSE), and also MIT-0 for those listed in [NOTICE](rust/NOTICE).

## Release

1. Update the version in `rust/Cargo.toml` and `rust/Cargo.lock`, and [CHANGELOG.md](CHANGELOG.md).
2. Push the tag `v<version>`. The [workflow](.github/workflows/release.yml) builds, signs the provenance and makes the release. A tag is never moved: a mistake gets a new version.
3. `cargo publish --locked` in `rust/`, from the same commit.
