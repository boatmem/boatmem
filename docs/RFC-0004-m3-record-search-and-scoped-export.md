# RFC-0004: M3 — Record-Level Verifiable Retrieval, Compact Search Index v4, Natural-Language Queries, & Topic-Scoped Export

- **Status**: Accepted (Implementation Target for M3; archival note: `v0.1.0` shipped under GNU AGPL-3.0-only + Commercial Dual License, superseding the pre-release Apache-2.0 SHA-256 note in §1/§8 below)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-compile`, `boatmem-mcp`, `boatmem` CLI & Web
- **Compatibility**: Preserves v1 and v2 ledger read/replay/verify and full-prefix bundle verification unchanged.

## 1. Motivation & Design Goals

M0–M2 proved an offline-verifiable, bitemporal SQLite ledger with hybrid search. Real-world corpus testing at ~15 MiB across multi-topic daily logs exposed five structural limits that M3 solves:

1. **Document-level retrieval breaks precision and causes cross-record false co-occurrence**: Searching across multi-megabyte log revisions allows Term A on line 10 and Term B on line 5,000 to report `100%` term coverage with an excerpt showing only one term.
2. **Cross-topic duplication swamps top-k rankings**: Identical upstream records appearing in 6 topic files consume 6 result slots unless deduplicated by stable `record_id` while retaining all visible topic memberships.
3. **Whitespace-only tokenization fails natural-language CJK queries**: Asking `"What was the minimum order quantity?"` or natural Chinese sentences without manual keyword splitting returns zero hits.
4. **Search index bloat & full-blob snapshot RAM**: Storing 64-byte hex `revision_id` strings in a B-tree `bigrams` table plus full text inside FTS5 caused `search.db` to grow to ~8.6× raw text before vectors, and `Store::snapshot()` eagerly loads all blobs up to `K` into memory.
5. **Open-source release blockers**:
   - `LICENSE` must match the verbatim official Apache License 2.0 text (`SHA-256: c6596eb7be8581c18be736c846fb9173b69eccf6ef94c5135893ec56bd92ba08`).
   - `boatmem-compile::export()` currently copies every blob at `seq <= K`, which leaks unrelated topics when exporting one topic from a multi-topic store.

## 2. Core Data Model & Schema Evolution (`schema_version = 3`)

### 2.1 Backward Compatibility
- `boatmem-protocol` freezes v1 (`schema_version = 1`) and v2 (`schema_version = 2`) canonical serialization, transaction hashing, replay, and full-prefix bundle verification.
- In-place mutation of `store_meta.schema_version` on existing v1/v2 stores is **forbidden** because `StoreMeta` is hashed into transaction roots.
- `boatmem init` creates `schema_version = 3` stores by default.
- v1 and v2 stores remain readable, searchable (including record-level deterministic fallback unitizing in `search.db`), and verifiable with their original checkpoints.
- Writing v3-only row types (`RecordOccurrence`, `ScopeSeal`) to a v1/v2 store fails explicitly with an actionable schema-version error.

### 2.2 Authoritative Record Occurrences (`Row::RecordOccurrence`)

Ledger rows record only source-declared, replay-critical identity and span facts—never volatile tokenizer rules or inferred similarity scores:

```rust
pub struct RecordOccurrence {
    pub occurrence_id: String,         // unique ID (e.g., deterministic hash of revision_id + span + record_id)
    pub record_id: String,             // stable logical identity shared across cross-topic copies
    pub revision_id: String,           // must exist at or before this tx
    pub start_byte: usize,             // valid UTF-8 char boundary in revision blob
    pub end_byte: usize,               // start_byte < end_byte <= blob.len(), valid UTF-8 char boundary
    pub quote_sha256: String,          // sha256(&blob[start_byte..end_byte]), verified on write & replay
    pub source_kind: String,           // e.g. "raw_record" | "published_fact" | "curated_section"
    pub topics: Vec<String>,           // declared topic tags for this occurrence (sorted, deduplicated)
    pub observed_utc_us: Option<i64>,  // optional observed timestamp
    pub speaker: Option<String>,       // optional source-reported speaker label (informational only)
    pub stance: Option<String>,        // optional source-reported stance tag (informational only)
}
```

**Security invariants**:
- On write and replay, `boatmem-protocol` verifies that `revision_id` exists, `start_byte < end_byte <= blob.len()`, both offsets are UTF-8 char boundaries, and `sha256(&blob[start_byte..end_byte]) == quote_sha256`.
- `speaker` and `stance` are strictly informational metadata. They **never** automatically promote `epistemic_level` or alter `Decision` / `Claim` / `Ruling` authorization states.
- Retracting a `revision_id` or an anchor/span overlapping `[start_byte, end_byte)` hides that occurrence in `Mode::Current` (and marks it retracted in `Mode::HistoricalEvidence`).
- **Fallback for revisions without explicit `RecordOccurrence` rows** (including all v1/v2 stores and plain `import-dir` Markdown): `boatmem-search` deterministically splits text into `revision_local` units (headings/paragraphs/list items with exact UTF-8 byte spans) inside `search.db`, versioned by `unitizer_fingerprint`. Two files with identical text but no shared ledger `record_id` keep distinct `revision_local` IDs so unrelated sources are never falsely merged.

### 2.3 CLI Ingestion (`import-records`)
- `boatmem import-records --db <ledger.db> --file <occurrences.json>` atomically validates and appends new `RecordOccurrence` rows (idempotently skipping exact identical `occurrence_id` already present; failing cleanly on conflicting payload for the same `occurrence_id`).

## 3. Compact Search Projection (`INDEX_SCHEMA = 4`) & Lightweight Snapshot Read

### 3.1 Compact Integer Contentless Projection
`search.db` remains 100% disposable and deterministically rebuildable from `ledger.db`. `INDEX_SCHEMA = 4` eliminates both the 73 MiB hex `bigrams` B-tree and the 15 MiB FTS5 `documents_content` text duplicate:

- `metadata`: adds `unitizer_fingerprint` and `analyzer_fingerprint` alongside `store_id`, `index_schema = 4`, `tokenizer_fingerprint`, `built_through_seq`, `prefix_root`, `rows_sha256`.
- `units`: `doc_id INTEGER PRIMARY KEY`, `record_id TEXT NOT NULL`, `quote_sha256 TEXT NOT NULL`, `source_kind TEXT NOT NULL`, `canonical_revision_id TEXT NOT NULL`, `canonical_start_byte INTEGER NOT NULL`, `canonical_end_byte INTEGER NOT NULL`, `speaker TEXT`, `stance TEXT`, `observed_utc_us INTEGER`.
  - Multiple occurrences sharing the same `(record_id, quote_sha256)` share **one** `doc_id` in the inverted index!
- `occurrences`: `occurrence_id TEXT PRIMARY KEY`, `doc_id INTEGER NOT NULL`, `revision_id TEXT NOT NULL`, `start_byte INTEGER NOT NULL`, `end_byte INTEGER NOT NULL`, `seq INTEGER NOT NULL`, `topics_json TEXT NOT NULL`.
- `unit_terms`: a single **contentless, positionless FTS5** virtual table:
  `CREATE VIRTUAL TABLE unit_terms USING fts5(terms, content='', detail=none, columnsize=0, tokenize='ascii');`
  - Every `doc_id` is indexed once by emitting deterministic, ASCII-safe pre-encoded tokens:
    - CJK 2-character overlapping bigrams (prefix `c2_<hex>` or raw UTF-8 safe token) — guaranteeing **zero false negatives** for any CJK substring of length >= 2 via bigram AND.
    - ASCII lowercase tokens & grouped-digit-folded tokens (`1,120` -> `1120`) plus ASCII 3-character trigrams (prefix `a3_`) — guaranteeing **zero false negatives** for any ASCII/numeric substring of length >= 3 (including inside IDs/SKUs).
    - ASCII 2-character tokens for exact 2-char alphanumeric terms (prefix `a2_`).
  - FTS5 compresses integer `doc_id` posting lists with delta+varint encoding, targeting **<= 3× raw corpus size** (typically ~1×–2×) for pure lexical `search.db`—a >75% reduction from M2's 8.64×.
  - Exact matching, phrase verification, excerpt extraction, and `(D, K)` retraction checks always verify against canonical blob bytes in `ledger.db`.
  - Single-character queries fall back to bounded canonical scan (returning `QUERY_BUDGET_EXCEEDED` if exceeded; never silently returning zero hits).

### 3.2 Lightweight On-Demand Snapshot Reader (`with_search_snapshot`)
- `boatmem-store` retains full `Store::snapshot()` for full-ledger compilation and audit replay.
- Adds `with_search_snapshot(valid_at, known, |reader| ...)` inside a single SQLite read transaction that fixes `(store_id, known_seq, snapshot_root)` and visibility/occurrence metadata, while reading blob bytes lazily on demand through a bounded LRU cache (verifying `sha256(blob) == expected_sha256` once per cached blob).
- `boatmem-search::rebuild` streams revisions one at a time instead of materializing every blob in memory simultaneously.

## 4. Natural-Language Query Analysis & Record-Level Scoring

### 4.1 Query Modes (`query_mode = natural | terms | literal`)
- `literal` (or `exact_phrase = true`): preserves exact substring semantics.
- `terms`: preserves M1/M2 whitespace-separated concept groups.
- `natural` (default for record search; explicit flag `--query-mode` in CLI, `query_mode` in MCP/Web):
  1. Preserves quoted phrases, numbers/decimals/percentages/grouped digits, units, ASCII/batch identifiers, and substantive negation tokens (`未`, `不`, `没有`, `暂停`, `取消`, `撤回`, `no`, `not`).
  2. Splits on punctuation, whitespace, and Chinese structural particles/question framing (`的`, `了`, `吗`, `呢`, `是多少`, `多少钱`, `是什么`, `怎么`, `为什么`, `请问`, `帮我`, `查一下`, `当时`, `一下`, etc. — note: temporal framing words like `当时` do NOT fabricate a date filter when no explicit `valid_at` is supplied).
  3. Splits long unsegmented CJK clauses (`>= 5` chars) deterministically into informative sub-terms/bigrams while deduplicating against alias groups (each concept group counts at most once even if multiple aliases match).
  4. Detects `expects_quantity` when the question asks for a numerical value (`多少`, `几`, `单价`, `起订量`, `金额`, `数量`, `百分比`, etc.).
  5. If zero searchable terms remain after stripping pure question framing, returns structured error `NO_SEARCHABLE_TERMS`.

### 4.2 Strict In-Record Co-Occurrence & Deduplicated Output
- Concept matching, compact span calculation, and window slicing run **strictly inside a single visible occurrence `[start_byte, end_byte)`**. Matches from two different records in the same file can **never** combine into a `100%` hit.
- Excerpt windows never cross record boundaries or retracted spans.
- Deduplication keys on `record_id`: when the same canonical record appears across multiple visible topics at `(D, K)`, it occupies **one** result slot with:
  - `topics`: sorted union of all visible topic memberships at `(D, K)`
  - `occurrence_count`: number of visible occurrences merged
  - `winning_occurrence_id`, `revision_id`, `unit_start_byte`, `unit_end_byte`, `unit_quote_sha256`
  - `speaker`, `stance`, `observed_utc_us`, `source_kind`
  - `support_status`: `"supported"` | `"partial"` | `"semantic_only"` | `"insufficient"` (for `expects_quantity`, `"supported"` requires both entity/concept match and a digit/quantity token inside the same record window).
- Backward compatibility:
  - Existing `Hit` / `Results` API (`unit = revision`) remains intact with its exact JSON fields.
  - Record-level search uses `unit = record` (new `RecordHit` / `RecordResults` types, exposed via CLI `search --unit record` (default in M3 CLI/MCP? Keep `--unit revision` available and explicit; see Section 7 for CLI/MCP contract)).

## 5. Record-Level Vector Projection & RRF

- Vectors are computed per canonical unit (short records = 1 chunk; long records split on line/sentence boundaries strictly inside `[unit_start, unit_end)`).
- Cache key in `chunk_embeddings`: `(profile_hash, text_sha256)` where `profile_hash = sha256(canonical([endpoint_id, model, deployment_epoch, dimension, prefix_mode, norm_version]))`. API keys are excluded from fingerprints. Changing model/epoch/dimension invalidates stale cache entries cleanly.
- RRF fusion keys strictly on `record_id`:
  - Lexical leg contributes at most one `1 / (60 + lexical_rank)` per `record_id`.
  - Vector leg takes the single best visible chunk per `record_id` and contributes at most one `1 / (60 + vector_rank)`.
  - Overlapping chunks and cross-topic occurrences never double-vote.
  - If lexical and vector legs hit different text versions of the same `record_id`, they are never spliced into one excerpt; the winning occurrence is verified as a single self-consistent span.
- Zero network calls unless explicitly enabled; any timeout, HTTP failure, dimension error, or model mismatch degrades cleanly to `search_mode = "lexical_only"` with identical lexical ordering and machine-readable `vector_status`.

## 6. Topic-Scoped Export & Offline Verification (`Row::ScopeSeal`)

Solving the multi-topic blob-leakage blocker without weakening offline cryptographic verification:

### 6.1 Explicit Topic Seal (`seal-topic`)
- `boatmem seal-topic --db <ledger.db> --topic <topic_spec.json> --policy <coverage_policy.json> --valid-at <ts> [--known-seq K] [--allow-slice-disclosure]`
- Runs on a writable v3 store inside an ACID CAS transaction verifying ledger head `== K`:
  1. Compiles the topic at `(valid_at, K)` and computes deterministic `ScopeInputs`:
     - Only decisions belonging to `topic_key` (rejecting cross-topic `decision_keys` with `SCOPE_DEPENDENCY_UNDISCLOSABLE` when sealing for topic isolation).
     - Only events, evidence edges, relations, claims, anchors, and applicable retractions touching those decisions.
     - Only coverage records whose `topic_key` matches the topic or explicit allowed global scope (stripping non-canonical free-text receipts unless whitelisted).
     - Disclosed evidence payload: full blobs for topic-exclusive blobs, OR explicitly authorized byte slices `(revision_id, blob_sha256, start_byte, end_byte, quote_sha256, bytes)` when `--allow-slice-disclosure` is set for mixed multi-topic blobs.
  2. Appends a single `Row::ScopeSeal` transaction at `S = K + 1` containing ONLY public seal metadata:
     `parent_seq`, `parent_root`, `valid_at_utc_us`, `topic_key`, `topic_spec_sha256`, `policy_sha256`, `inputs_sha256`, `manifest_sha256`, `dossier_sha256`, `ruleset_version`, `renderer_version`, `disclosure_mode`.
  3. Returns the seal checkpoint `(store_id, seq: S, root: seal_root)` (idempotently returning an existing identical seal if already sealed at the same head/spec).

### 6.2 Read-Only Export (`export --scope full | topic`)
- `--scope full` (default for existing callers / legacy compatibility): preserves exact v1/v2 full-prefix bundle format and verification.
- `--scope topic --seal-seq <S>`: read-only export that emits ONLY:
  - `seal_tx.json` (the single transaction at `S`), `meta.json` (`StoreMeta`), `scope_inputs.json`, `disclosed/` (only disclosed blobs or authorized slices), `topic_spec.json`, `coverage_policy.json`, `manifest.json`, `dossier.md`, `bundle_files.json`, and `bundle_receipt.json`.
  - Contains **zero bytes** from unrelated topics, unrelated blobs, or unrelated candidate payloads.
  - Fails explicitly if no matching `ScopeSeal` exists at `S` or on v1/v2 stores (never silently falls back to `--scope full`).

### 6.3 Offline Verification (`verify --bundle <dir> [--checkpoint <cp>]`)
- Auto-detects `full` vs `topic_scope` bundles from `bundle_receipt.json` (`verification_scope`).
- For `topic_scope`:
  1. Verifies exact file inventory against `bundle_files.json` (rejects missing files, extra files, symlinks, non-canonical JSON).
  2. Recomputes transaction hash of `seal_tx.json` from `parent_root` and checks against external `--checkpoint`:
     - Matches `(store_id, S, seal_root)` -> `checkpoint: "matched"`.
     - Given parent checkpoint `(store_id, K, parent_root)` -> `checkpoint: "scope_checkpoint_required"` (never falsely `matched`).
     - No checkpoint -> `checkpoint: "unanchored"`.
     - Anything else -> `checkpoint: "mismatch"`.
  3. Verifies every disclosed blob/slice digest matches `scope_inputs.json`, verifies `sha256(scope_inputs.json) == seal.inputs_sha256`, deterministically replays the topic compiler on `scope_inputs.json`, and verifies `manifest.json` and `dossier.md` match byte-for-byte with `seal`.
- Reports `replay`, `checkpoint`, `verification_scope` (`"full"` | `"topic_scope"`), and `content_seq` (`K`).

## 7. CLI, MCP & Web Surface

- **MCP (preserving 5-tool boundary)**:
  - `boatmem_search`: adds optional `unit` (`"record"` | `"revision"`, default `"record"`), `query_mode` (`"natural"` | `"terms"` | `"literal"`, default `"natural"` when `unit="record"`), `topic` (optional topic filter). When `unit="revision"`, returns legacy revision-level response shape; when `unit="record"`, returns deduplicated `RecordResults`.
  - `boatmem_get_evidence`: additionally accepts `occurrence_id` (plus existing `anchor_id` / `revision_id + range`) with optional `known_seq`.
  - MCP remains strictly read/propose-only (never exposes `seal-topic` or `approve`).
- **CLI**:
  - `boatmem search`: adds `--unit record|revision`, `--query-mode natural|terms|literal`, `--topic <slug>`.
  - `boatmem import-records`: imports verified `RecordOccurrence` JSON batches.
  - `boatmem seal-topic`: appends a `ScopeSeal` transaction.
  - `boatmem export`: adds `--scope full|topic` and `--seal-seq <S>`.
- **Web UI**: uses the shared record-level search service by default, displays deduplicated records with topic badges, speaker/stance tags, support status, and exact click-to-evidence excerpts.

## 8. Acceptance Gates

1. **License & Cleanliness**: `LICENSE` SHA-256 matches official ASF Apache-2.0 (`c6596eb7be8581c18be736c846fb9173b69eccf6ef94c5135893ec56bd92ba08`); zero private data/paths/nouns in open-core repo.
2. **Backward Compatibility**: All existing v1/v2 tests and full-prefix checkpoint tests pass unchanged.
3. **Record Precision & Deduplication**: Zero cross-record false `100%` hits; 6-topic duplicate record collapses to 1 hit carrying all 6 visible topic tags; natural Chinese sentence queries return relevant records without manual keyword rewriting; retracted occurrences never leak in `Mode::Current`.
4. **Index Compaction**: Lexical `search.db` <= 3× raw text on multi-topic log corpus (verified via physical SQLite size).
5. **Scoped Export Security**: Multi-topic store `export --scope topic` contains 0 bytes of other-topic blobs/candidates, passes offline `verify --checkpoint` with seal checkpoint, rejects parent-only checkpoint (`scope_checkpoint_required`), and catches single-byte tampering, extra files, and forged seals.
