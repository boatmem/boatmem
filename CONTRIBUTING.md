# Contributing to BoatMem / 舟忆

Thank you for your interest in BoatMem!

## Ways to Contribute

We welcome:
- **Bug reports and minimal synthetic reproductions** via GitHub Issues
- **Benchmark replication reports** (please include exact commit/tag, dataset split, model/Reader version, and command)
- **Feature proposals and protocol feedback**

## Code Contributions & Dual-Licensing Policy (CLA Required)

BoatMem is dual-licensed under **GNU AGPL-3.0-only** and a **Commercial License** (see [LICENSE](LICENSE) and [COMMERCIAL.md](COMMERCIAL.md)).

To preserve clean copyright ownership for dual licensing:
- **During `v0.1.0`**, the core repository is maintained by the project author and **unsolicited code PRs are not merged without a signed Contributor License Agreement (CLA)** granting dual-licensing rights.
- Please open an Issue to discuss before investing time in a large pull request.
- If a CLA process is enabled for your pull request, the maintainer will provide the CLA before merge.

## Local Verification Gates

For any proposed code change or local verification:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --workspace
```

## Privacy & Synthetic Fixture Rule

Use **synthetic test fixtures and demo evidence only**. Never submit private chat exports, restricted datasets, real user credentials, screenshots of private data, or real company records. Retain all required third-party license and attribution notices.

## Security

Report security vulnerabilities privately via the process in [SECURITY.md](SECURITY.md).
