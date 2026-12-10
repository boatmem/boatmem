# BoatMem Documentation & Codebase Guide

Welcome to `boatmem`. If you are reading the source code or integrating `boatmem` for the first time, start with the root [README.md](../README.md) and the two maps below.

## Versioning Model

BoatMem separates **product release versions** from **on-disk storage schema versions** so users and contributors never have to guess what a version number refers to:

| Axis | Current Value | Source of Truth | Meaning |
| --- | --- | --- | --- |
| **Product / Crate Release (SemVer)** | `0.1.0` | Root [`Cargo.toml`](../Cargo.toml) (`workspace.package.version`) | Drives all 6 workspace crates, `boatmem --version`, MCP `serverInfo.version`, and GitHub Releases (`v0.1.0`, `v0.1.1`, `v0.2.0`, …). |
| **Canonical Ledger Format** | `Ledger Schema v5` | `crates/boatmem-store` (`schema_v5.sql`) | On-disk SQLite format for immutable `ledger.db`. New stores use Ledger Schema v5; historical Ledger Schemas v1–v4 remain readable and offline-verifiable without mutation (see [COMPATIBILITY.md](COMPATIBILITY.md)). |
| **Search Index Projection** | `Index Schema v5` | `crates/boatmem-search` | Disposable FTS5 + vector projection (`search.db`), rebuilt atomically from `ledger.db` on schema mismatch. |
| **Cognitive Sidecar** | `Cortex Schema v2` | `crates/boatmem-store` / `crates/boatmem-search` | Optional disposable right-brain projection (`cortex.db`) for event trees and high-scent pointers; never mutates `ledger.db`. |

Local `FirstSentence` compilation replays deterministically. Offline verification of an HTTP-compiled tree uses the stored model choices. Rebuilding it from scratch calls the model again.

> **Note on RFC filenames**: Early design documents in `docs/RFC-*.md` carry milestone tags (`m1`–`m4`, `p2`–`p3`, `v2`–`v3`) from pre-release development. Those are **internal design milestones**, not product release versions. Everything in `RFC-0001` through `RFC-0009` ships inside the `v0.1.0` release series.

## Workspace Layout (6 Crates)

| Crate | Path | Responsibility |
| --- | --- | --- |
| `boatmem-protocol` | [`crates/boatmem-protocol`](../crates/boatmem-protocol) | Canonical types, bitemporal state replay, epistemic authority rules, checkpoint roots, and offline bundle verification. |
| `boatmem-store` | [`crates/boatmem-store`](../crates/boatmem-store) | SQLite ACID canonical ledger (`ledger.db`), erasable ChaCha20-Poly1305 payloads, hard-forget receipts, turn-level occurrences, and `cortex.db` storage. |
| `boatmem-search` | [`crates/boatmem-search`](../crates/boatmem-search) | Disposable `search.db` projection (BM25/FTS5, hybrid embeddings, local rerank), IDF-damped Local PPR graph expansion, and `compile_evidence_packet`. |
| `boatmem-compile` | [`crates/boatmem-compile`](../crates/boatmem-compile) | Deterministic topic dossier compilation and verifiable export bundles. |
| `boatmem-mcp` | [`crates/boatmem-mcp`](../crates/boatmem-mcp) | Stdio MCP server with capability-isolated profiles (`--profile legacy`, `--profile agent`, `--profile reflection-worker`). |
| `boatmem` | [`crates/boatmem`](../crates/boatmem) | Single binary CLI (`init`, `import`, `search`, `compile-evidence`, `read-window`, `list-sessions`, `cortex`, `forget`, `verify`, `serve`, `serve-web`) and embedded local Web workbench. |

## Guides & Design Archive

- [COMPATIBILITY.md](COMPATIBILITY.md) — Ledger Schema v1–v5 compatibility, projection rebuild rules, MCP profile contracts, and hard-forget boundaries.
- **Design RFCs (chronological archive — all implemented in `v0.1.0`)**:
  - [RFC-0001](RFC-0001-core-protocol.md) — Core bitemporal ledger protocol, anchors, and deterministic compiler.
  - [RFC-0002](RFC-0002-m1-protocol-and-search.md) — Qualitative terms, epistemic tiers, and ingestion ergonomics.
  - [RFC-0003](RFC-0003-m2-hybrid-vector-and-web.md) — Disposable hybrid vector+lexical RRF, aliases, and Web review UI.
  - [RFC-0004](RFC-0004-m3-record-search-and-scoped-export.md) — Record-level verifiable retrieval and topic-scoped export bundles.
  - [RFC-0005](RFC-0005-m4-entity-timelines-and-review-loop.md) — Cross-topic entity timelines and CAS review preview/approval loop.
  - [RFC-0006](RFC-0006-v2-memory-os-and-p1-hotpath.md) — Ledger Schema v5 contract, erasable payloads, and hard-forget hotpath.
  - [RFC-0007](RFC-0007-p2-working-memory-mcp-and-web-workbench.md) — Working memory core, layered Agent MCP, and read-only Web workbench.
  - [RFC-0008](RFC-0008-p3-observations-skills-and-memoir.md) — Isolated observations, case-to-skill evolution, and episodic memoir views.
  - [RFC-0009](RFC-0009-v3-closed-loop-primitives-and-cortex.md) — Native closed-loop primitives (`read_window`, `list_sessions`, `compile_evidence_packet`), IDF-damped Local PPR, and disposable `cortex.db`.
