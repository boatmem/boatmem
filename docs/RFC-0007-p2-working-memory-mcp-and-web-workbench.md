# RFC-0007: Working Memory Core, 3-Layer Agent MCP, & Read-Only Web Workbench

- **Status**: Accepted (`v0.1.0` pre-release milestone; builds on RFC-0006 `Ledger Schema v5`)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-mcp`, `boatmem` CLI & embedded Web workbench
- **Compatibility**: Preserves `schema_version = 5` (no schema version bump), freezes `v1`–`v4` compatibility, preserves all 88 existing P1/M0–M4 tests unchanged, and keeps default `boatmem serve --stdio` (`--profile legacy`) at the exact 5-tool staging-only surface.

## 1. Goals

P1 eliminated $O(N^2)$ write / $O(N)$ read replay, added incremental `index sync`, upgraded search to true BM25+IDF with adaptive routing, and established cryptographic shredding hard-forget on `schema_version = 5`.

P2 activates the **Working Memory OS Core** on top of the locked `schema_version = 5` tables so AI agents can read and maintain structured long-term memory directly across sessions—without human card-review friction—while keeping formal high-stakes rulings behind the Lane C approval fence:

1. **First-Class Working Memory & Bidirectional Commitments**: Activate `memory_items`, `item_evidence`, `commitments`, and `memory_edges` (`EVOLVES` 4-way lineage + relation edges) as canonical append-only ledger rows with full `Ledger::replay`, `store_checkpoints`, `projection_outbox`, and `hard_forget` integration.
2. **Deterministic Layer-1 Working Set (`get_context`)**: Assemble a bounded, bitemporal working set strictly separated into `facts_and_preferences`, `commitments` (with explicit `promisor` / `promisee` direction and overdue status), `conflicts`, `observations` (isolated track reserved for P3 reflection workers), and `coverage_gaps`.
3. **Progressive 3-Layer Agent MCP (`--profile agent`)**: Expose an 8-tool agent surface (`get_context`, `search`, `get_memory`, `get_evidence`, `get_state`, `compile_topic`, `remember`, `submit_candidate`) cleanly separating Lane B working-memory commits (`remember`) from Lane C formal rulings (`submit_candidate`), while keeping `--profile legacy` (default) at the exact 5 M0–M4 tools.
4. **BI-Style Lightweight Read-Only Web Memory Workbench (`boatmem web`)**: Replace the review-first UI with a clean, browser-opened, light-mode analytical BI workbench (5 primary read-only views + linked 3-pane evidence/lineage inspection drawer, zero external network dependencies, strict CSP, `127.0.0.1` only), while preserving all existing `/api/review/*` endpoints for backward compatibility.

## 2. Canonical Protocol Rows (`boatmem-protocol`)

All P2 mutations are committed through canonical append-only `Transaction` rows (`schema_version >= 5`; rejected with `SCHEMA_VERSION` on `v1`–`v4` stores):

### 2.1 `Row::MemoryItem(MemoryItem)`
- `item_id: String` (immutable primary key)
- `kind: MemoryKind` (`fact | episode | preference | commitment | case | skill`)
- `subject_key: String` (canonical topic/entity/domain grouping key)
- `scope: String` (partition scope, e.g. `personal`, `work`, or topic slug)
- `title: String` (short scannable title, non-empty, bounded length)
- `body_text: Option<String>` (mutually exclusive with or paired with `body_blob_sha256`; at least one must be present)
- `body_blob_sha256: Option<String>` (optional reference to an existing `blobs` or `erasable_payloads` digest)
- `epistemic_level: EpistemicLevel` (`hearsay | attributed | formal_evidence`)
- `date_precision: DatePrecision` (`year | month | day | second | microsecond | unknown`)
- `occurred_from_utc_us: Option<i64>`, `occurred_to_utc_us: Option<i64>` (when the event happened; `occurred_to >= occurred_from` if both set)
- `valid_from_utc_us: Option<i64>`, `valid_to_utc_us: Option<i64>` (validity interval; `valid_to >= valid_from` if both set)
- `expires_utc_us: Option<i64>` (optional TTL expiry)
- `author: String` (agent or user actor identifier)
- `status: MemoryStatus` (`active | superseded | expired | retracted | forgotten`; new items start `active`)

### 2.2 `Row::ItemEvidence(ItemEvidence)`
- `item_id: String` (must reference an existing or same-tx `MemoryItem`)
- `anchor_id: Option<String>` (must reference an existing non-forgotten `Anchor` when set)
- `occurrence_id: Option<String>` (must reference an existing non-forgotten `RecordOccurrence` when set; at least one of `anchor_id` / `occurrence_id` required)
- `role: ItemEvidenceRole` (`primary | supporting | counter | execution_receipt`)
- `source_family_hash: String` (deduplicates repeated forwards/copies of the same underlying message or document; primary key is `(item_id, source_family_hash, role)`)

### 2.3 `Row::Commitment(Commitment)`
- `item_id: String` (must reference an existing or same-tx `MemoryItem` with `kind == MemoryKind::Commitment`)
- `promisor_entity_id: String` (who made the commitment)
- `promisee_entity_id: String` (to whom the commitment was made)
- `matter_key: String` (topic/deliverable key)
- `condition_text: Option<String>`
- `due_utc_us: Option<i64>`
- `fulfillment_status: FulfillmentStatus` (`proposed | committed | fulfilled | cancelled | contested`)
- `status_anchor_id: Option<String>` (optional anchor grounding the current status)

### 2.4 `Row::CommitmentUpdate(CommitmentUpdate)`
Append-only state transition for an existing `Commitment`:
- `update_id: String` (unique idempotency ID)
- `item_id: String` (existing `Commitment`)
- `fulfillment_status: FulfillmentStatus`
- `condition_text: Option<String>` (if `Some`, updates condition)
- `due_utc_us: Option<i64>` (if `Some`, updates due date)
- `status_anchor_id: Option<String>` (must exist and not be hard-forgotten if `Some`)
- `actor: String`
- `rationale: String`

### 2.5 `Row::MemoryEdge(MemoryEdge)`
- `edge_id: String` (unique primary key)
- `from_id: String` (for `EVOLVES`: newer `item_id` pointing to older `to_id`)
- `to_id: String` (must exist in `memory_items` and `from_id != to_id`)
- `edge_kind: MemoryEdgeKind` (`evolves_replaces | evolves_enriches | evolves_confirms | evolves_challenges | owns | depends_on | applies_to | relates_to`)
- `scope: String`
- `valid_from_utc_us: Option<i64>`, `valid_to_utc_us: Option<i64>`
- `authority_grade: AuthorityGrade` (`agent | owner | formal_evidence`)
- `basis_anchor_id: Option<String>` (must exist and not be hard-forgotten when set)
- `rationale: String`

### 2.6 Semantics & Invariants
1. **4-Way `EVOLVES` Semantics**:
   - `evolves_replaces`: Marks `to_id` as `superseded` for `tx_seq >= edge.tx_from_seq` (and closes `to_id`'s effective `valid_to_utc_us` if `edge.valid_from_utc_us` is set and earlier), while keeping `to_id` fully readable for historical `as_of(D, K)` queries.
   - `evolves_enriches` / `evolves_confirms`: Both `from_id` and `to_id` remain `active`, linked in lineage order.
   - `evolves_challenges`: Marks the pair as an active conflict surfaced in `get_context.conflicts` without deleting either item.
2. **Evidence Grounding & Hard-Forget Propagation**:
   - Inserting `ItemEvidence` automatically records a corresponding `derivation_inputs` edge (`derived_kind = 'memory_item'`, `derived_id = item_id`, `input_kind = 'anchor' | 'occurrence'`, `input_id = ...`) unless already present.
   - If any input referenced by `ItemEvidence` or `body_blob_sha256` is hard-forgotten via `forget_rules(mode='hard_forget')`, or if the `memory_item` itself is targeted by `forget_rules(target_kind='memory_item', mode='hard_forget')`, the item and its commitment/edges are **completely excluded** from `get_context`, `get_memory`, `list_commitments`, `get_lineage`, and all Web workbench endpoints (returning `FORGOTTEN` on direct lookup by `item_id`).
   - `audit_retract` on `target_kind = 'memory_item'` marks the item `retracted` for `current` views while preserving historical auditability at earlier `known_seq`.
3. **Lane Separation (Never Auto-Rule)**:
   - Lane B `remember` writes ONLY `MemoryItem`, `ItemEvidence`, `Commitment`, `CommitmentUpdate`, `MemoryEdge`, and `DerivationInput`. It can NEVER create or modify Lane C `Decision`, `Claim`, `Event`, `Review`, or `Ruling` rows.
4. **Full Replay & Checkpoint Parity**:
   - `Ledger::replay`, `Store::verify_store` (`verify-db`), and `store_checkpoints` incremental `state_digest` MUST cover `memory_items`, `item_evidence`, `commitments`, `memory_edges`, and `CommitmentUpdate` state transitions deterministically.
   - Note on `schema_v5.sql` triggers: `memory_items`, `commitments`, and `memory_edges` are materialized projections of the append-only `transactions` log; updates to `memory_items.status` / `valid_to_utc_us` (from `evolves_replaces`, `audit_retract`, or `hard_forget`) and `commitments.fulfillment_status` (from `CommitmentUpdate`) occur ONLY inside `Store::write` as part of an authenticated transaction committing the causal row, and `Ledger::replay` independently reconstructs identical state from `transactions` alone.

## 3. Store & Query Contracts (`boatmem-store`)

### 3.1 Write APIs
- `Store::remember(wall_utc_us, RememberInput) -> Result<RememberReceipt>`:
  - Atomically commits a new `MemoryItem` (or a `CommitmentUpdate` to an existing commitment), attaches `ItemEvidence` (deduplicated by `source_family_hash`), optional `Commitment`, optional `MemoryEdge` list, and `DerivationInput` lineage links.
  - Validates that no referenced `anchor_id`, `occurrence_id`, `body_blob_sha256`, or `to_id` is hard-forgotten (`FORGOTTEN`).
  - Emits `projection_outbox` entries (`event_kind = 'memory_item'`) and updates `store_checkpoints`.
  - Runs in $O(\text{batch} \cdot \log N)$ via `indexed` point queries (zero full-ledger replay!).

### 3.2 Read APIs (All Bitemporal at `(valid_at_utc_us, Known)`)
1. `Store::get_context(valid_at_utc_us, known, &ContextQuery) -> Result<ContextBundle>`:
   - `ContextQuery`: `{ topic: Option<String>, scope: Option<String>, entity_id: Option<String>, query: Option<String>, limit: usize (default 20, max 100), include_superseded: bool (default false) }`
   - Output `ContextBundle`:
     - `view: View` (`store_id`, `known_seq`, `valid_at_utc_us`, `snapshot_root`)
     - `facts_and_preferences: Vec<ContextMemoryCard>` (active `fact | preference | episode | case | skill` filtered by `scope`/`topic`/`entity_id`/`query`, excluding expired/superseded/retracted/forgotten items; each card includes `item_id`, `kind`, `subject_key`, `scope`, `title`, `body_excerpt`, `epistemic_level`, `date_precision`, `occurred_from_utc_us`, `occurred_to_utc_us`, `status`, `evidence_count`, `source_family_count`, `evolves_count`, `challenged: bool`)
     - `commitments: Vec<CommitmentCard>` (active open commitments `proposed | committed | contested`, with `direction: Option<"outgoing" | "incoming" | "self">` when `entity_id` is supplied, `overdue: bool`, `promisor_entity_id`, `promisee_entity_id`, `matter_key`, `due_utc_us`, `fulfillment_status`, `title`, `condition_text`)
     - `conflicts: Vec<ConflictCard>` (active `evolves_challenges` pairs + `contested` commitments + contested formal decisions in scope)
     - `observations: Vec<Value>` (strictly separated track — always `[]` in P2, populated by P3 isolated reflection workers)
     - `coverage_gaps: Vec<CoverageSummary>` (explicit source/scope coverage from `coverage_records`, including `latest_evidence_utc_us` and `status: complete | partial | missing`)
2. `Store::get_memory(valid_at_utc_us, known, item_id) -> Result<MemoryDetail>`:
   - Returns full `MemoryItem`, optional `Commitment` (with full update history), deduplicated `ItemEvidence` list (with `source_family_hash`), incoming & outgoing `MemoryEdge` lineage (`EVOLVES` chain + relations), and `FORGOTTEN` error if hard-forgotten.
3. `Store::list_memories(valid_at_utc_us, known, &MemoryFilter) -> Result<MemoryList>`:
   - Paginated filter by `kind`, `scope`, `subject_key`, `status`, `epistemic_level`, `query` (substring/token match on title/body), `limit`, `offset`.
4. `Store::list_commitments(valid_at_utc_us, known, &CommitmentFilter) -> Result<CommitmentList>`:
   - Filter by `entity_id` (either party, returning `direction`), `promisor_entity_id`, `promisee_entity_id`, `matter_key`, `fulfillment_status`, `overdue_only`, `limit`, `offset`.
5. `Store::workbench_overview(valid_at_utc_us, known) -> Result<WorkbenchOverview>`:
   - Single fast SQL aggregation returning counts (`active_memories`, `by_kind`, `open_commitments`, `overdue_commitments`, `active_conflicts`, `entities_total`, `occurrences_total`, `revisions_total`, `pending_candidates`, `coverage_complete`, `coverage_partial`, `coverage_missing`), `schema_version`, `view`, recent active memories (top 8), urgent/overdue commitments (top 8), and coverage rows.

## 4. Progressive 3-Layer MCP Surface (`boatmem-mcp`) & CLI

### 4.1 MCP Profiles
- `McpProfile::Legacy` (default for `boatmem serve --stdio` and `Server::new`):
  - Exact 5 tools: `search`, `get_evidence`, `get_state`, `compile_topic`, `submit_candidate`.
  - Rejects `remember`, `get_context`, `get_memory` as unknown tool.
- `McpProfile::Agent` (`boatmem serve --stdio --profile agent`):
  - Exposes 8 progressive 3-layer tools:
    1. `get_context` (Layer 1: working set)
    2. `search` (Layer 2: BM25/adaptive record & revision search, entity lookup, entity timeline)
    3. `get_memory` (Layer 2: fetch one item with EVOLVES lineage & evidence, OR list memories/commitments by filters)
    4. `get_evidence` (Layer 3: exact byte span from occurrence/anchor/revision)
    5. `get_state` (Layer 3: formal decision replay)
    6. `compile_topic` (Layer 3: evidence-backed dossier)
    7. `remember` (Lane B: direct-commit `memory_item` / `commitment` / `EVOLVES` edge / `commitment_update`)
    8. `submit_candidate` (Lane C: stage formal rows for human CAS review)
  - All schemas enforce `additionalProperties: false` and strict watermark validation.

### 4.2 CLI Additions (`boatmem`)
- `boatmem remember --db <DB> --file <JSON>` (reads a `RememberInput` JSON payload, commits atomically, prints receipt JSON)
- `boatmem context --db <DB> [--topic <T>] [--scope <S>] [--entity-id <E>] [--query <Q>] [--limit <N>] [--valid-at <ISO>] [--known-seq <K>]`
- `boatmem memory --db <DB> (--item-id <ID> | [--kind <K>] [--scope <S>] [--subject <SUBJ>] [--status <ST>] [--query <Q>])`
- `boatmem commitments --db <DB> [--entity-id <E>] [--promisor <P>] [--promisee <P>] [--matter <M>] [--status <S>] [--overdue]`
- `boatmem serve --db <DB> --index <INDEX> --stdio [--profile legacy|agent]`

## 5. BI-Style Read-Only Web Memory Workbench (`boatmem web`)

- Bound strictly to `127.0.0.1`, embedded HTML/CSS/JS, zero external network requests, strict CSP (`default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'`).
- **Aesthetic & Layout**:
  - Light analytical BI workbench inspired by clean modern data dashboards (neutral canvas `#f6f7f9`, crisp white cards `#ffffff` with `#e5e7eb` hairline borders, deep ink `#111827` text, calm indigo `#2563eb` primary accent, semantic status pills for `active / superseded / contested / overdue / complete / partial / missing`).
  - Top bar: Brand mark ("BoatMem Workbench"), global quick search input, watermark badge (`seq` + `valid_at` + `schema v5`), and clean 5-tab navigation:
    1. **Overview (`总览`)**: KPI cards (Memories, Open/Overdue Commitments, Conflicts, Entities, Coverage), urgent commitments table, recent memories list, coverage summary strip.
    2. **Memories (`记忆与演化`)**: 3-pane linked layout — Left filter rail (Kind, Scope, Status, Epistemic level), Center dense scannable table with honest `date_precision` labels & evidence counts, Right **Detail & EVOLVES Drawer** displaying full body, deduplicated evidence citations (click to load exact raw UTF-8 quote from `/api/evidence`), and interactive `EVOLVES` lineage timeline.
    3. **People & Commitments (`人物与承诺`)**: Left entity search/list with cross-topic timeline preview; Right bidirectional commitments panel (`All / Outgoing / Incoming / Overdue` filters, promisor → promisee badges, due date & status pills, click to open evidence quote).
    4. **Search (`检索透视`)**: Live BM25/adaptive search bar with unit/mode/topic/route controls, hit cards displaying `route_taken`, `bm25_score`, `coverage_ratio`, `support_status`, full window excerpt, and one-click raw evidence inspection.
    5. **Coverage & Audit (`覆盖与账本`)**: Source coverage table (`complete / partial / missing` with expected vs covered windows), active `EVOLVES(challenges)` conflicts list, topic dossier viewer (`/api/topics` + `/api/compile`), and ledger watermark metadata.
  - **Backward Compatibility**: All existing `/api/review/*`, `/api/candidates`, `/api/state`, `/api/evidence`, `/api/search`, `/api/topics`, `/api/compile`, `/api/timeline`, `/api/entities` routes remain 100% intact and tested; a subtle secondary "Formal Review" tab/badge only surfaces pending Lane C review items without obstructing the default read-only workbench.
  - **New Read-Only Web APIs**:
    - `POST /api/workbench/overview`
    - `POST /api/workbench/context`
    - `POST /api/workbench/memories`
    - `POST /api/workbench/memory`
    - `POST /api/workbench/commitments`

## 6. Objective P2 Acceptance Gates

1. **Zero Regression**: All 88 existing tests pass unchanged (including `stdio_mcp_exposes_five_tools_and_only_stages_writes`, `cli_and_mcp_share_entity_resolution_and_preserve_five_tools`, `local_web_serves_embedded_assets_and_only_reviews_with_local_origin_and_cas`, `web_preview_snooze_cas_and_committed_dossier_timeline_readback`, and all P1 tests).
2. **Working Memory & 4-Way `EVOLVES` Proof**:
   - Committing `fact`, `episode`, `preference`, `commitment` items with grounded `ItemEvidence` deduplicates repeated forwards by `source_family_hash`.
   - `evolves_replaces` marks older item `superseded` at `>= tx_seq` while `as_of` at earlier `known_seq` still returns the older item as `active`.
   - `evolves_challenges` surfaces the conflict in `get_context.conflicts` without erasing either item.
   - `evolves_enriches` / `evolves_confirms` preserve both active and expose full lineage in `get_memory`.
3. **Bidirectional Commitment Proof**:
   - Filtering by `entity_id` accurately distinguishes `outgoing` (`promisor == entity_id`) vs `incoming` (`promisee == entity_id`), tracks `proposed -> committed -> fulfilled/cancelled/contested` transitions via `CommitmentUpdate`, and flags overdue open commitments accurately at `valid_at`.
4. **Hard-Forget & Replay Parity Proof**:
   - Hard-forgetting a source revision or `memory_item` removes it (and any derived `memory_item` via `derivation_inputs`) from `get_context`, `get_memory`, `list_commitments`, and all Web workbench endpoints, returning `FORGOTTEN` on direct lookup.
   - `boatmem verify-db` passes full offline `Ledger::replay` parity on stores containing P2 memory items, commitments, updates, edges, and hard-forgets.
5. **3-Layer MCP Profile Proof**:
   - `--profile legacy` exposes exact 5 tools and rejects `remember` / `get_context`.
   - `--profile agent` exposes exact 8 tools; `remember` commits directly and is immediately readable on the next `get_context` call without human review, while formal `Decision` rows remain unreachable from `remember` (Lane C fence intact).
6. **Web Workbench API & Visual Verification**:
   - All 5 new `/api/workbench/*` endpoints pass strict Host/Origin/CSP/read-only tests.
   - Live browser verification (`preview_open` + `preview_snapshot`) confirms clean light-mode BI rendering across desktop and mobile viewports with zero console errors.
7. **Code Quality**: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release` all green.
