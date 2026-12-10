# RFC-0002: boatmem M1 — Real-World Search, Qualitative Terms, Epistemic Tiers & Ingestion Ergonomics

- **Status**: Accepted (Driven by real-world shadow drill on messy multi-source Chinese dossiers)
- **Builds On**: `RFC-0001` (`boatmem` M0)
- **Scope**: Strictly generic open-source capabilities (zero private business logic or personal fixtures in repo).

---

## 0. Motivation (Real-Data Shadow Drill Findings)

Running M0 against a real multi-source Chinese operational corpus exposed five concrete gaps that block daily usability for both personal digital twins and developer MCP workflows:
1. **Multi-term queries returned 0 hits** because M0 encoded the entire query string as one contiguous literal phrase (e.g. `"B4-5 四托 微生物 发货 放行"` failed even though every token existed in the corpus).
2. **Hard-coded numeric `Quantity` payloads** could not natively model qualitative policy/compliance/architecture decisions (e.g. "require microbial clearance before shipment" vs "ship in parallel with testing", or "internal estimate only" vs "external stamped report") or distinguish unverified hearsay from formal execution receipts.
3. **Search excerpts were too narrow**, returning only the exact matched token bytes instead of a readable surrounding context window.
4. **MCP `submit_candidate` friction**: callers had to pre-compute UTF-8 byte offsets and SHA-256 hashes manually, and `tools/list` did not publish typed schemas for candidate rows; batch directory ingestion was missing.
5. **Dossier rendering & coverage ingestion**: `dossier.md` dumped raw JSON arrays instead of readable Markdown tables, and external pipelines needed a standard CLI/API path to import `coverage_records`.

---

## 1. Generalized `Terms` & Epistemic Tiers (`boatmem-protocol` + `boatmem-store`)

### 1.1 `Terms` Enum (Replaces Numeric-Only `Quantity` Where Appropriate)
```rust
#[serde(tag = "term_kind", rename_all = "snake_case")]
pub enum Terms {
    Quantity { quantity: Quantity },
    Statement {
        key: String,
        summary: String,
        #[serde(default)]
        attributes: BTreeMap<String, String>,
    },
}
```
- `Payload::Proposal` accepts `terms: Terms` (backward-compatible deserialization or clean v2 schema migration — M1 bumps `schema_version` cleanly and preserves full `demo-trap` compatibility).
- `DecisionAction::Approve`, `DecisionAction::Amend`, and `DecisionAction::Reopen` accept `terms: Terms`.
- `Payload::Execution` accepts `terms: Terms`, `occurrence_key: Option<String>`.
- **Contested rule for qualitative decisions**: Two active, mutually exclusive `Approve` / `Amend` heads at the same `D` with differing `Terms` (e.g. different `Statement.key` or different `Quantity`) and no explicit `supersedes` / `ruling` MUST produce `authorization: "contested"` and `discrepancies: [contested_authorization]`, with `approval: None`.

### 1.2 Epistemic Tier (`EpistemicLevel`) & Actor Attribution
Every `Event` gains optional metadata (with safe defaults):
```rust
#[serde(rename_all = "snake_case")]
pub enum EpistemicLevel {
    Hearsay,          // Unverified spoken/chat claim, anonymous or relayed
    Attributed,       // Attributed statement/proposal by a named actor, not yet formal evidence
    FormalEvidence,   // Formal approval, signed document, official receipt, system log (default for backward compat)
}
```
Plus `actor: Option<String>` on `Event`.

**Reducer Invariants for `EpistemicLevel`**:
- `Execution` events with `epistemic_level == Hearsay` MUST NOT be merged into verified formal executions; they are emitted in `state.executions` with `epistemic_level` preserved AND trigger a deterministic discrepancy `unverified_execution_claim` referencing the event and its anchors!
- `Decision(Approve | Amend | Pause | Resume | Reopen)` with `epistemic_level == Hearsay` MUST NOT unilaterally grant `Active` authorization; if no `FormalEvidence` or `Attributed` authority backs it, status remains `none` (or emits `unverified_decision_claim` discrepancy) so unverified chat rumors never masquerade as binding decisions.
- `Proposal` may carry any `epistemic_level` (e.g. anonymous transcript proposal) and always stays cleanly separated from `approval`.

---

## 2. Multi-Term CJK/Mixed Search & Context Windows (`boatmem-search`)

All transformations live **strictly inside the disposable search projection** (`search.db`) or query-time expansion — canonical `blobs` are NEVER modified.

### 2.1 Query Tokenization & Match Modes
- Split queries on Unicode whitespace into distinct non-empty terms (`terms: Vec<String>`).
  - If `terms.len() == 1` (or caller sets `exact_phrase: true`), preserve exact literal substring semantics (including `< 3` Unicode scalar fallback with `scan_budget`).
  - If `terms.len() > 1` (default `multi_term` mode):
    1. Normalize each term for index matching using deterministic ASCII case-folding + **numeric grouping comma removal** (`"1,120"` ↔ `"1120"`, applied only to digits flanked by commas like `(?<=\d),(?=\d{3})`).
    2. Retrieve candidate revisions for each term (FTS5 trigram for terms with `>= 3` scalar values; bounded canonical scan for `< 3` scalar values).
    3. Score revisions deterministically by:
       - `matched_term_count` (descending — full AND matches always rank strictly above partial matches!)
       - Exact proximity / span compactness (smaller window covering matched terms ranks higher)
       - Stable tie-breaker (`revision_id` ascending — 100% deterministic!)
    4. Support `require_all_terms: bool` (default `false` for ranked coverage fallback with explicit `matched_terms` + `missing_terms` on every hit; `true` for strict AND).
    5. Support optional `aliases: BTreeMap<String, Vec<String>>` in query parameters (e.g. `{"大窑": ["大姚"]}` — expands query term to OR-group without touching canonical blobs!).

### 2.2 Verifiable Context Excerpts
Every search hit returns:
- `revision_id`, `blob_sha256`, `retracted`, `matched_terms`, `missing_terms`, `coverage_ratio`
- `start_byte`, `end_byte`: exact raw byte span of the primary match in the canonical blob
- `excerpt`: exact matched substring
- `window_start_byte`, `window_end_byte`, `window_excerpt`: enclosing line (or bounded `±120` UTF-8-safe bytes around primary match, configurable via `context_bytes`, default `120`) sliced directly from the verified canonical blob!

---

## 3. High-Ergonomics Ingestion & Self-Describing MCP (`boatmem-mcp` + `boatmem`)

### 3.1 Quote-Resolved Anchors (`anchors_from_quotes`)
In `submit_candidate` (both MCP and Rust store API), callers may pass an optional `quote_anchors` array:
```json
{
  "anchor_id": "anc-1",
  "revision_id": "<rev>",
  "exact_quote": "待微生物合格后再发",
  "occurrence_index": 0
}
```
- The server reads the immutable blob for `revision_id`, locates all exact raw UTF-8 occurrences of `exact_quote`:
  - `0` matches → fail with `QUOTE_NOT_FOUND`.
  - `> 1` matches and `occurrence_index` omitted → fail with `AMBIGUOUS_QUOTE` (reporting match count).
  - Valid match → server computes exact `[start_byte, end_byte)` and `quote_sha256`, verifies UTF-8 boundaries, and stages the canonical `Anchor` row inside the candidate payload!
- Callers no longer need to manually compute byte offsets or SHA-256 hashes when proposing evidence-backed candidates.

### 3.2 Self-Describing MCP `tools/list`
- Expand `submit_candidate` `inputSchema` so LLMs/Agents see exact table names (`source`, `blob`, `revision`, `anchor`, `decision`, `claim`, `event`, `evidence`, `link`, `coverage`), `quote_anchors`, `Terms` variants (`quantity` / `statement`), and `epistemic_level` values directly in `tools/list`.
- Expose `search` new parameters (`require_all_terms`, `exact_phrase`, `context_bytes`, `aliases`) in MCP `tools/list` while keeping `additionalProperties: false` and strict 5-tool read/candidate-only security boundary.

### 3.3 Batch Directory Import & Coverage Import CLI
- `boatmem import-dir --db <path> --dir <dir> --namespace <ns> [--extensions md,txt]`:
  - Deterministically traverses files sorted by relative POSIX path (`object_id = relative_path`), skips binary/non-UTF-8 files with explicit report entries, imports UTF-8 text files idempotently, and prints JSON summary `{imported, unchanged, skipped_non_utf8, errors, final_tx_seq}`.
- `boatmem coverage import --db <path> --file <json>`:
  - Atomically ingests an array of `CoverageRecord` entries (source scope, expected window, covered boundary, status, receipt JSON) in one transaction so `compile` / `export` / `verify` surface real source gaps truthfully.

---

## 4. Human-Readable Deterministic Dossier Rendering (`boatmem-compile`)

- Upgrade `dossier.md` renderer from raw inline JSON dumps to structured, human-readable Markdown sections and tables:
  - Header block (Store ID, Snapshot seq/root, Valid At, Coverage summary)
  - Coverage Gaps table (explicitly listing every degraded/missing/unknown source scope)
  - Per-Decision section: Status badge, Generation, Approved Terms (formatted Quantity or Statement + attributes), Proposals table, Executions table (clearly separating `formal_evidence` vs `hearsay`!), Discrepancies callout list, and Verified Evidence appendix with exact quotes, byte ranges, SHA-256, and retraction status.
- **Determinism Guarantee**: Still 100% deterministic UTF-8 LF ending in `\n`, zero wall-clock timestamps or absolute paths, and `boatmem verify` checks byte-for-byte reproducibility of both `manifest.json` and `dossier.md`.
