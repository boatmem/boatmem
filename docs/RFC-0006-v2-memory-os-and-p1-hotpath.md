# RFC-0006: Verifiable AI Memory OS Contract & Ledger Schema v5 Hotpath

- **Status**: Accepted (`v0.1.0` pre-release milestone; Ledger Schema v5 locked)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-compile`, `boatmem-mcp`, `boatmem` CLI
- **Compatibility**: Freezes `v1`–`v4` canonical serialization, transaction roots, checkpoints, and offline bundle verification unchanged. Introduces `schema_version = 5` and `INDEX_SCHEMA = 5`. All existing `v1`–`v4` stores and exported bundles remain readable, searchable, and offline-verifiable without mutation.

## 1. Motivation & Design Goals

M0–M4 established a verifiable single-domain SQLite ledger for source revisions, exact byte anchors, bitemporal decision state machines, record-level search, sealed topic exports, and cross-topic entity timelines. However, scaling `boatmem` into a general-purpose **AI Memory Operating System Kernel** (where AI agents are the primary consumers across long-horizon sessions, episodic histories, bidirectional commitments, and continuous learning) exposes four structural bottlenecks in M4:

1. **$O(N^2)$ Write & $O(N)$ Hotpath Read Replay**: `Store::write` currently loads every historical transaction and every blob into RAM and replays the full cryptographic chain from `tx_seq = 1` on every single commit (`boatmem-store/src/lib.rs`). `Store::with_search_snapshot` likewise parses and re-hashes every transaction JSON from `tx_seq = 1` on every search or timeline read (`boatmem-store/src/reader.rs`), bypassing SQLite's materialized tables.
2. **Search Ranking & Projection Bottlenecks**: `unit_terms` uses `detail=none, columnsize=0` (`INDEX_SCHEMA = 4`), discarding BM25 term-frequency and inverse-document-frequency statistics. Lexical ranking sorts only by matched term count and span width, treating high-frequency stopwords identically to rare entity identifiers. Equal-weight RRF over full-table brute-force vector scans degrades exact lexical precision while scanning and re-validating every vector norm on every query. Full index rebuilds also reprocess unchanged records.
3. **Rigid Decision-Only Schema**: Every structured record in M4 is anchored to a formal `decision_key` approval state machine. General agent memory requires first-class primitives for episodic events, durable preferences/rules, bidirectional commitments (`promisor` vs `promisee`), typed evolution chains (`EVOLVES`), isolated AI observations/reflections, and verified `case -> skill` learning—without weakening the formal authority fence on high-stakes decisions.
4. **Hard Erasure vs. Immutable Plaintext**: M4 stores raw plaintext inside immutable `blobs` and `transactions.rows_json`, making physical hard-forgetting impossible without breaking the hash chain.

RFC-0006 locks the **unified `schema_version = 5` contract** once (covering P1–P3 to avoid repeated schema migrations) and specifies **P1** as the immediate engineering milestone:

- **P1 (This Milestone)**: Decouple online verifiable hotpath reads/writes from offline `Ledger::replay`; add trusted checkpoints, transactional `projection_outbox`, incremental index sync (`index sync`) with zero-delta fast exit; upgrade `boatmem-search` to true BM25+IDF lexical ranking + calibrated adaptive query routing (`INDEX_SCHEMA = 5`); fix honest `date_precision` reporting; initialize the complete `schema_version = 5` tables including erasable payload cryptographic shredding and reverse-lineage invalidation (`derivation_inputs`, `forget_rules`, `forget_receipts`).
- **P2 (Next)**: Activate `memory_item`, `commitment`, 4-way `EVOLVES` edges, `working_set` / `get_context`, 3-layer progressive MCP, and read-only multi-pane Web Memory Workbench.
- **P3 (Following)**: Activate episodic life/history views, isolated B-tier `observation` reflection workers, `case -> skill` promotion, and natural-language observation rejection + full cascading hard forget.

## 2. Core Architectural Invariants (v2)

1. **Single-Domain ACID Source of Truth**: Each memory domain owns one canonical SQLite ledger (`WAL`, `synchronous=FULL`, `foreign_keys=ON`). Multi-domain isolation (e.g., separate users or workspaces) is enforced by running separate OS processes bound to separate data roots, credentials, caches, and backups—never by mixing private domains in a shared multi-tenant process.
2. **Three Write-Authority Lanes**:
   - **Lane A (Evidence Intake)**: Immutable source revisions, anchors, record occurrences, and explicit content coverage receipts.
   - **Lane B (Agent Memory & Isolated Reflections)**:
     - Direct-commit `memory_item` (`fact | episode | preference | commitment | case | skill`) grounded in verified evidence anchors or execution receipts, versioned via `EVOLVES`, immediately readable on the next turn without human approval clicks.
     - Strictly isolated `observation` records written by background reflection workers that **only** hold `observation` write capability and can **never** mutate `fact`, `commitment`, or `decision` authority.
   - **Lane C (Formal Rulings)**: Existing `Decision / Claim / Event / Evidence / Review` state machine unchanged (`Never Auto-Rule` invariant preserved).
3. **Three Distinct Retraction / Forgetting Semantics**:
   - **Observation Rejection (`observation_reject`)**: Rejects an AI observation by stable ID and records a `rejection_signature` so re-phrasing the same underlying evidence cannot regenerate it; underlying source evidence stays intact.
   - **Audit Correction (`audit_retract` / `EVOLVES(replaces)`)**: Closes validity on superseded conclusions while preserving historical auditability for `as_of(D, K)`.
   - **Hard Forget & Physical Erasure (`hard_forget`)**: Immediately blocks visibility across **all** read exits (`search`, `timeline`, `get_evidence`, `get_context`, exports), destroys erasable payload keys & ciphertexts, cascades invalidation along reverse `derivation_inputs` (`DERIVED_FROM`), and records a portable `forget_receipt` / destroyed-key manifest that must be re-applied before opening any restored backup.
4. **Honest Precision & Honest Coverage**:
   - Dates carry explicit `date_precision` (`year | month | day | second | microsecond | unknown`); day-level dates are never fabricated into microsecond precision.
   - Top-K search ranks relevance; exhaustive coverage is reported separately via explicit scope/source enumeration (`traversed | empty | degraded | unauthorized | untraversed`).

## 3. Unified Schema Evolution (`schema_version = 5`)

### 3.1 Compatibility Rules
- `boatmem init` creates `schema_version = 5` stores by default.
- `v1`–`v4` stores remain readable, searchable, and offline-verifiable against original checkpoints; writing v5-only row types to a `v1`–`v4` store fails with `SCHEMA_VERSION`.
- Legacy `v1`–`v4` tables and immutability triggers remain intact.

### 3.2 Hotpath Checkpoints, Outbox, & Erasable Storage (Active in P1)

```sql
-- Trusted materialized checkpoints binding canonical head to state integrity
CREATE TABLE IF NOT EXISTS store_checkpoints (
    tx_seq INTEGER PRIMARY KEY REFERENCES transactions(tx_seq),
    tx_root TEXT NOT NULL,
    state_digest TEXT NOT NULL,
    created_utc_us INTEGER NOT NULL
);

-- Transactional outbox for O(delta) projection sync and downstream invalidation
CREATE TABLE IF NOT EXISTS projection_outbox (
    outbox_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    tx_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    event_kind TEXT NOT NULL,   -- 'revision' | 'occurrence' | 'entity' | 'retraction' | 'memory_item' | 'observation' | 'forget'
    object_id TEXT NOT NULL,
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS projection_outbox_tx_seq ON projection_outbox(tx_seq, outbox_seq);

-- Cryptographic shredding key ring for erasable payloads (physically zeroable on hard_forget)
CREATE TABLE IF NOT EXISTS payload_keys (
    key_id TEXT PRIMARY KEY,
    algorithm TEXT NOT NULL CHECK(algorithm IN ('chacha20poly1305')),
    key_bytes BLOB,             -- NULL once destroyed
    status TEXT NOT NULL CHECK(status IN ('active', 'destroyed')),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    destroyed_seq INTEGER REFERENCES transactions(tx_seq)
);

-- Encrypted erasable payloads: canonical transactions commit only (sha256, key_id, ciphertext_sha256)
CREATE TABLE IF NOT EXISTS erasable_payloads (
    sha256 TEXT PRIMARY KEY,
    key_id TEXT NOT NULL REFERENCES payload_keys(key_id),
    nonce BLOB NOT NULL CHECK(length(nonce) = 12),
    ciphertext BLOB,            -- NULL once physically erased
    ciphertext_sha256 TEXT NOT NULL,
    byte_len INTEGER NOT NULL CHECK(byte_len >= 0),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    erased_seq INTEGER REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS erasable_payloads_key_id ON erasable_payloads(key_id);
```

**Erasable Payload Integrity Contract**:
- When a source blob is imported with `--erasable` (or v5 forgettable content uses erasable storage), `transactions.rows_json` commits `Row::ErasableBlob { sha256, byte_len, key_id, ciphertext_sha256 }` and contains **zero plaintext bytes**.
- Before hard-forgetting, decryption verifies AEAD authentication AND `sha256(plaintext) == sha256`.
- On `hard_forget`, inside one `BEGIN IMMEDIATE` transaction:
  1. Append a `Row::ForgetRule` + `Row::ForgetReceipt` transaction committing `destroyed_key_ids` and affected target selectors/fingerprints;
  2. Set `payload_keys.key_bytes = NULL, status = 'destroyed', destroyed_seq = tx_seq` and `erasable_payloads.ciphertext = NULL, erased_seq = tx_seq`;
  3. Record reverse-lineage invalidation entries in `projection_outbox` for every derived row referencing the forgotten target in `derivation_inputs`.
- Offline `boatmem verify` verifies the hash chain and treats any `ErasableBlob` whose `key_id` is listed in an authenticated `ForgetReceipt` at `<= snapshot_seq` as deterministically shredded (`status = "shredded"`, never failing integrity and never leaking plaintext).

### 3.3 v5 Cognitive Memory Tables (Locked in P1 Schema, Activated in P2–P3)

```sql
CREATE TABLE IF NOT EXISTS memory_items (
    item_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('fact', 'episode', 'preference', 'commitment', 'case', 'skill')),
    subject_key TEXT NOT NULL,
    scope TEXT NOT NULL,
    title TEXT NOT NULL,
    body_text TEXT,                     -- NULL when body_blob_sha256 points to erasable storage
    body_blob_sha256 TEXT,              -- optional reference into blobs / erasable_payloads
    epistemic_level TEXT NOT NULL CHECK(epistemic_level IN ('hearsay', 'attributed', 'formal_evidence')),
    date_precision TEXT NOT NULL CHECK(date_precision IN ('year', 'month', 'day', 'second', 'microsecond', 'unknown')),
    occurred_from_utc_us INTEGER,
    occurred_to_utc_us INTEGER,
    valid_from_utc_us INTEGER,
    valid_to_utc_us INTEGER,
    expires_utc_us INTEGER,
    author TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('active', 'superseded', 'expired', 'retracted', 'forgotten')),
    payload_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS memory_items_subject_scope ON memory_items(subject_key, scope, created_seq);
CREATE INDEX IF NOT EXISTS memory_items_kind_status ON memory_items(kind, status, created_seq);

CREATE TABLE IF NOT EXISTS item_evidence (
    item_id TEXT NOT NULL REFERENCES memory_items(item_id),
    anchor_id TEXT REFERENCES anchors(anchor_id),
    occurrence_id TEXT REFERENCES record_occurrences(occurrence_id),
    role TEXT NOT NULL CHECK(role IN ('primary', 'supporting', 'counter', 'execution_receipt')),
    source_family_hash TEXT NOT NULL,   -- dedupes repeated forwards of the same underlying message/doc
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    PRIMARY KEY(item_id, source_family_hash, role)
);

CREATE TABLE IF NOT EXISTS commitments (
    item_id TEXT PRIMARY KEY REFERENCES memory_items(item_id),
    promisor_entity_id TEXT NOT NULL,   -- who promised
    promisee_entity_id TEXT NOT NULL,   -- to whom it was promised
    matter_key TEXT NOT NULL,
    condition_text TEXT,
    due_utc_us INTEGER,
    fulfillment_status TEXT NOT NULL CHECK(fulfillment_status IN ('proposed', 'committed', 'fulfilled', 'cancelled', 'contested')),
    status_anchor_id TEXT REFERENCES anchors(anchor_id),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS commitments_parties ON commitments(promisor_entity_id, promisee_entity_id, fulfillment_status);

CREATE TABLE IF NOT EXISTS memory_edges (
    edge_id TEXT PRIMARY KEY,
    from_id TEXT NOT NULL,              -- for EVOLVES: newer item pointing to older item
    to_id TEXT NOT NULL,
    edge_kind TEXT NOT NULL CHECK(edge_kind IN (
        'evolves_replaces', 'evolves_enriches', 'evolves_confirms', 'evolves_challenges',
        'owns', 'depends_on', 'applies_to', 'relates_to'
    )),
    scope TEXT NOT NULL,
    valid_from_utc_us INTEGER,
    valid_to_utc_us INTEGER,
    tx_from_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    tx_to_seq INTEGER REFERENCES transactions(tx_seq),
    authority_grade TEXT NOT NULL CHECK(authority_grade IN ('agent', 'owner', 'formal_evidence')),
    basis_anchor_id TEXT REFERENCES anchors(anchor_id),
    rationale TEXT NOT NULL,
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_edges_from ON memory_edges(from_id, edge_kind);
CREATE INDEX IF NOT EXISTS memory_edges_to ON memory_edges(to_id, edge_kind);

CREATE TABLE IF NOT EXISTS observations (
    observation_id TEXT PRIMARY KEY,
    target_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('relationship', 'pattern', 'stage_narrative', 'risk_hypothesis', 'skill_candidate')),
    summary TEXT NOT NULL,
    counterexamples_json BLOB NOT NULL,
    independent_event_count INTEGER NOT NULL CHECK(independent_event_count >= 1),
    span_from_utc_us INTEGER,
    span_to_utc_us INTEGER,
    scope TEXT NOT NULL,
    model_version TEXT NOT NULL,
    ruleset_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('active', 'retracted', 'invalidated')),
    rejection_signature TEXT,           -- blocks re-generation under paraphrasing after user rejection
    payload_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
CREATE INDEX IF NOT EXISTS observations_target_status ON observations(target_key, status);

-- Bidirectional lineage table: find all derived outputs affected by any retracted/forgotten input
CREATE TABLE IF NOT EXISTS derivation_inputs (
    derived_kind TEXT NOT NULL,         -- 'observation' | 'working_set' | 'dossier' | 'skill' | 'memory_item'
    derived_id TEXT NOT NULL,
    input_kind TEXT NOT NULL,           -- 'source_revision' | 'occurrence' | 'anchor' | 'memory_item' | 'observation'
    input_id TEXT NOT NULL,
    input_seq INTEGER NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    PRIMARY KEY(derived_kind, derived_id, input_kind, input_id)
);
CREATE INDEX IF NOT EXISTS derivation_inputs_reverse ON derivation_inputs(input_kind, input_id);

CREATE TABLE IF NOT EXISTS case_skills (
    item_id TEXT PRIMARY KEY REFERENCES memory_items(item_id),
    record_kind TEXT NOT NULL CHECK(record_kind IN ('case', 'skill')),
    preconditions_json BLOB NOT NULL,
    counterexamples_json BLOB NOT NULL,
    verification_receipt_json BLOB NOT NULL,
    source_case_ids_json BLOB NOT NULL,
    version INTEGER NOT NULL CHECK(version >= 1),
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);

CREATE TABLE IF NOT EXISTS forget_rules (
    forget_id TEXT PRIMARY KEY,
    mode TEXT NOT NULL CHECK(mode IN ('audit_retract', 'observation_reject', 'hard_forget')),
    target_kind TEXT NOT NULL CHECK(target_kind IN (
        'source_revision', 'occurrence', 'anchor', 'memory_item', 'observation', 'fingerprint', 'scope'
    )),
    target_key TEXT NOT NULL,
    fingerprint_sha256 TEXT,
    reason TEXT NOT NULL,
    authority TEXT NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq),
    payload_json BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS forget_rules_target ON forget_rules(target_kind, target_key);
CREATE INDEX IF NOT EXISTS forget_rules_fingerprint ON forget_rules(fingerprint_sha256) WHERE fingerprint_sha256 IS NOT NULL;

CREATE TABLE IF NOT EXISTS forget_receipts (
    receipt_id TEXT PRIMARY KEY,
    forget_id TEXT NOT NULL REFERENCES forget_rules(forget_id),
    destroyed_key_ids_json BLOB NOT NULL,
    invalidated_derived_json BLOB NOT NULL,
    created_seq INTEGER NOT NULL REFERENCES transactions(tx_seq)
);
```

> Note on immutability triggers in v5: Canonical append-only tables (`transactions`, `sources`, `source_revisions`, `anchors`, `decisions`, `claims`, `events`, `event_evidence`, `event_links`, `ingest_receipts`, `reviews`, `coverage_records`, `record_occurrences`, `scope_seals`, `entities`, `entity_aliases`, `occurrence_entities`, `entity_retractions`, `candidate_snoozes`, `forget_rules`, `forget_receipts`, `derivation_inputs`) retain `BEFORE UPDATE/DELETE` immutability triggers. Tables that require physical erasure (`payload_keys`, `erasable_payloads`) allow ONLY one-way transition from `active -> destroyed` / `ciphertext -> NULL` via strict SQLite triggers (forbidding resurrection or key replacement).

## 4. P1 Engineering Specification (Immediate Deliverable)

### 4.1 Verifiable Incremental Hotpath (`boatmem-store`)

1. **Eliminate Full-History Replay on Write**:
   - `Store::write` MUST NOT call `load(&tx, Latest)` or load all `blobs` into memory.
   - Instead, introduce a lightweight `WriteContext` over the `BEGIN IMMEDIATE` SQLite transaction that:
     - Reads `store_meta`, latest `(tx_seq, tx_root, recorded_utc_us)` from `transactions ORDER BY tx_seq DESC LIMIT 1`, and verifies the previous checkpoint integrity (`store_checkpoints`) when present.
     - Validates new rows strictly via indexed SQLite point queries (`ingest_receipts`, `sources`, `blobs`/`erasable_payloads`, `source_revisions`, `anchors`, `decisions`, `claims`, `events`, `candidates`, `reviews`, `record_occurrences`, `entities`, `entity_aliases`, `occurrence_entities`, `entity_retractions`).
     - Fetches ONLY the specific referenced blob(s) needed to verify newly submitted anchors/occurrences, checking `sha256(bytes) == blob_sha256`.
     - Computes `next_tx_root = transaction_root(&meta, &tx)` deterministically (100% identical to `Ledger::next_transaction`), writes the transaction + materialized rows + `projection_outbox` entries + updated `store_checkpoints` row atomically.
   - All existing `Store` methods (`ingest`, `ingest_changed`, `import_records`, `import_entities`, `import_coverage`, `submit`, `review_fenced`, `snooze`, `append_seal`, plus new `ingest_erasable` & `hard_forget`) MUST run in $O(\text{batch size} \cdot \log N)$ time and $O(\text{batch bytes})$ RAM.

2. **Eliminate Full-History Replay on Read (`SearchReader` / `HotSnapshot`)**:
   - `Store::with_search_snapshot` MUST NOT iterate `SELECT ... FROM transactions WHERE tx_seq <= ?` or re-hash all historical `rows_json` on every query.
   - Instead, inside one `READONLY` SQLite transaction pinned at `known_seq`:
     - Verify `store_meta`, resolve `known_seq` and `snapshot_root` from `transactions WHERE tx_seq = ?1`, and verify that `store_checkpoints` matches `known_seq` (or verify only the uncheckpointed tail `tx_seq > last_checkpoint_seq`!).
     - Provide indexed SQL-backed queries on `SearchReader` (or an indexed trait `HotRead`) for:
       - Retraction & hard-forget visibility sets (`events WHERE kind='retraction' AND tx_seq <= ?1` + `forget_rules WHERE created_seq <= ?1` + `entity_retractions WHERE created_seq <= ?1`)
       - Candidate occurrence lookup by `(revision_id, occurrence_id)` instead of scanning every `record_occurrences` row in the entire store!
       - Entity lookup & timeline queries via SQLite indexed joins on `entities`, `entity_aliases`, `occurrence_entities`, `record_occurrences`, `event_evidence`, `events`, `candidates` (`WHERE entity_id = ?1 AND created_seq <= ?2`), eliminating the $O(N \times M)$ nested loops in `boatmem-search/src/timeline.rs`!
       - On-demand verified blob lookup (LRU cache, verifying `sha256` against `blobs` or decrypting+verifying `erasable_payloads`, returning `FORGOTTEN` error when shredded/hard-forgotten!).
   - Keep `Store::verify_store` / `Ledger::replay` intact as the full-chain cryptographic auditor (`boatmem verify --db ledger.db` or `--bundle`).

3. **Trusted Checkpoint Integrity**:
   - `store_checkpoints.state_digest` is updated incrementally in `Store::write` as `sha256(prev_state_digest || tx_seq || tx_root || canonical_table_counts_and_delta_hash)` so tampering with any checkpoint row or materialized table count is detectable; additionally `boatmem verify-db --db ledger.db` runs full `Ledger::replay` and asserts exact parity with materialized tables and `store_checkpoints`.

### 4.2 True BM25+IDF Lexical Engine, Incremental Index Sync, & Adaptive Routing (`boatmem-search`, `INDEX_SCHEMA = 5`)

1. **BM25-Enabled Projection (`INDEX_SCHEMA = 5`)**:
   - Upgrade `unit_terms` FTS5 table in `projection.rs` from `detail=none, columnsize=0` to BM25-capable `detail=column, columnsize=1` (contentless or external-content with `bm25(unit_terms)` available), indexing:
     - CJK character bigrams (`b...`) AND CJK/ASCII normalized terms (`w...`) so rare exact entities/SKUs/numbers receive genuine IDF boost over ubiquitous stopwords!
   - Replace the naive `(count, supported, width)` lexical sort in `records.rs` with a calibrated lexical score combining:
     - Term-group coverage (`matched_groups / total_groups`, preserving `supported` priority and `require_all_terms` / `exact_phrase` hard filters),
     - True SQLite FTS5 `-bm25(unit_terms)` (IDF-weighted term specificity),
     - Span compactness (`width`) tie-breaker.
   - Expose `bm25_score`, `lexical_coverage`, `vector_cosine`, `route_taken` (`lexical_direct | hybrid_adaptive | hybrid_forced | lexical_only`) inside `ScoreBreakdown` for full explainability.

2. **Incremental Projection Sync (`boatmem index sync`)**:
   - Add `boatmem index sync --db ledger.db --index search.db`:
     - If `search.db` does not exist or has `index_schema != 5` / mismatched tokenizer / mismatched `store_id` / diverged `prefix_root`, fall back cleanly to full atomic rebuild (reusing cached chunk embeddings by `(profile_hash, text_sha256)`).
     - If `built_through_seq == head_seq && prefix_root == head_root`, return immediately in `< 10ms` with `{"synced": false, "delta_transactions": 0, "status": "up_to_date"}` (zero-delta fast exit!).
     - Otherwise, read only transactions `built_through_seq < tx_seq <= head_seq` (via `projection_outbox` / indexed SQL), insert only new/changed units, occurrences, FTS rows, and missing vector chunks atomically, then update `metadata` (`built_through_seq`, `prefix_root`) and `projection_vector_meta` without rewriting unchanged vectors or re-vacuuming the whole file on every small sync.

3. **Adaptive Query Routing & Fast Vector Scoring**:
   - Add `--route auto|lexical|hybrid` (default `auto` when embeddings are configured; `lexical` when embeddings are disabled):
     - **`auto` (Calibrated Lexical-First)**:
       1. Execute BM25 lexical search first.
       2. Check whether the query is already strongly answered lexically: e.g., top hits include `support_status == "supported"` with `coverage_ratio >= 0.75` (and if `expects_quantity`, quantity is present) OR exact phrase/literal/identifier-heavy query has strong BM25 hits. If so, return `route_taken = "lexical_direct"` without paying embedding latency or letting noisy vectors demote exact hits!
       3. Escalate to semantic vector branch ONLY when lexical returns zero `supported` hits, low coverage (`< 0.75`), or fewer than `min(limit, 3)` lexical hits—fusing with **lexical-anchored calibrated RRF** (preserving high-confidence lexical hits above vector-only noise!).
     - **`hybrid`**: Runs both BM25 lexical and vector branches using calibrated lexical-anchored RRF (never unweighted RRF that lets low-coverage vector neighbors outrank exact supported lexical hits).
   - **Vector Scan Optimization (`vector.rs`)**:
     - Validate L2 unit norm ONCE at insert/build time (enforced by checked insert + header invariant), eliminating per-query redundant `squared_norm` calculation on every stored vector during query scoring.
     - Pre-filter candidate chunks by topic/visibility when a topic filter is set, avoiding scoring out-of-scope vectors.

4. **Honest Date Precision**:
   - Add optional `date_precision` (`year | month | day | second | microsecond | unknown`) to `RecordOccurrence` (defaulting cleanly for v3/v4 records: if `observed_utc_us` is present on legacy v3/v4 records without explicit precision, preserve `"unspecified"` or explicit precision when provided, and never hardcode `"microsecond"` when day-level timestamps are imported in v5).

### 4.3 Hard-Forget & Reverse-Lineage Primitive (P1 Foundation)

- CLI commands (and `boatmem-store` API) in P1:
  - `boatmem import --db ledger.db --file ... --erasable`: stores blob via `payload_keys` + `erasable_payloads` (`chacha20poly1305`), committing only hashes/key_id in `transactions.rows_json`.
  - `boatmem forget --db ledger.db --mode hard-forget --target-kind source_revision|occurrence|fingerprint --target-key <id> [--fingerprint <sha256>] --reason <text> --authority <actor>`:
    - Appends immutable `ForgetRule` + `ForgetReceipt`, destroys matching `payload_keys` & `erasable_payloads.ciphertext`, computes reverse-lineage invalidated IDs from `derivation_inputs`, emits `projection_outbox` purge events, and returns the verifiable `ForgetReceipt`.
  - Every hotpath read (`search`, `timeline`, `get_evidence`, `occurrence_evidence`, `compile`) enforces `forget_rules` BEFORE returning any content: hard-forgotten records are completely omitted from `search`/`timeline` (even in `Mode::HistoricalEvidence`) and `get_evidence` returns `FORGOTTEN` with the `forget_id` (never returning forgotten plaintext!).
  - `boatmem verify-db --db ledger.db`: audits full ledger integrity + materialized table parity + shredded-blob consistency.

## 5. Objective P1 Acceptance Gates

1. **Zero Regression on v1–v4**: All 78 existing tests pass unchanged; `demo-trap`, `seal-topic`, and offline `verify` on v1–v4 bundles pass identically.
2. **Differential Hotpath Parity**: Randomized differential test across ≥50 random `(valid_at, known_seq)` snapshots (covering retractions, entity bindings, aliases, snoozes, and decisions) proves indexed hotpath reads match full `Ledger::replay` field-for-field.
3. **Checkpoint & Tamper Detection**: Modifying a materialized table row or checkpoint digest directly in SQLite causes `verify-db` (and checkpoint check) to fail explicitly.
4. **Scale & Incremental Sync Proof**: Synthetic scale benchmark (≥10,000 occurrences across ≥500 transactions):
   - Single incremental `ingest` / `import-records` write latency stays flat ($O(1)$ per unit, not quadratic);
   - `boatmem index sync` with 0 new transactions exits in `< 20ms` (`delta_transactions == 0`);
   - `boatmem index sync` with 10 new occurrences updates `search.db` incrementally in `< 100ms` (not full rebuild);
   - Search and timeline queries read bounded rows and stay well under `p95 <= 100ms` on 10,000 synthetic occurrences.
5. **BM25 + Adaptive Routing Quality Proof**: Synthetic tests prove rare-identifier queries outrank high-frequency stopword matches via BM25 IDF, and adaptive routing preserves exact lexical hits while still recovering semantic paraphrases when lexical coverage is low.
6. **Hard-Forget & Cryptographic Shredding Proof**:
   - Importing an erasable document, indexing it, adding a derived `derivation_inputs` record, then running `forget --mode hard-forget`:
     - Plaintext bytes are absent from `ledger.db` (neither `transactions.rows_json`, `blobs`, nor `erasable_payloads` contain plaintext);
     - `search`, `timeline`, `get_evidence` (both `current` and `historical_evidence`), and `index sync` never return the forgotten content;
     - `ForgetReceipt` lists destroyed `key_id` and reverse-lineage invalidated derived IDs;
     - `boatmem verify-db` passes cleanly on the shredded ledger.
7. **Code Quality Gates**: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` all green.
