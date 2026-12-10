# RFC-0001: boatmem Core Protocol & Architecture (M0.1)

- **Status**: Accepted (M0.1 Baseline, cross-checked via heterogeneous blind review)
- **License**: GNU AGPL-3.0-only + Commercial Dual License (see [`LICENSE`](../LICENSE) and [`COMMERCIAL.md`](../COMMERCIAL.md); supersedes pre-release Apache-2.0 draft wording below)
- **Target Runtime**: Single Rust binary (`boatmem`) + embedded SQLite (canonical ACID ledger) + disposable rebuildable search projection + stdio MCP + embedded local static Web review UI

---

## 0. Purpose & Non-Negotiable Acceptance Target

`boatmem` is an **evidence-first, bitemporal, offline-verifiable local MCP memory and topic compiler** designed for AI/Coding Agent developers and personal digital twins.

### Canonical M0 Acceptance Benchmark (Trap Fixture)
Timezone fixed to `Asia/Shanghai`, business week `2026-11-30` (Mon) through `2026-12-04` (Fri). Business-day queries evaluate at local end-of-day unless an exact timestamp is passed.

- **`K1` (Mon)**: Ingest meeting minutes proposing initial shipment of `500 units` (`proposal`).
- **`K2` (Tue)**: Ingest customer approval email authorizing `300 units` (`decision(approve)`).
- **`K3` (Thu)**: Ingest warehouse receipt showing `200 units` actually delivered (`execution`, unique `occurrence_key`).
- **`K4` (Fri)**: Ingest late-arriving pause notice effective **Wed `09:00:00.000000+08:00`** (`decision(pause)`).
- **`K5` (Fri)**: Re-import Monday's raw minutes and delete/rebuild all derived search indices.

**Mandatory simultaneous truths (both offline-reproducible from the single Friday ledger)**:
1. `as_of(Thu, K3)` (what was known on Thursday): proposed `500`, approved `300`, status `active`, evidenced execution `200`, **no** pause discrepancy.
2. `as_of(Thu, K4)` (what is known on Friday): proposed `500`, original approved `300`, status `paused`, evidenced execution `200`, discrepancy **`execution_during_pause`** citing both the pause notice anchor and warehouse receipt anchor.
3. Exact microsecond boundary: `as_of(Wed 08:59:59.999999+08:00, K4)` -> `active`; `as_of(Wed 09:00:00.000000+08:00, K4)` -> `paused`.
4. Re-importing Monday's minutes (`K5`) and deleting/rebuilding all search indices leaves every answer above byte-identical and never promotes `500` to an active decision.
5. No silent arithmetic inference: `300 - 200 = 100` must never be emitted as an authorized remaining shipment while paused or without explicit authorization. "No execution evidence" is distinct from "evidenced 0 delivered".

---

## 1. Single ACID Source of Truth (SQLite Ledger)

- Every database has an immutable `store_id` (UUID v4 / ULID generated at `init`).
- All connections enforce `PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;`.
- All canonical writes execute inside a single `BEGIN IMMEDIATE` transaction that acquires the write lock, validates preconditions/foreign keys/anchors, allocates `tx_seq`, writes authoritative rows + idempotency receipt, computes the transaction hash chain (`tx_root`), and commits atomically.

### 1.1 Core Tables & Commit Invariants

| Table | Primary Key & Required Columns | Enforced Invariants |
|---|---|---|
| `store_meta` | `singleton CHECK(singleton=1), store_id, schema_version, created_utc_us` | Immutable `store_id` & schema version. |
| `transactions` | `tx_seq PK, wall_utc_us, recorded_utc_us, prev_root, tx_root` | `tx_seq` starts at `1`, strictly contiguous (`prev + 1`). `recorded_utc_us = max(wall_utc_us, prev.recorded_utc_us)` (immune to wall-clock rollback). `tx_root = SHA256(prev_root || canonical_rows_in_tx)`. |
| `sources` | `source_id PK, namespace, upstream_object_id, created_seq FK` | `UNIQUE(namespace, upstream_object_id)`. Paths/titles/content hashes never substitute for source identity. |
| `blobs` | `sha256 PK, byte_len, bytes BLOB, created_seq FK` | `SHA256(bytes) == sha256` and `len(bytes) == byte_len`. Identical bytes share storage without merging source identities. |
| `source_revisions` | `revision_id PK, source_id FK, upstream_version, blob_sha256 FK, media_type, parent_revision_id?, created_seq FK` | Append-only, immutable. If `upstream_version` is present and matches an existing revision with different `blob_sha256`, reject into quarantine (`REVISION_CONFLICT`). If `upstream_version` is null, idempotent on `(source_id, blob_sha256)`. |
| `anchors` | `anchor_id PK, revision_id FK, start_byte, end_byte, quote_sha256, created_seq FK` | M0.1 authoritative text must be valid UTF-8. Coordinates are 0-based half-open raw byte offsets `[start_byte, end_byte)` with `0 <= start_byte < end_byte <= byte_len`, both on UTF-8 scalar boundaries. `quote_sha256 = SHA256(bytes[start_byte..end_byte])`. Zero CRLF/BOM/Unicode normalization before slicing. |
| `decisions` | `decision_key PK, title, topic_key, created_seq FK` | Stable business matter identity. |
| `claims` | `claim_id PK, decision_key FK, generation, facet, subject_key, created_seq FK` | Separates matter (`decision_key`), open-to-close lifecycle (`generation >= 1`), and concrete proposition (`claim_id`). Proposal, approval, and execution each hold distinct `claim_id`s. |
| `events` | `event_id PK, tx_seq FK, ordinal, kind, decision_key FK, generation, claim_id?, effective_utc_us, payload_json` | `UNIQUE(tx_seq, ordinal)`. Append-only. `kind IN ('proposal','decision','execution','conflict','ruling','retraction')`. Closed typed payloads per kind; quantities use integer values + explicit unit strings. Never reference future `tx_seq`. |
| `event_evidence` | `(event_id, anchor_id, role) PK, tx_seq FK` | Links events to verified anchors (`role` e.g. `primary`, `supporting`, `counter`). |
| `event_links` | `(event_id, relation, target_id) PK, tx_seq FK` | Typed causal links (`supersedes`, `resolves`, `reopens`, `amends`, `controls`). Validated identically by writer and offline verifier. |
| `ingest_receipts` | `(producer_namespace, idempotency_key) PK, request_sha256, result_json, tx_seq FK` | Same key + same canonical request returns original result without advancing `tx_seq`. Same key + different `request_sha256` fails with `IDEMPOTENCY_MISMATCH`. |
| `candidates` | `candidate_id PK, producer_namespace, idempotency_key, target_decision_key?, payload_json, payload_sha256, status, created_seq FK` | Staging queue for LLM/agent proposals (`pending`, `approved`, `rejected`). Never enters canonical state or compiled dossiers directly. |
| `reviews` | `review_id PK, candidate_id FK, reviewer, action, reviewed_payload_sha256, expected_target_head?, note, resulting_tx_seq?, created_seq FK` | Human approval submits `(candidate_id, payload_sha256, expected_target_head)`; server re-verifies anchors, target head, and writes authoritative event in the same transaction. |
| `coverage_records` | `coverage_id PK, topic_key, source_scope, expected_from_utc_us, expected_to_utc_us, covered_through_utc_us?, status, receipt_json, tx_seq FK` | Explicit ingestion coverage accounting so compiled dossiers report `coverage_gaps[]` truthfully. |

### 1.2 Anchor Counter-Example Mandate
For raw bytes `"A中🙂\r\nB"`:
- Valid byte span for `"中🙂"` is `[1, 8)`.
- Character-index span `[1, 3)`, CRLF-to-LF pre-normalization, BOM stripping, or Unicode NFC/NFD normalization before slicing **must fail verification**.
- Line/column numbers are display-only metadata, never authoritative coordinates.
- New revisions never inherit old anchors; binary blobs without a declared derivative text chain are rejected for text byte anchors.

---

## 2. Strict Bitemporal State Machine (`as_of(D, K)`)

`as_of(decision_key, valid_at_utc_us = D, known_seq = K)` is a **pure function** over canonical transactions with `tx_seq <= K` (never partial transactions).

- **`known_at` resolution**: Maps `recorded_utc_us <= known_at` to the maximum committed `tx_seq = K`, returning `(store_id, K, tx_root)`. Callers needing exact disambiguation between multiple commits with identical `recorded_utc_us` pass `known_seq` directly.
- **Event Semantics**:
  1. `proposal`: Adds sourced proposal; never alters approved quantity or execution permission.
  2. `decision`: Typed action `approve | amend | pause | resume | reopen`. `amend / pause / resume` explicitly link prior decision/generation. Approved quantity and authorization status (`none | active | paused | closed | contested | unsupported | indeterminate`) are tracked in separate columns.
  3. `execution`: Deduplicated by `occurrence_key` (multiple receipts for the same physical delivery count once; unknown occurrence identity remains unmerged, never silently summed).
  4. `conflict`: Explicit registered incompatibility; rule-derived discrepancies (e.g. `execution_during_pause`) are computed deterministically at read/compile time without mutating the ledger.
  5. `ruling`: Records human adjudication over listed conflicts/candidates with reviewer, rationale, and scope; changing actual authorization requires an accompanying `decision` event in the same transaction.
  6. `retraction`: Emits a typed tombstone (see §3); never deletes historical rows.
- **Contested state**: Two independent mutually exclusive decisions effective at the same `D` without an explicit `supersedes` or `ruling` produce `contested` with both evidence sets — never resolved by `tx_seq` or ID tie-breaking.

---

## 3. Retraction, Anti-Resurrection & Legal Reopen

A `retraction` event carries `(target_kind, target_id, effective_utc_us, reason, authority, evidence)` and obeys both `D` and `K`.

| `target_kind` | Effect |
|---|---|
| `evidence_edge` | Invalidates one `(event_id, anchor_id)` support link for `D >= effective_utc_us`. If support count drops `2 -> 1`, event remains supported; if `1 -> 0`, decision becomes `unsupported` (or if it was the sole support for a `pause`, authorization becomes `indeterminate` — never silently reviving prior `approve`). |
| `source_revision` | Invalidates all evidence edges sourced from `revision_id` for `D >= effective_utc_us`. |
| `decision_generation` | Closes `(decision_key, generation)` for `D >= effective_utc_us`. Re-importing old sources or rephrased proposals cannot reopen a closed generation. |

- **No tombstone retraction in M0.1**: Retracting a `retraction` is forbidden. Re-establishing evidence requires a new reviewed evidence link; reopening a closed decision requires an explicit `decision(reopen)` referencing the closing retraction event, atomically allocating `generation + 1` with fresh terms. Concurrent reopens referencing the same prior generation fail with `STALE_PRECONDITION`.

---

## 4. Deterministic Topic Compiler & Offline `boatmem verify`

### 4.1 Compilation Inputs & Rules
Complete deterministic input tuple:
`(store_id, snapshot_seq, snapshot_root, valid_at_utc_us, topic_spec_hash, ruleset_version, ruleset_hash, renderer_version, coverage_policy_hash)`.

- Topic membership is determined strictly by canonical `topic_key` / explicit links in the read-only snapshot — **never** by FTS top-K or vector nearest neighbors.
- Structured JSON manifest is built first (canonical JCS-sorted keys, stable ordering, large integer IDs/microseconds serialized consistently), then rendered to deterministic UTF-8 LF Markdown ending with `\n`.
- No local absolute paths, wall-clock generation timestamps, locale settings, or search scores may appear in the manifest or Markdown.
- `coverage_gaps[]` must be emitted explicitly (`coverage_unknown` when no coverage contract exists; empty search never proves absence).

### 4.2 Portable Full-Prefix Bundle & Offline Verification
A verifiable bundle contains:
- Full logical canonical prefix through `snapshot_seq` (JSONL / structured records)
- Referenced raw `blobs`
- `topic_spec.json`, `coverage_policy.json`, `manifest.json`, `dossier.md`
- Outer `bundle_receipt.json` holding `manifest_sha256`, `dossier_sha256`, `store_id`, `snapshot_seq`, `snapshot_root` (avoiding self-referential hashes).

`boatmem verify <bundle> [--checkpoint <store_id:seq:root>]` runs **completely offline, with empty DB, zero indices, and zero LLMs**:
1. Validate structure, required files, reject duplicate JSON keys, missing blobs, or unsupported `ruleset_version`.
2. Replay `transactions` from genesis (`tx_seq = 1`), recompute every `tx_root`, verify foreign keys, causality, idempotency, generation uniqueness, and tombstone targets.
3. Recompute every blob length + SHA-256 and every anchor UTF-8 boundary + `quote_sha256`.
4. Re-run topic selection, `as_of(D, K)` reduction, execution dedup, and `coverage_gaps[]` calculation.
5. Re-render `manifest.json` and `dossier.md` and compare byte-for-byte.
6. Emit **two independent verdicts**:
   - `replay`: `pass | fail` (self-consistency of bundle bytes, ledger chain, anchors, and outputs)
   - `checkpoint`: `matched | unanchored | mismatch` (whether `(store_id, snapshot_seq, snapshot_root)` matches an externally supplied trusted checkpoint — defeating history truncation).

---

## 5. Disposable Rebuildable Search Projection (FTS5 Trigram + CJK Short-Token Fallback)

- Stored in a **separate disposable SQLite file** (e.g. `search_index.db`) with header metadata `(store_id, index_schema, tokenizer_fingerprint, built_through_seq, prefix_root)`.
- Uses embedded SQLite FTS5 `trigram` tokenizer (`case_sensitive=1` with deterministic ASCII-only case folding on indexed & query text).
- **Short query invariant (`< 3` Unicode scalar values, e.g. `"暂停"`, `"AI"`, `"件"`)**: SQLite FTS5 trigram cannot match `< 3` characters; queries with `< 3` scalar values automatically execute exact substring matching over the authorized canonical snapshot with an explicit scan budget (returning `QUERY_BUDGET_EXCEEDED` if exceeded).
- **Mandatory Canonical Re-Verification**: Search projections return candidate IDs only. Before returning results to any caller, `boatmem` pins `(D, K)` on the canonical DB, checks `store_id + prefix_root`, drops `created_seq > K`, re-verifies scope/visibility/evidence/tombstones, generates excerpts from verified blobs, and refills pagination after filtering.
- **Atomic Rebuild**: `boatmem index rebuild` builds into a sibling temporary file, commits `built_through_seq` + `prefix_root` in the same projection transaction, verifies checksums, and atomically renames into place. `compile` and `verify` never open the search projection.

---

## 6. stdio MCP Contract, Local Web Review UI & Workspace Boundaries

### 6.1 stdio MCP Server (5 Tools, Strict Read + Candidate Boundary)
Every read response returns `{store_id, valid_at_utc_us, known_seq, snapshot_root}`.

| Tool | Allowed Agent Action | Hard Guard |
|---|---|---|
| `search` | Literal search over authorized scope (`current` or `historical_evidence` mode) | Canonical re-verification at `(D, K)`; no stale/deleted leaks in `current` mode |
| `get_evidence` | Bounded excerpt lookup by `anchor_id` or `revision_id` | Rejects arbitrary filesystem paths; returns hashes & retraction status |
| `get_state` | Replay `as_of(decision_key, valid_at, known_seq/known_at)` | Structured columns: proposals, approval, status, executions, discrepancies, anchors |
| `compile_topic` | Compile topic dossier & structured claims/gaps within scope | Does not export raw private bundles without explicit local CLI command |
| `submit_candidate` | Submit idempotent source/event/link candidate | Enters `candidates` queue only; **never mutates canonical state** |

MCP **never** exposes `approve`, raw SQL, arbitrary path reads/writes, or shell commands. Human approvals occur via local CLI (`boatmem review approve`) or local static Web UI (`boatmem serve-web`, bound to `127.0.0.1`), enforcing CAS on `(candidate_id, payload_sha256, expected_target_head)`.

*(Security note: MCP boundary alone does not prevent a local agent that holds OS shell & write access to the SQLite file from invoking local CLI directly; stronger separation requires OS user isolation or user-present signing in future commercial/hardened tiers.)*

### 6.2 Cargo Workspace Layout & Open-Core Extension Boundary

| Crate | Responsibility & Dependency Rule |
|---|---|
| `boatmem-protocol` | Versioned types, canonical JSON (JCS-compatible), SHA-256, UTF-8 anchor rules, pure `as_of(D, K)` reducer, open-core extension traits (`SourceAdapter`, `CandidateRetriever`, `CheckpointAttestor`). Zero SQLite/MCP/HTTP deps. |
| `boatmem-store` | Canonical SQLite ledger, migrations, `BEGIN IMMEDIATE` writer, Merkle tx chain, idempotency, candidate/review CAS, read-only snapshot API. Depends on `boatmem-protocol`. |
| `boatmem-compile` | Deterministic topic compiler, Markdown renderer, portable bundle export, offline `verify`. Depends on `boatmem-protocol` + snapshot traits (zero search dependency). |
| `boatmem-search` | Separate disposable FTS5 trigram index, atomic rebuild, `< 3` char fallback, canonical post-filter verification. |
| `boatmem-mcp` | JSON-RPC 2.0 stdio MCP server exposing the 5 tools over read-only + candidate submission services. |
| `boatmem` | Single CLI binary (`init`, `demo-trap`, `import`, `state`, `search`, `review`, `compile`, `export`, `verify`, `index rebuild`, `serve --stdio`, `serve-web`) with embedded static HTML review page. |

**Open-Core Guarantee**: Removing all commercial extensions, disconnecting the network, and deleting all search indices must still allow the Apache-2.0 `boatmem` binary to replay, compile, and pass `boatmem verify` on every exported bundle.
