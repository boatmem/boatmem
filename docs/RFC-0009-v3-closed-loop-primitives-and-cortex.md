# RFC-0009: Native Closed-Loop Primitives, Fast/Deep Dual-Track Execution, & Disposable Cortex (`cortex.db`)

- **Status**: Accepted Architecture Spec (Release Target: `v0.1.0-rc3`; Frozen Baseline: `v0.1.0-rc2` / `6cc2272`, Date: 2026-12-09)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-mcp`, `boatmem` CLI, & disposable sidecar `cortex.db`
- **Compatibility**: Preserves `Ledger Schema v5` immutable ledger invariants, `Ledger Schema v1`–`v5` offline `verify` parity, and existing `--profile legacy|agent|reflection-worker` tools without breaking changes. All right-brain cognitive indices live strictly in disposable `cortex.db` (never written into immutable `ledger.db`).

---

## 1. Problem Statement & First-Principles Motivation

`v0.1.0-rc2` proved BoatMem's left-brain canonical ledger and zero-LLM hybrid retrieval on point-lookup and governance benchmarks:
- **Point-Lookup & Governance**: LongMemEval-S 0-LLM `facts_hybrid` achieves **99.15% Hit@5 (41.7 ms p50)** and **90.20% E2E** (heterogeneous 3-judge jury); STALE 50-case temporal/bitemporal/epistemic/erasure suite passes **100% / 0-leak**.
- **Structural Gaps Exposed Across Multi-Benchmark Audits**:
  1. **Single Read Operator Bottleneck**: BoatMem currently exposes only one retrieval paradigm (top-K ranked lookup). Cross-benchmark failures cluster into five non-point-lookup operators: *state resolution*, *set enumeration & aggregation* (LME-S `multi-session` 79.34%, where 18–19/25 misses already had `All@5 = 1.0` at the session level), *turn-level multi-hop chaining* (LoCoMo `dia` R@5 44.20%, multi-hop `dia` R@5 19.17%, 0 native `record_occurrences`/`entities`/`memory_edges` in benchmark stores), *global synthesis & event ordering* (BEAM-100K `summarization` All@10 0%, `event_ordering` R@10 33.98%, MAB-LRU `detective_qa` 35.21%), and *ambient preference/instruction retention* (BEAM `instruction_following` Hit@10 62.5%, PersonaMem v2 untested).
  2. **Query-Time Observer Anti-Pattern**: Running an online Observer + Agentic loop over already-retrieved sessions (`fullstack` on LME-S first 130q) yielded **0.0 pp net accuracy gain (112/130 vs 112/130)** while multiplying token cost by **4.88×** (57,485 vs 11,777 tokens/question).
  3. **Blind Graph Expansion Defect**: Current `associations.rs` expands neighbors without query relevance (`score = parent * 0.5`), taking the earliest 8 rows by `(edge_kind, rowid)`—collapsing on high-degree ego-hub entities and placeholder speakers.
  4. **Harness-Product Split**: Session hydration, matched-turn `±N` windowing, speaker isolation, and budget packing live in Python benchmark scripts rather than BoatMem's Rust/MCP product surface.

### Governing Design Axioms (Bitter Lesson & Governance Alignment)

1. **Anti-Compression Gate (L2 Canonical Ledger as Sole Source of Truth)**: Never replace verbatim records with lossy LLM-compressed summaries or wikis as authoritative answer sources. Pre-compression for unknown future queries loses fine-grained fields and degrades frontier models (empirically shown on CL-Bench and confirmed by full-history write-time LLM cost estimates of ~50.5M tokens on LME-S).
2. **Closed-Loop Retrieval First (0-LLM-Write Baseline)**: Before adding any LLM-compiled right-brain projection, expose native closed-loop verbatim primitives (`list_sessions`, `timeline`, `read_window`, `query_structured`, `compile_evidence_packet`) so frontier agents can inspect raw ledger spans deterministically at zero write-time LLM cost.
3. **Right-Brain Strictly Scoped to `L0 Hot Cache + L1 High-Scent Index`**: Every right-brain artifact lives in disposable, rebuildable `cortex.db` and serves only to (a) maintain a stable, cacheable ambient prefix (`L0`), and (b) provide high-information-scent pointers (`L1`) that reduce hop count and bridge pure-lexical blind spots (Chinese spoken semantics, global summarization, long-horizon event ordering, implicit personalization)—never substituting for verbatim verification.
4. **Frontier-Model Positive-Delta Gate**: Every L1/L0 cognitive layer must demonstrate statistically positive paired gain **on frontier models over the Stage 1 0-LLM closed-loop baseline**—rejecting "weak-model crutches" that become negative assets as backbone models improve.

---

## 2. Architecture Overview: Left-Brain L2 × Dual-Track Execution × Right-Brain `cortex.db`

### 2.1 Storage Separation & Authority Lattice

| Layer | Store | Mutability | Contents | Authority Grade |
|---|---|---|---|---|
| **L2 Canonical Evidence (Left Brain)** | `ledger.db` (SQLite ACID, Ledger Schema v5) | Append-only + cryptographic shredding | Verbatim revisions, turn-level `record_occurrences` (UTF-8 spans, `quote_sha256`, speaker, three-date metadata), `anchors`, `entities`, formal rulings, `forget_rules`/`forget_receipts` | `formal_evidence` > `attributed` > `hearsay` |
| **L2 Lexical/Vector Projection** | `search.db` (Index Schema v5) | Disposable rebuildable | BM25+IDF FTS5 + semantic embeddings + forget watermark | Projection of L2 |
| **L0 Hot Cache (Right Brain)** | `cortex.db` (Cortex Schema v1) | Disposable rebuildable | Stable ambient prefix (≤4k tokens, Prompt-Cache friendly): perspective-scoped implicit preferences (with observer, trigger context, counterexamples, TTL), verbatim long-term user instructions, active commitments/conflicts summary | `inferred` / `attributed` (explicitly tagged; never promoted to fact without explicit human ruling) |
| **L1 High-Scent Index (Right Brain)** | `cortex.db` (Cortex Schema v1) | Disposable rebuildable | Three pointer-only indices: (A) decontextualized turn keys + semantic vectors; (B) sparse heterogeneous graph for bounded local PPR; (C) bounded segment event tree (`day/week/month × stable_topic_key`) | `derived` (pointer-only; verbatim expansion mandatory for factual answers) |

**Monotonic Epistemic Algebra (Anti-Laundering Invariant)**:
- Ordering: `formal_evidence > attributed > hearsay > derived > inferred`.
- Any derived artifact inherits `min(epistemic_level(inputs))`, strictly capped at `derived` or `inferred`.
- `independent_event_count` is computed **exclusively by the engine** from distinct L2 `source_family_hash` values; models never author or increment support counts.
- AI responses, cross-host re-ingestions, and ambient brief echoes carry `origin = derived` and can never increase independent evidence count or self-promote into L2 facts.

---

## 3. Native Closed-Loop Primitives & Unified Product Surface (Stage 1)

All context assembly logic currently residing in evaluation scripts MUST be implemented natively in Rust (`boatmem-store` / `boatmem-search` / `boatmem-mcp`) so CLI, MCP, and third-party hosts share one verifiable contract.

### 3.1 Turn-Level Verbatim Addressing (Zero-LLM Ingest Upgrade)
Conversational ingestion MUST emit one `record_occurrence` per turn (or bounded turn unit) bound to its parent `source_revision`:
- `occurrence_id` (deterministic stable turn key, e.g., `occ:<scope>:<session_id>:<turn_id>`)
- Exact UTF-8 `[start_byte, end_byte)` and `quote_sha256`
- Explicit `speaker` role (`user | assistant | <canonical_speaker>`)—hard speaker isolation at storage level
- **Three-Date Metadata**:
  - `observed_utc_us`: session/message timestamp
  - `referenced_from_utc_us` / `referenced_to_utc_us` + `date_precision`: normalized absolute event range when deterministically parseable (raw relative expression preserved verbatim)

### 3.2 Native Closed-Loop Read Primitives (MCP & CLI)
1. **`list_sessions(scope, entity_id?, topic?, valid_from?, valid_to?, as_of, limit, cursor)`**
   - Deterministic metadata enumeration of visible sessions/episodes with date range, turn count, participants, and coverage receipt (`traversed / total`).
2. **`timeline(scope, entity_id?, topic?, valid_from?, valid_to?, as_of, limit, cursor)`**
   - Chronologically ordered turn/event occurrences honoring `(valid_at, known_seq)` and `forget_watermark`, preserving honest `date_precision` (partial order when dates overlap or are unknown).
3. **`read_window(occurrence_id, before_turns, after_turns, max_bytes?, as_of)`**
   - Fetches exact verbatim surrounding turns from the canonical revision, explicitly tagging `[USER]` vs `[ASSISTANT]` / speaker labels, eliminating character-budget truncation blind spots.
4. **`query_structured(as_of, operator, filters)`**
   - Bounded, read-only deterministic queries over visible L2 records/commitments/conflicts/entities (no arbitrary write SQL; strict `as_of` and forget barrier enforcement).
5. **`compile_evidence_packet(query, mode: fast | deep, budget_tokens, as_of, profile)`**
   - Single versioned host contract returning an `EvidencePacket`:
     - `watermark`: `{store_id, known_seq, ledger_root, forget_watermark, cortex_compiled_through_seq}`
     - `ambient_prefix` (`S1`): stable L0 Hot Cache block (cacheable across turns)
     - `operator_table` (`S2`): deterministic structured items (enumeration / timeline / state values) with explicit coverage receipt (`traversed N/M`, `uncertain k`)
     - `verbatim_evidence` (`S3`): hydrated full-turn L2 quotes with `occurrence_id`, byte span, `quote_sha256`, `speaker`, three-date tags, `epistemic_level`, and explicit `counterexamples`/`conflicts`
     - `uncompiled_tail` (`S4`): verbatim L2 hits from `(cortex_compiled_through_seq, known_seq]` ensuring zero lag-induced blind spots
     - `cost_receipt`: exact token/byte counts and latency breakdown

### 3.3 Dual-Track Execution Routing
- **Fast Track (`mode=fast`, target `<50 ms` p50, 0-LLM)**: `L0` stable prefix + `L2` BM25/Chinese semantic hybrid search + optional 1-hop `L1` pointer expansion → single-pass `EvidencePacket`. Preserves interactive foreground latency and prompt caching.
- **Deep Track (`mode=deep`, bounded 1–3 hops)**: Triggered deterministically for aggregation/counting/ordering/multi-hop/global-summary intents or explicit request. Uses native closed-loop primitives (`search → list_sessions/timeline → read_window`) + deterministic set deduplication/arithmetic verification + post-answer 0-LLM numeric/entity grounding check.

---

## 4. Disposable Right-Brain `cortex.db` Contract (Stages 2–3)

### 4.1 Core Schema Invariants (SQLite `WAL`, `PRAGMA secure_delete = ON`)
`cortex.db` is strictly disposable—deleting and replaying it from `ledger.db` + content-addressed compilation cache produces an identical root hash.

1. **Content-Addressed Compilation & Dual-Dependency Tables**:
   - `cortex_meta(store_id, ledger_root, compiled_through_seq, forget_watermark, ruleset_version, schema_version)`
   - `cortex_nodes(node_id, layer /* L0|L1_key|L1_edge|L1_tree */, kind, scope, target_key, basis_max_seq, valid_from_utc_us, valid_to_utc_us, epistemic_level, payload_json, encryption_mode /* plaintext|reserved_keyed */, key_id, model_version, prompt_sha256, status)`
   - **`cortex_read_inputs(node_id, input_kind, input_id, input_seq, source_family_hash)`** — **Mandatory Complete Read Set**: recorded automatically by the execution harness from every L2 input fed into the compiler (models cannot omit inputs). Controls hard-forget cascading, historical `as_of(D, K)` visibility, and cache invalidation.
   - **`cortex_minimal_support(node_id, occurrence_id, start_byte, end_byte, quote_sha256, role)`** — **Minimal Citation Set**: controls UI/Reader citations and grounding verification.

2. **L1 High-Scent Index Modules (All Pointer-Only, Independently Ablatable)**:
   - **L1-A (Decontextualized Multi-Key + Chinese Semantic Bridge)**: Generates self-contained search keys resolving pronouns/relative times (preserving raw text and ambiguous candidates verbatim) + WeMM semantic vectors pointing back to L2 `occurrence_id`.
   - **L1-B (Sparse Heterogeneous PPR Graph)**: Replaces `associations.rs` blind BFS. Nodes = `{occurrence/passage, canonical_entity, event_mention}`; edges = `{participates, refers_to, same_event_candidate, state_transition, precedes, supports, contradicts}` (never dense pairwise co-occurrence). Online query runs budgeted Personalized PageRank over the `(D, K)`-visible subgraph with **IDF degree damping**, **hard exclusion of ego-hub entities**, and **placeholder speaker blocklist**.
   - **L1-C (Bounded Segment Event Tree)**: Deterministic hierarchy (`episode leaf → day → week → month` × `stable_topic_key` + alias map; zero non-monotonic re-clustering). Each internal node stores only `{start_state, key_changes, counterexamples, open_threads, leaf_seq_range}`. Appends and single-leaf hard-forgets touch strictly $O(\log N)$ nodes along the root path.

3. **L0 Hot Cache (Ambient Prefix & Implicit Personalization)**:
   - Extends the reflection sidecar lifecycle (cross-day & cross-session recurrence gate, 30-day TTL, conflict auto-suspension, max active budget ≤4k tokens).
   - Stores perspective-scoped hypotheses (`observer_entity`, `subject_entity`, `trigger_context`, `counterexamples`, `independent_source_families`).
   - Adds ledger-governed **concept-level rejection** (`concept_deny`) alongside exact `rejection_signature`, preventing paraphrased, cross-language, or cross-host resurrection after explicit denial.

### 4.2 Hard-Forget, Privacy, & `--erasable` Boundary
1. **`--erasable` High-Sensitivity Exemption**: Any source imported with `--erasable` MUST NOT be sent to external LLM compilers and MUST NOT materialize plaintext in `cortex.db` (remains strictly in encrypted left-brain `ledger.db` unless future `encryption_mode = keyed` is explicitly enabled).
2. **Zero-Window Hard-Forget Read Barrier**: Every read exit (`L0`, `L1`, `compile_evidence_packet`, host brief) validates `cortex_meta.forget_watermark == ledger.forget_watermark` and checks `cortex_read_inputs` against active `forget_rules`. On mismatch or busy state, reads **fail closed** by bypassing affected `cortex.db` rows and falling back to verbatim L2.
3. **Physical Scrub & Bounded Rebuild**: On forget outbox events, `cortex.db` deletes every node referencing the forgotten input via `cortex_read_inputs` under `PRAGMA secure_delete = ON`, purges matching entries from compilation/embedding caches, truncates WAL, and recomputes only the $O(\log N)$ affected tree branches from surviving leaves.

### 4.3 `fused.rs` Metadata Preservation Fix
`SearchService::search_fused` MUST stop stripping `path`, `counterexamples`, `derivation_inputs`, and explicit non-fact authority badges from association hits when fusing channels.

---

## 5. Evaluation Hygiene & Staged Engineering Gates

### Anti-Contamination Protocol (Mandatory for All `v0.1.0-rc3+` Benchmarks)
1. **Sealed Compilation**: For any run using `cortex.db`, compile strictly from the question-visible history prefix `(known_seq)` **without loading questions or question dates**, record `cortex` root hash in `FreezeManifest`, and open `cortex.db` read-only during QA (any write invalidates the run).
2. **Cost & Model Accounting**: Report `ingest/compile tokens` and `query tokens` separately; evaluate paired runs on identical Reader, Judge, temperature, and token budget; report paired 95% confidence intervals and McNemar significance.
3. **Zero Benchmark-Specific Branches**: Automated gate forbidding dataset-name branches inside `boatmem` crates; resolution policies must be generic declared query parameters.

### Staged Roadmap & Falsification Gates

| Stage | Scope | Hard Acceptance Gates | Stop / Falsification Condition |
|---|---|---|---|
| **Stage 0: Measure & Unblock** (0-LLM write) | Fix LoCoMo turn-level ingestion; remove `question_date` from observer cache keys; harden reflection-sync SQLite lock handling; diagnose `mab-ar-1000` `longmemeval_s*` errors; run 4-way Oracle attribution (live / gold-session / gold-turn / verified-event-table) | 100% per-question prompt-span & miss-category accounting; zero crash under SQLite lock contention | If injecting gold verbatim spans still fails broadly, fix Reader prompt/arithmetic/gold-disputes before building graphs |
| **Stage 1: Native Closed-Loop + Fast/Deep** (0-LLM write) | Ship `list_sessions`, `timeline`, `read_window`, `query_structured`, `compile_evidence_packet` in Rust/MCP; retire Python harness hydration | LME-S multi-session `96/121` → **≥108/121** (overall ≥451/500, target 93%+); LoCoMo `dia` R@5 `44.2%` → **≥65%**, jury acc `83.2%` → **≥88%**; Fast track p95 ≤1.2× `rc2` | Establishes the **0-LLM closed-loop ceiling**; any task solved here requires zero Stage 2 write-time LLM overhead |
| **Stage 2: L1 High-Scent Projections** (`cortex.db`, ablated) | Replace `associations.rs` BFS with IDF-damped ego-excluded PPR; add bounded segment event tree & decontextualized turn keys | **Strictly positive delta over Stage 1 on frontier Reader**: LoCoMo multi-hop **≥75%**; MAB-CR MH 32k/64k **≥82/86** (beating same-LLM long-context at ≤25% tokens); BEAM summary nugget & ordering τ-b **+0.10**; `detective_qa` **≥36/71** | Drop PPR if it fails to beat "turn-level + entity bridge"; reject any tree summary that improves recall only by inflating tokens or hurting evidence precision |
| **Stage 3: L0 Persona + Cross-Host + Red-Team Governance** | Upgrade reflection sidecar to perspective-scoped L0 prefix (≤4k tokens) + concept-level deny; unify multi-host clients on `compile_evidence_packet`; run standard backbone (`gpt-4o`/`gpt-5-mini`) cross-system baseline | PersonaMem v2 **+10 pp** over no-profile same-Reader (zero over-personalization on irrelevant tasks); BEAM instruction inclusion **≥95%**; **G-F Governance 100% pass** (canary hard-forget 0 hits across all stores/caches/exports; 50 random `known_seq` replays bit-exact; 10-turn epistemic laundering red-team 0 promotion; dual-host identical packet & revocation sync) | Any single G-F governance failure blocks merge unconditionally |
