# Compatibility & Storage Format Contracts

This document tracks on-disk format compatibility and wire contracts for `boatmem`. For day-to-day usage of the current `v0.1.0` release, see the root [README.md](../README.md).

## Canonical Ledger Formats (`Ledger Schema v1–v5`)

- **Current default**: `boatmem init` creates a **`Ledger Schema v5`** SQLite database (`ledger.db`).
- **Read & offline verify compatibility**:
  - Historical `Ledger Schema v1` through `v4` stores remain readable, searchable, and offline-verifiable (`boatmem verify`) without mutating the ledger.
  - `Ledger Schema v1` and `v2` stores retain their original transaction roots, revision-local search, and full-prefix export verification.
  - Topic-scoped seals (`seal-topic` / `export --scope topic`) require `Ledger Schema v3` or newer.
  - Explicit `epistemic_level` fields on staged proposals and `occurrence_anchors` require `Ledger Schema v4` or newer.
  - Erasable ChaCha20-Poly1305 payloads, hard-forget receipts, and `verify-db` chain audits require `Ledger Schema v5`.

## Disposable Projections (`search.db` and `cortex.db`)

Both `search.db` (`Index Schema v5`) and `cortex.db` (`Cortex Schema v2`) are **strictly disposable**:

- `boatmem cortex sync` with the built-in `FirstSentence` summarizer reproduces the same root from the same ledger snapshot and policy. With an HTTP summarizer, a fresh build requests new model output and its root can change. Offline `cortex verify` reuses the recorded external titles and cues and recomputes their coordinates, lineage and hashes against the ledger.
- `--allow-local-erasable` includes active erasable turns for local compilation only. HTTP compilation excludes these turns even when their namespace appears in the allowlist.
- `boatmem index sync` updates compatible projections incrementally from the ledger outbox, exits early when already at the ledger watermark, and atomically recreates an incompatible projection (use `--full` to force a rebuild).
- `cortex.db` enforces a fail-closed hard-forget barrier against `ledger.db`'s `forget_watermark`: if a mismatch or lock occurs, reads bypass affected derived rows and fall back to verbatim canonical evidence.

## Workbench Overlay Files (`--overlay-dir`)

- Each optional JSON overlay file declares `schema_version: 1` and a `generated_at` timestamp.
- Unknown, missing, malformed, oversized (>32 MiB), or incompatible files are ignored independently without blocking workbench reads.
- Historical queries (`valid_at` or `known_seq` behind head) omit overlays (`overlay_status: "omitted_historical_snapshot"`).

## MCP Profiles (`boatmem serve --stdio`)

| Profile | Surface | Notes |
| --- | --- | --- |
| `--profile legacy` (default) | 5 staging-only tools | Backward-compatible minimal contract; does not attach `cortex.db`. |
| `--profile agent` | 10 read + closed-loop tools | Includes `compile_evidence_packet`, `read_window`, `list_sessions`, and optional `cortex_tree` when `--cortex` is supplied. |
| `--profile reflection-worker` | Capability-isolated reflection tools | Scoped strictly to isolated B-tier observations/reflections; never promotes facts directly into canonical decisions. |
