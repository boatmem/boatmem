# RFC-0008: Isolated B-Tier Observations, Case-to-Skill Evolution, & Episodic Memoir Views

- **Status**: Accepted (`v0.1.0` pre-release milestone; builds on RFC-0006 `Ledger Schema v5` & RFC-0007)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-compile`, `boatmem-mcp`, `boatmem` CLI & embedded BI Web workbench
- **Compatibility**: Preserves `schema_version = 5` (zero schema version bump), preserves `v1`–`v4` compatibility and P1/P2 v5 store upgrades in place, keeps default `boatmem serve --stdio` (`--profile legacy`) at 5 tools and `--profile agent` backward-compatible while adding P3 observation/skill/memoir capabilities and capability-isolated `--profile reflection-worker`.

## 1. Goals

P1 delivered the verifiable $O(\text{batch} \cdot \log N)$ hotpath, incremental `index sync`, BM25+IDF + adaptive routing, and cryptographic shredding hard-forget. P2 activated working memory (`memory_items`), bidirectional `commitments`, 4-way `EVOLVES`, `get_context`, 3-layer `--profile agent` MCP, and the BI-style read-only Web workbench.

This milestone completes the Ledger Schema v5 cognitive architecture on the locked `schema_version = 5` tables:

1. **Capability-Isolated B-Tier Reflections (`observations`)**:
   - Allow background AI reflection workers to synthesize cross-event patterns, relationship evolution, stage narratives, risk hypotheses, and skill candidates (`observations` table) backed by explicit multi-event `derivation_inputs`.
   - Enforce **hard capability isolation**: background workers connect via `--profile reflection-worker`, which holds ONLY read tools + `record_observation` and can **never** mutate `fact`, `preference`, `episode`, `commitment`, `case`, `skill`, or formal `decision` authority.
   - Surface active `observations` strictly inside `get_context.observations` (never blended into `facts_and_preferences`), always carrying `independent_event_count`, `counterexamples`, `model_version`, `ruleset_version`, and evidence lineage.
2. **One-Shot Permanent Owner Rejection (`observation_reject`)**:
   - Rejecting an observation by stable `observation_id` (via `ForgetRule { mode: "observation_reject", target_kind: "observation", ... }`) permanently marks the observation `retracted` AND records its canonical `rejection_signature` (`sha256(target_key || kind || sorted_input_ids || normalized_claim_fingerprint)`).
   - Any subsequent attempt by a reflection worker to re-emit an observation with the same `rejection_signature` (even under paraphrased `summary` text!) is deterministically rejected with `REJECTED_OBSERVATION`, while leaving all underlying source evidence intact.
   - Hard-forgetting any input referenced in an observation's `derivation_inputs` cascades via `derived_invalidations` to mark the observation `invalidated` and exclude it from every read exit (`get_context`, `list_observations`, Web APIs, exports).
3. **Verified AI Self-Evolution (`case -> skill` via `case_skills`)**:
   - Activate `case_skills` for `MemoryKind::Case` and `MemoryKind::Skill` items with structured `preconditions`, `counterexamples`, `verification_receipt`, `source_case_ids`, and monotonic `version`.
   - Promoting a `skill` from one or more verified `case` items records `derivation_inputs` (`derived_kind = 'skill'`, `input_kind = 'memory_item'`, `input_id = case_id`) and optional `EVOLVES` edges when upgrading an earlier skill version.
   - Hard-forgetting an underlying source or `case` cascades invalidation to dependent `skill` items (and marks them `forgotten` / excluded across all reads).
4. **Honest Episodic Memoir & Stage Timeline Views**:
   - Add read-only memoir aggregation (`Store::memoir_timeline`) grouping `episode` / `fact` / `preference` items and `stage_narrative` observations cleanly by honest `date_precision` buckets (`year | month | day | undated`) without fabricating missing timestamps, keeping `source_family_hash` deduplication and exact source provenance clickable.
   - Extend the BI Web Workbench with dedicated **Observations (AI-Isolated)** and **Memoir & Skills** panels (read-only by default, with a clear visual badge separating AI observations from verified facts/commitments).
5. **P2 Follow-Up Polish**:
   - In `commitment_cards` (`boatmem-store/src/memory/read.rs`), support keyword matching against `body_blob_sha256` content when `body_text` is `None` (matching `memory_cards` behavior).

## 2. Canonical Protocol Rows (`boatmem-protocol`)

All P3 mutations are committed through canonical append-only `Transaction` rows (`schema_version >= 5`; rejected with `SCHEMA_VERSION` on `v1`–`v4` stores):

### 2.1 `Row::Observation(Observation)`
- `observation_id: String` (immutable primary key)
- `target_key: String` (entity, relationship, topic, or stage key)
- `kind: ObservationKind` (`relationship | pattern | stage_narrative | risk_hypothesis | skill_candidate`)
- `summary: String` (non-empty bounded synthesis text)
- `counterexamples: Vec<String>` (explicit counterexamples or caveats; may be empty for initial patterns but stored explicitly)
- `independent_event_count: u32` (`>= 1`, must match distinct deduplicated input evidence/events backing the observation)
- `span_from_utc_us: Option<i64>`, `span_to_utc_us: Option<i64>` (`span_to >= span_from` if both set)
- `scope: String`
- `model_version: String`, `ruleset_version: String` (non-empty provenance of the reflection worker)
- `status: ObservationStatus` (`active | retracted | invalidated`; new observations start `active`)
- `rejection_signature: String` (canonical SHA-256 hex digest computed over `(target_key, kind, scope, sorted_input_refs)` or provided as a 64-hex digest so paraphrased re-generation is blocked once rejected)

### 2.2 `Row::CaseSkill(CaseSkill)`
- `item_id: String` (must reference an existing or same-tx `MemoryItem` with `kind == MemoryKind::Case || kind == MemoryKind::Skill`)
- `record_kind: CaseSkillKind` (`case | skill`; must match the parent `MemoryItem.kind`)
- `preconditions: Vec<String>` (when this case/skill applies)
- `counterexamples: Vec<String>` (when this skill does NOT apply or previously failed)
- `verification_receipt: serde_json::Value` (JSON object recording test/command/outcome proof; must be a non-empty JSON object for `skill`)
- `source_case_ids: Vec<String>` (for `skill`: non-empty list of existing, non-forgotten `MemoryItem` IDs with `kind == MemoryKind::Case`; for `case`: empty or related prior case IDs)
- `version: u32` (`>= 1`; when a `skill` `evolves_replaces` an older `skill`, `version` must be strictly greater than the superseded skill's version)

### 2.3 Observation Rejection via `Row::ForgetRule`
- `ForgetRule { mode: "observation_reject", target_kind: "observation", target_key: observation_id, fingerprint_sha256: Some(rejection_signature), reason, authority }`
- Validates that `observation_id` exists in `observations` and `fingerprint_sha256` (if provided, or derived from the stored observation's `rejection_signature`) matches the target observation's `rejection_signature`.
- Marks `observations.status = 'retracted'` at `tx_seq >= rule.created_seq` (preserving historical `as_of` visibility at earlier `known_seq` while immediately removing it from current `get_context.observations` and blocking any future `Row::Observation` with the same `rejection_signature` with error code `REJECTED_OBSERVATION`).
- Does **NOT** touch or retract any underlying `source_revisions`, `anchors`, `record_occurrences`, or `memory_items`.

### 2.4 Hard-Forget & Replay Parity Invariants
- Recording an `Observation` MUST include at least one `DerivationInput` with `derived_kind = "observation"`, `derived_id = observation_id`, and `input_kind ∈ {"source_revision", "occurrence", "anchor", "memory_item"}` referencing an existing non-forgotten input.
- Recording a `CaseSkill` with `record_kind == Skill` automatically inserts `DerivationInput` edges (`derived_kind = "memory_item"`, `derived_id = item_id`, `input_kind = "memory_item"`, `input_id = case_id`) for every `case_id` in `source_case_ids` so hard-forgetting any source document or source `case` cascades directly through `derivation_inputs` to invalidate the derived `skill` (`memory_items.status = 'forgotten'`)!
- Hard-forgetting any input of an `Observation` (or directly hard-forgetting `target_kind = "observation"`) records `(derived_kind = "observation", derived_id = observation_id)` in `ForgetReceipt.invalidated_derived` and `derived_invalidations`, updates `observations.status = 'invalidated'`, excludes the observation from all read exits, and returns `FORGOTTEN` on direct lookup.
- Offline bundle export (`boatmem-compile::export`) fails closed with `FORGOTTEN` if any `observation` was hard-forgotten in the exported prefix (matching the P2 `memory_item` safeguard against plaintext leakage in `prefix.json`).
- `Ledger::replay`, `Store::verify_store` (`verify-db`), and `store_checkpoints` cover `observations`, `case_skills`, `observation_reject` rules, and cascading invalidation byte-for-byte.

## 3. Store & Query Contracts (`boatmem-store`)

### 3.1 Write APIs (All $O(\text{batch} \cdot \log N)$ via indexed SQLite)
- `Store::record_observation(wall_utc_us, ObserveInput) -> Result<ObserveReceipt>`:
  - `ObserveInput`: `{ observation: Observation, inputs: Vec<ObservationInputRef> }` where `ObservationInputRef = { input_kind: "source_revision" | "occurrence" | "anchor" | "memory_item", input_id: String }`.
  - Validates all inputs exist and are not hard-forgotten (`FORGOTTEN`).
  - Validates no active `observation_reject` rule matches `observation.rejection_signature` (`REJECTED_OBSERVATION`).
  - Atomically commits `[Row::Observation, Row::DerivationInput...]` + `projection_outbox(event_kind = 'observation')` + `store_checkpoints`.
- `Store::reject_observation(wall_utc_us, RejectObservationInput) -> Result<Transaction>`:
  - Appends `Row::ForgetRule` with `mode = "observation_reject"`, `target_kind = "observation"`, binding the observation's `rejection_signature`, updating `observations.status = 'retracted'`, and emitting `projection_outbox(event_kind = 'observation')`.
- `Store::remember(wall_utc_us, RememberInput)` (extended):
  - Accepts optional `case_skill: Option<CaseSkill>` alongside `item`, `evidence`, `commitment`, `commitment_update`, `edges`.
  - Validates `CaseSkill` invariants (`source_case_ids` exist, have `kind == Case`, are not forgotten; `skill` requires non-empty `verification_receipt` JSON object and `source_case_ids`; version increases when replacing an older skill) and automatically writes `derivation_inputs` from each `source_case_id` to `item_id`.

### 3.2 Read APIs (Bitemporal at `(valid_at_utc_us, Known)`)
- `Store::get_context(...)`:
  - Populates `ContextBundle.observations: Vec<ObservationCard>` with **active, non-retracted, non-invalidated** observations filtered by `scope` / `topic` (`target_key`) / `entity_id` / `query` (bounded by `limit`), strictly separate from `facts_and_preferences`, `commitments`, and `conflicts`.
- `Store::get_observation(valid_at_utc_us, known, observation_id) -> Result<ObservationDetail>`:
  - Returns full `Observation`, its `derivation_inputs`, and rejection metadata if retracted (`FORGOTTEN` if hard-forgotten/invalidated by hard-forget).
- `Store::list_observations(valid_at_utc_us, known, &ObservationFilter) -> Result<ObservationList>`:
  - Filter by `kind`, `target_key`, `scope`, `status`, `query`, `limit`, `offset`.
- `Store::get_memory(...)`:
  - Adds optional `case_skill: Option<CaseSkill>` to `MemoryDetail` when the item is a `case` or `skill`.
- `Store::list_skills(valid_at_utc_us, known, &SkillFilter) -> Result<SkillList>`:
  - Lists active (or filtered) `case` / `skill` items joined with `case_skills` metadata (`preconditions`, `counterexamples`, `verification_receipt`, `source_case_ids`, `version`, `evidence_count`).
- `Store::memoir_timeline(valid_at_utc_us, known, &MemoirFilter) -> Result<MemoirTimeline>`:
  - Groups active `episode`, `fact`, `preference` items and `stage_narrative` observations into ordered chronological buckets by honest `date_precision` (`year`, `month`, `day`, `undated`), preserving exact `date_precision`, `occurred_from_utc_us`, `occurred_to_utc_us`, `source_family_count`, and keeping `stage_narrative` observations clearly tagged `is_observation: true` (never disguised as facts).
- `Store::workbench_overview(...)`:
  - Adds `active_observations`, `skills_total`, `cases_total` to `WorkbenchCounts`, plus `recent_observations` (top 6 active isolated observations).

## 4. MCP Profiles (`boatmem-mcp`) & CLI

### 4.1 Three MCP Profiles
1. `McpProfile::Legacy` (`--profile legacy`, default): Unchanged 5 tools (`search`, `get_evidence`, `get_state`, `compile_topic`, `submit_candidate`).
2. `McpProfile::Agent` (`--profile agent`): Progressive 3-layer agent surface (10 tools total; adds P3 capabilities without breaking any P2 tool):
   - Layer 1: `get_context` (now includes isolated `observations`)
   - Layer 2: `search`, `get_memory` (includes `case_skill` + supports `observations` / `skills` / `memoir` queries), `list_observations` (or folded cleanly into `get_memory`? Keep clean: add `reject_observation` and `get_memoir` -> total 10, OR fold `memoir` & `observations` & `skills` reads into `get_memory` and add ONLY `reject_observation` -> **9 tools**! Let's specify **9 crisp tools** for `--profile agent`: `get_context`, `search`, `get_memory` [supports `item_id`, `memories`, `commitments`, `observations`, `observation_id`, `skills`, `memoir`], `get_evidence`, `get_state`, `compile_topic`, `remember` [supports `case_skill`], `reject_observation`, `submit_candidate`!)
3. `McpProfile::ReflectionWorker` (`--profile reflection-worker`): **Capability-isolated background worker surface (5 tools)**:
   - Read-only: `get_context`, `search`, `get_memory`, `get_evidence`
   - Write-only (isolated): `record_observation`
   - **Hard security invariant**: `--profile reflection-worker` MUST reject `remember`, `submit_candidate`, `reject_observation`, `get_state`, and `compile_topic` with `UNKNOWN_TOOL` (physically incapable of mutating facts, preferences, commitments, cases, skills, or formal decisions!).

### 4.2 CLI Additions (`boatmem`)
- `boatmem observe --db <DB> --file <JSON>`
- `boatmem reject-observation --db <DB> --observation-id <ID> --reason <TEXT> --authority <ACTOR>`
- `boatmem observations --db <DB> [--kind <K>] [--target <T>] [--scope <S>] [--status <ST>]`
- `boatmem skills --db <DB> [--record-kind case|skill] [--scope <S>] [--query <Q>]`
- `boatmem memoir --db <DB> [--scope <S>] [--subject <SUBJ>] [--from <ISO>] [--to <ISO>]`
- `boatmem serve --db <DB> --index <INDEX> --stdio [--profile legacy|agent|reflection-worker]`

## 5. BI Web Workbench P3 Extensions (`boatmem web`)

- New read-only endpoints (strict `127.0.0.1`, `Host`, `Origin`, `Content-Type`, CSP):
  - `POST /api/workbench/observations`
  - `POST /api/workbench/observation`
  - `POST /api/workbench/skills`
  - `POST /api/workbench/memoir`
- UI additions (light BI aesthetic preserved, zero `innerHTML`, zero external requests):
  - **Overview**: Add `AI Observations` & `Skills` KPI cards and a clearly badged **"AI Observations (Isolated · Non-Authoritative)"** card panel separate from Recent Memories & Urgent Commitments.
  - **Memoir & Observations** tab (or clean sub-views inside **Memories & Evolution** + dedicated **Skills & Cases** view):
    - Honest chronological memoir grouped by Year/Month/Day/Undated with `date_precision` tags and clickable raw quotes;
    - Isolated **AI Observations** panel showing `independent_event_count`, `counterexamples`, `model_version`, `ruleset_version`, and status (`active / retracted / invalidated`);
    - **Cases & Skills** panel showing `version`, `preconditions`, `counterexamples`, `verification_receipt`, and clickable `source_case_ids`.

## 6. Objective P3 Acceptance Gates

1. **Zero Regression**: All 95 existing tests (M0–M4 + P1 + P2) pass unchanged.
2. **Capability-Isolated Reflection Worker Proof**:
   - `--profile reflection-worker` exposes exact 5 tools (`get_context`, `search`, `get_memory`, `get_evidence`, `record_observation`) and rejects `remember`, `submit_candidate`, and `reject_observation` with `UNKNOWN_TOOL`.
   - Recorded observations appear ONLY in `get_context.observations`, never in `facts_and_preferences`.
3. **One-Shot Rejection & Anti-Regeneration Proof**:
   - Calling `reject_observation` marks the observation `retracted` at `>= tx_seq`, removes it from current `get_context.observations`, leaves underlying source evidence/memory items completely intact, and blocks any subsequent `record_observation` with the same `rejection_signature` (even with paraphrased `summary`) returning `REJECTED_OBSERVATION`.
   - Historical `as_of` at `known_seq` before rejection still shows the observation as `active`.
4. **Case-to-Skill & Cascading Hard-Forget Proof**:
   - Creating verified `case` items and promoting a `skill` v1 (then v2 via `evolves_replaces`) enforces non-empty `verification_receipt` & `source_case_ids` and monotonic `version`.
   - Hard-forgetting an underlying erasable source revision or `case` cascades through `derivation_inputs` to invalidate both derived `observations` (`status = 'invalidated'`) and derived `skills` (`status = 'forgotten'`), removes them from all read exits (`get_context`, `get_memory`, `list_observations`, `list_skills`, `memoir_timeline`, Web APIs), and passes full `boatmem verify-db` replay parity!
5. **Honest Memoir & Blob Commitment Search Proof**:
   - `memoir_timeline` buckets items honestly by `date_precision` (`year`, `month`, `day`, `undated`), never fabricating day/microsecond dates for year/month/unknown records, and keeps `stage_narrative` observations explicitly labeled.
   - `list_commitments` / `get_context` keyword filter matches `body_blob_sha256` content when `body_text` is `None`.
6. **Web Workbench P3 API & CSP Proof**:
   - All 4 new `/api/workbench/*` endpoints pass strict Host/Origin/CSP/watermark tests; zero `innerHTML` or external URLs.
7. **Code Quality Gates**: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release` all green.
