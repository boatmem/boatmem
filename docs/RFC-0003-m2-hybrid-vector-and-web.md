# RFC-0003: boatmem M2.1 — Disposable Hybrid Vector+Lexical RRF, Configurable Aliases & Topic Web Workbench

- **Status**: Accepted
- **Builds On**: `RFC-0001` (M0), `RFC-0002` (M1)
- **Scope**: Strictly open-core generic engine features in `boatmem`. Zero private endpoints, keys, or personal fixtures.

---

## 0. Goal

Combine `boatmem`'s exact, verifiable multi-term lexical search (4 ms, zero silent misses on batch IDs / short CJK terms) with **semantic vector recall** for paraphrased / cross-vocabulary queries — while strictly preserving `boatmem`'s core architectural guarantee: **SQLite ledger is the sole ACID source of truth; ALL lexical & vector indices are 100% disposable, rebuildable projections with mandatory canonical `(D, K)` tombstone re-verification.**

---

## 1. Disposable Vector Projection & Hybrid RRF (`boatmem-search`)

### 1.1 Storage Layout & Projection Identity
- Stored inside the existing disposable projection file (`search.db`) alongside FTS5, adding:
  - `projection_vector_meta(singleton CHECK(singleton=1), store_id, index_schema, embedding_model, dimension, chunk_bytes, chunk_overlap_bytes, built_through_seq, prefix_root)`
  - `vector_chunks(chunk_id PK, revision_id, start_byte, end_byte, text_sha256, norm_f32_le BLOB)`
- **Mandatory L2 Unit Normalization at Write & Query Time**:
  - Every embedding vector returned by any HTTP embedding provider MUST be L2-normalized (`v / ||v||_2`) before storing or scoring (rejecting NaN, Inf, zero-norm, or dimension mismatch with an explicit error).
  - This guarantees immunity to non-unit-norm remote embedding endpoints (where raw dot-product or unnormalized cosine silently degrades scores).
- **Content-Addressed Incremental Chunk Embedding Cache**:
  - `chunk_embeddings(embedding_model, dimension, text_sha256, vec_blob, PRIMARY KEY(embedding_model, dimension, text_sha256))` inside the disposable projection (or preserved across rebuilds when model & dimension match) so rebuilding indices after adding a few revisions only embeds new/changed chunks instead of re-embedding the entire corpus.

### 1.2 UTF-8 Safe Chunking
- Split valid UTF-8 blobs into deterministic paragraph/line-aware chunks (default `chunk_bytes = 900`, `chunk_overlap_bytes = 150`), strictly aligned on UTF-8 character boundaries (`is_char_boundary`), storing exact raw `[start_byte, end_byte)` and `SHA256(chunk_bytes)` so every vector hit maps back to a verifiable raw byte window in the immutable blob.

### 1.3 OpenAI-Compatible Embedding Client (Zero Heavy Runtime Deps)
- `boatmem index rebuild --db <db> --index <idx> [--embed-url <url>] [--embed-model <model>] [--embed-api-key-env <ENV_NAME>] [--embed-batch-size <N>] [--embed-timeout-ms <MS>]`
- Also respects env vars `BOATMEM_EMBED_URL`, `BOATMEM_EMBED_MODEL`, `BOATMEM_EMBED_API_KEY`.
- Posts standard OpenAI `/v1/embeddings` JSON (`{"model": ..., "input": [...]}`), supports batched requests, and cleanly supports mock/local HTTP endpoints in automated tests.
- **Graceful Degradation**: If `--embed-url` / `BOATMEM_EMBED_URL` is unset or unreachable at query time, `search` NEVER crashes — it cleanly falls back to lexical multi-term search and sets `"search_mode": "lexical_only"` + `"vector_status": "disabled" | "degraded:<reason>"` in the structured response!

### 1.4 Hybrid RRF Fusion + Mandatory Canonical Re-Verification
- When vector projection matches `(store_id, prefix_root, embedding_model, dimension)` and query embedding succeeds:
  1. Run lexical multi-term candidate recall (rank `r_lex`, 1-based).
  2. Run exact cosine-similarity scan over L2-normalized `vector_chunks` (rank `r_vec`, 1-based; fast in Rust for tens of thousands of 1024-dim chunks in milliseconds).
  3. Fuse by **Reciprocal Rank Fusion** (`RRF(d) = w_lex / (k + r_lex) + w_vec / (k + r_vec)`, default `k = 60`, `w_lex = 1.0`, `w_vec = 1.0`) with deterministic tie-breaker (`revision_id` ascending).
  4. **Canonical `(D, K)` Gate**: Filter every fused candidate through canonical visibility, `created_seq <= K`, and tombstone checks at `(D, K)`; slice `window_excerpt` from verified canonical blob; refill pagination after filtering.
  5. Every hit transparently reports `score_breakdown`: `{ rrf_score, lexical_rank, vector_rank, vector_cosine, matched_terms, missing_terms, coverage_ratio }` (explainable ranking!).

---

## 2. Configurable Alias Table (`--aliases-file` / `BOATMEM_ALIASES_FILE`)

- Allow passing a static JSON alias map file (`{"canonical_or_term": ["alias1", "alias2"]}` — bidirectional expansion option or explicit map) to CLI `search`, `serve --stdio`, and `serve-web`.
- Query-time alias expansion merges configured aliases with per-request `aliases` without modifying canonical blobs or breaking `verify`.
- `boatmem verify` and `boatmem compile` remain 100% independent of both search indices and alias files.

---

## 3. Local Static Web Workbench Upgrade (`boatmem serve-web`)

- Bind strictly to loopback (`127.0.0.1` default).
- Add clean read endpoints + embedded single-binary HTML/CSS/JS views for:
  - **Topics list & compiled dossier view** (`/api/topics`, `/api/topics/:topic_key/compile`) rendering Coverage Gaps, Decisions (Contested / Paused / Active / Unverified), Discrepancies, and Verified Evidence quotes.
  - **Interactive Hybrid Search tab** (`/api/search`) showing `search_mode`, `score_breakdown` (lexical vs vector RRF), `matched_terms`/`missing_terms`, and readable `window_excerpt`.
  - **Candidate Review Queue** (existing CAS approve/reject preserved).
