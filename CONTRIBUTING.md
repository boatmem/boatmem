# Contributing to BoatMem / 舟忆

Thank you for your interest in BoatMem!

## Ways to Contribute

We welcome:
- **Bug reports and minimal synthetic reproductions** via GitHub Issues
- **Benchmark replication reports** (please include exact commit/tag, dataset split, model/Reader version, and command)
- **Feature proposals and protocol feedback**

## Code Contributions & License

BoatMem is licensed under **GNU AGPL-3.0-only** (see [LICENSE](LICENSE)).

- Please open an Issue to discuss before investing time in a large pull request.
- Any contribution intentionally submitted for inclusion in BoatMem will be licensed under **GNU AGPL-3.0-only** without additional terms.

## Local Verification Gates

For any proposed code change or local verification:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --workspace
```

## Maintainer Release Workflow

Tagging a release (`git tag v0.1.0 && git push --tags`) triggers [.github/workflows/release.yml](.github/workflows/release.yml) to build prebuilt binaries for macOS (`arm64`/`x86_64`), Linux (`x86_64`/`aarch64`), and Windows (`x86_64`), publish `SHA256SUMS.txt`, and generate a ready-to-publish Homebrew `boatmem.rb` formula.

## Privacy & Synthetic Fixture Rule

Use **synthetic test fixtures and demo evidence only**. Never submit private chat exports, restricted datasets, real user credentials, screenshots of private data, or real company records. Retain all required third-party license and attribution notices.

## Security

Report security vulnerabilities privately via the process in [SECURITY.md](SECURITY.md).
