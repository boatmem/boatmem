# RFC-0005: M4 — Cross-Topic Entity Timelines, Structured Review Preview, & 5-Second CAS Review Loop

- **Status**: Accepted (Implementation Target for M4)
- **Scope**: `boatmem-protocol`, `boatmem-store`, `boatmem-search`, `boatmem-compile`, `boatmem-mcp`, `boatmem` CLI & Web
- **Compatibility**: Freezes v1–v3 canonical serialization, transaction roots, checkpoints, and bundle verification unchanged. Keeps `INDEX_SCHEMA = 4` and the 5-tool MCP boundary unchanged.

## 1. Motivation & Design Goals

M3 established record-level verifiable retrieval (`RecordOccurrence`), compact contentless indexing (`INDEX_SCHEMA = 4`), and zero-leak topic-scoped export (`ScopeSeal`). However, production ledgers still start with zero structured entities, candidates, or rulings. M4 activates the live human-adjudicated memory loop across three open-core primitives:

1. **Cross-Topic Entity & Person Timelines**: Link `RecordOccurrence` units to opaque `EntityRef` identities with scoped aliases, explicit roles (`speaker` vs `mentioned`), and explicit attribution grades (`confirmed | source_reported | inferred`), queryable across topics strictly under `(valid_at, known_seq)` visibility and independent attribution retraction.
2. **Hardened Candidate Review & Server-Computed Impact Preview**: Require explicit `epistemic_level` on v4 candidate submissions, prevent hearsay/unverified claims from staging authorizing decisions, support `occurrence_id`-anchored evidence, and compute deterministic `before_state -> after_state` previews directly from hashed staged rows.
3. **5-Second Review Inbox (`Approve / Reject / Snooze`)**: Add auditable `CandidateSnooze` rows (`until_utc_us`), dual-fence CAS (`expected_head_seq` + `expected_target_head` + `candidate_digest`), and an upgraded local Web review card showing side-by-side verified quotes, diff highlights, gaps, and guarded single-key shortcuts (`A / R / S`).

## 2. Schema Evolution (`schema_version = 4`)

### 2.1 Compatibility Invariants
- `boatmem init` creates `schema_version = 4` stores by default.
- v1, v2, and v3 stores remain readable, searchable, and offline-verifiable against their original checkpoints without modifying `store_meta.schema_version`.
- Writing v4-only row types (`EntityRef`, `EntityAlias`, `OccurrenceEntity`, `EntityAssertionRetraction`, `CandidateSnooze`) to a v1–v3 store fails explicitly with a schema-version error.

### 2.2 New Canonical Ledger Rows

```rust
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Organization,
    Project,
    Other,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IdentityGrade {
    Confirmed,
    SourceReported,
    Inferred,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntityRole {
    Speaker,
    Mentioned,
}

pub struct EntityRef {
    pub entity_id: String,      // opaque producer-derived ID (never embeds mutable display names)
    pub kind: EntityKind,
}

pub struct EntityAlias {
    pub alias_id: String,
    pub entity_id: String,      // must exist at or before this tx
    pub alias_text: String,     // non-empty; duplicate alias_text across distinct entities is ALLOWED (homonyms!)
    pub scope: String,          // e.g. "global" | "source:<id>" | "recording:<id>"
    pub identity_grade: IdentityGrade,
    pub basis_anchor_id: Option<String>, // required when identity_grade == Confirmed
    #[serde(with = "integer")]
    pub effective_from_utc_us: i64,
    #[serde(default, with = "integer::optional")]
    pub effective_to_utc_us: Option<i64>,
}

pub struct OccurrenceEntity {
    pub binding_id: String,
    pub occurrence_id: String,  // must reference an existing RecordOccurrence
    pub entity_id: String,      // must reference an existing EntityRef
    pub role: EntityRole,       // Speaker | Mentioned (same entity may have both roles on one occurrence)
    pub identity_grade: IdentityGrade,
    pub span_anchor_id: String, // Anchor within the same revision whose byte range lies inside the occurrence
    pub basis_anchor_ids: Vec<String>, // optional additional proof anchors (e.g. attribution confirmation record)
    #[serde(with = "integer")]
    pub effective_from_utc_us: i64,
}

pub struct EntityAssertionRetraction {
    pub retraction_id: String,
    pub target_kind: EntityAssertionTarget, // Alias { alias_id } | Binding { binding_id }
    #[serde(with = "integer")]
    pub effective_utc_us: i64,
    pub reason: String,
    pub basis_anchor_id: Option<String>,
}

pub struct CandidateSnooze {
    pub snooze_id: String,
    pub candidate_id: String,
    pub candidate_digest: String, // must match candidate.payload_sha256
    pub reviewer: String,
    #[serde(with = "integer")]
    pub until_utc_us: i64,
    #[serde(with = "integer")]
    pub expected_head_seq: u64,   // CAS against ledger head before this tx
    pub rationale: Option<String>,
}
```

### 2.3 Hard Security Invariants
1. **No Global Alias Uniqueness**: Two distinct people may share the same `alias_text`. Homonyms are never auto-merged.
2. **Independent Retraction**: `EntityAssertionRetraction` retracts a single alias or occurrence-entity binding without retracting the underlying `SourceRevision` or transcript.
3. **Identity Batch Whitelist (`import-entities`)**: Bulk entity import (`boatmem import-entities --db <db> --file <entities.json>`) accepts **ONLY** `EntityRef`, `EntityAlias`, `OccurrenceEntity`, `EntityAssertionRetraction`, and supporting `Anchor` rows. It can **never** append `Decision`, `Claim`, `Event`, `Link`, or `Ruling`.
4. **No Attribution-to-Authority Escalation**: `IdentityGrade::Confirmed` never promotes `Event.epistemic_level`, and never grants decision authority.
5. **Explicit Epistemic Level on v4 Candidate Submission**:
   - In v4 candidate submission (`submit_candidate`), every staged `Row::Event` MUST explicitly supply `epistemic_level` (missing field is rejected at wire validation, preventing silent fallback to `formal_evidence`).
   - Staged `Proposal` / `Decision` / `Execution` events marked `hearsay` are allowed only as `hearsay` evidence records; staging a `Ruling` or an authorizing `Decision` whose supporting metadata declares `hearsay` is rejected.
6. **Zero Cross-Topic Leakage in `ScopeSeal`**: Single-topic `seal-topic` and `export --scope topic` continue to disclose only authorized topic evidence and never traverse or export cross-topic entity aliases or other-topic occurrences.

## 3. Cross-Topic Entity Timeline Query (`timeline`)

### 3.1 Authoritative Read Path
- Queries read directly from SQLite authoritative v4 tables (`entities`, `entity_aliases`, `occurrence_entities`, `entity_retractions`, `record_occurrences`, `events`, `evidence_edges`, `candidates`) via `SearchReader` + on-demand verified LRU blob cache.
- `search.db` (`INDEX_SCHEMA = 4`) is **not required** for timeline correctness; deleting `search.db` produces byte-identical timeline results.

### 3.2 Visibility, Ordering, & Deduplication Rules
`timeline(entity_id, valid_at, known_seq, mode, role?, grade?, topic?, include_pending?, limit?, offset?)`:
1. Fix `(store_id, valid_at, known_seq, snapshot_root)` in a single SQLite read transaction.
2. Filter every `EntityRef`, `EntityAlias`, `OccurrenceEntity`, `RecordOccurrence`, `Revision`, `Anchor`, and linked business `Event` to `created_seq <= known_seq`.
3. Under `Mode::Current`: hide entries whose revision, overlapping span, binding, or required proof anchor is retracted at `(valid_at, known_seq)`, or whose `effective_from_utc_us > valid_at`. Under `Mode::HistoricalEvidence`: expose retracted bindings/occurrences with explicit `retracted: true` and `retraction_reason`, while still strictly refusing any fact committed after `known_seq`.
4. Resolve visible display names solely from aliases visible at `(valid_at, known_seq)` (never leaking future renames into historical snapshots).
5. **Deduplicate after visibility**: collapse cross-topic occurrences sharing `(record_id, quote_sha256, entity_id, role, identity_grade)` into one timeline item carrying the sorted union of visible `topics`, `occurrence_count`, winning verified `occurrence_id` + full excerpt, linked approved business events (via evidence anchors), and (only when `include_pending=true`) pending candidates.
6. Order deterministically by `(effective_or_observed_utc_us DESC NULLS LAST, record_id ASC, role ASC)`. Items with unknown timestamp are marked `date_precision: "unknown"` and placed after dated items.

### 3.3 Unified CLI / MCP / Web Surface
- **CLI**:
  - `boatmem import-entities --db <db> --file <file.json>` (atomic, idempotent on identical IDs, error on conflicting payload).
  - `boatmem entities --db <db> [--query <alias>] [--kind person|organization|project|other] [--valid-at <ts>] [--known-seq <K>]` (lists visible entities with homonym disambiguation info: `entity_id`, visible aliases, topics, occurrence counts).
  - `boatmem timeline --db <db> --entity-id <id> [--role speaker|mentioned] [--grade confirmed|source_reported|inferred] [--topic <slug>] [--mode current|historical-evidence] [--valid-at <ts>] [--known-seq <K>] [--include-pending] [--limit <n>] [--offset <n>]`
  - `boatmem review preview --db <db> --candidate-id <id> [--valid-at <ts>]`
  - `boatmem review snooze --db <db> --candidate-id <id> --digest <sha256> --reviewer <name> --until <ts> --expected-head-seq <K> [--rationale <text>]`
  - `boatmem review approve|reject`: adds optional `--expected-head-seq <K>` (checked atomically alongside `candidate_digest` and `expected_target_head` in `BEGIN IMMEDIATE`; returns `STALE_PRECONDITION` on mismatch).
- **MCP (preserving the exact 5-tool boundary)**:
  - `search`: accepts optional `entity_id` (mutually exclusive with text `query`) plus optional `role`, `identity_grade`, `topic`, `include_pending` to return the entity timeline via the same service; also supports `list_entities_query` or text search unchanged.
  - `submit_candidate`: accepts optional `occurrence_anchors` (`[{anchor_id, occurrence_id, start_byte, end_byte, quote_sha256}]` or `quote_anchors` scoped to `occurrence_id`) and structured `review_summary` (`change_kind`, `before_anchor_ids`, `after_anchor_ids`, `gaps`); enforces explicit `epistemic_level` on v4 stores.
  - MCP remains strictly read/propose-only (no `approve`, `reject`, `snooze`, or `import-entities` over MCP).

## 4. Server-Computed Review Preview & 5-Second Local Web Workbench

### 4.1 Deterministic Impact Preview (`review preview`)
For any pending candidate at `(valid_at, known_seq)`:
- Verifies candidate payload digest and checks whether all referenced anchors/occurrences are still visible (flagging `stale_evidence` if any evidence was retracted after staging).
- Runs the exact same state reducer on `current_state` vs `current_state + candidate.staged_rows` to produce:
  - `headline`: concise machine-generated summary of what state transitions on approval (never trusting arbitrary proposer prose).
  - `before_state` & `after_state` (proposal / approval / execution / status diff).
  - `before_evidence` & `after_evidence`: verified verbatim UTF-8 excerpts, speaker/entity/grade badges, source dates, and `occurrence_id` / `revision_id` byte coordinates.
  - `gaps`: missing baseline, unconfirmed speaker, hearsay status, or unresolved coverage gaps.
  - `cas_tokens`: `candidate_digest`, `expected_head_seq`, `expected_target_head`.
  - `snoozed_until_utc_us`: active snooze deadline if currently snoozed (`until > now`).

### 4.2 Local Web 5-Second Review Card & Entity Timeline View
- Preserves loopback-only binding, Host/Origin checks, and JSON-only mutation endpoints.
- **Session reviewer selector**: set reviewer once per local browser session (persisted in `sessionStorage`, editable anytime) instead of re-typing per card.
- **Queue view**: hides actively snoozed cards (`until > now`) into a collapsible "Snoozed" bucket so only actionable cards appear up front.
- **Side-by-side 5-second card**:
  - Top bar: machine-generated impact headline + affected facet + `before -> after` pill + epistemic/grade/gap badges.
  - Two columns: Left = Current Approved Baseline (or "No prior approved baseline"), Right = Proposed New Evidence, with exact verbatim excerpts and click-to-open-source buttons.
  - Guarded single-key shortcuts on the focused card: `A` (Approve), `R` (Reject), `S` (Snooze 24h) — strictly disabled when focus is inside an input/textarea, during key-repeat (`event.repeat`), while a request is in flight, or when no card is focused.
  - On CAS conflict (`409 STALE_PRECONDITION`), reloads preview and shows updated diff without auto-replaying approval.
  - Post-commit receipt banner displays `committed_seq`, `snapshot_root`, and direct links to inspect the compiled topic dossier and entity timeline pinned at `committed_seq`.
- **Entity Timeline tab**: entity picker (with homonym disambiguation), role/grade/topic/mode filters, deduplicated chronological stream with topic badges and click-to-evidence drawer.

## 5. Acceptance Gates

1. **Backward Compatibility**: All existing 64 v1–v3 tests pass unchanged; v1–v3 bundles and checkpoints verify offline identically.
2. **Homonym & Attribution Isolation**: Two distinct entities sharing the same alias never merge; retracting one `OccurrenceEntity` or `EntityAlias` hides it in `Mode::Current` without retracting the underlying transcript revision, and replays accurately at `K-1`.
3. **Authority Fence**: `import-entities` rejects `Decision`/`Event`/`Ruling`; v4 `submit_candidate` rejects missing `epistemic_level` and rejects `hearsay` staging authorizing `Decision`/`Ruling`.
4. **Dual-Fence CAS & Snooze**: Concurrent approve returns `409 STALE_PRECONDITION` with at most one terminal commit; `snooze` hides a pending card until `until_utc_us` without changing terminal status and allows subsequent approve/reject.
5. **Scoped Export Privacy**: Single-topic `seal-topic` + `export --scope topic` from a v4 store with shared cross-topic entities contains zero bytes of other-topic occurrences or cross-topic aliases.
6. **End-to-End Readback**: Approving a candidate commits `Decision + Claim + Anchor + Event + Evidence + Review` atomically and immediately reflects in `compile`, `dossier.md`, and `timeline` at `committed_seq`.
